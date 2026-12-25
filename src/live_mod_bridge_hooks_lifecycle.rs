// SPDX-License-Identifier: LGPL-3.0-or-later

/// Verdict word: no mod is interested, the vanilla path runs.
pub const LIVE_HOOK_PASS: u8 = 0;
/// Verdict word: a mod handled the interaction, so the vanilla path must not.
pub const LIVE_HOOK_CONSUME: u8 = 1;
/// Verdict word: a mod refuses the interaction outright.
pub const LIVE_HOOK_CANCEL: u8 = 2;

/// Bound on each block/item lifecycle hook family. Bounded per family, so a
/// hostile or buggy adapter cannot grow the per-click walk without limit.
pub const MAX_MOD_BLOCK_LIFECYCLE_HOOKS: usize = 128;

/// One gate per seam this bridge owns: block break, block place, block use,
/// item use, the crafting-remainder (recipe) seam, and the respawn point and
/// respawn seams the next section registers. The table is
/// `const`-constructible, so it is a plain `static` — no `OnceLock`, no
/// first-call cost, and every dispatched seam reads one `AtomicU32`.
static MOD_LIFECYCLE_SEAMS: megu_core::ext_gate::SeamGateTable =
    megu_core::ext_gate::SeamGateTable::new();

/// Which block or item a lifecycle hook answers. One vocabulary for both
/// families, so a rule written against `#c:shovels` keeps its spelling when it
/// moves from an item seam to a block seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModHookSelector {
    /// Every block and every item.
    Any,
    /// One block's registry name (`"minecraft:oak_log"`, `"mymod:pipe"`).
    Block(String),
    /// One item's registry id (`"minecraft:flint_and_steel"`, `"mymod:wand"`).
    Item(String),
    /// A block or item tag (`"#minecraft:logs"`, `"#c:shovels"`).
    Tag(String),
    /// Everything in one namespace (`"mymod"`).
    Namespace(String),
}

/// What a lifecycle hook answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModHookVerdict {
    /// Observe the interaction and let the vanilla path run.
    Pass,
    /// The mod handled the interaction itself; vanilla must not run.
    Consume,
    /// The mod refuses the interaction outright.
    Cancel,
}

/// The event payload one dispatch carries: where and by whom the seam fired,
/// plus the block state and held stack the hook matched against.
///
/// Recorded per dispatch so a host bridge can rebuild its loader event
/// (`PlayerInteractEvent`, `BlockEvent.BreakEvent`, a use-item callback)
/// without touching the world again, and so a test can pin exactly what a hook
/// saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiveModHookContext {
    /// Dimension the seam fired in.
    pub(crate) dim: DimId,
    /// Block position the seam fired at; `(0, 0, 0)` for the item-use seam.
    pub(crate) pos: (i32, i32, i32),
    /// The live block state, `0` for a seam with no block.
    pub(crate) block_state: u32,
    /// The held stack's item id, `0` for an empty hand.
    pub(crate) held_item: i64,
    /// `0` for the main hand, `1` for the off hand.
    pub(crate) hand: u8,
    /// The interacting player.
    pub(crate) player_eid: i32,
}

/// One registered break hook: the loader's `BlockEvent.BreakEvent` /
/// `PlayerBlockBreakEvents.BEFORE` answer.
#[derive(Clone, Debug, PartialEq)]
pub struct ModBlockBreakHook {
    /// Block the hook answers.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModHookVerdict,
}

/// One registered post-break observer: `PlayerBlockBreakEvents.AFTER`. It only
/// observes — the world write already happened — so it carries no verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct ModBlockBreakPostHook {
    /// Block the observer answers.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
}

/// One registered placement hook: the `use_item_on` placement answer a mod
/// vetoes, e.g. a spawn or claim protection rule.
#[derive(Clone, Debug, PartialEq)]
pub struct ModBlockPlaceHook {
    /// The block being placed.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModHookVerdict,
}

/// One registered right-click hook: `UseBlockCallback` /
/// `PlayerInteractEvent.RightClickBlock`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModBlockUseHook {
    /// The block being right-clicked.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModHookVerdict,
}

/// One registered item-use hook: `UseItemCallback` /
/// `PlayerInteractEvent.RightClickItem`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModItemUseHook {
    /// The held item being used.
    pub target: ModHookSelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModHookVerdict,
}

