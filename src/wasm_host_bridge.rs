// SPDX-License-Identifier: LGPL-3.0-or-later

//! Live zero-JVM Tier-2 mods: the production host ABI, the boot-time
//! `.class` → `.wasm` pass and the plugin supervisor on the tick/event seams.
//!
//! This module closes the four "Zero-JVM never actually runs" gaps from the
//! mod-compat audit by wiring the three already-landed engines into the
//! running server instead of leaving them reachable only from tests:
//!
//! * **P0-4** — `megu-wasm-mod-runtime` is a path-local dependency of the root
//!   crate, behind `mod-suite` (see `Cargo.toml`).
//! * **P0-1** — [`LiveServerMeguHost`] is the first production
//!   [`MeguHost`] implementation: it serves the ABI over the live world
//!   ([`crate::block_at_dim`] / [`crate::set_block_if_dim`]), the canonical
//!   revision spine ([`crate::shared_section_revs`]), live entity health and
//!   vanilla hurt bookkeeping, chat, and structured plugin diagnostics.
//! * **P0-2 / P0-3** — [`boot`] runs
//!   [`Tier2ModCompiler`](mod_adapter_core::tier2_wasm_pipeline::Tier2ModCompiler)
//!   over every discovered `mods/*.jar` (`MWC1` AOT cache under the world's
//!   `cache/tier2-wasm/`) and loads every `ZeroJvmReady` module into a live
//!   [`PluginSupervisor`], which [`tick`] and [`dispatch_event`] drive.
//!
//! # Owners
//!
//! Vanilla owner: `IEventBus.post` fan-out plus the `ServerLevel` tick phase —
//! a subscriber sees one event context and may cancel it, and no subscriber
//! sees a half-applied world edit from another.
//!
//! Megu owners: `wasm-mod-runtime` owns the guest, the fuel meter and the
//! supervisor; `mod-adapter-core::tier2_wasm_pipeline` owns
//! `.class` → `.wasm`; this module owns only the **host seam** — the world,
//! event-context and entity facts the guest reads, and the dispatch points.
//!
//! # Cost model
//!
//! With no zero-JVM module loaded (the overwhelmingly common case, and every
//! default build) [`tick`] and [`dispatch_event`] are one relaxed atomic load
//! and an early return: no lock, no allocation, no world read. The tick stage
//! is gated on [`TIER2_ACTIVE`] *before* anything else, so a vanilla server
//! pays exactly one branch per tick.
//!
//! # Transaction safety
//!
//! Every block write a guest performs while a dispatch is in flight is
//! journalled with its previous state and the plugin that made it. A plugin
//! whose call traps is quarantined **and** has its writes reverted, in reverse
//! order, before the dispatch ends; a plugin that returns cleanly commits.
//! Other plugins' writes in the same dispatch are untouched, because the
//! journal is keyed by plugin, not by dispatch.
//!
//! # Known limits (deliberate, documented debt)
//!
//! * The rev-1 `host_get_block` / `host_set_block` imports carry no dimension,
//!   so they address the Overworld. A lifted event handler receives its
//!   position through the event context, dimension included.
//! * `megu_ui_mark_dirty` has no live server consumer (the retained UI lives
//!   in the client), so it answers `-1` (unsupported) and is counted in
//!   [`HostCounters::unserved_ui_mark_dirty`] rather than silently accepted.
//!   See `core::rev::UiLayer` for the layer vocabulary the client uses.
//! * `boot` discovers `mods/` through `megu_server_files::mods_dir` (the same
//!   owner the launchers' conventions live behind). JARs are compiled before
//!   world load, so a mod's `megu_on_load` can read nothing but defaults.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use megu_core::coords::{ChunkKey, DimIndex, SectionKey};
use megu_core::rev::UiLayer;
use megu_wasm_mod_runtime::{
    capability_for_import, inspect_archive, CapabilitySet, MeguHost, ModConfig, PluginConfig,
    PluginKvLimits, PluginSupervisor, EVENT_FIELD_CANCELLED, EVENT_FIELD_DAMAGE,
    EVENT_FIELD_ENERGY_STORED, EVENT_FIELD_ENTITY_HANDLE, EVENT_FIELD_FLUID_AMOUNT,
    EVENT_FIELD_GAME_TIME, EVENT_FIELD_ITEM_COUNT, EVENT_FIELD_PLAYER_HANDLE, EVENT_FIELD_X,
    EVENT_FIELD_Y, EVENT_FIELD_Z, EVENT_HOOK_CONTRACT_REV, EXPORT_ON_EVENT, EXPORT_ON_TICK,
};
use mod_adapter_core::mixin_lifter::StandardEventHook;
use mod_adapter_core::tier2_wasm_pipeline::{
    Tier2CompileRequest, Tier2CompiledHook, Tier2ModCompiler,
};

use crate::worldgen::DimId;

/// Vanilla clientbound `system_chat` packet id (protocol 767) — the same id
/// every other server chat emitter in this crate writes.
const CLIENTBOUND_SYSTEM_CHAT: i64 = 0x6c;
/// Vanilla clientbound `hurt_animation` packet id — the hurt feedback a live
/// damage application broadcasts.
const CLIENTBOUND_HURT_ANIMATION: i64 = 0x24;
/// Deepest nested dispatch one *thread* may hold. A guest that reaches the
/// tick/event seam from inside its own call would otherwise re-enter the
/// supervisor under the same lock; one level covers every legitimate
/// "a handler triggers another hook" shape and bounded depth keeps a runaway
/// guest from growing the stack without limit.
const MAX_EVENT_DEPTH: u32 = 1;
/// Chat lines one dispatch may queue for delivery. A mod that broadcasts on
/// every event must not be able to grow the queue without bound.
const MAX_PENDING_CHAT: usize = 64;
/// Concurrent event contexts a dispatch may have in flight. One is the normal
/// case; the bound exists so a guest cannot mint handles without limit.
const MAX_LIVE_EVENTS: usize = 64;

/// Everything one lifted host event carries into a guest (ABI contract rev 3).
///
/// The guest never sees these fields directly: it asks for one by the
/// well-known [`EVENT_FIELD_*`](megu_wasm_mod_runtime::EVENT_FIELD_DAMAGE) id
/// through `host_event_get_i32` / `host_event_get_f32`, so no block/entity/item
/// table has to travel into the module.
#[derive(Clone, Copy, Debug)]
pub struct Tier2EventCtx {
    /// Dimension the event happened in.
    pub dim: DimId,
    /// Event block position.
    pub x: i32,
    /// Event block position.
    pub y: i32,
    /// Event block position.
    pub z: i32,
    /// Incoming damage amount (`f32` field).
    pub damage: f32,
    /// Subject entity id (vanilla `eid`), when the event has one.
    pub entity: Option<i32>,
    /// Acting player's entity id, when the event has one.
    pub player: Option<i32>,
    /// Interacted/changed item count.
    pub item_count: i32,
    /// Server game time in ticks.
    pub game_time: i32,
    /// Stored energy of the involved block entity.
    pub energy: i32,
    /// Fluid amount of the involved block entity.
    pub fluid: i32,
}

impl Tier2EventCtx {
    /// A context for an event at one block position, with every optional field
    /// at its neutral value.
    pub fn at(dim: DimId, x: i32, y: i32, z: i32) -> Self {
        Self {
            dim,
            x,
            y,
            z,
            damage: 0.0,
            entity: None,
            player: None,
            item_count: 0,
            game_time: crate::TICK_IDX.load(Ordering::Relaxed) as i32,
            energy: 0,
            fluid: 0,
        }
    }

    /// A context for a global (non-positional) event — `ServerTickEvent` and
    /// friends. The position fields stay at the origin, which a subscriber of
    /// such an event never reads, and `game_time` carries the live tick.
    pub fn global(dim: DimId) -> Self {
        Self::at(dim, 0, 0, 0)
    }
}

/// The aggregate decision one dispatch produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tier2EventOutcome {
    /// `true` when the context's cancellation flag ended up set.
    pub cancelled: bool,
}

/// One event context a guest is currently being dispatched.
struct LiveEvent {
    ctx: Tier2EventCtx,
    cancelled: bool,
}

/// One journalled block write, tagged with the plugin that made it.
struct BlockWrite {
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    previous: u32,
    mod_id: String,
}

/// Observable host-service counters. Every one of them is a call the production
/// host actually served (or deliberately refused), so an operator can tell an
/// idle fleet from a lying one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostCounters {
    /// `host_log` lines forwarded to stderr.
    pub log_lines: u64,
    /// `host_get_block` reads served from the live world.
    pub get_block: u64,
    /// `host_set_block` writes attempted.
    pub set_block: u64,
    /// Writes refused because the state id is outside the block registry.
    pub rejected_block_state: u64,
    /// Calls naming an event context the host never minted.
    pub forged_event_ctx: u64,
    /// `megu_ui_mark_dirty` calls the server cannot serve (client-owned UI).
    pub unserved_ui_mark_dirty: u64,
    /// Entity calls naming an entity that does not exist.
    pub unknown_entity: u64,
    /// `host_emit_chat` lines accepted for delivery.
    pub chat_lines: u64,
    /// Block writes rolled back because their plugin trapped.
    pub rolled_back_writes: u64,
}

