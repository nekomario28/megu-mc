// SPDX-License-Identifier: LGPL-3.0-or-later

// ---------------------------------------------------------------------------
// Respawn seams: `RespawnPoint` and `Respawn`.
//
// The two seams a death crosses, in the order it crosses them:
//
//   * `ExtSeam::RespawnPoint` — where a player may respawn. The block half is
//     data: a loader registers `RespawnBlockRole`s through
//     `megu_core::world_cycle::RespawnBlockRoles`, which is a
//     `DataMap<RespawnBlockRole>`, so a modded bed, a datapack anchor and a
//     custom spawn block run the same ordered stand-up search as the vanilla
//     ones. Nothing here names a block, a mod or a jar, so no adapter needs a
//     per-mod codec: a row is `block`/`#tag` plus a role. The code half is
//     `ModRespawnPointHook`, an extension that keeps, refuses or replaces the
//     point the search derived.
//   * `ExtSeam::Respawn` — the respawn itself, after the point is final.
//     `ModRespawnHook` observes it and may move where the player lands.
//
// Both dispatch points answer an unmodded server with ONE relaxed `AtomicU32`
// load: no lock, no allocation, no handler walk. Registering a role or a hook
// arms its seam and the last teardown parks it again, so a reload returns to
// the same zero-cost path.
//
// Teardown is `clear_mod_respawn_hooks` (everything), `clear_mod_respawn_block_roles`
// (the role table alone) and `clear_mod_respawn_block_roles_from` (one datapack
// or mod). Each takes the registry guard across the park, so a registration
// racing a reload either happens fully before it or fully after it — never
// between the empty table and the park.
// ---------------------------------------------------------------------------

/// Bound on each respawn hook family. Bounded per family, so a hostile or buggy
/// adapter cannot grow one death's dispatch walk without limit.
pub const MAX_MOD_RESPAWN_HOOKS: usize = 64;

/// One resolved respawn position: the dimension, the block the player lands on
/// and the yaw they face.
///
/// Every loader's respawn event carries this triple — `PlayerRespawnPositionEvent`'s
/// dimension transition, `PlayerRespawnEvent`'s player and `PlayerSetSpawnEvent`'s
/// spawn position — so it is the payload both respawn seams exchange instead of
/// a loader event object, and `yaw` uses the same degree convention the stand-up
/// search takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRespawnPosition {
    /// Dimension the respawn lands in.
    pub dim: DimId,
    /// Block position the player lands on.
    pub pos: (i32, i32, i32),
    /// Yaw the player faces, in degrees.
    pub yaw: f32,
}

/// The block a respawn point is being derived from.
///
/// Three views of one block, because the two halves of the seam need different
/// ones: `state` is what a hook selector matches (the same vocabulary the block
/// lifecycle hooks use), and `id` plus `tags` are what the
/// `DataMap<RespawnBlockRole>` resolves. A caller that only has the state can
/// hand `id`/`tags` from its own registry read and keep one shape.
#[derive(Clone, Copy, Debug)]
pub struct ModRespawnBlock<'a> {
    /// Live block state, for hook selectors.
    pub state: u32,
    /// Canonical `namespace:path` block id, for the role table.
    pub id: &'a str,
    /// Block tags the id is a member of, spelled `#namespace:path`, for the
    /// role table's tag rows.
    pub tags: &'a [&'a str],
}

/// What a `RespawnPoint` hook answers for the point the search derived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModRespawnPointVerdict {
    /// Keep the point as it stands and let the next hook see it.
    Keep,
    /// Refuse this point, so the caller falls back to the world spawn.
    Deny,
    /// Substitute this point; later hooks see the replacement.
    Replace(LiveRespawnPosition),
}

/// One registered respawn-point hook: the loader's `PlayerRespawnPositionEvent`
/// / `PlayerSetSpawnEvent` veto-and-replace slot.
#[derive(Clone, Debug, PartialEq)]
pub struct ModRespawnPointHook {
    /// Block the hook answers, in the block selector vocabulary.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    /// What the hook does with the point it is shown.
    pub verdict: ModRespawnPointVerdict,
}

/// What a `Respawn` hook answers once the point is final.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModRespawnVerdict {
    /// Let the respawn happen where the caller put it.
    Keep,
    /// Land the player here instead. v1 keeps the caller's dimension, so a hook
    /// moves the player within the dimension they are respawning into.
    Move { x: i32, y: i32, z: i32, yaw: f32 },
}