/// One registered crafting remainder: `Item.Properties.craftRemainder` for an
/// item a datapack or mod adds.
///
/// `remainder` names the item that occupies the grid slot after the craft. When
/// it names the input item itself, the stack survives and spends one durability
/// point (the shape a reusable container has); any other id replaces the slot
/// with a fresh stack of that item. That is the whole difference between a
/// replacement and a durability remainder, so neither needs its own field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModCraftingRemainderRule {
    /// The item id (`"mymod:jar"`) or `#tag` the rule answers.
    pub target: String,
    /// `namespace:path` of the item left behind.
    pub remainder: String,
    /// Precedence; lower wins, [`megu_core::ext_gate::VANILLA_PRIORITY`] is the
    /// spine's own slot.
    pub priority: i32,
}

/// What one consumed crafting-grid stack leaves behind, resolved through the
/// mod lane's remainder table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveCraftRemainder {
    /// A fresh stack of this item id replaces the consumed one
    /// (`ItemUtils.createFilledResult`).
    Replace(i64),
    /// The consumed stack survives with one more durability point spent.
    Damage,
}

/// The registry's state. Built lazily, so a process that never loads a mod never
/// allocates it, and every list parks its own seam gate when it empties.
struct ModBlockLifecycleRegistry {
    block_break: megu_core::ext_gate::OrderedHookList<'static, ModBlockBreakHook>,
    block_break_post: megu_core::ext_gate::OrderedHookList<'static, ModBlockBreakPostHook>,
    block_place: megu_core::ext_gate::OrderedHookList<'static, ModBlockPlaceHook>,
    block_use: megu_core::ext_gate::OrderedHookList<'static, ModBlockUseHook>,
    item_use: megu_core::ext_gate::OrderedHookList<'static, ModItemUseHook>,
    /// `item`/`#tag` keyed remainder rows.
    crafting_remainders: megu_core::data_map::DataMap<megu_core::data_map::CraftRemainderEntry>,
    /// `hook_id` -> dispatch count, the callback ledger.
    fires: std::collections::BTreeMap<String, u64>,
    /// Payload of the most recent dispatch, for a host bridge and for tests.
    last_dispatch: Option<LiveModHookContext>,
}

impl ModBlockLifecycleRegistry {
    fn new() -> Self {
        use megu_core::ext_gate::{ExtSeam, OrderedHookList};
        Self {
            block_break: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::BlockBreak),
                MAX_MOD_BLOCK_LIFECYCLE_HOOKS,
            ),
            block_break_post: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::BlockBreak),
                MAX_MOD_BLOCK_LIFECYCLE_HOOKS,
            ),
            block_place: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::BlockPlace),
                MAX_MOD_BLOCK_LIFECYCLE_HOOKS,
            ),
            block_use: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::BlockUse),
                MAX_MOD_BLOCK_LIFECYCLE_HOOKS,
            ),
            item_use: OrderedHookList::new(
                MOD_LIFECYCLE_SEAMS.gate(ExtSeam::ItemUse),
                MAX_MOD_BLOCK_LIFECYCLE_HOOKS,
            ),
            crafting_remainders: megu_core::data_map::DataMap::new(),
            fires: std::collections::BTreeMap::new(),
            last_dispatch: None,
        }
    }

    /// The mod-unload contract: every hook and remainder goes away, and each
    /// seam parks itself so the vanilla paths return to the one-load fast path.
    fn clear(&mut self) {
        self.block_break.clear();
        self.block_break_post.clear();
        self.block_place.clear();
        self.block_use.clear();
        self.item_use.clear();
        self.crafting_remainders.clear();
        self.fires.clear();
        self.last_dispatch = None;
        let recipe = MOD_LIFECYCLE_SEAMS.gate(megu_core::ext_gate::ExtSeam::RecipeMatch);
        recipe.park_if_stable(recipe.snapshot());
    }
}

fn mod_block_lifecycle_registry() -> &'static Mutex<ModBlockLifecycleRegistry> {
    static REGISTRY: OnceLock<Mutex<ModBlockLifecycleRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ModBlockLifecycleRegistry::new()))
}

/// Record one dispatch of `hook_id` in the callback ledger. Called after the
/// hook list guard is released, so the two acquisitions never overlap.
fn mod_lifecycle_record_hook_fire(hook_id: &str) {
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *registry.fires.entry(hook_id.to_string()).or_default() += 1;
}

/// Dispatch count for one registered `hook_id`: the callback ledger a host
/// bridge drains after a tick, also read by tests.
pub fn mod_block_lifecycle_hook_fires(hook_id: &str) -> u64 {
    mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fires
        .get(hook_id)
        .copied()
        .unwrap_or(0)
}