/// The production [`MeguHost`]: the live server seen through the `megu_v1` ABI.
///
/// One instance serves the whole fleet; [`MeguHost::enter_plugin`] tells it
/// which plugin is running, so logs, journals and rollbacks are attributed
/// without the ABI growing a mod-id argument on every hostcall.
pub struct LiveServerMeguHost {
    active_mod: String,
    events: BTreeMap<i32, LiveEvent>,
    next_event: i32,
    journal: Vec<BlockWrite>,
    recording: bool,
    rolling_back: bool,
    pending_chat: Vec<(i32, String)>,
    counters: HostCounters,
}

impl Default for LiveServerMeguHost {
    fn default() -> Self {
        Self {
            active_mod: String::new(),
            events: BTreeMap::new(),
            next_event: 1,
            journal: Vec::new(),
            recording: false,
            rolling_back: false,
            pending_chat: Vec::new(),
            counters: HostCounters::default(),
        }
    }
}

impl LiveServerMeguHost {
    /// Open a block-write transaction. Writes made until
    /// [`Self::end_transaction`] are journalled per plugin.
    pub fn begin_transaction(&mut self) {
        self.recording = true;
    }

    /// Drop the journal: every plugin that returned cleanly keeps its writes.
    pub fn end_transaction(&mut self) {
        self.journal.clear();
        self.recording = false;
    }

    /// Keep `mod_id`'s journalled writes.
    pub fn commit_mod(&mut self, mod_id: &str) {
        self.journal.retain(|write| write.mod_id != mod_id);
    }

    /// Revert `mod_id`'s journalled writes in reverse order. Returns how many
    /// writes were restored.
    ///
    /// Reverting restores the *previous* state of each cell, so a trapped
    /// plugin can never leave a half-applied edit behind. `set_block` is
    /// re-entered from here, which is why the rollback itself is never
    /// journalled.
    pub fn rollback_mod(&mut self, mod_id: &str) -> usize {
        let mut reverted = 0;
        self.rolling_back = true;
        // Pop in reverse insertion order (a cell written twice must end on its
        // oldest previous state) and keep the other plugins' writes in their
        // original order for the rest of the dispatch.
        let mut pending = std::mem::take(&mut self.journal);
        let mut keep: Vec<BlockWrite> = Vec::with_capacity(pending.len());
        while let Some(write) = pending.pop() {
            if write.mod_id != mod_id {
                keep.push(write);
                continue;
            }
            if crate::set_block_if_dim(write.dim, write.x, write.y, write.z, write.previous, None) {
                crate::note_block_update_dim(write.dim, write.x, write.y, write.z, write.previous);
                reverted += 1;
            }
        }
        keep.reverse();
        self.journal = keep;
        self.rolling_back = false;
        self.counters.rolled_back_writes += reverted as u64;
        reverted
    }

    /// Mint the event context handle a dispatch passes to every guest.
    /// Returns `0` when no handle is available (the dispatch is skipped).
    pub fn begin_event(&mut self, ctx: Tier2EventCtx) -> i32 {
        if self.events.len() >= MAX_LIVE_EVENTS {
            return 0;
        }
        let mut handle = self.next_event.max(1);
        let mut attempts = 0;
        while self.events.contains_key(&handle) && attempts < MAX_LIVE_EVENTS {
            handle = handle.saturating_add(1).max(1);
            attempts += 1;
        }
        self.next_event = handle.saturating_add(1);
        self.events.insert(
            handle,
            LiveEvent {
                ctx,
                cancelled: false,
            },
        );
        handle
    }

    /// Close one event context and report what the guests decided about it.
    pub fn finish_event(&mut self, handle: i32) -> Option<Tier2EventOutcome> {
        self.events.remove(&handle).map(|event| Tier2EventOutcome {
            cancelled: event.cancelled,
        })
    }

    /// Close one event context and return both the aggregate decision and the
    /// final mutated context (e.g. rewritten damage amount).
    pub fn finish_event_ctx(&mut self, handle: i32) -> Option<(Tier2EventOutcome, Tier2EventCtx)> {
        self.events.remove(&handle).map(|event| {
            (
                Tier2EventOutcome {
                    cancelled: event.cancelled,
                },
                event.ctx,
            )
        })
    }

    /// The host-service counters, for the boot/shutdown census and tests.
    pub fn counters(&self) -> HostCounters {
        self.counters
    }

    /// Take the chat lines queued by this dispatch, to be delivered once the
    /// bridge lock is released.
    pub fn take_pending_chat(&mut self) -> Vec<(i32, String)> {
        std::mem::take(&mut self.pending_chat)
    }

    /// One event context, or a counted refusal.
    fn event_mut(&mut self, ctx: i32) -> Option<&mut LiveEvent> {
        if self.events.contains_key(&ctx) {
            self.events.get_mut(&ctx)
        } else {
            self.counters.forged_event_ctx += 1;
            None
        }
    }
}

impl MeguHost for LiveServerMeguHost {
    fn enter_plugin(&mut self, mod_id: &str) {
        self.active_mod.clear();
        self.active_mod.push_str(mod_id);
    }

    fn log(&mut self, msg: &str) {
        self.counters.log_lines += 1;
        if self.active_mod.is_empty() {
            eprintln!("[tier2-wasm] {msg}");
        } else {
            eprintln!("[tier2-wasm] {}: {msg}", self.active_mod);
        }
    }

    fn get_block(&mut self, x: i32, y: i32, z: i32) -> i32 {
        self.counters.get_block += 1;
        crate::block_at_dim(DimId::Overworld, x, y, z) as i32
    }

    fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> i32 {
        self.counters.set_block += 1;
        let Some(registry) = crate::breg() else {
            return -1;
        };
        // The guest names a block *state* id; the registry is the only owner of
        // which ids exist, so an out-of-range id is refused instead of written.
        if state < 0 || state as usize >= registry.state_count() {
            self.counters.rejected_block_state += 1;
            return -1;
        }
        let dim = DimId::Overworld;
        let state = state as u32;
        let previous = crate::block_at_dim(dim, x, y, z);
        if previous == state {
            return 0;
        }
        if !crate::set_block_if_dim(dim, x, y, z, state, None) {
            return -1;
        }
        crate::note_block_update_dim(dim, x, y, z, state);
        if self.recording && !self.rolling_back {
            self.journal.push(BlockWrite {
                dim,
                x,
                y,
                z,
                previous,
                mod_id: self.active_mod.clone(),
            });
        }
        0
    }

    fn emit_chat(&mut self, player_id: i32, msg: &str) -> i32 {
        // Validate the recipient now, deliver after the dispatch releases the
        // bridge lock: a stalled peer must never hold the whole fleet (or
        // `shutdown`) behind one socket write.
        if !crate::client_snapshot()
            .iter()
            .any(|client| client.eid == player_id)
        {
            self.counters.unknown_entity += 1;
            return -1;
        }
        if self.pending_chat.len() >= MAX_PENDING_CHAT {
            self.counters.chat_lines += 1;
            eprintln!("[tier2-wasm] chat queue full; line dropped");
            return -1;
        }
        self.pending_chat.push((player_id, msg.to_owned()));
        self.counters.chat_lines += 1;
        0
    }

    fn spine_section_rev(&mut self, key: SectionKey) -> Option<u64> {
        Some(
            crate::shared_section_revs()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .section_rev(key),
        )
    }

    fn spine_chunk_rev(&mut self, key: ChunkKey) -> Option<u64> {
        Some(
            crate::shared_section_revs()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .chunk_rev(key),
        )
    }

    fn spine_bump_block(&mut self, dim: DimIndex, x: i32, y: i32, z: i32) -> Option<u64> {
        Some(
            crate::shared_section_revs()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .bump_block(dim, x, y, z)
                .0,
        )
    }

    fn ui_mark_dirty(&mut self, _layer: UiLayer) -> i32 {
        // The retained mod HUD/overlay is client-side state; the server has no
        // surface to invalidate. Reported as unsupported and counted, never
        // silently accepted.
        self.counters.unserved_ui_mark_dirty += 1;
        -1
    }

    fn event_get_i32(&mut self, ctx: i32, field_id: i32) -> i32 {
        let Some(event) = self.event_mut(ctx) else {
            return 0;
        };
        match field_id {
            EVENT_FIELD_CANCELLED => i32::from(event.cancelled),
            EVENT_FIELD_ENTITY_HANDLE => event.ctx.entity.unwrap_or(-1),
            EVENT_FIELD_PLAYER_HANDLE => event.ctx.player.unwrap_or(-1),
            EVENT_FIELD_ITEM_COUNT => event.ctx.item_count,
            EVENT_FIELD_GAME_TIME => event.ctx.game_time,
            EVENT_FIELD_ENERGY_STORED => event.ctx.energy,
            EVENT_FIELD_FLUID_AMOUNT => event.ctx.fluid,
            _ => -1,
        }
    }

    fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
        let Some(event) = self.event_mut(ctx) else {
            return -1;
        };
        match field_id {
            EVENT_FIELD_CANCELLED => {
                event.cancelled = value != 0;
                0
            }
            EVENT_FIELD_ITEM_COUNT => {
                event.ctx.item_count = value;
                0
            }
            EVENT_FIELD_GAME_TIME => {
                event.ctx.game_time = value;
                0
            }
            EVENT_FIELD_ENERGY_STORED => {
                event.ctx.energy = value;
                0
            }
            EVENT_FIELD_FLUID_AMOUNT => {
                event.ctx.fluid = value;
                0
            }
            _ => -1,
        }
    }

    fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
        let Some(event) = self.event_mut(ctx) else {
            return 0.0;
        };
        match field_id {
            EVENT_FIELD_DAMAGE => event.ctx.damage,
            EVENT_FIELD_X => event.ctx.x as f32,
            EVENT_FIELD_Y => event.ctx.y as f32,
            EVENT_FIELD_Z => event.ctx.z as f32,
            _ => 0.0,
        }
    }

    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        let Some(event) = self.event_mut(ctx) else {
            return -1;
        };
        // Only the damage amount is a writable float on the event surface: the
        // position is what the event *is*, not something a subscriber moves.
        if field_id != EVENT_FIELD_DAMAGE || !value.is_finite() {
            return -1;
        }
        event.ctx.damage = value;
        0
    }

    fn event_cancel(&mut self, ctx: i32) -> i32 {
        let Some(event) = self.event_mut(ctx) else {
            return -1;
        };
        event.cancelled = true;
        0
    }

    fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
        match live_entity_health(entity_handle) {
            Some(health) => health,
            None => {
                self.counters.unknown_entity += 1;
                0.0
            }
        }
    }

    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        if !health.is_finite() || health < 0.0 {
            return -1;
        }
        if set_live_entity_health(entity_handle, health) {
            0
        } else {
            self.counters.unknown_entity += 1;
            -1
        }
    }

    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        match hurt_live_entity(entity_handle, amount) {
            HitOutcome::Applied => 0,
            // A live entity the vanilla hurt window absorbed is *not* a phantom
            // entity: report the refusal without poisoning the counter.
            HitOutcome::Refused => -1,
            HitOutcome::NoSuchEntity => {
                self.counters.unknown_entity += 1;
                -1
            }
        }
    }
}

/// One live entity, by vanilla entity id.
fn live_mob(entity_handle: i32) -> Option<std::sync::Arc<crate::Mob>> {
    crate::mobs()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|mob| mob.eid == entity_handle)
        .cloned()
}

/// Current health of a live mob or player, `None` when the id names neither.
fn live_entity_health(entity_handle: i32) -> Option<f32> {
    if let Some(mob) = live_mob(entity_handle) {
        return Some(*crate::lk(&mob.hp));
    }
    crate::client_snapshot()
        .into_iter()
        .find(|client| client.eid == entity_handle)
        .map(|client| *crate::lk(&client.hp))
}

/// Write a live entity's health. `false` when the id names neither a mob nor a
/// player.
fn set_live_entity_health(entity_handle: i32, health: f32) -> bool {
    if let Some(mob) = live_mob(entity_handle) {
        *crate::lk(&mob.hp) = health;
        return true;
    }
    if let Some(client) = crate::client_snapshot()
        .into_iter()
        .find(|client| client.eid == entity_handle)
    {
        *crate::lk(&client.hp) = health;
        return true;
    }
    false
}

/// What one `host_entity_hurt` produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitOutcome {
    /// Damage was applied (and, when fatal, the death path ran).
    Applied,
    /// The target exists but the vanilla rules refused this hit: a dead mob, a
    /// hit inside the ten-tick window, or a nonsensical amount.
    Refused,
    /// No live mob carries that entity id.
    NoSuchEntity,
}

/// Apply vanilla damage bookkeeping to a live mob: the ordinary hurt window,
/// armor/resistance mitigation, the hurt animation broadcast and the death
/// path — the same sequence `LivingEntity.hurt` runs for a player hit.
fn hurt_live_entity(entity_handle: i32, amount: f32) -> HitOutcome {
    let Some(mob) = live_mob(entity_handle) else {
        return HitOutcome::NoSuchEntity;
    };
    if !amount.is_finite() || amount <= 0.0 {
        return HitOutcome::Refused;
    }
    if *crate::lk(&mob.hp) <= 0.0 {
        return HitOutcome::Refused;
    }
    let Some(accepted) = crate::mob_melee_hurt_gate(&mob, amount) else {
        return HitOutcome::Refused;
    };
    let damage = crate::mob_melee_mitigate(&mob, accepted, 0);
    let health = {
        let mut hp = crate::lk(&mob.hp);
        *hp -= damage;
        *hp
    };
    let eid = mob.eid;
    crate::broadcast_seen(eid, |_client| {
        (CLIENTBOUND_HURT_ANIMATION, crate::hurt_anim(eid))
    });
    crate::mob_hurt_sound_eid(eid);
    if health > 0.0 {
        return HitOutcome::Applied;
    }
    let (x, y, z, ..) = *crate::lk(&mob.pos);
    let burning = *crate::lk(&mob.fire_ticks) > 0;
    crate::mob_env_die(eid, mob.etype, x, y, z, burning);
    HitOutcome::Applied
}

/// The host hook id one lifted event is dispatched under.
///
/// The canonical [`StandardEventHook`] ordinal, so the number is derived from
/// the single owner of the event-hook vocabulary instead of a parallel
/// numbering table. The ABI carries it as an opaque tag
/// (`megu_on_event(hook_id, ctx)`: the lowering's entry trampoline ignores it
/// and binds `ctx` to the handler's event parameter), and a Megu-native mod
/// that declares the entry itself may branch on it.
fn hook_id(kind: StandardEventHook) -> i32 {
    kind as i32
}

/// One boot-time census over the discovered mods directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tier2Census {
    /// JARs whose class members were read.
    pub jars_scanned: u64,
    /// JARs every compiled hook of which needs no JVM.
    pub jars_zero_jvm: u64,
    /// JARs with at least one class that escalated to Tier 3.
    pub jars_escalated: u64,
    /// JARs that could not be read or whose cache was unusable.
    pub jars_failed: u64,
    /// Compiled hook modules loaded into the supervisor.
    pub hooks_loaded: u64,
    /// Native `.mmod` / `META-INF/megu/mod.wasm` packages loaded through the
    /// supervisor's archive path.
    pub archives_loaded: u64,
    /// Per-hook escalations recorded by the pipeline.
    pub escalations: u64,
    /// Hooks quarantined by a trap after load.
    pub hooks_quarantined: u64,
    /// Events dispatched through the live seam.
    pub events_dispatched: u64,
    /// Events the plugin fleet cancelled.
    pub events_cancelled: u64,
}

/// Everything the live Tier-2 runtime owns.
struct Tier2Runtime {
    supervisor: PluginSupervisor,
    host: LiveServerMeguHost,
    census: Tier2Census,
    hook_mask: u64,
}

static TIER2: OnceLock<Mutex<Option<Tier2Runtime>>> = OnceLock::new();
/// `true` while at least one zero-JVM module is loaded. The one gate every
/// dispatch seam reads first, so a vanilla server pays a single relaxed load.
static TIER2_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Per-hook subscriber bitmask: bits `0..63` map to [`StandardEventHook`]
/// ordinals, and bit 63 (`HOOK_BIT_SERVER_TICK`) tracks `megu_on_tick`
/// subscribers. Unsubscribed hooks skip lock acquisition and dispatch entirely.
static TIER2_HOOK_MASK: AtomicU64 = AtomicU64::new(0);
/// Slow-path entries: how many dispatches took the bridge lock. A vanilla
/// server pays one relaxed load on the fast path and never reaches this, so the
/// tally is the observable proof that an unarmed bridge stays lock-free.
static TIER2_SLOW_PATH_ENTRIES: AtomicU64 = AtomicU64::new(0);

/// Bit reserved in [`TIER2_HOOK_MASK`] for plugins exporting `megu_on_tick`.
const HOOK_BIT_SERVER_TICK: u64 = 1u64 << 63;
/// Conservative bitmask covering every [`StandardEventHook`] ordinal.
const HOOK_MASK_ALL_EVENTS: u64 = !HOOK_BIT_SERVER_TICK;

const fn hook_mask_bit(kind: StandardEventHook) -> u64 {
    1u64 << (kind as u32)
}

/// Union of every hook bit that [`tick`] can dispatch.
const HOOK_MASK_TICK_ANY: u64 = hook_mask_bit(StandardEventHook::ServerTickPre)
    | hook_mask_bit(StandardEventHook::ServerTickPost)
    | HOOK_BIT_SERVER_TICK;