/// One registered respawn hook: the loader's post-respawn observer.
#[derive(Clone, Debug, PartialEq)]
pub struct ModRespawnHook {
    /// Block the hook answers, in the block selector vocabulary.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    /// What the hook does with the respawn it is shown.
    pub verdict: ModRespawnVerdict,
}

/// One `RespawnPoint` data row: the role a block or block tag plays in
/// respawn-point resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct ModRespawnBlockRoleRule {
    /// Canonical `namespace:path` block id, or `#namespace:path` for a tag.
    pub target: String,
    /// What the block is: a bed, a respawn anchor or an extension order, plus
    /// whether the block hosts a point on its primary half and spends a charge
    /// per use.
    pub role: megu_core::world_cycle::RespawnBlockRole,
    /// Datapack or mod id the row came from, so a reload can undo exactly it.
    pub source: Option<String>,
    /// Precedence; lower wins, [`megu_core::ext_gate::VANILLA_PRIORITY`] is the
    /// spine's own slot.
    pub priority: i32,
}

/// The respawn registry's state. Built lazily, so a process that never loads a
/// mod never allocates it, and both seams park themselves when it empties.
struct ModRespawnRegistry {
    /// `block`/`#tag` keyed `DataMap<RespawnBlockRole>`.
    roles: megu_core::world_cycle::RespawnBlockRoles,
    point_hooks: megu_core::ext_gate::OrderedHookList<'static, ModRespawnPointHook>,
    respawn_hooks: megu_core::ext_gate::OrderedHookList<'static, ModRespawnHook>,
    /// `hook_id` -> dispatch count, the callback ledger.
    fires: std::collections::BTreeMap<String, u64>,
    /// Payload of the most recent respawn dispatch, for a host bridge and for
    /// tests.
    last_dispatch: Option<LiveModHookContext>,
    /// The point the most recent `RespawnPoint` dispatch answered, `None` when a
    /// hook refused it.
    last_point: Option<LiveRespawnPosition>,
    /// The position the most recent `Respawn` dispatch answered.
    last_respawn: Option<LiveRespawnPosition>,
}

impl ModRespawnRegistry {
    fn new() -> Self {
        use megu_core::ext_gate::{ExtSeam, OrderedHookList};
        Self {
            roles: megu_core::world_cycle::RespawnBlockRoles::new(),
            point_hooks: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::RespawnPoint),
                MAX_MOD_RESPAWN_HOOKS,
            ),
            respawn_hooks: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::Respawn),
                MAX_MOD_RESPAWN_HOOKS,
            ),
            fires: std::collections::BTreeMap::new(),
            last_dispatch: None,
            last_point: None,
            last_respawn: None,
        }
    }

    /// Point both seam gates at what the registry now holds.
    ///
    /// The role table and the point hooks share `RespawnPoint`, so neither
    /// family may park the seam on its own: a table with rows and no hooks has
    /// to stay armed, and a hook with no rows has to stay armed too. Both
    /// families are reconciled from this one place, under the registry guard, so
    /// the word a dispatch reads always matches the data behind it.
    fn sync_gates(&self) {
        let set = |seam: megu_core::ext_gate::ExtSeam, live: bool| {
            let gate = MOD_LIFECYCLE_SEAMS.gate(seam);
            if live {
                let _ = gate.arm();
            } else {
                gate.park_if_stable(gate.snapshot());
            }
        };
        set(
            megu_core::ext_gate::ExtSeam::RespawnPoint,
            !self.roles.is_empty() || !self.point_hooks.is_empty(),
        );
        set(
            megu_core::ext_gate::ExtSeam::Respawn,
            !self.respawn_hooks.is_empty(),
        );
    }

    /// Drop every row, every hook and the ledger, then park both seams.
    fn clear(&mut self) {
        self.roles.clear();
        self.point_hooks.clear();
        self.respawn_hooks.clear();
        self.fires.clear();
        self.last_dispatch = None;
        self.last_point = None;
        self.last_respawn = None;
        self.sync_gates();
    }
}

fn mod_respawn_registry() -> &'static Mutex<ModRespawnRegistry> {
    static REGISTRY: OnceLock<Mutex<ModRespawnRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ModRespawnRegistry::new()))
}

/// Record one dispatch of a respawn `hook_id` in the callback ledger. Called
/// after the registry guard is released, so the two acquisitions never overlap.
fn mod_respawn_record_hook_fire(hook_id: &str) {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *registry.fires.entry(hook_id.to_string()).or_default() += 1;
}

/// Record the point the last `RespawnPoint` dispatch answered.
fn mod_respawn_record_point(point: Option<LiveRespawnPosition>) {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.last_point = point;
}

