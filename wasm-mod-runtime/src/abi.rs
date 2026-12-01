// SPDX-License-Identifier: LGPL-3.0-or-later

//! Megu Native Mod ABI v1 (`megu_v1`).
//!
//! Guest exports and host imports are fixed by the ABI; every host import
//! is gated by a [`Capability`] the mod must declare in its
//! `megu-mod.toml` `[capabilities]` table — an undeclared call fails
//! closed with [`Trap::CapabilityDenied`].
//!
//! Import modules accepted: `env` (default wasm convention) and
//! `megu_v1` (explicit namespacing). Names and signatures must match
//! exactly; anything else is rejected at instantiation.
//!
//! The contract evolves by revision, negotiated from the imports a binary
//! actually declares ([`EVENT_HOOK_CONTRACT_REV`] is the newest):
//!
//! * rev 1 — the base `megu_v1` exports/hostcalls.
//! * rev 2 — the transactional plugin KV store (`host_kv_*`).
//! * rev 3 — lifted event/entity hooks: the `megu_on_event` guest export
//!   plus the `host_event_*` / `host_entity_*` imports gated by
//!   [`Capability::EntityEvents`].
//!
//! A module that declares no rev-N symbol keeps negotiating the lower
//! revision, so rev 1 and rev 2 binaries stay byte-for-byte compatible.

use std::cell::RefCell;
use std::rc::Rc;

use megu_core::coords::{ChunkKey, DimIndex, SectionKey};
use megu_core::rev::UiLayer;
use megu_core::section_rev::SharedSectionRevTable;

use crate::error::Trap;
use crate::module::ValType;

/// Current ABI version returned by `megu_abi_version`.
pub const ABI_VERSION: i32 = 1;

/// Archive entry carrying the guest module inside `.mmod`/`.jar`.
pub const MOD_WASM_ENTRY: &str = "META-INF/megu/mod.wasm";

/// Archive entry for the native manifest used to derive capabilities.
pub const MANIFEST_ENTRY: &str = "megu-mod.toml";

/// Import module names the runtime binds.
pub const IMPORT_MODULES: [&str; 2] = ["env", "megu_v1"];

// Guest export names.
pub const EXPORT_ABI_VERSION: &str = "megu_abi_version";
pub const EXPORT_ON_LOAD: &str = "megu_on_load";
pub const EXPORT_ON_TICK: &str = "megu_on_tick";
pub const EXPORT_ON_BLOCK_INTERACT: &str = "megu_on_block_interact";
/// Lifted event hook (contract rev 3):
/// `megu_on_event(hook_id: i32, ctx_handle: i32) -> i32`.
///
/// Return [`EVENT_RESULT_ALLOW`] (`0`) to let the event continue,
/// [`EVENT_RESULT_CANCEL`] (`1`) to cancel it, or a negative value for a
/// mod soft error. The export is optional: a missing one is a no-op
/// returning `0`.
pub const EXPORT_ON_EVENT: &str = "megu_on_event";

// Host import names.
pub const IMPORT_LOG: &str = "host_log";
pub const IMPORT_GET_BLOCK: &str = "host_get_block";
pub const IMPORT_SET_BLOCK: &str = "host_set_block";
pub const IMPORT_EMIT_CHAT: &str = "host_emit_chat";
/// Canonical-spine read: `megu_section_rev(dim: u32, cx, sy, cz) -> u64`.
pub const IMPORT_SECTION_REV: &str = "megu_section_rev";
/// Canonical-spine read: `megu_chunk_rev(dim: u32, cx, cz) -> u64`.
pub const IMPORT_CHUNK_REV: &str = "megu_chunk_rev";
/// Canonical-spine mutation: `megu_bump_block(dim: u32, x, y, z) -> u64`,
/// returning the edited section's new revision.
pub const IMPORT_BUMP_BLOCK: &str = "megu_bump_block";
/// Retained-UI invalidation: `megu_ui_mark_dirty(layer: u32) -> i32`.
/// Only `UiLayer::ModHud` (5) and `UiLayer::ModOverlay` (6) are accepted.
pub const IMPORT_UI_MARK_DIRTY: &str = "megu_ui_mark_dirty";
/// `host_kv_get(key_ptr, key_len, out_ptr, out_capacity) -> i32`.
/// Returns -1 for a missing key, otherwise the value length. The value is
/// copied into guest memory only when the output capacity is sufficient.
pub const IMPORT_KV_GET: &str = "host_kv_get";
/// `host_kv_set(key_ptr, key_len, value_ptr, value_len) -> i32`.
/// Returns 0 on success. Exceeding a store limit traps the caller.
pub const IMPORT_KV_SET: &str = "host_kv_set";
/// `host_kv_delete(key_ptr, key_len) -> i32`. Returns 1 if a key was
/// removed and 0 if it was absent.
pub const IMPORT_KV_DELETE: &str = "host_kv_delete";