fn event_class_hook_mask(event_class: &str) -> u64 {
    match event_class {
        "net.neoforged.neoforge.event.tick.ServerTickEvent$Pre" => {
            hook_mask_bit(StandardEventHook::ServerTickPre)
        }
        "net.neoforged.neoforge.event.tick.ServerTickEvent$Post" => {
            hook_mask_bit(StandardEventHook::ServerTickPost)
        }
        "net.neoforged.neoforge.event.tick.ServerTickEvent" => {
            hook_mask_bit(StandardEventHook::ServerTickPre)
                | hook_mask_bit(StandardEventHook::ServerTickPost)
        }
        "net.neoforged.neoforge.event.level.BlockEvent$FarmlandTrampleEvent" => {
            hook_mask_bit(StandardEventHook::FarmlandTrample)
        }
        "net.neoforged.neoforge.event.level.BlockEvent$BreakEvent" => {
            hook_mask_bit(StandardEventHook::BlockBreakPre)
                | hook_mask_bit(StandardEventHook::BlockBreakPost)
        }
        "net.neoforged.neoforge.event.level.BlockEvent$EntityPlaceEvent" => {
            hook_mask_bit(StandardEventHook::BlockPlacePre)
                | hook_mask_bit(StandardEventHook::BlockPlacePost)
        }
        "net.neoforged.neoforge.event.entity.living.LivingDamageEvent$Pre" => {
            hook_mask_bit(StandardEventHook::EntityDamagePre)
        }
        "net.neoforged.neoforge.event.entity.living.LivingDamageEvent$Post" => {
            hook_mask_bit(StandardEventHook::EntityDamagePost)
        }
        "net.neoforged.neoforge.event.ServerChatEvent" => {
            hook_mask_bit(StandardEventHook::ServerChat)
        }
        "net.neoforged.neoforge.event.entity.player.PlayerEvent$PlayerLoggedInEvent" => {
            hook_mask_bit(StandardEventHook::PlayerJoin)
        }
        "net.neoforged.neoforge.event.entity.player.PlayerEvent$PlayerLoggedOutEvent" => {
            hook_mask_bit(StandardEventHook::PlayerLeave)
        }
        "net.neoforged.neoforge.event.RegisterCommandsEvent" => {
            hook_mask_bit(StandardEventHook::CommandRegister)
        }
        _ => HOOK_MASK_ALL_EVENTS,
    }
}

fn compiled_hook_mask(hook: &Tier2CompiledHook) -> u64 {
    if hook.export_name == EXPORT_ON_TICK {
        HOOK_BIT_SERVER_TICK
    } else if hook.export_name == EXPORT_ON_EVENT {
        hook.subscription
            .as_ref()
            .map_or(HOOK_MASK_ALL_EVENTS, |sub| {
                event_class_hook_mask(&sub.event_class)
            })
    } else {
        0
    }
}

fn read_leb_u32(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut result = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        if shift >= 32 {
            return None;
        }
        result |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
}

fn parse_wasm_export_hook_mask(wasm: &[u8]) -> Option<u64> {
    if wasm.len() < 8 || &wasm[..4] != b"\0asm" {
        return None;
    }
    let mut pos = 8usize;
    while pos < wasm.len() {
        let section_id = *wasm.get(pos)?;
        pos += 1;
        let section_len = read_leb_u32(wasm, &mut pos)? as usize;
        let section_end = pos.checked_add(section_len)?;
        if section_end > wasm.len() {
            return None;
        }
        if section_id == 7 {
            let mut p = pos;
            let count = read_leb_u32(wasm, &mut p)?;
            let mut mask = 0u64;
            for _ in 0..count {
                let name_len = read_leb_u32(wasm, &mut p)? as usize;
                let name_end = p.checked_add(name_len)?;
                if name_end > section_end {
                    return None;
                }
                let name = std::str::from_utf8(&wasm[p..name_end]).ok()?;
                p = name_end;
                let kind = *wasm.get(p)?;
                p += 1;
                let _index = read_leb_u32(wasm, &mut p)?;
                if kind == 0x00 {
                    if name == EXPORT_ON_TICK {
                        mask |= HOOK_BIT_SERVER_TICK;
                    } else if name == EXPORT_ON_EVENT {
                        mask |= HOOK_MASK_ALL_EVENTS;
                    }
                }
            }
            return Some(mask);
        }
        pos = section_end;
    }
    Some(0)
}

fn wasm_exports_hook_mask(wasm: &[u8]) -> u64 {
    parse_wasm_export_hook_mask(wasm).unwrap_or(HOOK_MASK_ALL_EVENTS | HOOK_BIT_SERVER_TICK)
}

thread_local! {
    /// Live dispatch nesting on *this* thread. Re-entrancy is a per-thread
    /// property: two threads dispatching at once is ordinary (the tick thread
    /// and a gameplay-event caller), while a guest reaching a seam from inside
    /// its own call must be refused instead of re-entering the bridge lock.
    static DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// RAII claim on one live dispatch. The depth is released in `Drop`, so a panic
/// anywhere in host code (a vanilla helper, a poisoned lock) cannot leave the
/// seam permanently "already dispatching" — which would silently disable the
/// whole fleet without a single log line.
struct DispatchToken;

impl Drop for DispatchToken {
    fn drop(&mut self) {
        DISPATCH_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

fn tier2_slot() -> &'static Mutex<Option<Tier2Runtime>> {
    TIER2.get_or_init(|| Mutex::new(None))
}

/// `true` while a zero-JVM fleet is loaded and dispatching.
pub fn is_active() -> bool {
    TIER2_ACTIVE.load(Ordering::Relaxed)
}

/// The boot census (`Tier2Census::default()` before [`boot`] or with no mods).
pub fn census() -> Tier2Census {
    match tier2_slot().lock() {
        Ok(runtime) => runtime
            .as_ref()
            .map_or_else(Tier2Census::default, |r| r.census),
        Err(error) => error
            .into_inner()
            .as_ref()
            .map_or_else(Tier2Census::default, |r| r.census),
    }
}

/// Every quarantined hook with its fault, for operator surfaces and tests.
pub fn quarantined() -> Vec<(String, String)> {
    let guard = tier2_slot()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(runtime) = guard.as_ref() else {
        return Vec::new();
    };
    runtime
        .supervisor
        .loaded_mod_ids()
        .into_iter()
        .filter_map(|mod_id| {
            runtime
                .supervisor
                .quarantined(&mod_id)
                .map(|fault| (mod_id.to_string(), fault.to_string()))
        })
        .collect()
}

/// The mods directory: `MEGU_MODS_DIR` when set, otherwise the conventional
/// `./mods` when that folder exists.
///
/// This resolves *which* folder to look at, nothing more — what counts as a
/// mod inside it is [`megu_server_files::mods_dir::scan_mods_folder`]'s
/// decision (`.disabled` markers, dotfiles, symlinks, version folders), so the
/// launchers' conventions still live in exactly one owner. An empty folder
/// simply scans empty and [`boot`] returns before touching the AOT cache.
fn mods_dir() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("MEGU_MODS_DIR") {
        return Some(PathBuf::from(raw));
    }
    let conventional = PathBuf::from("mods");
    conventional.is_dir().then_some(conventional)
}

/// The `MWC1` AOT cache directory: the world's own cache tree, so a rebuilt JAR
/// (`jar_sha256` is part of the cache identity) never re-uses a stale module and
/// a world keeps its compiled modules across restarts.
fn aot_cache_dir() -> PathBuf {
    crate::world_save_dir().join("cache").join("tier2-wasm")
}

/// Boot the live zero-JVM runtime: compile every discovered `mods/*.jar` to
/// `MWC1`-cached `.wasm` and load each dispatchable hook into the supervisor.
///
/// Inert — no directory scanned, no lock taken, no log line — unless
/// `mod-suite` is built in *and* a mods directory actually holds archives.
pub fn boot() {
    if is_active() {
        return;
    }
    let Some(dir) = mods_dir() else {
        return;
    };
    let jars = discovery(&dir);
    if jars.is_empty() {
        return;
    }
    let cache_dir = aot_cache_dir();
    let compiler = match Tier2ModCompiler::open(&cache_dir) {
        Ok(compiler) => compiler,
        Err(error) => {
            eprintln!(
                "[tier2-wasm] AOT cache {} unusable ({error}); zero-JVM Tier-2 compile skipped",
                cache_dir.display()
            );
            return;
        }
    };
    let mut runtime = Tier2Runtime {
        supervisor: PluginSupervisor::new(PluginKvLimits::default()),
        host: LiveServerMeguHost::default(),
        census: Tier2Census::default(),
        hook_mask: 0,
    };
    for jar in &jars {
        load_mod_file(&compiler, jar, &mut runtime);
    }
    if runtime.census.hooks_loaded == 0 && runtime.census.archives_loaded == 0 {
        // Nothing to arm: report what was scanned and stay on the fast path.
        log_census(&runtime.census, &cache_dir);
        return;
    }
    let hook_mask = runtime.hook_mask;
    *tier2_slot()
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(runtime);
    TIER2_HOOK_MASK.store(hook_mask, Ordering::Release);
    TIER2_ACTIVE.store(true, Ordering::Release);
    log_census(&census(), &cache_dir);
}

/// Every active mod archive the canonical `mods/` scanner reports, in its
/// deterministic order.
fn discovery(dir: &Path) -> Vec<PathBuf> {
    match megu_server_files::mods_dir::scan_mods_folder(dir, None) {
        Ok(scan) => scan.active_mods,
        Err(error) => {
            eprintln!("[tier2-wasm] {} cannot be scanned: {error}", dir.display());
            Vec::new()
        }
    }
}

/// Whether `path` is Megu's own native mod package rather than a JVM JAR.
fn is_native_package(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mmod"))
}

/// Load one discovered mod archive: a native `.mmod` package (or a JAR that
/// carries `META-INF/megu/mod.wasm`) through the archive loader, and a JVM JAR
/// through the Tier-2 `.class` → `.wasm` pass.
fn load_mod_file(compiler: &Tier2ModCompiler, path: &Path, runtime: &mut Tier2Runtime) {
    let file_name = path.file_stem().map_or_else(
        || path.display().to_string(),
        |stem| stem.to_string_lossy().to_string(),
    );
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            runtime.census.jars_failed += 1;
            eprintln!("[tier2-wasm] {file_name}: cannot read: {error}");
            return;
        }
    };
    if is_native_package(path) {
        load_native_package(&file_name, &bytes, runtime);
        return;
    }
    let classes = match crate::live_mod_class_members(&bytes) {
        Ok(classes) => classes,
        Err(error) => {
            // A JAR with no readable `.class` members may still be a Megu
            // native package (a Modrinth upload carrying the WASM module).
            if load_native_package(&file_name, &bytes, runtime) {
                return;
            }
            runtime.census.jars_failed += 1;
            eprintln!("[tier2-wasm] {file_name}: not a readable mod archive: {error}");
            return;
        }
    };
    runtime.census.jars_scanned += 1;
    // The cache identity includes the archive hash, so a rebuilt JAR invalidates
    // its modules instead of silently serving stale code.
    let jar_sha256 = megu_core::crypto::sha256(&bytes);
    let mut hooks_loaded = 0u64;
    let mut escalated = false;
    for (class_path, class_bytes) in &classes {
        // Parse-only: a class that declares no hook is not compiled and not
        // counted, so an ordinary JAR costs one scan per class and nothing else.
        let plan = match compiler.plan(class_bytes.as_slice()) {
            Ok(plan) => plan,
            Err(error) => {
                eprintln!("[tier2-wasm] {file_name}: {class_path}: skipped: {error}");
                continue;
            }
        };
        if plan.hooks().is_empty() {
            continue;
        }
        let report = match compiler.compile(&Tier2CompileRequest {
            class_bytes: class_bytes.as_slice(),
            jar_sha256,
        }) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("[tier2-wasm] {file_name}: {class_path}: compile failed: {error}");
                continue;
            }
        };
        for diagnostic in &report.diagnostics {
            eprintln!("[tier2-wasm] {file_name}: diagnostic: {diagnostic}");
        }
        for reason in report.escalations() {
            runtime.census.escalations += 1;
            escalated = true;
            eprintln!("[tier2-wasm] {file_name}: Tier-3 escalation: {reason}");
        }
        for hook in report.hooks() {
            let mod_id = format!("{file_name}::{}#{}", hook.class_name, hook.method_name);
            let config = plugin_config(&hook.required_imports);
            match runtime.supervisor.load_plugin(
                &mod_id,
                &hook.wasm_bytes,
                config,
                &mut runtime.host,
            ) {
                Ok(receipt) => {
                    hooks_loaded += 1;
                    runtime.hook_mask |= compiled_hook_mask(hook);
                    eprintln!(
                        "[tier2-wasm] loaded {mod_id} ({} export, contract rev {}, {} host import(s){})",
                        hook.export_name,
                        receipt.contract_rev,
                        hook.required_imports.len(),
                        if hook.cache_hit { ", MWC1 cache hit" } else { "" },
                    );
                }
                Err(error) => {
                    eprintln!("[tier2-wasm] {mod_id}: module rejected at load: {error}");
                }
            }
        }
    }
    runtime.census.hooks_loaded += hooks_loaded;
    if escalated {
        runtime.census.jars_escalated += 1;
    }
    if hooks_loaded > 0 && !escalated {
        runtime.census.jars_zero_jvm += 1;
    }
}