/// Record the position the last `Respawn` dispatch answered.
fn mod_respawn_record_respawn(point: LiveRespawnPosition) {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.last_respawn = Some(point);
}

// A mod loader owns the registration side of every entry point below, so
// nothing in this crate calls it. Pinning the signatures keeps the published
// surface type-checked instead of silently rotting.
const _: fn(ModRespawnBlockRoleRule) -> bool = register_mod_respawn_block_role;
const _: fn(i32, ModRespawnPointHook) -> bool = register_mod_respawn_point_hook;
const _: fn(i32, ModRespawnHook) -> bool = register_mod_respawn_hook;
const _: fn() = clear_mod_respawn_block_roles;
const _: fn(&str) -> usize = clear_mod_respawn_block_roles_from;
const _: fn() = clear_mod_respawn_hooks;

/// Register one `RespawnPoint` data row: the role a block or block tag plays.
///
/// The row lands in [`megu_core::world_cycle::RespawnBlockRoles`], so a modded
/// bed, a datapack anchor and a custom spawn block all resolve through one
/// `DataMap<RespawnBlockRole>` and one ordered search
/// ([`megu_core::world_cycle::RespawnBlockRole::find_stand_up_position`]). The
/// target is a canonical block id or a tag with or without its leading `#`, so
/// a loader parses `PlayerSetSpawnEvent`-shaped data without this file ever
/// naming a block.
///
/// Returns `false` for a blank or malformed target, or at the table's capacity;
/// a refused row leaves the seam exactly as it was.
pub fn register_mod_respawn_block_role(rule: ModRespawnBlockRoleRule) -> bool {
    let ModRespawnBlockRoleRule {
        target,
        role,
        source,
        priority,
    } = rule;
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let source = source.as_deref();
    let registered = if target.starts_with('#') {
        match source {
            Some(source) => registry
                .roles
                .register_tag_from(source, target, role, priority),
            None => registry.roles.register_tag(target, role, priority),
        }
    } else {
        match source {
            Some(source) => registry
                .roles
                .register_block_from(source, target, role, priority),
            None => registry.roles.register_block(target, role, priority),
        }
    };
    if registered.is_err() {
        return false;
    }
    registry.sync_gates();
    true
}

/// Register one respawn-point hook at `priority`. Lower priorities dispatch
/// first, so a hook below [`megu_core::ext_gate::VANILLA_PRIORITY`] (`1000`) runs
/// before the spine's own resolution and can refuse or replace the point, while
/// one above it only sees a point nobody refused.
///
/// Returns `false` when the family is at [`MAX_MOD_RESPAWN_HOOKS`] or the
/// selector names an item, which a block-keyed seam cannot answer.
pub fn register_mod_respawn_point_hook(priority: i32, hook: ModRespawnPointHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if registry.point_hooks.register(priority, hook).is_err() {
        return false;
    }
    registry.sync_gates();
    true
}

/// Register one respawn hook at `priority`, dispatched in the same order as the
/// point hooks: below [`megu_core::ext_gate::VANILLA_PRIORITY`] a hook sees the
/// respawn before the spine's own observer and its move wins.
///
/// Returns `false` when the family is at [`MAX_MOD_RESPAWN_HOOKS`] or the
/// selector names an item.
pub fn register_mod_respawn_hook(priority: i32, hook: ModRespawnHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if registry.respawn_hooks.register(priority, hook).is_err() {
        return false;
    }
    registry.sync_gates();
    true
}

/// Drop the block-role table — the reload primitive for the `RespawnPoint` data
/// half. The seam parks under the registry guard unless a hook remains.
pub fn clear_mod_respawn_block_roles() {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.roles.clear();
    registry.sync_gates();
}

/// Drop every block-role row `source` registered, returning how many went away
/// — the per-pack reload primitive, so reloading one datapack cannot take
/// another mod's rows with it.
pub fn clear_mod_respawn_block_roles_from(source: &str) -> usize {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let removed = registry.roles.remove_by_source(source);
    registry.sync_gates();
    removed
}

/// Drop every respawn row and hook — the mod-unload contract. Both seams return
/// to the one-load fast path and the ledger starts over.
pub fn clear_mod_respawn_hooks() {
    let mut registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.clear();
}