// Lifted event-context / entity imports (contract rev 3). Every one of them
// is gated by [`Capability::EntityEvents`]; an undeclared call fails closed
// with [`Trap::CapabilityDenied`]. The `ctx` argument is the opaque handle
// the host passed to `megu_on_event`, never a guest-chosen pointer.
/// `host_event_get_i32(ctx: i32, field_id: i32) -> i32`.
pub const IMPORT_EVENT_GET_I32: &str = "host_event_get_i32";
/// `host_event_set_i32(ctx: i32, field_id: i32, value: i32) -> i32`.
pub const IMPORT_EVENT_SET_I32: &str = "host_event_set_i32";
/// `host_event_get_f32(ctx: i32, field_id: i32) -> f32`.
pub const IMPORT_EVENT_GET_F32: &str = "host_event_get_f32";
/// `host_event_set_f32(ctx: i32, field_id: i32, value: f32) -> i32`.
pub const IMPORT_EVENT_SET_F32: &str = "host_event_set_f32";
/// `host_event_cancel(ctx: i32) -> i32`.
pub const IMPORT_EVENT_CANCEL: &str = "host_event_cancel";
/// `host_entity_get_health(entity_handle: i32) -> f32`.
pub const IMPORT_ENTITY_GET_HEALTH: &str = "host_entity_get_health";
/// `host_entity_set_health(entity_handle: i32, health: f32) -> i32`.
pub const IMPORT_ENTITY_SET_HEALTH: &str = "host_entity_set_health";
/// `host_entity_hurt(entity_handle: i32, amount: f32) -> i32`.
pub const IMPORT_ENTITY_HURT: &str = "host_entity_hurt";

// Well-known event-context field ids. These are ABI identifiers, not
// content: a lifted hook asks the host for a field by number so the guest
// stays free of any block/entity/item table.
/// Incoming damage amount (`f32`).
pub const EVENT_FIELD_DAMAGE: i32 = 1;
/// Event position, X component (`f32`).
pub const EVENT_FIELD_X: i32 = 2;
/// Event position, Y component (`f32`).
pub const EVENT_FIELD_Y: i32 = 3;
/// Event position, Z component (`f32`).
pub const EVENT_FIELD_Z: i32 = 4;
/// Subject entity handle (`i32`).
pub const EVENT_FIELD_ENTITY_HANDLE: i32 = 5;
/// Acting player handle (`i32`).
pub const EVENT_FIELD_PLAYER_HANDLE: i32 = 6;
/// Event cancellation flag (`i32`); write it with
/// [`IMPORT_EVENT_SET_I32`] or [`IMPORT_EVENT_CANCEL`].
pub const EVENT_FIELD_CANCELLED: i32 = 7;
/// Interacted/changed item count (`i32`).
pub const EVENT_FIELD_ITEM_COUNT: i32 = 8;
/// Current game time in ticks (`i32`).
pub const EVENT_FIELD_GAME_TIME: i32 = 9;
/// Stored energy of the involved block entity (`i32`).
pub const EVENT_FIELD_ENERGY_STORED: i32 = 10;
/// Fluid amount of the involved block entity (`i32`).
pub const EVENT_FIELD_FLUID_AMOUNT: i32 = 11;