/// Payload of the most recent lifecycle dispatch — the event a host bridge
/// forwards to its loader callback. `None` until a seam fires.
pub(crate) fn mod_block_lifecycle_last_dispatch() -> Option<LiveModHookContext> {
    mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_dispatch
}

const _: fn() -> Option<LiveModHookContext> = mod_block_lifecycle_last_dispatch;

/// Canonical `namespace:path` spelling of a live block state, when the block
/// registry knows it. Fail-closed: a state the registry cannot name matches no
/// name- or namespace-shaped block selector.
fn mod_block_state_name(state: u32) -> Option<String> {
    breg().map(|registry| canonical_resource_id(registry.name_of(state)))
}

/// `true` when the live state is the block `id`: the registry's own name when the
/// block registry is loaded, or the state `id` resolves to when it is not, so a
/// name selector answers identically on a stripped build.
fn mod_block_state_is(state: u32, id: &str) -> bool {
    match mod_block_state_name(state) {
        Some(name) => name == canonical_resource_id(id),
        None => name_to_state(id).is_some_and(|resolved| resolved == state),
    }
}

/// `true` when `state` is a member of the block tag `tag`. Only the block-tag
/// store is asked, and `block_tag_has` clones its members out before it
/// recurses, so no two global locks are ever held together here.
fn mod_block_in_tag(state: u32, tag: &str) -> bool {
    block_tag_has(&canonical_resource_id(tag), state, 0)
}

/// The namespace of a registry name: an unqualified name takes the default
/// namespace, exactly as a resource location does.
fn mod_name_namespace(name: &str) -> &str {
    name.split_once(':')
        .map_or("minecraft", |(namespace, _)| namespace)
}

/// `true` when a live block state satisfies a hook's selector.
fn mod_block_selector_matches(state: u32, selector: &ModHookSelector) -> bool {
    match selector {
        ModHookSelector::Any => true,
        ModHookSelector::Block(id) => mod_block_state_is(state, id),
        // Refused at registration; a block seam has no item to match.
        ModHookSelector::Item(_) => false,
        ModHookSelector::Tag(tag) => mod_block_in_tag(state, tag),
        ModHookSelector::Namespace(namespace) => mod_block_state_name(state)
            .is_some_and(|name| mod_name_namespace(&name) == namespace.trim()),
    }
}

/// `true` when a live held stack's item id satisfies a hook's selector. Each
/// membership source is asked with its own guard, so `item_in_tag`'s datapack,
/// legacy-mirror and merged-index lookups never overlap.
fn mod_item_selector_matches(item: i64, selector: &ModHookSelector) -> bool {
    match selector {
        ModHookSelector::Any => true,
        ModHookSelector::Item(id) => item > 0 && name_to_item(id) == Some(item),
        ModHookSelector::Tag(tag) => item > 0 && item_in_tag(item, tag),
        ModHookSelector::Namespace(namespace) => {
            item_to_name(item).is_some_and(|name| mod_name_namespace(name) == namespace.trim())
        }
        // Refused at registration; an item seam has no block to match.
        ModHookSelector::Block(_) => false,
    }
}

/// `true` when `selector` stays inside the vocabulary a block seam can answer.
fn mod_hook_selector_allows_blocks(selector: &ModHookSelector) -> bool {
    !matches!(selector, ModHookSelector::Item(_))
}

/// `true` when `selector` stays inside the vocabulary an item seam can answer.
fn mod_hook_selector_allows_items(selector: &ModHookSelector) -> bool {
    !matches!(selector, ModHookSelector::Block(_))
}

/// The verdict word a break or place seam answers: `Consume` and `Cancel` both
/// mean "no world write", because neither seam is an interaction a hook may
/// perform on its own behalf.
fn mod_hook_write_verdict(verdict: ModHookVerdict) -> u8 {
    match verdict {
        ModHookVerdict::Pass => LIVE_HOOK_PASS,
        ModHookVerdict::Consume | ModHookVerdict::Cancel => LIVE_HOOK_CANCEL,
    }
}

/// The verdict word a use seam answers, where handling the interaction is a
/// distinct outcome from refusing it.
fn mod_hook_use_verdict(verdict: ModHookVerdict) -> u8 {
    match verdict {
        ModHookVerdict::Pass => LIVE_HOOK_PASS,
        ModHookVerdict::Consume => LIVE_HOOK_CONSUME,
        ModHookVerdict::Cancel => LIVE_HOOK_CANCEL,
    }
}