/// The role `block` plays in respawn-point resolution, resolved through
/// [`megu_core::world_cycle::RespawnBlockRoles`] with the tags it is a member
/// of: a direct `block` row first, then the winning `#tag` row.
///
/// ONE relaxed gate load when nothing is registered — no lock, no allocation.
pub fn live_mod_respawn_role_for(
    block: &str,
    block_tags: &[&str],
) -> Option<megu_core::world_cycle::RespawnBlockRole> {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::RespawnPoint) {
        return None;
    }
    let registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry
        .roles
        .resolve(&canonical_resource_id(block), block_tags)
        .cloned()
}

/// The [`ModRespawnBlock`] view of a live state for the respawn seams: the
/// canonical block id plus the `#tag` spellings of every role-table tag the
/// state belongs to — the same set [`live_mod_respawn_block_role`] resolves.
///
/// `None` when the block registry cannot name the state. The registry guard is
/// released before the block-tag store is asked, so the two global locks are
/// never held together.
pub(crate) fn live_mod_respawn_block_parts(state: u32) -> Option<(String, Vec<String>)> {
    let name = mod_block_state_name(state)?;
    // The tag rows the table holds, cloned out so the map guard is dropped
    // before `mod_block_in_tag` takes the block-tag store.
    let known_tags: Vec<String> = {
        let registry = mod_respawn_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry
            .roles
            .roles()
            .tag_iter()
            .map(|(key, _)| key.to_string())
            .collect()
    };
    let matching: Vec<String> = known_tags
        .into_iter()
        .filter(|tag| mod_block_in_tag(state, tag.as_str()))
        .map(|tag| format!("#{tag}"))
        .collect();
    Some((name, matching))
}

/// [`live_mod_respawn_role_for`] for a live block state: the block registry's
/// canonical name plus every registered tag the state is a member of.
///
/// The registry guard is released before the block-tag store is asked, so the
/// two global locks are never held together. A build whose block registry cannot
/// name the state answers `None`, which leaves the caller on its own path.
pub fn live_mod_respawn_block_role(
    block_state: u32,
) -> Option<megu_core::world_cycle::RespawnBlockRole> {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::RespawnPoint) {
        return None;
    }
    let (name, matching) = live_mod_respawn_block_parts(block_state)?;
    let tags: Vec<&str> = matching.iter().map(String::as_str).collect();
    let registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.roles.resolve(&name, &tags).cloned()
}

/// Run the ordered stand-up search a role selects, over a caller-supplied probe.
///
/// `probe` is the world-dependent half [`megu_core`] deliberately does not own —
/// the reference's `DismountHelper.findSafeDismountLocation` collision, floor
/// height, dangerous-block and world-border test: it answers the block position
/// an offset stands at, or `None` when the world refuses it. The core owns the
/// order and the safe-only-before-dangerous pass split, so a vanilla bed, a
/// vanilla anchor and an extension's own offsets all walk one shape and the
/// caller never re-implements a search.
pub fn live_mod_respawn_stand_up_position(
    role: &megu_core::world_cycle::RespawnBlockRole,
    dim: DimId,
    facing: megu_core::world_cycle::HorizontalFacing,
    yaw_degrees: f32,
    stacked_bed: bool,
    mut probe: impl FnMut(megu_core::world_cycle::StandUpProbe) -> Option<(i32, i32, i32)>,
) -> Option<LiveRespawnPosition> {
    let yaw = yaw_degrees;
    role.find_stand_up_position(facing, yaw_degrees, stacked_bed, |step| {
        probe(step).map(|(x, y, z)| LiveRespawnPosition {
            dim,
            pos: (x, y, z),
            yaw,
        })
    })
}

/// Resolve one player's respawn point for the block they used: the block's role,
/// that role's ordered stand-up search, then the `RespawnPoint` seam.
///
/// Returns `None` when no role matches `block` (the caller keeps its own vanilla
/// path), when the search finds nowhere to stand, or when a hook refused the
/// point.
pub fn live_mod_resolve_respawn_point(
    dim: DimId,
    block: ModRespawnBlock<'_>,
    facing: megu_core::world_cycle::HorizontalFacing,
    yaw_degrees: f32,
    stacked_bed: bool,
    player_eid: i32,
    probe: impl FnMut(megu_core::world_cycle::StandUpProbe) -> Option<(i32, i32, i32)>,
) -> Option<LiveRespawnPosition> {
    let role = live_mod_respawn_role_for(block.id, block.tags)?;
    let point =
        live_mod_respawn_stand_up_position(&role, dim, facing, yaw_degrees, stacked_bed, probe)?;
    live_mod_dispatch_respawn_point(dim, block, point, player_eid)
}