/// Contract revision 1: the base `megu_v1` exports and hostcalls.
pub(crate) const BASE_CONTRACT_REV: u32 = 1;
/// Contract revision 2: the transactional plugin KV store.
pub(crate) const KV_CONTRACT_REV: u32 = 2;
/// Contract revision 3: lifted event/entity hooks — [`EXPORT_ON_EVENT`]
/// plus the `host_event_*` / `host_entity_*` imports gated by
/// [`Capability::EntityEvents`].
pub const EVENT_HOOK_CONTRACT_REV: u32 = 3;
/// Newest revision this runtime can drive. A module negotiates the highest
/// revision among the symbols it actually imports, never this ceiling, so
/// rev-1 and rev-2 binaries keep their own lower revision.
pub(crate) const CURRENT_CONTRACT_REV: u32 = EVENT_HOOK_CONTRACT_REV;

/// Guest return-code convention: `>= 0` is success, `< 0` is a
/// mod-reported soft error (logged, not trapped).
pub const STATUS_OK: i32 = 0;

/// `megu_on_event` result: let the event continue unchanged.
pub const EVENT_RESULT_ALLOW: i32 = STATUS_OK;
/// `megu_on_event` result: cancel the event. The guest must also call
/// [`IMPORT_EVENT_CANCEL`] on the same context handle; the returned status
/// is how the host learns that the hook cancelled, and
/// [`PluginSupervisor::dispatch_event`](crate::PluginSupervisor::dispatch_event)
/// aggregates it into `cancelled`.
pub const EVENT_RESULT_CANCEL: i32 = 1;

/// A declared mod capability from `megu-mod.toml`'s `[capabilities]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// `host_get_block`.
    ReadBlocks,
    /// `host_set_block`.
    WriteBlocks,
    /// Reserved: recipe registration API (no v1 import yet).
    RegisterRecipes,
    /// `host_emit_chat`.
    ChatBroadcast,
    /// `host_event_*` / `host_entity_*` — lifted event hooks and entity
    /// reads/writes (contract rev 3). Undeclared calls fail closed.
    EntityEvents,
    /// `megu_ui_mark_dirty` for mod-owned HUD/overlay surfaces.
    UiSurface,
    /// Read and write blocks and their canonical spine revisions.
    BlockRegistry,
    /// Access the guest's private, transactional key-value store.
    KvStore,
    /// Reserved for command registration.
    Commands,
}

impl Capability {
    /// The `megu-mod.toml` key for this capability.
    pub fn manifest_key(self) -> &'static str {
        match self {
            Capability::ReadBlocks => "read_blocks",
            Capability::WriteBlocks => "write_blocks",
            Capability::RegisterRecipes => "register_recipes",
            Capability::ChatBroadcast => "chat_broadcast",
            Capability::EntityEvents => "entity_events",
            Capability::UiSurface => "ui_surface",
            Capability::BlockRegistry => "block_registry",
            Capability::KvStore => "kv_store",
            Capability::Commands => "commands",
        }
    }

    /// Resolve a versionless key, including legacy manifest spellings.
    pub fn from_manifest_key(key: &str) -> Option<Self> {
        match key {
            "read_blocks" => Some(Capability::ReadBlocks),
            "write_blocks" => Some(Capability::WriteBlocks),
            "register_recipes" => Some(Capability::RegisterRecipes),
            "chat" | "chat_broadcast" => Some(Capability::ChatBroadcast),
            "events" | "entity_events" => Some(Capability::EntityEvents),
            "ui_overlay" | "ui_surface" => Some(Capability::UiSurface),
            "block_registry" => Some(Capability::BlockRegistry),
            "kv_store" => Some(Capability::KvStore),
            "commands" => Some(Capability::Commands),
            _ => None,
        }
    }

    /// Capabilities in the original runtime API. Iterate
    /// [`CapabilitySet::all`] for the full set supported by this runtime.
    pub const ALL: [Capability; 6] = [
        Capability::ReadBlocks,
        Capability::WriteBlocks,
        Capability::RegisterRecipes,
        Capability::ChatBroadcast,
        Capability::EntityEvents,
        Capability::UiSurface,
    ];

    const PLUGIN_ADDITIONS: [Capability; 3] = [Self::BlockRegistry, Self::KvStore, Self::Commands];

    fn supported() -> impl Iterator<Item = Capability> {
        Self::ALL.into_iter().chain(Self::PLUGIN_ADDITIONS)
    }
}