/// Load a native mod package (`META-INF/megu/mod.wasm` + `megu-mod.toml`)
/// through the supervisor's archive path.
///
/// The manifest is the authority on what the package may do: the host policy
/// here is "everything", and the resolved grant is the intersection of that
/// policy with the manifest's own `[capabilities]` table, computed by
/// [`PluginSupervisor::load_plugin_archive`]. Returns `false` when the archive
/// does not load, so the caller can report a JAR-shaped failure instead.
fn load_native_package(file_name: &str, bytes: &[u8], runtime: &mut Tier2Runtime) -> bool {
    let config = PluginConfig {
        runtime: ModConfig::default(),
        capabilities: CapabilitySet::all(),
        max_contract_rev: EVENT_HOOK_CONTRACT_REV,
    };
    match runtime
        .supervisor
        .load_plugin_archive(file_name, bytes, config, &mut runtime.host)
    {
        Ok(receipt) => {
            runtime.census.archives_loaded += 1;
            runtime.hook_mask |= inspect_archive(bytes, &ModConfig::default()).ok().map_or(
                HOOK_MASK_ALL_EVENTS | HOOK_BIT_SERVER_TICK,
                |archive| wasm_exports_hook_mask(&archive.wasm),
            );
            eprintln!(
                "[tier2-wasm] loaded native package {file_name} (contract rev {})",
                receipt.contract_rev
            );
            true
        }
        Err(error) => {
            eprintln!("[tier2-wasm] {file_name}: native package rejected: {error}");
            false
        }
    }
}

/// Least-privilege grants for one compiled hook: exactly the capabilities the
/// module's own imports require, read from the ABI's import table.
fn plugin_config(required_imports: &[String]) -> PluginConfig {
    let mut capabilities = CapabilitySet::NONE;
    for import in required_imports {
        if let Some(capability) = capability_for_import(import) {
            capabilities = capabilities.granted(capability);
        }
    }
    PluginConfig {
        runtime: ModConfig::default(),
        capabilities,
        max_contract_rev: EVENT_HOOK_CONTRACT_REV,
    }
}

fn log_census(census: &Tier2Census, cache_dir: &Path) {
    eprintln!(
        "[tier2-wasm] TIER2_WASM loaded {} zero-JVM mod(s), {} hook(s), {} native package(s); escalated {} mod(s) to Tier-3 ({} JAR(s) scanned, {} escalation(s), {} unreadable, cache {})",
        census.jars_zero_jvm,
        census.hooks_loaded,
        census.archives_loaded,
        census.jars_escalated,
        census.jars_scanned,
        census.escalations,
        census.jars_failed,
        cache_dir.display(),
    );
}

/// The live `ServerTickEvent` stage: dispatch one `megu_on_tick` to the fleet.
///
/// One relaxed atomic load when nothing is loaded — the whole cost of this
/// stage on a vanilla server.
pub fn tick() {
    let mask = TIER2_HOOK_MASK.load(Ordering::Relaxed);
    if mask & HOOK_MASK_TICK_ANY == 0 || !TIER2_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let now = crate::TICK_IDX.load(Ordering::Relaxed);
    let ctx = Tier2EventCtx::global(DimId::Overworld);
    // Vanilla `ServerTickEvent.Pre` / `.Post` bracket the level tick. The
    // server tick is not a cancellable event, so the fleet's cancel decision is
    // recorded in the census and otherwise ignored — never silently dropped.
    if mask & hook_mask_bit(StandardEventHook::ServerTickPre) != 0 {
        let _ = dispatch_event(StandardEventHook::ServerTickPre, ctx);
    }
    if mask & HOOK_BIT_SERVER_TICK != 0 {
        dispatch_server_tick(now as i64);
    }
    if mask & hook_mask_bit(StandardEventHook::ServerTickPost) != 0 {
        let _ = dispatch_event(StandardEventHook::ServerTickPost, ctx);
    }
}

/// Dispatch `megu_on_tick(tick)` to every live zero-JVM plugin.
///
/// A plugin that traps is quarantined, its journalled block writes are
/// reverted, and the tick continues: one misbehaving mod can never hang or
/// corrupt the server tick.
pub fn dispatch_server_tick(tick: i64) {
    if TIER2_HOOK_MASK.load(Ordering::Relaxed) & HOOK_BIT_SERVER_TICK == 0
        || !TIER2_ACTIVE.load(Ordering::Relaxed)
    {
        return;
    }
    let Some(_dispatch) = enter_dispatch() else {
        return;
    };
    TIER2_SLOW_PATH_ENTRIES.fetch_add(1, Ordering::Relaxed);
    let chat = {
        let mut guard = tier2_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        guard.as_mut().map(|runtime| {
            let Tier2Runtime {
                supervisor,
                host,
                census,
                ..
            } = runtime;
            host.begin_transaction();
            let report = supervisor.tick_all(tick, host);
            for outcome in &report.outcomes {
                match &outcome.result {
                    Ok(_) => host.commit_mod(&outcome.mod_id),
                    Err(fault) => {
                        let reverted = host.rollback_mod(&outcome.mod_id);
                        census.hooks_quarantined += 1;
                        eprintln!(
                            "[tier2-wasm] {} quarantined at tick {tick}: {fault} ({reverted} block write(s) rolled back)",
                            outcome.mod_id
                        );
                    }
                }
            }
            host.end_transaction();
            host.take_pending_chat()
        })
    };
    deliver_chat(chat.unwrap_or_default());
}