/// `RespawnPoint` seam: let the registered hooks keep, refuse or replace the
/// point the search derived.
///
/// ONE relaxed gate load and no allocation when nothing is registered: the hook
/// snapshot is only taken once the seam is armed. A hook that answers
/// [`ModRespawnPointVerdict::Keep`] passes the point on, so a later hook sees
/// whatever an earlier one replaced it with.
pub(crate) fn live_mod_dispatch_respawn_point(
    dim: DimId,
    block: ModRespawnBlock<'_>,
    derived: LiveRespawnPosition,
    player_eid: i32,
) -> Option<LiveRespawnPosition> {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::RespawnPoint) {
        return Some(derived);
    }
    let hooks: Vec<ModRespawnPointHook> = {
        let mut registry = mod_respawn_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.last_dispatch = Some(LiveModHookContext {
            dim,
            pos: derived.pos,
            block_state: block.state,
            held_item: 0,
            hand: 0,
            player_eid,
        });
        registry.point_hooks.hooks().cloned().collect()
    };
    let mut point = derived;
    for hook in &hooks {
        if !mod_block_selector_matches(block.state, &hook.target) {
            continue;
        }
        mod_respawn_record_hook_fire(&hook.hook_id);
        match hook.verdict {
            ModRespawnPointVerdict::Keep => {}
            ModRespawnPointVerdict::Deny => {
                mod_respawn_record_point(None);
                return None;
            }
            ModRespawnPointVerdict::Replace(next) => point = next,
        }
    }
    mod_respawn_record_point(Some(point));
    Some(point)
}

/// `Respawn` seam: let the registered hooks observe the respawn and move where
/// the player lands. The dimension stays the caller's, so v1 cannot change which
/// dimension a respawn happens in.
///
/// ONE relaxed gate load when nothing is registered.
pub(crate) fn live_mod_dispatch_respawn(
    dim: DimId,
    block: ModRespawnBlock<'_>,
    resolved: LiveRespawnPosition,
    player_eid: i32,
) -> LiveRespawnPosition {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::Respawn) {
        return resolved;
    }
    let hooks: Vec<ModRespawnHook> = {
        let mut registry = mod_respawn_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.last_dispatch = Some(LiveModHookContext {
            dim,
            pos: resolved.pos,
            block_state: block.state,
            held_item: 0,
            hand: 0,
            player_eid,
        });
        registry.respawn_hooks.hooks().cloned().collect()
    };
    let mut position = resolved;
    for hook in &hooks {
        if !mod_block_selector_matches(block.state, &hook.target) {
            continue;
        }
        mod_respawn_record_hook_fire(&hook.hook_id);
        if let ModRespawnVerdict::Move { x, y, z, yaw } = hook.verdict {
            position.pos = (x, y, z);
            position.yaw = yaw;
        }
    }
    mod_respawn_record_respawn(position);
    position
}

/// `true` while any `Respawn` hook is registered — the cheap pre-check a
/// caller runs before building a [`ModRespawnBlock`] for
/// [`live_mod_dispatch_respawn`]. One relaxed load, no lock.
pub(crate) fn live_mod_respawn_armed() -> bool {
    MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::Respawn)
}

/// Dispatch count for one registered respawn `hook_id`: the callback ledger a
/// host bridge drains after a tick, also read by tests.
pub fn mod_respawn_hook_fires(hook_id: &str) -> u64 {
    mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fires
        .get(hook_id)
        .copied()
        .unwrap_or(0)
}

/// Live respawn registrations, as `(block rows, tag rows, point hooks, respawn
/// hooks)`. Block rows are distinct block ids, so a row registered for two
/// blocks counts twice.
pub fn mod_respawn_registration_counts() -> (usize, usize, usize, usize) {
    let registry = mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    (
        registry.roles.entry_count(),
        registry.roles.tag_count(),
        registry.point_hooks.len(),
        registry.respawn_hooks.len(),
    )
}

/// The payload of the most recent respawn dispatch, for a host bridge rebuilding
/// its loader event, and for tests.
pub(crate) fn mod_respawn_last_dispatch() -> Option<LiveModHookContext> {
    mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_dispatch
}

const _: fn() -> Option<LiveModHookContext> = mod_respawn_last_dispatch;

/// The point the most recent `RespawnPoint` dispatch answered, `None` when a
/// hook refused it or before the first dispatch.
pub fn mod_respawn_last_point() -> Option<LiveRespawnPosition> {
    mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_point
}

/// The position the most recent `Respawn` dispatch answered.
pub fn mod_respawn_last_respawn() -> Option<LiveRespawnPosition> {
    mod_respawn_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_respawn
}