/// The set of capabilities a mod has been granted. Construction is by
/// manifest keys — unknown keys are rejected so a typo can never widen
/// authority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapabilitySet(u32);

impl CapabilitySet {
    pub const NONE: CapabilitySet = CapabilitySet(0);

    pub fn all() -> Self {
        Capability::supported().fold(Self::NONE, Self::granted)
    }

    pub fn granted(mut self, c: Capability) -> Self {
        self.0 |= 1 << c as u32;
        self
    }

    pub fn has(self, c: Capability) -> bool {
        let mut mask = 1 << c as u32;
        if matches!(c, Capability::ReadBlocks | Capability::WriteBlocks) {
            mask |= 1 << Capability::BlockRegistry as u32;
        }
        self.0 & mask != 0
    }

    pub(crate) fn intersection(self, other: Self) -> Self {
        self.iter()
            .filter(|&cap| other.has(cap))
            .fold(Self::NONE, Self::granted)
    }

    /// Fail closed: returns [`Trap::CapabilityDenied`] when `c` is absent.
    pub(crate) fn require(self, c: Capability, import: &'static str) -> Result<(), Trap> {
        if self.has(c) {
            Ok(())
        } else {
            Err(Trap::CapabilityDenied {
                capability: c,
                import,
            })
        }
    }

    /// Build a set from manifest keys; unknown keys fail closed.
    pub fn from_manifest_keys<'a>(
        keys: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, String> {
        let mut s = CapabilitySet::NONE;
        for k in keys {
            match Capability::from_manifest_key(k.trim()) {
                Some(c) => s = s.granted(c),
                None => return Err(format!("unknown capability `{k}`")),
            }
        }
        Ok(s)
    }

    /// All granted capabilities, ordered by enum discriminant.
    pub fn iter(self) -> impl Iterator<Item = Capability> {
        Capability::supported().filter(move |c| self.has(*c))
    }
}

/// The host services a WASM mod may call into. The server implements
/// this; tests use mocks. All methods are infallible — a host that
/// cannot serve a call returns a negative status code rather than
/// trapping the guest.
pub trait MeguHost {
    /// Announce the plugin whose guest code is about to run.
    ///
    /// [`PluginSupervisor`](crate::PluginSupervisor) calls this once before
    /// every staged initialization, every `megu_on_tick` and every
    /// `megu_on_event` fan-out step, so a host can attribute the guest's
    /// diagnostics (and its writes) to the mod that produced them without
    /// the ABI growing a mod-id argument on each hostcall. The default is a
    /// no-op, so a single-plugin embedder that calls
    /// [`WasmMod`](crate::WasmMod) directly is unaffected.
    fn enter_plugin(&mut self, _mod_id: &str) {}

    /// `host_log(ptr, len)` — a mod-visible log line. Ungated: logging
    /// cannot mutate world state.
    fn log(&mut self, msg: &str);
    /// `host_get_block(x, y, z) -> i32` — block state id at the position.
    /// Gated by [`Capability::ReadBlocks`].
    fn get_block(&mut self, x: i32, y: i32, z: i32) -> i32;
    /// `host_set_block(x, y, z, state) -> i32` — write a block state.
    /// Returns 0 on success, `<0` on failure. Gated by
    /// [`Capability::WriteBlocks`].
    fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> i32;
    /// `host_emit_chat(player_id, ptr, len) -> i32` — send a chat line.
    /// Returns 0 on success. Gated by [`Capability::ChatBroadcast`].
    fn emit_chat(&mut self, player_id: i32, msg: &str) -> i32;