/// Dispatch one lifted host event to every live zero-JVM plugin and report
/// whether the fleet cancelled it.
///
/// This is the seam live gameplay events call: farmland trample, block
/// break/place, living damage, server tick. Dispatch continues past a cancel so
/// every subscriber observes the event, exactly like the vanilla bus; the
/// caller applies the aggregate decision once.
pub fn dispatch_event(kind: StandardEventHook, ctx: Tier2EventCtx) -> bool {
    if TIER2_HOOK_MASK.load(Ordering::Relaxed) & hook_mask_bit(kind) == 0
        || !TIER2_ACTIVE.load(Ordering::Relaxed)
    {
        return false;
    }
    let Some(_dispatch) = enter_dispatch() else {
        return false;
    };
    TIER2_SLOW_PATH_ENTRIES.fetch_add(1, Ordering::Relaxed);
    let (cancelled, chat) = {
        let mut guard = tier2_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match guard.as_mut() {
            Some(runtime) => {
                let cancelled = dispatch_event_locked(kind, ctx, runtime);
                (cancelled, runtime.host.take_pending_chat())
            }
            None => (false, Vec::new()),
        }
    };
    deliver_chat(chat);
    cancelled
}

/// Dispatch `ServerTickPre` or `ServerTickPost` to subscribed zero-JVM plugins.
/// Single relaxed atomic fast-path when no plugin subscribes to that phase.
pub fn dispatch_server_tick_phase(pre: bool, tick: u64) {
    let kind = if pre {
        StandardEventHook::ServerTickPre
    } else {
        StandardEventHook::ServerTickPost
    };
    if TIER2_HOOK_MASK.load(Ordering::Relaxed) & hook_mask_bit(kind) == 0
        || !TIER2_ACTIVE.load(Ordering::Relaxed)
    {
        return;
    }
    let mut ctx = Tier2EventCtx::global(DimId::Overworld);
    ctx.game_time = tick as i32;
    let _ = dispatch_event(kind, ctx);
}

/// Dispatch `EntityDamagePre` to subscribed zero-JVM plugins, returning `None`
/// if cancelled or `Some(damage)` with any finite non-negative rewrite guests
/// wrote via `host_event_set_f32(EVENT_FIELD_DAMAGE)`. Single relaxed atomic
/// fast-path when no plugin subscribes.
pub fn dispatch_damage_pre(entity_id: i32, amount: f32) -> Option<f32> {
    if TIER2_HOOK_MASK.load(Ordering::Relaxed) & hook_mask_bit(StandardEventHook::EntityDamagePre)
        == 0
        || !TIER2_ACTIVE.load(Ordering::Relaxed)
    {
        return Some(amount);
    }
    let Some(_dispatch) = enter_dispatch() else {
        return Some(amount);
    };
    TIER2_SLOW_PATH_ENTRIES.fetch_add(1, Ordering::Relaxed);
    let mut ctx = Tier2EventCtx::global(DimId::Overworld);
    ctx.entity = Some(entity_id);
    ctx.damage = amount;
    let (result, chat) = {
        let mut guard = tier2_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match guard.as_mut() {
            Some(runtime) => {
                let Tier2Runtime {
                    supervisor,
                    host,
                    census,
                    ..
                } = runtime;
                let handle = host.begin_event(ctx);
                if handle == 0 {
                    (Some(amount), host.take_pending_chat())
                } else {
                    host.begin_transaction();
                    let report = supervisor.dispatch_event(
                        host,
                        hook_id(StandardEventHook::EntityDamagePre),
                        handle,
                    );
                    let mut cancelled = report.cancelled;
                    for outcome in &report.outcomes {
                        match &outcome.result {
                            Ok(_) => host.commit_mod(&outcome.mod_id),
                            Err(fault) => {
                                let reverted = host.rollback_mod(&outcome.mod_id);
                                census.hooks_quarantined += 1;
                                eprintln!(
                                    "[tier2-wasm] {} quarantined on EntityDamagePre: {fault} ({reverted} block write(s) rolled back)",
                                    outcome.mod_id
                                );
                            }
                        }
                    }
                    host.end_transaction();
                    let final_damage = match host.finish_event_ctx(handle) {
                        Some((outcome, final_ctx)) => {
                            cancelled |= outcome.cancelled;
                            if final_ctx.damage.is_finite() && final_ctx.damage >= 0.0 {
                                final_ctx.damage
                            } else {
                                amount
                            }
                        }
                        None => amount,
                    };
                    census.events_dispatched += 1;
                    if cancelled {
                        census.events_cancelled += 1;
                        (None, host.take_pending_chat())
                    } else {
                        (Some(final_damage), host.take_pending_chat())
                    }
                }
            }
            None => (Some(amount), Vec::new()),
        }
    };
    deliver_chat(chat);
    result
}

fn dispatch_event_locked(
    kind: StandardEventHook,
    ctx: Tier2EventCtx,
    runtime: &mut Tier2Runtime,
) -> bool {
    let Tier2Runtime {
        supervisor,
        host,
        census,
        ..
    } = runtime;
    let handle = host.begin_event(ctx);
    if handle == 0 {
        eprintln!("[tier2-wasm] {kind} skipped: no event context available");
        return false;
    }
    host.begin_transaction();
    let report = supervisor.dispatch_event(host, hook_id(kind), handle);
    let mut cancelled = report.cancelled;
    for outcome in &report.outcomes {
        match &outcome.result {
            Ok(_) => host.commit_mod(&outcome.mod_id),
            Err(fault) => {
                let reverted = host.rollback_mod(&outcome.mod_id);
                census.hooks_quarantined += 1;
                eprintln!(
                    "[tier2-wasm] {} quarantined on {kind}: {fault} ({reverted} block write(s) rolled back)",
                    outcome.mod_id
                );
            }
        }
    }
    host.end_transaction();
    if let Some(outcome) = host.finish_event(handle) {
        cancelled |= outcome.cancelled;
    }
    census.events_dispatched += 1;
    if cancelled {
        census.events_cancelled += 1;
        // Bounded trace: the fleet's first cancellation is reported, then every
        // 1024th, so a hot event (a trample on every step) cannot flood stderr.
        let fired = census.events_cancelled;
        if fired == 1 || fired.is_multiple_of(1024) {
            eprintln!(
                "[tier2-wasm] {kind} cancelled at ({}, {}, {}) in dimension {} ({} cancellation(s) so far)",
                ctx.x,
                ctx.y,
                ctx.z,
                ctx.dim.raw(),
                fired
            );
        }
    }
    cancelled
}

/// Claim one live dispatch on this thread; `None` when a guest re-entered a
/// seam from inside its own call.
fn enter_dispatch() -> Option<DispatchToken> {
    DISPATCH_DEPTH.with(|depth| {
        if depth.get() >= MAX_EVENT_DEPTH {
            return None;
        }
        depth.set(depth.get() + 1);
        Some(DispatchToken)
    })
}

/// Deliver chat lines queued by a dispatch. Called with the bridge lock
/// released: one stalled peer cannot hold the fleet or `shutdown` behind a
/// socket write.
fn deliver_chat(lines: Vec<(i32, String)>) {
    if lines.is_empty() {
        return;
    }
    for (eid, msg) in lines {
        let Some(client) = crate::client_snapshot()
            .into_iter()
            .find(|client| client.eid == eid)
        else {
            continue;
        };
        let payload = crate::system_chat(&msg);
        let Ok(mut socket) = client.sock.lock() else {
            eprintln!("[tier2-wasm] chat delivery skipped: client lock poisoned");
            continue;
        };
        if let Err(error) = crate::send_packet(&mut socket, CLIENTBOUND_SYSTEM_CHAT, payload) {
            eprintln!("[tier2-wasm] chat delivery to entity {eid} failed: {error}");
        }
    }
}