// A mod loader owns the registration side of every hook below, so nothing in
// this crate calls it. Pinning the entry points keeps the published surface
// type-checked instead of silently rotting.
const _: fn(i32, ModBlockBreakHook) -> bool = register_mod_block_break_hook;
const _: fn(i32, ModBlockBreakPostHook) -> bool = register_mod_block_break_post_hook;
const _: fn(i32, ModBlockPlaceHook) -> bool = register_mod_block_place_hook;
const _: fn(i32, ModBlockUseHook) -> bool = register_mod_block_use_hook;
const _: fn(i32, ModItemUseHook) -> bool = register_mod_item_use_hook;
const _: fn(ModCraftingRemainderRule) -> bool = register_mod_crafting_remainder;
const _: fn() = clear_mod_block_lifecycle_hooks;
const _: fn() = clear_mod_crafting_remainders;

/// Register one break hook at `priority`. Lower priorities dispatch first, so a
/// hook below [`megu_core::ext_gate::VANILLA_PRIORITY`] (`1000`) runs before the
/// spine's own behaviour and one above it only sees breaks nobody refused.
///
/// Returns `false` when the family is at [`MAX_MOD_BLOCK_LIFECYCLE_HOOKS`] or
/// the selector names an item, which a block seam cannot answer.
pub fn register_mod_block_break_hook(priority: i32, hook: ModBlockBreakHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.block_break.register(priority, hook).is_ok()
}

/// Register one post-break observer at `priority`. Same bound and vocabulary as
/// [`register_mod_block_break_hook`]; an observer never cancels a break.
pub fn register_mod_block_break_post_hook(priority: i32, hook: ModBlockBreakPostHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.block_break_post.register(priority, hook).is_ok()
}

/// Register one placement hook at `priority` — the veto a protection rule
/// attaches to. Returns `false` at the family bound or for an `Item` selector.
pub fn register_mod_block_place_hook(priority: i32, hook: ModBlockPlaceHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.block_place.register(priority, hook).is_ok()
}

/// Register one right-click hook at `priority`. Returns `false` at the family
/// bound or for an `Item` selector.
pub fn register_mod_block_use_hook(priority: i32, hook: ModBlockUseHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.block_use.register(priority, hook).is_ok()
}

/// Register one item-use hook at `priority`. Returns `false` at the family bound
/// or for a `Block` selector.
pub fn register_mod_item_use_hook(priority: i32, hook: ModItemUseHook) -> bool {
    if !mod_hook_selector_allows_items(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.item_use.register(priority, hook).is_ok()
}

/// Register one crafting remainder, the `item`/`#tag` keyed
/// `DataMap<CraftRemainderEntry>` row a datapack or mod JAR declares.
///
/// Returns `false` for a malformed item id or tag, or at the table's capacity.
pub fn register_mod_crafting_remainder(rule: ModCraftingRemainderRule) -> bool {
    let entry = megu_core::data_map::CraftRemainderEntry::new(rule.remainder);
    let target = rule.target.trim();
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let registered = if target.starts_with('#') {
        registry
            .crafting_remainders
            .register_tag(target, entry, rule.priority)
    } else {
        registry
            .crafting_remainders
            .register_entry(target, entry, rule.priority)
    };
    if registered.is_err() {
        return false;
    }
    MOD_LIFECYCLE_SEAMS.arm(megu_core::ext_gate::ExtSeam::RecipeMatch);
    true
}

/// Drop the remainder table — the reload primitive for the
/// `craftRemainder` lane alone. The seam parks under the registry guard, so a
/// concurrent registration cannot land between the empty table and the park.
pub fn clear_mod_crafting_remainders() {
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.crafting_remainders.clear();
    let recipe = MOD_LIFECYCLE_SEAMS.gate(megu_core::ext_gate::ExtSeam::RecipeMatch);
    recipe.park_if_stable(recipe.snapshot());
}

/// Drop every block and item lifecycle hook plus the remainder table — the
/// mod-unload contract. Every seam returns to the one-load fast path.
pub fn clear_mod_block_lifecycle_hooks() {
    let mut registry = mod_block_lifecycle_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.clear();
}

/// Pre-break seam: the answer for one completed `block_dig` (or an instant
/// break), as [`LIVE_HOOK_PASS`] or [`LIVE_HOOK_CANCEL`]. On a cancel the caller
/// leaves the world untouched and resyncs the block; `Consume` answers as a
/// cancel because a break is not an interaction a hook may handle itself.
///
/// One relaxed gate load and no allocation when nothing is registered.
pub(crate) fn live_mod_dispatch_block_break_pre(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    block_state: u32,
    held_item: i64,
    player_eid: i32,
) -> u8 {
    if MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::BlockBreak) {
        let hooks: Vec<ModBlockBreakHook> = {
            let mut registry = mod_block_lifecycle_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.last_dispatch = Some(LiveModHookContext {
                dim,
                pos: (x, y, z),
                block_state,
                held_item,
                hand: 0,
                player_eid,
            });
            registry.block_break.hooks().cloned().collect()
        };
        for hook in &hooks {
            if !mod_block_selector_matches(block_state, &hook.target) {
                continue;
            }
            mod_lifecycle_record_hook_fire(&hook.hook_id);
            let verdict = mod_hook_write_verdict(hook.verdict);
            if verdict != LIVE_HOOK_PASS {
                return verdict;
            }
            break;
        }
    }
    #[cfg(feature = "mod-suite")]
    if wasm_host_bridge::is_active() {
        let mut ctx = wasm_host_bridge::Tier2EventCtx::at(dim, x, y, z);
        ctx.player = Some(player_eid);
        if wasm_host_bridge::dispatch_event(
            mod_adapter_core::mixin_lifter::StandardEventHook::BlockBreakPre,
            ctx,
        ) {
            return LIVE_HOOK_CANCEL;
        }
    }
    LIVE_HOOK_PASS
}