    /// `megu_section_rev` — canonical section revision behind the shared
    /// spine. Hosts wired into the engine's
    /// [`SharedSectionRevTable`] return `Some(table.section_rev(key))`;
    /// the default `None` reads `0` to the guest, keeping pre-spine mocks
    /// valid. Gated by [`Capability::ReadBlocks`].
    fn spine_section_rev(&mut self, _key: SectionKey) -> Option<u64> {
        None
    }
    /// `megu_chunk_rev` — canonical chunk-column aggregate revision.
    /// Same contract as [`spine_section_rev`](Self::spine_section_rev);
    /// gated by [`Capability::ReadBlocks`].
    fn spine_chunk_rev(&mut self, _key: ChunkKey) -> Option<u64> {
        None
    }
    /// `megu_bump_block` — record one block edit against the shared spine
    /// and return the edited section's new revision. The default `None`
    /// is a no-op returning `0`; gated by [`Capability::WriteBlocks`].
    fn spine_bump_block(&mut self, _dim: DimIndex, _x: i32, _y: i32, _z: i32) -> Option<u64> {
        None
    }

    /// `megu_ui_mark_dirty` — invalidate one mod-owned retained UI layer.
    /// Hosts return `0` on success; the default `-1` reports unsupported.
    /// Gated by [`Capability::UiSurface`].
    fn ui_mark_dirty(&mut self, _layer: UiLayer) -> i32 {
        -1
    }

    // Lifted event/entity seam (contract rev 3). Every method is
    // default-implemented so hosts that predate the event contract keep
    // compiling unchanged: the read defaults answer `0`, the mutation
    // defaults answer `-1` (unsupported), the same "infallible host, negative
    // status" convention as the rest of this trait. A host that serves real
    // event hooks overrides them. All are gated by
    // [`Capability::EntityEvents`]; the `ctx` argument is the opaque handle
    // the host itself passed to `megu_on_event`, so a guest can never forge a
    // context it was not given.

    /// `host_event_get_i32(ctx, field_id) -> i32` — read an integer field of
    /// the event the host is currently dispatching. The default `0` keeps a
    /// pre-event host readable instead of trapping the guest.
    fn event_get_i32(&mut self, _ctx: i32, _field_id: i32) -> i32 {
        0
    }
    /// `host_event_set_i32(ctx, field_id, value) -> i32` — write an integer
    /// field. Returns `0` on success; the default `-1` reports unsupported.
    fn event_set_i32(&mut self, _ctx: i32, _field_id: i32, _value: i32) -> i32 {
        -1
    }
    /// `host_event_get_f32(ctx, field_id) -> f32` — read a float field. The
    /// default `0.0` keeps a pre-event host readable.
    fn event_get_f32(&mut self, _ctx: i32, _field_id: i32) -> f32 {
        0.0
    }
    /// `host_event_set_f32(ctx, field_id, value) -> i32` — write a float
    /// field. Returns `0` on success; the default `-1` reports unsupported.
    fn event_set_f32(&mut self, _ctx: i32, _field_id: i32, _value: f32) -> i32 {
        -1
    }
    /// `host_event_cancel(ctx) -> i32` — mark the dispatched event cancelled.
    /// Returns `0` on success; the default `-1` reports unsupported.
    fn event_cancel(&mut self, _ctx: i32) -> i32 {
        -1
    }
    /// `host_entity_get_health(entity_handle) -> f32` — current health of a
    /// live entity. The default `0.0` reports unknown.
    fn entity_get_health(&mut self, _entity_handle: i32) -> f32 {
        0.0
    }
    /// `host_entity_set_health(entity_handle, health) -> i32`. Returns `0` on
    /// success; the default `-1` reports unsupported.
    fn entity_set_health(&mut self, _entity_handle: i32, _health: f32) -> i32 {
        -1
    }
    /// `host_entity_hurt(entity_handle, amount) -> i32` — apply vanilla damage
    /// bookkeeping to an entity. Returns `0` on success; the default `-1`
    /// reports unsupported.
    fn entity_hurt(&mut self, _entity_handle: i32, _amount: f32) -> i32 {
        -1
    }
}