/// The graceful-stop seam: report the final census and release the fleet.
///
/// Idempotent and cheap when nothing is loaded, so every shutdown route can
/// call it.
pub fn shutdown() {
    TIER2_HOOK_MASK.store(0, Ordering::Release);
    if !TIER2_ACTIVE.swap(false, Ordering::AcqRel) {
        return;
    }
    let quarantined = quarantined();
    let runtime = {
        let mut guard = tier2_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        guard.take()
    };
    let Some(Tier2Runtime {
        supervisor,
        host,
        census,
        ..
    }) = runtime
    else {
        return;
    };
    let counters = host.counters();
    eprintln!(
        "[tier2-wasm] shutdown: {} hook(s) loaded, {} quarantined, {} event(s) dispatched ({} cancelled), {} module(s) held",
        census.hooks_loaded,
        census.hooks_quarantined,
        census.events_dispatched,
        census.events_cancelled,
        supervisor.loaded_mod_ids().len(),
    );
    eprintln!(
        "[tier2-wasm] host calls: {} log line(s), {} chat line(s), {} block read(s), {} block write(s) ({} rolled back, {} refused state id(s)), {} entity probe(s) missed, {} forged event context(s), {} unserved UI invalidation(s)",
        counters.log_lines,
        counters.chat_lines,
        counters.get_block,
        counters.set_block,
        counters.rolled_back_writes,
        counters.rejected_block_state,
        counters.unknown_entity,
        counters.forged_event_ctx,
        counters.unserved_ui_mark_dirty,
    );
    for (mod_id, fault) in quarantined {
        eprintln!("[tier2-wasm] quarantine: {mod_id}: {fault}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use megu_wasm_mod_runtime::testutil;

    // -- JVMS §4 class fixture (one @Mod trample handler) --------------------
    //
    // A third copy of the `@Mod` fixture builder, deliberately: the two other
    // copies live behind `#[cfg(test)]` in `mod-adapter-core`
    // (`tier2_arena_cache.rs`, `bytecode_subset_vm.rs`) and are not reachable
    // from this crate. The annotation descriptors below are the ones the static
    // bus lifter keys on, quoted here because the scanner keeps them private;
    // if the lifter's spellings ever move, all three copies move together and
    // this comment is the reason they are allowed to exist at all.
    const MOD_ANNOTATION: &str = "Lnet/neoforged/fml/common/Mod;";
    const SUBSCRIBE_EVENT: &str = "Lnet/neoforged/bus/api/SubscribeEvent;";
    const NEOFORGE_OWNER: &str = "net/neoforged/neoforge/common/NeoForge";
    const EVENT_BUS_OWNER: &str = "net/neoforged/bus/api/IEventBus";
    const EVENT_BUS_DESC: &str = "Lnet/neoforged/bus/api/IEventBus;";
    const TRAMPLE_EVENT: &str =
        "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
    const TRAMPLE_DESC: &str =
        "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";

    #[derive(Default)]
    struct Pool {
        entries: Vec<Vec<u8>>,
        utf8: BTreeMap<String, u16>,
        classes: BTreeMap<String, u16>,
        name_and_type: BTreeMap<(String, String), u16>,
        members: BTreeMap<(u8, String, String, String), u16>,
    }

    impl Pool {
        fn push(&mut self, entry: Vec<u8>) -> u16 {
            self.entries.push(entry);
            self.entries.len() as u16
        }

        fn utf8(&mut self, text: &str) -> u16 {
            if let Some(&index) = self.utf8.get(text) {
                return index;
            }
            let mut entry = vec![1u8];
            entry.extend_from_slice(&(text.len() as u16).to_be_bytes());
            entry.extend_from_slice(text.as_bytes());
            let index = self.push(entry);
            self.utf8.insert(text.to_string(), index);
            index
        }

        fn class(&mut self, internal: &str) -> u16 {
            if let Some(&index) = self.classes.get(internal) {
                return index;
            }
            let name_index = self.utf8(internal);
            let mut entry = vec![7u8];
            entry.extend_from_slice(&name_index.to_be_bytes());
            let index = self.push(entry);
            self.classes.insert(internal.to_string(), index);
            index
        }

        fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
            let key = (name.to_string(), descriptor.to_string());
            if let Some(&index) = self.name_and_type.get(&key) {
                return index;
            }
            let name_index = self.utf8(name);
            let descriptor_index = self.utf8(descriptor);
            let mut entry = vec![12u8];
            entry.extend_from_slice(&name_index.to_be_bytes());
            entry.extend_from_slice(&descriptor_index.to_be_bytes());
            let index = self.push(entry);
            self.name_and_type.insert(key, index);
            index
        }

        fn member(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
            let key = (
                tag,
                owner.to_string(),
                name.to_string(),
                descriptor.to_string(),
            );
            if let Some(&index) = self.members.get(&key) {
                return index;
            }
            let class_index = self.class(owner);
            let name_and_type = self.name_and_type(name, descriptor);
            let mut entry = vec![tag];
            entry.extend_from_slice(&class_index.to_be_bytes());
            entry.extend_from_slice(&name_and_type.to_be_bytes());
            let index = self.push(entry);
            self.members.insert(key, index);
            index
        }
    }

    struct FixtureMethod {
        access: u16,
        name: &'static str,
        descriptor: &'static str,
        annotations: Vec<Vec<u8>>,
        code: Vec<u8>,
        max_stack: u16,
        max_locals: u16,
    }

    /// Assemble one `.class` byte-for-byte: `#![allow(clippy::too_many_arguments)]`
    /// is avoided by keeping the fixture to the two methods this suite needs.
    struct ClassFixture {
        pool: Pool,
        this_name: &'static str,
        mod_value: &'static str,
        class_annotations: Vec<Vec<u8>>,
        methods: Vec<FixtureMethod>,
    }

    impl ClassFixture {
        fn new(this_name: &'static str, mod_value: &'static str) -> Self {
            Self {
                pool: Pool::default(),
                this_name,
                mod_value,
                class_annotations: Vec::new(),
                methods: Vec::new(),
            }
        }

        fn annotation(&mut self, type_desc: &str, elements: &[(&str, Vec<u8>)]) -> Vec<u8> {
            let type_index = self.pool.utf8(type_desc);
            let mut out = Vec::new();
            out.extend_from_slice(&type_index.to_be_bytes());
            out.extend_from_slice(&(elements.len() as u16).to_be_bytes());
            for (name, value) in elements {
                let name_index = self.pool.utf8(name);
                out.extend_from_slice(&name_index.to_be_bytes());
                out.extend_from_slice(value);
            }
            out
        }

        fn bytes(&mut self) -> Vec<u8> {
            let this_index = self.pool.class(self.this_name);
            let super_index = self.pool.class("java/lang/Object");
            let code_attr = self.pool.utf8("Code");
            let annotations_attr = self.pool.utf8("RuntimeVisibleAnnotations");
            let mut resolved = Vec::new();
            for method in &self.methods {
                let name_index = self.pool.utf8(method.name);
                let descriptor_index = self.pool.utf8(method.descriptor);
                resolved.push((name_index, descriptor_index));
            }

            let mut out = Vec::new();
            out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&61u16.to_be_bytes());
            out.extend_from_slice(&((self.pool.entries.len() + 1) as u16).to_be_bytes());
            for entry in &self.pool.entries {
                out.extend_from_slice(entry);
            }
            out.extend_from_slice(&0x0021u16.to_be_bytes());
            out.extend_from_slice(&this_index.to_be_bytes());
            out.extend_from_slice(&super_index.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&(self.methods.len() as u16).to_be_bytes());
            for (method, (name_index, descriptor_index)) in self.methods.iter().zip(&resolved) {
                out.extend_from_slice(&method.access.to_be_bytes());
                out.extend_from_slice(&name_index.to_be_bytes());
                out.extend_from_slice(&descriptor_index.to_be_bytes());
                let attributes = u16::from(!method.annotations.is_empty()) + 1;
                out.extend_from_slice(&attributes.to_be_bytes());
                if !method.annotations.is_empty() {
                    let mut body = Vec::new();
                    body.extend_from_slice(&(method.annotations.len() as u16).to_be_bytes());
                    for annotation in &method.annotations {
                        body.extend_from_slice(annotation);
                    }
                    out.extend_from_slice(&annotations_attr.to_be_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                    out.extend_from_slice(&body);
                }
                let mut body = Vec::new();
                body.extend_from_slice(&method.max_stack.to_be_bytes());
                body.extend_from_slice(&method.max_locals.to_be_bytes());
                body.extend_from_slice(&(method.code.len() as u32).to_be_bytes());
                body.extend_from_slice(&method.code);
                body.extend_from_slice(&0u16.to_be_bytes());
                body.extend_from_slice(&0u16.to_be_bytes());
                out.extend_from_slice(&code_attr.to_be_bytes());
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
            if self.class_annotations.is_empty() {
                out.extend_from_slice(&0u16.to_be_bytes());
            } else {
                let mut body = Vec::new();
                body.extend_from_slice(&(self.class_annotations.len() as u16).to_be_bytes());
                for annotation in &self.class_annotations {
                    body.extend_from_slice(annotation);
                }
                out.extend_from_slice(&1u16.to_be_bytes());
                out.extend_from_slice(&annotations_attr.to_be_bytes());
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
            out
        }
    }

    fn invokespecial(index: u16) -> Vec<u8> {
        let [hi, lo] = index.to_be_bytes();
        vec![0xB7, hi, lo]
    }

    fn getstatic(index: u16) -> Vec<u8> {
        let [hi, lo] = index.to_be_bytes();
        vec![0xB2, hi, lo]
    }

    fn invokeinterface(index: u16, count: u8) -> Vec<u8> {
        let [hi, lo] = index.to_be_bytes();
        vec![0xB9, hi, lo, count, 0]
    }

    fn invokevirtual(index: u16) -> Vec<u8> {
        let [hi, lo] = index.to_be_bytes();
        vec![0xB6, hi, lo]
    }

    /// The `seedprotect-1.0.0.jar` shape: `@Mod` entrypoint, a constructor that
    /// only registers the event bus, and
    /// `onFarmlandTrample(event) { event.setCanceled(true); }`.
    fn trample_class() -> Vec<u8> {
        let mut fixture = ClassFixture::new("com/seedprotect/SeedProtectMod", "seedprotect");
        let value_index = fixture.pool.utf8(fixture.mod_value);
        let mut element = vec![b's'];
        element.extend_from_slice(&value_index.to_be_bytes());
        let annotation = fixture.annotation(MOD_ANNOTATION, &[("value", element)]);
        fixture.class_annotations.push(annotation);

        let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
        let event_bus = fixture
            .pool
            .member(9, NEOFORGE_OWNER, "EVENT_BUS", EVENT_BUS_DESC);
        // The real `IEventBus.register(Object)` is fluent (it returns the bus),
        // so the real `SeedProtectMod` constructor pops the result. Matching
        // that shape exercises the scanner's non-void-return branch instead of
        // only the `void` one.
        let register = fixture.pool.member(
            11,
            EVENT_BUS_OWNER,
            "register",
            "(Ljava/lang/Object;)Lnet/neoforged/bus/api/IEventBus;",
        );
        let mut constructor = vec![0x2A];
        constructor.extend_from_slice(&invokespecial(super_init));
        constructor.extend_from_slice(&getstatic(event_bus));
        constructor.push(0x2A);
        constructor.extend_from_slice(&invokeinterface(register, 2));
        constructor.push(0x57);
        constructor.push(0xB1);
        fixture.methods.push(FixtureMethod {
            access: 0x0001,
            name: "<init>",
            descriptor: "()V",
            annotations: Vec::new(),
            code: constructor,
            max_stack: 2,
            max_locals: 1,
        });

        let set_canceled = fixture
            .pool
            .member(10, TRAMPLE_EVENT, "setCanceled", "(Z)V");
        let subscribe = fixture.annotation(SUBSCRIBE_EVENT, &[]);
        let mut handler = vec![0x2B, 0x04];
        handler.extend_from_slice(&invokevirtual(set_canceled));
        handler.push(0xB1);
        fixture.methods.push(FixtureMethod {
            access: 0x0001,
            name: "onFarmlandTrample",
            descriptor: TRAMPLE_DESC,
            annotations: vec![subscribe],
            code: handler,
            max_stack: 2,
            max_locals: 2,
        });
        fixture.bytes()
    }

    // -- Test harness ------------------------------------------------------

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_cache_dir(label: &str) -> PathBuf {
        let unique = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "megu-tier2-live-{}-{unique}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create cache dir");
        dir
    }

    /// A module that answers the ABI handshake and then executes `unreachable`
    /// in both `megu_on_tick` and `megu_on_event` — the smallest guest that
    /// traps on contact, on either seam.
    fn trapping_module() -> Vec<u8> {
        // `megu_abi_version() -> i32 { i32.const 1; end }`
        let mut version_body = testutil::i32_const(1);
        version_body.push(0x0B);
        testutil::module(&[
            testutil::types_sec(&[
                (&[], &[testutil::I32]),
                (&[testutil::I64], &[testutil::I32]),
                (&[testutil::I32, testutil::I32], &[testutil::I32]),
            ]),
            testutil::func_sec(&[0, 1, 2]),
            testutil::export_sec(&[
                ("megu_abi_version", testutil::KIND_FUNC, 0),
                ("megu_on_tick", testutil::KIND_FUNC, 1),
                ("megu_on_event", testutil::KIND_FUNC, 2),
            ]),
            // Both entries: `{ unreachable; end }`.
            testutil::code_sec(&[
                testutil::body(&[], &version_body),
                testutil::body(&[], &[0x00, 0x0B]),
                testutil::body(&[], &[0x00, 0x0B]),
            ]),
        ])
    }

    /// Serialize the tests in this module: they all drive the process-global
    /// bridge (`TIER2`, `TIER2_ACTIVE`), so two of them interleaving on the
    /// default multi-threaded harness would disarm each other's fleet.
    static TEST_GUARD: Mutex<()> = Mutex::new(());

    fn serialize() -> std::sync::MutexGuard<'static, ()> {
        TEST_GUARD.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Install a test fleet by loading modules straight into a fresh runtime
    /// (the full boot path needs real archives on disk), and disarm it on drop
    /// so a test can never leak an armed bridge into its neighbours.
    struct TestFleet;

    impl Drop for TestFleet {
        fn drop(&mut self) {
            TIER2_HOOK_MASK.store(0, Ordering::Release);
            TIER2_ACTIVE.store(false, Ordering::Release);
            *tier2_slot()
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    fn install_fleet(modules: &[(&str, Vec<u8>)]) -> TestFleet {
        let mut runtime = Tier2Runtime {
            supervisor: PluginSupervisor::new(PluginKvLimits::default()),
            host: LiveServerMeguHost::default(),
            census: Tier2Census::default(),
            hook_mask: 0,
        };
        for (mod_id, bytes) in modules {
            runtime
                .supervisor
                .load_plugin(
                    mod_id,
                    bytes,
                    PluginConfig {
                        runtime: ModConfig::default(),
                        capabilities: CapabilitySet::all(),
                        max_contract_rev: EVENT_HOOK_CONTRACT_REV,
                    },
                    &mut runtime.host,
                )
                .expect("test module loads");
            runtime.hook_mask |= wasm_exports_hook_mask(bytes);
        }
        runtime.census.hooks_loaded = modules.len() as u64;
        let hook_mask = runtime.hook_mask;
        *tier2_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(runtime);
        TIER2_HOOK_MASK.store(hook_mask, Ordering::Release);
        TIER2_ACTIVE.store(true, Ordering::Release);
        TestFleet
    }

    // -- Tests -------------------------------------------------------------

    /// P0-1..P0-3 end to end: a real compiled Tier-2 `.wasm` handler, dispatched
    /// through `PluginSupervisor::dispatch_event` against the production host,
    /// cancels farmland trample with no JVM anywhere in the path.
    #[test]
    fn live_host_runs_a_compiled_tier2_trample_handler() {
        let _serial = serialize();
        let cache_dir = temp_cache_dir("trample");
        let compiler = Tier2ModCompiler::open(&cache_dir).expect("open AOT cache");
        let report = compiler
            .compile(&Tier2CompileRequest {
                class_bytes: &trample_class(),
                jar_sha256: [0x5A; 32],
            })
            .expect("compile the trample mod");
        assert!(
            report.is_zero_jvm_ready(),
            "escalations: {:?}",
            report.escalations()
        );
        assert_eq!(report.hooks().len(), 1, "one lifted handler");
        let hook = &report.hooks()[0];
        assert_eq!(hook.method_name, "onFarmlandTrample");
        assert_eq!(hook.export_name, "megu_on_event");

        let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
        let mut host = LiveServerMeguHost::default();
        let receipt = supervisor
            .load_plugin(
                "seedprotect",
                &hook.wasm_bytes,
                plugin_config(&hook.required_imports),
                &mut host,
            )
            .expect("the emitted module loads in the runtime");
        assert_eq!(receipt.contract_rev, EVENT_HOOK_CONTRACT_REV);
        assert!(supervisor.quarantined("seedprotect").is_none());

        let handle = host.begin_event(Tier2EventCtx::at(DimId::Overworld, 8, 64, 8));
        assert!(handle > 0, "an event context is minted");
        let report = supervisor.dispatch_event(
            &mut host,
            hook_id(StandardEventHook::FarmlandTrample),
            handle,
        );
        assert!(
            report.cancelled,
            "the lifted handler cancelled the trample: {:?}",
            report.outcomes
        );
        let outcome = host.finish_event(handle).expect("context closed");
        assert!(outcome.cancelled, "the context's flag is set");
        assert!(supervisor.quarantined("seedprotect").is_none());

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    /// Dispatches so far that took the bridge lock. `0` on a server with no
    /// zero-JVM module loaded: nothing may reach the dispatch body, not even to
    /// allocate.
    fn tier2_slow_path_entries() -> u64 {
        TIER2_SLOW_PATH_ENTRIES.load(Ordering::Relaxed)
    }

    /// The O(1) fast path: an unloaded bridge never takes the lock, never mints
    /// a context and never reports a cancellation.
    #[test]
    fn empty_fleet_takes_the_lock_free_fast_path() {
        let _serial = serialize();
        TIER2_HOOK_MASK.store(0, Ordering::Release);
        TIER2_ACTIVE.store(false, Ordering::Release);
        assert!(!is_active());
        let entries = tier2_slow_path_entries();
        // The whole tick stage, the direct server-tick seam and an event
        // dispatch, all on an unarmed bridge.
        tick();
        dispatch_server_tick(0);
        assert!(!dispatch_event(
            StandardEventHook::BlockBreakPre,
            Tier2EventCtx::at(DimId::Overworld, 0, 0, 0),
        ));
        assert!(!is_active(), "nothing armed the bridge");
        assert_eq!(
            tier2_slow_path_entries(),
            entries,
            "an unarmed bridge must never enter the slow path (no lock, no context)"
        );
    }

    /// P0-2 fault isolation: a guest that traps is quarantined on the live
    /// seam (both the tick and the event fan-out keep running), the fault is
    /// observable by name, and the fleet survives it.
    ///
    /// The journal rollback itself is a pure host-side operation driven by the
    /// same dispatch loop; it is exercised where a guest can actually write
    /// (`set_block` needs a live block registry, i.e. a world), so this test
    /// deliberately stops at the isolation guarantee.
    #[test]
    fn trapping_plugin_is_quarantined_without_breaking_the_tick() {
        let _serial = serialize();
        let _fleet = install_fleet(&[("boom", trapping_module())]);
        assert!(is_active());

        tick();
        let faults = quarantined();
        assert_eq!(faults.len(), 1, "one quarantine: {faults:?}");
        assert_eq!(faults[0].0, "boom");
        assert!(
            faults[0].1.contains("unreachable"),
            "fault names the trap: {}",
            faults[0].1
        );
        // The next tick is a no-op for the quarantined plugin, not a panic.
        tick();
        assert_eq!(quarantined().len(), 1);
        assert!(is_active(), "the fleet survives one mod's trap");

        // The same isolation holds on the event seam.
        let cancelled = dispatch_event(
            StandardEventHook::FarmlandTrample,
            Tier2EventCtx::at(DimId::Overworld, 4, 64, 4),
        );
        assert!(!cancelled, "a quarantined plugin cannot cancel");
    }
}