/// Post-break seam: runs after the world write, for the observers that count or
/// log a break. Returns how many hooks saw it (the gate load short-circuits to
/// `0` when nothing is registered).
pub(crate) fn live_mod_dispatch_block_break_post(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    block_state: u32,
    player_eid: i32,
) -> usize {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::BlockBreak) {
        return 0;
    }
    let hooks: Vec<ModBlockBreakPostHook> = {
        let mut registry = mod_block_lifecycle_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.last_dispatch = Some(LiveModHookContext {
            dim,
            pos: (x, y, z),
            block_state,
            held_item: 0,
            hand: 0,
            player_eid,
        });
        registry.block_break_post.hooks().cloned().collect()
    };
    let mut observed = 0usize;
    for hook in &hooks {
        if !mod_block_selector_matches(block_state, &hook.target) {
            continue;
        }
        mod_lifecycle_record_hook_fire(&hook.hook_id);
        observed += 1;
    }
    observed
}

/// Pre-placement seam: the answer for one `use_item_on` placement, as
/// [`LIVE_HOOK_PASS`] or [`LIVE_HOOK_CANCEL`]. `placed_block_state` is the state
/// the click would write, so a protection rule can match it directly.
pub(crate) fn live_mod_dispatch_block_place_pre(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    placed_block_state: u32,
    held_item: i64,
    player_eid: i32,
) -> u8 {
    if MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::BlockPlace) {
        let hooks: Vec<ModBlockPlaceHook> = {
            let mut registry = mod_block_lifecycle_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.last_dispatch = Some(LiveModHookContext {
                dim,
                pos: (x, y, z),
                block_state: placed_block_state,
                held_item,
                hand: 0,
                player_eid,
            });
            registry.block_place.hooks().cloned().collect()
        };
        for hook in &hooks {
            if !mod_block_selector_matches(placed_block_state, &hook.target) {
                continue;
            }
            mod_lifecycle_record_hook_fire(&hook.hook_id);
            let verdict = mod_hook_write_verdict(hook.verdict);
            if verdict != LIVE_HOOK_PASS {
                return verdict;
            }
            break;
        }
    }
    #[cfg(feature = "mod-suite")]
    if wasm_host_bridge::is_active() {
        let mut ctx = wasm_host_bridge::Tier2EventCtx::at(dim, x, y, z);
        ctx.player = Some(player_eid);
        if wasm_host_bridge::dispatch_event(
            mod_adapter_core::mixin_lifter::StandardEventHook::BlockPlacePre,
            ctx,
        ) {
            return LIVE_HOOK_CANCEL;
        }
    }
    LIVE_HOOK_PASS
}