/// `MeguHost` decorator wiring one shared canonical
/// [`SharedSectionRevTable`] behind the `megu_*_rev` imports while every
/// world-service call delegates to `inner`.
///
/// The table arrives as `Rc<RefCell<_>>` so the *same* canonical
/// revisions can be shared with a `mod-adapter-core` `ModSpineHost`, a
/// datapack lane or a test driver — a WASM mod, a NeoForge bridge and a
/// mod-offload network then provably read and bump one revision sequence
/// instead of drifting onto private tables.
pub struct SpineRevHost<H: MeguHost> {
    table: Rc<RefCell<SharedSectionRevTable>>,
    inner: H,
}

impl<H: MeguHost> SpineRevHost<H> {
    /// Wrap `inner`, serving the spine imports from `table`.
    pub fn new(inner: H, table: Rc<RefCell<SharedSectionRevTable>>) -> Self {
        Self { table, inner }
    }

    /// Cloneable handle to the wrapped shared table.
    pub fn shared_table(&self) -> Rc<RefCell<SharedSectionRevTable>> {
        Rc::clone(&self.table)
    }

    /// The wrapped host.
    pub fn inner(&self) -> &H {
        &self.inner
    }

    /// Unwrap into the inner host, dropping the spine wiring.
    pub fn into_inner(self) -> H {
        self.inner
    }
}

impl<H: MeguHost> MeguHost for SpineRevHost<H> {
    fn enter_plugin(&mut self, mod_id: &str) {
        self.inner.enter_plugin(mod_id);
    }
    fn log(&mut self, msg: &str) {
        self.inner.log(msg);
    }
    fn get_block(&mut self, x: i32, y: i32, z: i32) -> i32 {
        self.inner.get_block(x, y, z)
    }
    fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> i32 {
        self.inner.set_block(x, y, z, state)
    }
    fn emit_chat(&mut self, player_id: i32, msg: &str) -> i32 {
        self.inner.emit_chat(player_id, msg)
    }
    fn spine_section_rev(&mut self, key: SectionKey) -> Option<u64> {
        Some(self.table.borrow().section_rev(key))
    }
    fn spine_chunk_rev(&mut self, key: ChunkKey) -> Option<u64> {
        Some(self.table.borrow().chunk_rev(key))
    }
    fn spine_bump_block(&mut self, dim: DimIndex, x: i32, y: i32, z: i32) -> Option<u64> {
        Some(self.table.borrow_mut().bump_block(dim, x, y, z).0)
    }
    fn event_get_i32(&mut self, ctx: i32, field_id: i32) -> i32 {
        self.inner.event_get_i32(ctx, field_id)
    }
    fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
        self.inner.event_set_i32(ctx, field_id, value)
    }
    fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
        self.inner.event_get_f32(ctx, field_id)
    }
    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        self.inner.event_set_f32(ctx, field_id, value)
    }
    fn event_cancel(&mut self, ctx: i32) -> i32 {
        self.inner.event_cancel(ctx)
    }
    fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
        self.inner.entity_get_health(entity_handle)
    }
    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        self.inner.entity_set_health(entity_handle, health)
    }
    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.inner.entity_hurt(entity_handle, amount)
    }
}

/// A bound host import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostBinding {
    Log,
    GetBlock,
    SetBlock,
    EmitChat,
    SectionRev,
    ChunkRev,
    BumpBlock,
    UiMarkDirty,
    KvGet,
    KvSet,
    KvDelete,
    EventGetI32,
    EventSetI32,
    EventGetF32,
    EventSetF32,
    EventCancel,
    EntityGetHealth,
    EntitySetHealth,
    EntityHurt,
}

impl HostBinding {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Log => IMPORT_LOG,
            Self::GetBlock => IMPORT_GET_BLOCK,
            Self::SetBlock => IMPORT_SET_BLOCK,
            Self::EmitChat => IMPORT_EMIT_CHAT,
            Self::SectionRev => IMPORT_SECTION_REV,
            Self::ChunkRev => IMPORT_CHUNK_REV,
            Self::BumpBlock => IMPORT_BUMP_BLOCK,
            Self::UiMarkDirty => IMPORT_UI_MARK_DIRTY,
            Self::KvGet => IMPORT_KV_GET,
            Self::KvSet => IMPORT_KV_SET,
            Self::KvDelete => IMPORT_KV_DELETE,
            Self::EventGetI32 => IMPORT_EVENT_GET_I32,
            Self::EventSetI32 => IMPORT_EVENT_SET_I32,
            Self::EventGetF32 => IMPORT_EVENT_GET_F32,
            Self::EventSetF32 => IMPORT_EVENT_SET_F32,
            Self::EventCancel => IMPORT_EVENT_CANCEL,
            Self::EntityGetHealth => IMPORT_ENTITY_GET_HEALTH,
            Self::EntitySetHealth => IMPORT_ENTITY_SET_HEALTH,
            Self::EntityHurt => IMPORT_ENTITY_HURT,
        }
    }

    pub(crate) fn contract_rev(self) -> u32 {
        match self {
            Self::KvGet | Self::KvSet | Self::KvDelete => KV_CONTRACT_REV,
            Self::EventGetI32
            | Self::EventSetI32
            | Self::EventGetF32
            | Self::EventSetF32
            | Self::EventCancel
            | Self::EntityGetHealth
            | Self::EntitySetHealth
            | Self::EntityHurt => EVENT_HOOK_CONTRACT_REV,
            _ => BASE_CONTRACT_REV,
        }
    }

    /// Host mutation is any call that changes live world/event state. During
    /// isolated staging such a call traps with
    /// [`Trap::StagedHostMutation`] rather than letting a candidate edit a
    /// half-loaded world: event field writes, cancellation and the entity
    /// mutators are therefore mutations, while the event/entity readers are
    /// not.
    pub(crate) fn mutates_host(self) -> bool {
        matches!(
            self,
            Self::SetBlock
                | Self::EmitChat
                | Self::BumpBlock
                | Self::UiMarkDirty
                | Self::EventSetI32
                | Self::EventSetF32
                | Self::EventCancel
                | Self::EntitySetHealth
                | Self::EntityHurt
        )
    }

    /// Capability that gates this import; `None` for `host_log`, which
    /// is ungated (logging cannot mutate world state).
    pub(crate) fn capability(self) -> Option<Capability> {
        match self {
            HostBinding::Log => None,
            HostBinding::GetBlock => Some(Capability::ReadBlocks),
            HostBinding::SetBlock => Some(Capability::WriteBlocks),
            HostBinding::EmitChat => Some(Capability::ChatBroadcast),
            HostBinding::SectionRev | HostBinding::ChunkRev => Some(Capability::ReadBlocks),
            HostBinding::BumpBlock => Some(Capability::WriteBlocks),
            HostBinding::UiMarkDirty => Some(Capability::UiSurface),
            HostBinding::KvGet | HostBinding::KvSet | HostBinding::KvDelete => {
                Some(Capability::KvStore)
            }
            HostBinding::EventGetI32
            | HostBinding::EventSetI32
            | HostBinding::EventGetF32
            | HostBinding::EventSetF32
            | HostBinding::EventCancel
            | HostBinding::EntityGetHealth
            | HostBinding::EntitySetHealth
            | HostBinding::EntityHurt => Some(Capability::EntityEvents),
        }
    }

    /// The bound import `name` names, with the parameter/result types the
    /// ABI fixes for it.
    ///
    /// The single owner of the import table: [`Self::resolve`] checks a
    /// module's declared signature against it, and
    /// [`capability_for_import`] reads the gating capability from it, so a
    /// host that derives a plugin's grants from the imports the module
    /// actually declares can never drift from the table that will gate it.
    pub(crate) fn shape(
        name: &str,
    ) -> Option<(HostBinding, &'static [ValType], &'static [ValType])> {
        use ValType::*;
        Some(match name {
            IMPORT_LOG => (HostBinding::Log, &[I32, I32], &[]),
            IMPORT_GET_BLOCK => (HostBinding::GetBlock, &[I32, I32, I32], &[I32]),
            IMPORT_SET_BLOCK => (HostBinding::SetBlock, &[I32, I32, I32, I32], &[I32]),
            IMPORT_EMIT_CHAT => (HostBinding::EmitChat, &[I32, I32, I32], &[I32]),
            IMPORT_SECTION_REV => (HostBinding::SectionRev, &[I32, I32, I32, I32], &[I64]),
            IMPORT_CHUNK_REV => (HostBinding::ChunkRev, &[I32, I32, I32], &[I64]),
            IMPORT_BUMP_BLOCK => (HostBinding::BumpBlock, &[I32, I32, I32, I32], &[I64]),
            IMPORT_UI_MARK_DIRTY => (HostBinding::UiMarkDirty, &[I32], &[I32]),
            IMPORT_KV_GET => (HostBinding::KvGet, &[I32, I32, I32, I32], &[I32]),
            IMPORT_KV_SET => (HostBinding::KvSet, &[I32, I32, I32, I32], &[I32]),
            IMPORT_KV_DELETE => (HostBinding::KvDelete, &[I32, I32], &[I32]),
            IMPORT_EVENT_GET_I32 => (HostBinding::EventGetI32, &[I32, I32], &[I32]),
            IMPORT_EVENT_SET_I32 => (HostBinding::EventSetI32, &[I32, I32, I32], &[I32]),
            IMPORT_EVENT_GET_F32 => (HostBinding::EventGetF32, &[I32, I32], &[F32]),
            IMPORT_EVENT_SET_F32 => (HostBinding::EventSetF32, &[I32, I32, F32], &[I32]),
            IMPORT_EVENT_CANCEL => (HostBinding::EventCancel, &[I32], &[I32]),
            IMPORT_ENTITY_GET_HEALTH => (HostBinding::EntityGetHealth, &[I32], &[F32]),
            IMPORT_ENTITY_SET_HEALTH => (HostBinding::EntitySetHealth, &[I32, F32], &[I32]),
            IMPORT_ENTITY_HURT => (HostBinding::EntityHurt, &[I32, F32], &[I32]),
            _ => return None,
        })
    }

    /// Resolve `(module, name)` and verify the declared signature.
    /// `I`/`V` abbreviate the param/result lists.
    pub(crate) fn resolve(
        module: &str,
        name: &str,
        params: &[ValType],
        results: &[ValType],
    ) -> Result<Self, String> {
        if !IMPORT_MODULES.contains(&module) {
            return Err(format!("unknown import module `{module}`"));
        }
        let Some((binding, want_p, want_r)) = Self::shape(name) else {
            return Err(format!("unknown import `{module}.{name}`"));
        };
        if params != want_p || results != want_r {
            return Err(format!(
                "import `{module}.{name}` signature mismatch: want {want_p:?}->{want_r:?}, got {params:?}->{results:?}"
            ));
        }
        Ok(binding)
    }
}

/// The [`Capability`] that gates host import `import_name`, or `None` when
/// the import is ungated ([`IMPORT_LOG`]) or unknown.
///
/// Read straight off the ABI's own import table ([`HostBinding::shape`]), so
/// a host can grant exactly the authority a module's declared imports need:
/// feed every import name a compiled Tier-2 module requires
/// (`Tier2CompiledHook::required_imports` in `mod-adapter-core`) through here
/// and the resulting [`CapabilitySet`] is both least-privilege and guaranteed
/// to match the table that will gate the calls at run time.
pub fn capability_for_import(import_name: &str) -> Option<Capability> {
    HostBinding::shape(import_name).and_then(|(binding, _, _)| binding.capability())
}