/// Unified production pre-tick dispatch for S2-S4 JVM (`ServerTickEvent.Pre`)
/// and Tier-2 WASM (`ServerTickPre`) mods. Pure Vanilla / 0-mod servers pay
/// only relaxed atomic checks (~1 ns, zero allocation, zero lock).
pub(crate) fn live_mod_dispatch_server_tick_pre(tick: u64) {
    let _ = tick;
    #[cfg(feature = "neoforge-events")]
    if java_compat::has_event_bit(java_compat::JAVA_EVENT_SERVER_TICK_PRE) {
        let _ = live_mod_dispatch_server_tick(true);
    }
    #[cfg(feature = "mod-suite")]
    if wasm_host_bridge::is_active() {
        wasm_host_bridge::dispatch_server_tick_phase(true, tick);
    }
}

/// Unified production post-tick dispatch for S2-S4 JVM (`ServerTickEvent.Post`
/// plus S3 `DirectBatchBridge` player-tick flush) and Tier-2 WASM
/// (`ServerTickPost`) mods. Pure Vanilla / 0-mod servers pay only relaxed
/// atomic checks (~1 ns, zero allocation, zero lock).
pub(crate) fn live_mod_dispatch_server_tick_post(tick: u64) {
    let _ = tick;
    #[cfg(feature = "neoforge-events")]
    if java_compat::has_callbacks() {
        if java_compat::has_event_bit(java_compat::JAVA_EVENT_PLAYER_TICKS) {
            neoforge_player_tick();
        }
        if java_compat::has_event_bit(java_compat::JAVA_EVENT_SERVER_TICK_POST) {
            let _ = live_mod_dispatch_server_tick(false);
        }
    }
    #[cfg(feature = "mod-suite")]
    if wasm_host_bridge::is_active() {
        wasm_host_bridge::dispatch_server_tick_phase(false, tick);
    }
}

/// Unified production pre-damage dispatch (`LivingDamageEvent.Pre` on JVM and
/// `EntityDamagePre` on Tier-2 WASM). Returns `None` if cancelled or
/// `Some(final_amount)` otherwise. Pure Vanilla / 0-mod servers pay only
/// relaxed atomic checks (~1 ns, zero allocation, zero lock).
///
/// `dim` is the dimension the damaged entity lives in, threaded from the damage
/// owner so the Tier-2 `Tier2EventCtx` reports the real dimension instead of the
/// Overworld assumption this seam used to make.
pub(crate) fn live_mod_dispatch_living_damage_pre(
    dim: DimId,
    entity_id: i32,
    source: &str,
    amount: f32,
) -> Option<f32> {
    let _ = (dim, entity_id, source);
    let damage = amount;
    #[cfg(feature = "mod-suite")]
    let damage = if wasm_host_bridge::is_active() {
        wasm_host_bridge::dispatch_damage_pre(entity_id, damage, dim)?
    } else {
        damage
    };
    #[cfg(feature = "neoforge-events")]
    let damage = if java_compat::has_event_bit(java_compat::JAVA_EVENT_LIVING_DAMAGE_PRE) {
        live_mod_dispatch_neoforge_living_damage_pre(damage)?
    } else {
        damage
    };
    Some(damage)
}

/// Unified production S4 custom payload router (Play / Configuration C2S
/// payloads to subscribed NeoForge handlers, forwarding any S2C `0x19` reply
/// envelopes). Returns `true` if a mod handler accepted the payload, `false`
/// on the 0-mod fast path (~1 ns relaxed atomic load) or unregistered channel.
pub(crate) fn live_mod_dispatch_custom_payload(
    player_id: i32,
    channel: &str,
    data: &[u8],
) -> bool {
    let _ = (player_id, channel, data);
    #[cfg(feature = "mod-suite")]
    if LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        const LIVE_MOD_ACCESSORY_CHANNEL: &str = "megu:accessory_v1";
        let sender = {
            let players = clients().lock().unwrap_or_else(|e| e.into_inner());
            players.iter().find(|c| c.eid == player_id).cloned()
        };
        match channel {
            ch if ch == lmb_sync::MOD_SYNC_CHANNEL => {
                if let Some(client) = sender {
                    if data.is_empty() {
                        if let Some(probe) = live_mod_sync_root_hash_probe() {
                            let mut sock = client.sock.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = live_mod_send_payload(&mut sock, ch, &probe);
                        }
                    } else if let Some(msy1) = live_mod_sync_manifest_for_client_probe(Some(data)) {
                        let mut sock = client.sock.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = live_mod_send_payload(&mut sock, ch, &msy1);
                    }
                    return true;
                }
            }
            LIVE_MOD_ACCESSORY_CHANNEL => {
                if let Some(client) = sender {
                    if let Ok(text) = std::str::from_utf8(data) {
                        let mut parts = text.splitn(3, '|');
                        if let (Some(slot), Some(idx_s), Some(item_id)) =
                            (parts.next(), parts.next(), parts.next())
                        {
                            if let Ok(idx) = idx_s.parse::<usize>() {
                                let _ = live_mod_equip_accessory(
                                    &client.name,
                                    slot,
                                    idx,
                                    AccessoryItem {
                                        item_id: item_id.to_string(),
                                        tags: BTreeSet::new(),
                                        modifiers: Vec::new(),
                                    },
                                );
                            }
                        }
                    }
                    let _attrs = live_mod_accessory_attributes(&client.name);
                    return true;
                }
            }
            ch if ch == lmb_magic::MAGIC_CHANNEL => {
                if let Some(client) = sender {
                    let runtime = live_mod_unified_runtime();
                    if let Some((&tag, rest)) = data.split_first() {
                        if let Ok(id) = std::str::from_utf8(rest) {
                            match tag {
                                b'A' => {
                                    let _ = live_mod_magic_set_attributes(
                                        client.uuid,
                                        lmb_magic::MagicAttributes::default(),
                                    );
                                }
                                b'R' => {
                                    if let Some(def) = runtime.custom_status(id) {
                                        let _ = live_mod_magic_register_status(def.clone());
                                    }
                                }
                                b'S' => {
                                    let _ = live_mod_magic_apply_status(client.uuid, id, 0, 200);
                                }
                                b'C' => {
                                    if let Some(spell) = runtime.spell(id) {
                                        let _ = live_mod_magic_cast(client.uuid, spell);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    return true;
                }
            }
            "create:kinetic_update_v1"
            | "megu:anim_v1"
            | "megu:vfx_v1"
            | "megu:media_v1"
            | "megu:claims_v1" => {
                return sender.is_some();
            }
            ch if ch == megu_proto::chunk_hash_sync::CHUNK_HASH_SYNC_CHANNEL => {
                return sender.is_some();
            }
            _ => {}
        }
    }
    #[cfg(feature = "neoforge-events")]
    {
        if !java_compat::has_event_bit(java_compat::JAVA_EVENT_PAYLOAD) {
            return false;
        }
        if channel.is_empty()
            || channel.len() > landing_types::S4_MAX_CHANNEL
            || data.len() > landing_types::S4_MAX_PAYLOAD
            || channel.starts_with("minecraft:")
        {
            return false;
        }
        let Some(runtime) = java_compat::NEOFORGE.get() else {
            return false;
        };
        let audience = client_snapshot();
        let sender_name = audience
            .iter()
            .find(|c| c.eid == player_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let Ok(outbound) = runtime.payload(
            player_id,
            sender_name,
            landing_types::CustomPayloadEnvelope {
                channel: channel.into(),
                bytes: data.to_vec(),
                target_eid: None,
            },
        ) else {
            return false;
        };
        for envelope in outbound {
            let mut packet = Vec::new();
            write_str(&mut packet, &envelope.channel);
            packet.extend_from_slice(&envelope.bytes);
            for recipient in &audience {
                if envelope.target_eid.is_none_or(|eid| eid == recipient.eid) {
                    let _ = send_packet(
                        &mut recipient.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
                        packet.clone(),
                    );
                }
            }
        }
        return true;
    }
    #[cfg(not(feature = "neoforge-events"))]
    false
}

/// Unified production S4 Configuration Registry Data (`0x07`) packet bodies
/// for S2 custom blocks and items. Returns an empty `Vec` with zero allocation
/// (~1 ns relaxed atomic load) when no custom registry entries exist.
pub(crate) fn live_mod_config_registry_sync_packets() -> Vec<Vec<u8>> {
    #[cfg(feature = "neoforge-events")]
    {
        if !java_compat::has_registry_entries() {
            return Vec::new();
        }
        let Some(runtime) = java_compat::NEOFORGE.get() else {
            return Vec::new();
        };
        match runtime.config_registry_sync_packets() {
            Ok(packets) => packets,
            Err(error) => {
                eprintln!("[live-mods] S4 config registry sync encode failed: {error}");
                Vec::new()
            }
        }
    }
    #[cfg(not(feature = "neoforge-events"))]
    Vec::new()
}

/// Unified production `ServerChat` dispatch for Tier-2 WASM hooks alongside
/// `java_compat`. Returns `true` if a mod cancelled the chat message; 0-mod
/// servers pay one relaxed atomic load (~1 ns).
pub(crate) fn live_mod_dispatch_server_chat(player_eid: i32, message: &str) -> bool {
    let _ = (player_eid, message);
    #[cfg(feature = "mod-suite")]
    if wasm_host_bridge::is_active() {
        let mut ctx = wasm_host_bridge::Tier2EventCtx::global(DimId::Overworld);
        ctx.player = Some(player_eid);
        return wasm_host_bridge::dispatch_event(
            mod_adapter_core::mixin_lifter::StandardEventHook::ServerChat,
            ctx,
        );
    }
    false
}

/// Pre-use seam: the answer for one block right-click, as
/// [`LIVE_HOOK_PASS`], [`LIVE_HOOK_CONSUME`] or [`LIVE_HOOK_CANCEL`]. The caller
/// skips every vanilla block/placement family on `Consume` and resyncs the block
/// on `Cancel`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn live_mod_dispatch_block_use_pre(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    block_state: u32,
    held_item: i64,
    hand: u8,
    player_eid: i32,
) -> u8 {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::BlockUse) {
        return LIVE_HOOK_PASS;
    }
    let hooks: Vec<ModBlockUseHook> = {
        let mut registry = mod_block_lifecycle_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.last_dispatch = Some(LiveModHookContext {
            dim,
            pos: (x, y, z),
            block_state,
            held_item,
            hand,
            player_eid,
        });
        registry.block_use.hooks().cloned().collect()
    };
    for hook in &hooks {
        if !mod_block_selector_matches(block_state, &hook.target) {
            continue;
        }
        mod_lifecycle_record_hook_fire(&hook.hook_id);
        return mod_hook_use_verdict(hook.verdict);
    }
    LIVE_HOOK_PASS
}

/// Pre-use seam for the `use_item` family: the answer for one right-click with
/// an item in hand, as [`LIVE_HOOK_PASS`], [`LIVE_HOOK_CONSUME`] or
/// [`LIVE_HOOK_CANCEL`]. The caller runs no vanilla item use on either of the
/// latter two.
pub(crate) fn live_mod_dispatch_item_use_pre(dim: DimId, held_item: i64, hand: u8, player_eid: i32) -> u8 {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::ItemUse) {
        return LIVE_HOOK_PASS;
    }
    let hooks: Vec<ModItemUseHook> = {
        let mut registry = mod_block_lifecycle_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.last_dispatch = Some(LiveModHookContext {
            dim,
            pos: (0, 0, 0),
            block_state: 0,
            held_item,
            hand,
            player_eid,
        });
        registry.item_use.hooks().cloned().collect()
    };
    for hook in &hooks {
        if !mod_item_selector_matches(held_item, &hook.target) {
            continue;
        }
        mod_lifecycle_record_hook_fire(&hook.hook_id);
        return mod_hook_use_verdict(hook.verdict);
    }
    LIVE_HOOK_PASS
}

/// The remainder one consumed `item_id` leaves behind, resolved through
/// [`megu_core::data_map::DataMap::resolve`]: a direct `item` row first, then the
/// highest-precedence `#tag` row the item is a member of.
///
/// One relaxed gate load when no mod registered a remainder. The registry guard
/// is released before the item-tag store is asked, so the two global locks are
/// never held together.
pub fn live_mod_crafting_remainder(item_id: i64) -> Option<LiveCraftRemainder> {
    if !MOD_LIFECYCLE_SEAMS.is_armed(megu_core::ext_gate::ExtSeam::RecipeMatch) {
        return None;
    }
    if item_id <= 0 {
        return None;
    }
    let name = canonical_resource_id(item_to_name(item_id)?);
    // The tag rows the table holds, cloned out so the map guard is dropped
    // before `item_in_tag` takes the tag stores.
    let known_tags: Vec<String> = {
        let registry = mod_block_lifecycle_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry
            .crafting_remainders
            .tag_iter()
            .map(|(key, _)| key.to_string())
            .collect()
    };
    let matching: Vec<String> = known_tags
        .into_iter()
        .filter(|tag| item_in_tag(item_id, tag.as_str()))
        .map(|tag| format!("#{tag}"))
        .collect();
    let tags: Vec<&str> = matching.iter().map(String::as_str).collect();
    let remainder = {
        let registry = mod_block_lifecycle_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.crafting_remainders.resolve(&name, &tags).cloned()
    }?;
    let item = name_to_item(&remainder.remainder)?;
    if item == item_id {
        Some(LiveCraftRemainder::Damage)
    } else {
        Some(LiveCraftRemainder::Replace(item))
    }
}
