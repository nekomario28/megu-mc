// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_hooks_entity.rs ===

// ---------------------------------------------------------------------------
// Universal entity interaction + entity attack hooks.
//
// `play_protocol_combat.rs` owns the vanilla `Sheep.shear`,
// `Cow`/`MushroomCow`/`Goat` `mobInteract`, `MushroomCow.shear` and
// `Player.attack` paths. This section owns everything a mod may add on top of
// them, loader-agnostically:
//
//   * `ModEntityInteractRule` — bounded, data-driven right-click rules. A rule
//     names its entity through a `ModEntitySelector` (registry id or entity
//     tag) and its tool through a `ModToolMatcher` (exact item, item tag, shear
//     tool, empty bucket, any). The three outcomes cover the vanilla
//     interaction families a mod re-implements: `TransformHeldItem` for milk
//     bottle/bucket exchanges, `ShearDrops` for `IShearable`-style drops with
//     optional tool damage, sheared marking and entity conversion, and
//     `CustomEvent` for a callback that only needs the dispatch.
//   * `ModEntityInteractInterceptor` / `ModEntityAttackHook` — the
//     `Pass`/`Consume`/`Cancel` answers Fabric's `UseEntityCallback` and
//     `AttackEntityCallback`, and NeoForge's
//     `PlayerInteractEvent.EntityInteract` and `AttackEntityEvent`, produce;
//     `ModifyDamage` covers a handler that rescales the hit instead of
//     cancelling it.
//
// Every entry point opens with ONE relaxed load of
// `MOD_ENTITY_INTERACT_STATE`: with no rule and no hook registered the vanilla
// path returns immediately and never takes a mutex.
// ---------------------------------------------------------------------------

/// Verdict word: no mod is interested, the vanilla interaction runs.
pub const LIVE_ENTITY_INTERACT_PASS: u8 = 0;
/// Verdict word: a mod consumed the right-click, so no vanilla interaction may
/// run for it.
pub const LIVE_ENTITY_INTERACT_CONSUME: u8 = 1;
/// Verdict word: a mod cancelled the right-click outright.
pub const LIVE_ENTITY_INTERACT_CANCEL: u8 = 2;

/// Verdict word: the attack continues into the vanilla damage formula.
pub const LIVE_ENTITY_ATTACK_PASS: u8 = 0;
/// Verdict word: a mod cancelled the attack before any damage was computed.
pub const LIVE_ENTITY_ATTACK_CANCEL: u8 = 1;

/// Registered right-click rules. Bounded so a hostile or buggy adapter cannot
/// grow the per-interaction scan without limit.
pub const MAX_MOD_ENTITY_INTERACT_RULES: usize = 128;
/// Registered interceptors plus attack hooks, one shared bound.
pub const MAX_MOD_ENTITY_HOOKS: usize = 64;
/// Declared members across every mod entity tag.
pub const MAX_MOD_ENTITY_TAG_MEMBERS: usize = 4096;

/// Which entity a rule or hook is armed for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModEntitySelector {
    /// A namespaced entity type id (`"mymod:fluffy_alpaca"`).
    Entity(String),
    /// An entity tag (`"#c:milkable"`, `"#c:shearable"`).
    Tag(String),
}

/// Which held stack a rule answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModToolMatcher {
    /// Exactly this item id.
    Item(String),
    /// Any item in this item tag.
    Tag(String),
    /// The runtime's shear-tool predicate: vanilla shears plus the common
    /// mod/datapack shear tags a datapack or mod JAR declares.
    ShearTool,
    /// The runtime's empty-bucket predicate.
    EmptyBucket,
    /// Any held stack, including an empty hand.
    Any,
}

/// What a matching rule does with the interaction.
#[derive(Clone, Debug, PartialEq)]
pub enum ModEntityInteractOutcome {
    /// One held item becomes `output_item` — the
    /// `ItemUtils.createFilledResult` shape a milkable or drinkable mob uses.
    TransformHeldItem {
        output_item: String,
        /// Entity-attached sound in the `neutral` source, played before the
        /// exchange.
        sound: Option<String>,
    },
    /// `IShearable`-style drops: `min_count..=max_count` copies of `drop_item`
    /// land in the entity's own dimension, with the optional tool damage,
    /// sheared marking and entity conversion the vanilla shear paths perform.
    ShearDrops {
        drop_item: String,
        min_count: u8,
        max_count: u8,
        /// Entity id the sheared entity becomes — `MushroomCow.shear`'s
        /// mooshroom-to-cow shape.
        convert_to_entity: Option<String>,
        damage_tool: bool,
        /// Refuse the rule once the entity is marked, like `Sheep.shear`'s
        /// `!isSheared()` gate.
        mark_sheared: bool,
        /// Entity-attached sound in the `players` source, played before the
        /// drops.
        sound: Option<String>,
    },
    /// A callback that only needs the dispatch: the `hook_id` fire is recorded
    /// in the callback ledger and the interaction is consumed.
    CustomEvent {
        hook_id: String,
        consume_item: bool,
    },
}

/// One registered right-click rule.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityInteractRule {
    /// Entity the rule answers.
    pub target: ModEntitySelector,
    /// Held stack the rule answers.
    pub tool: ModToolMatcher,
    /// What the rule does when both predicates match.
    pub outcome: ModEntityInteractOutcome,
}

/// What an entity-interaction interceptor answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModInteractVerdict {
    /// The mod observed the interaction and let vanilla handle it.
    Pass,
    /// The mod handled the interaction itself; vanilla must not run.
    Consume,
    /// The mod rejects the interaction outright.
    Cancel,
}

/// What an entity-attack hook answers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModAttackVerdict {
    /// The mod observed the attack and let vanilla handle it.
    Pass,
    /// The mod cancels the hit.
    Cancel,
    /// The damage multiplier the mod applies to the vanilla formula: `1.0`
    /// keeps it, `0.5` halves it, `0.0` makes the hit harmless.
    ModifyDamage(f32),
}

/// One registered interaction interceptor: Fabric's `UseEntityCallback` or
/// NeoForge's `PlayerInteractEvent.EntityInteract`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityInteractInterceptor {
    pub target: ModEntitySelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModInteractVerdict,
}

/// One registered attack hook: Fabric's `AttackEntityCallback` or NeoForge's
/// `AttackEntityEvent`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityAttackHook {
    pub target: ModEntitySelector,
    /// Callback key the dispatch is recorded under.
    pub hook_id: String,
    pub verdict: ModAttackVerdict,
}

/// The registry's state. Built lazily, so a process that never loads a mod
/// never allocates it.
#[derive(Default)]
struct ModEntityInteractRegistry {
    rules: Vec<ModEntityInteractRule>,
    interceptors: Vec<ModEntityInteractInterceptor>,
    attack_hooks: Vec<ModEntityAttackHook>,
    /// Canonical entity tag -> declared member entity ids.
    entity_tags: HashMap<String, Vec<String>>,
    /// `hook_id` -> dispatch count, the callback queue's ledger.
    fires: std::collections::BTreeMap<String, u64>,
}

impl ModEntityInteractRegistry {
    /// The mod-unload contract: every rule, hook and declared tag goes away.
    fn clear(&mut self) {
        self.rules.clear();
        self.interceptors.clear();
        self.attack_hooks.clear();
        self.entity_tags.clear();
        self.fires.clear();
    }
}

/// Lock-free idle gate for both entity hook families. The low 32 bits count
/// registered rules, the high 32 bits count registered interceptors plus attack
/// hooks, so `0` means "this server has nothing modded about entity
/// interactions" and the vanilla paths leave after one relaxed load.
static MOD_ENTITY_INTERACT_STATE: AtomicU64 = AtomicU64::new(0);

/// Low half of [`MOD_ENTITY_INTERACT_STATE`]: the registered-rule count.
const MOD_ENTITY_INTERACT_RULE_BITS: u64 = 0xFFFF_FFFF;

fn mod_entity_interact_registry() -> &'static Mutex<ModEntityInteractRegistry> {
    &server_stores_root().mod_entity_interact_registry
}

/// Republish the idle gate from the live registry contents.
fn mod_entity_interact_publish(registry: &ModEntityInteractRegistry) {
    let rules = (registry.rules.len() as u64) & MOD_ENTITY_INTERACT_RULE_BITS;
    let hooks =
        ((registry.interceptors.len() + registry.attack_hooks.len()) as u64)
            & MOD_ENTITY_INTERACT_RULE_BITS;
    MOD_ENTITY_INTERACT_STATE.store((hooks << 32) | rules, Ordering::Relaxed);
}

/// The gate word: `0` when no mod registered any entity rule or hook. Callers
/// read it with one relaxed load and never touch the registry on a vanilla
/// server.
pub fn mod_entity_interact_pending() -> u64 {
    MOD_ENTITY_INTERACT_STATE.load(Ordering::Relaxed)
}

/// Registry spelling of an id or tag reference: one leading `#` dropped and an
/// absent namespace defaulted to `minecraft:` (`"shears"` ->
/// `"minecraft:shears"`, `"#c:milkable"` -> `"c:milkable"`).
fn canonical_resource_id(id: &str) -> String {
    let bare = id.trim();
    let bare = bare.strip_prefix('#').unwrap_or(bare);
    if bare.contains(':') {
        bare.to_string()
    } else {
        format!("minecraft:{bare}")
    }
}

/// The live entity type's canonical registry name (`"minecraft:sheep"`), or
/// `None` for an id the pinned 1.21.1 table does not carry — a mod-allocated
/// row a dynamic entity registry would have to supply.
fn live_entity_type_name(etype: i64) -> Option<String> {
    entity_spec_by_id(etype).map(|spec| canonical_resource_id(spec.name))
}

/// Members of a datapack `tags/entity_type(s)/*.json` tag, nested `#refs`
/// expanded under the loader's cycle guard. Both directory spellings are asked,
/// one lock at a time.
fn mod_entity_datapack_tag_members(tag: &str) -> Vec<String> {
    let mut members = datapack_tag_members("entity_type", tag);
    members.extend(datapack_tag_members("entity_types", tag));
    members
}

/// `true` when `member` names `etype`: the registry row id, or the type's own
/// canonical name for a row the packed table cannot resolve by name.
fn mod_entity_tag_member_is(member: &str, etype: i64, type_name: Option<&str>) -> bool {
    name_to_etype(member) == Some(etype) || type_name.is_some_and(|name| name == member)
}

/// `true` when `etype` is a member of the entity tag `tag`: the mod-declared
/// member table first, then the datapack `entity_type` tag category. The
/// registry guard is released before the datapack registry is taken, so the two
/// are never held at once.
fn mod_entity_in_tag(etype: i64, tag: &str) -> bool {
    let canonical = canonical_resource_id(tag);
    let declared = {
        let registry = mod_entity_interact_registry()
            .lock_unpoison();
        registry
            .entity_tags
            .get(&canonical)
            .cloned()
            .unwrap_or_default()
    };
    let type_name = live_entity_type_name(etype);
    let type_name = type_name.as_deref();
    if declared
        .iter()
        .any(|member| mod_entity_tag_member_is(member.as_str(), etype, type_name))
    {
        return true;
    }
    mod_entity_datapack_tag_members(&canonical)
        .iter()
        .any(|member| mod_entity_tag_member_is(member.as_str(), etype, type_name))
}

/// `true` when `etype` satisfies `selector`.
fn mod_entity_selector_matches(etype: i64, selector: &ModEntitySelector) -> bool {
    match selector {
        ModEntitySelector::Entity(id) => {
            name_to_etype(id) == Some(etype)
                || live_entity_type_name(etype)
                    .is_some_and(|name| canonical_resource_id(id) == name)
        }
        ModEntitySelector::Tag(tag) => mod_entity_in_tag(etype, tag),
    }
}

/// The live mob with `eid`, cloned out of the world list so the caller never
/// holds `mobs()` while it drops items, plays sounds or converts the entity.
fn live_mod_entity_mob(eid: i32) -> Option<Arc<Mob>> {
    mobs()
        .lock_unpoison().get(eid)
        .cloned()
}

/// The held stack's item id on `hand_slot`, `0` when the slot is empty.
fn mod_entity_held_item(me: &Client, hand_slot: i16) -> i64 {
    me.inv_guard()
        .get(&hand_slot)
        .map(|stack| stack.0)
        .unwrap_or(0)
}

/// Whether the held stack satisfies a rule's tool predicate.
fn mod_entity_tool_matches(tool: &ModToolMatcher, me: &Client, hand_slot: i16) -> bool {
    match tool {
        ModToolMatcher::Any => true,
        ModToolMatcher::Item(id) => {
            let held = mod_entity_held_item(me, hand_slot);
            held > 0 && name_to_item(id) == Some(held)
        }
        ModToolMatcher::Tag(tag) => {
            let held = mod_entity_held_item(me, hand_slot);
            held > 0 && item_in_tag(held, tag)
        }
        ModToolMatcher::ShearTool => is_shear_tool(mod_entity_held_item(me, hand_slot)),
        ModToolMatcher::EmptyBucket => is_empty_bucket_tool(mod_entity_held_item(me, hand_slot)),
    }
}

/// Record one dispatch of `hook_id` in the callback ledger.
fn mod_entity_record_hook_fire(hook_id: &str) {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    *registry.fires.entry(hook_id.to_string()).or_default() += 1;
}

/// Dispatch count for one registered `hook_id`: the callback ledger a host
/// bridge drains after a tick, also read by tests.
pub fn mod_entity_interact_hook_fires(hook_id: &str) -> u64 {
    mod_entity_interact_registry()
        .lock_unpoison()
        .fires
        .get(hook_id)
        .copied()
        .unwrap_or(0)
}

/// Register one right-click rule. Returns `false` when the registry is at
/// [`MAX_MOD_ENTITY_INTERACT_RULES`].
pub fn register_mod_entity_interact_rule(rule: ModEntityInteractRule) -> bool {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    if registry.rules.len() >= MAX_MOD_ENTITY_INTERACT_RULES {
        return false;
    }
    registry.rules.push(rule);
    mod_entity_interact_publish(&registry);
    true
}

/// Remove one previously registered rule. Returns whether it was there.
pub fn unregister_mod_entity_interact_rule(rule: &ModEntityInteractRule) -> bool {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    let Some(index) = registry.rules.iter().position(|armed| armed == rule) else {
        return false;
    };
    registry.rules.remove(index);
    mod_entity_interact_publish(&registry);
    true
}

/// Register one interaction interceptor. Returns `false` when the shared
/// [`MAX_MOD_ENTITY_HOOKS`] bound is reached.
pub fn register_mod_entity_interact_interceptor(interceptor: ModEntityInteractInterceptor) -> bool {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    if registry.interceptors.len() + registry.attack_hooks.len() >= MAX_MOD_ENTITY_HOOKS {
        return false;
    }
    registry.interceptors.push(interceptor);
    mod_entity_interact_publish(&registry);
    true
}

/// Register one attack hook. Returns `false` when the shared
/// [`MAX_MOD_ENTITY_HOOKS`] bound is reached.
pub fn register_mod_entity_attack_hook(hook: ModEntityAttackHook) -> bool {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    if registry.interceptors.len() + registry.attack_hooks.len() >= MAX_MOD_ENTITY_HOOKS {
        return false;
    }
    registry.attack_hooks.push(hook);
    mod_entity_interact_publish(&registry);
    true
}

/// Declare `members` as members of the entity tag `tag` — a mod JAR's
/// `data/<ns>/tags/entity_type(s)/*.json` table, folded in by the loader.
/// The whole table is bounded by [`MAX_MOD_ENTITY_TAG_MEMBERS`]; returns how
/// many members the registry kept.
pub fn register_mod_entity_tag_members(tag: &str, members: &[&str]) -> usize {
    let canonical = canonical_resource_id(tag);
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    let mut kept = 0usize;
    for member in members {
        let total: usize = registry.entity_tags.values().map(|members| members.len()).sum();
        if total >= MAX_MOD_ENTITY_TAG_MEMBERS {
            break;
        }
        let member = canonical_resource_id(member);
        let declared = registry.entity_tags.entry(canonical.clone()).or_default();
        if !declared.contains(&member) {
            declared.push(member);
            kept += 1;
        }
    }
    kept
}

/// Drop every registered rule, interceptor, attack hook and declared entity
/// tag — the mod-unload contract. The idle gate returns to `0`, so the vanilla
/// paths stop paying for the registry.
pub fn clear_mod_entity_interact_registry() {
    let mut registry = mod_entity_interact_registry()
        .lock_unpoison();
    registry.clear();
    mod_entity_interact_publish(&registry);
}

/// Exchange one held item for `output`: the shape `mobInteract` uses when a
/// bucket, bowl or bottle is filled. Extra copies beyond the one the hand
/// consumed go to the player's inventory.
fn mod_entity_exchange_held_item(me: &Client, hand_slot: i16, output: i64) {
    let count = {
        let mut inv = me.inv_guard();
        let Some((held, count, _)) = inv.get(&hand_slot).cloned() else {
            return;
        };
        if count == 0 {
            return;
        }
        if count <= 1 {
            inv.insert(hand_slot, (output, 1, Vec::new()));
        } else {
            inv.insert(hand_slot, (held, count - 1, Vec::new()));
        }
        count
    };
    inventory_slot_resync(me, hand_slot);
    if count > 1 {
        player_give_or_drop_dim(me, (output, 1, Vec::new()));
    }
}

/// Take one stack out of the hand — a `CustomEvent` rule's `consume_item`.
fn mod_entity_consume_held_item(me: &Client, hand_slot: i16) {
    {
        let mut inv = me.inv_guard();
        let Some((held, count, comps)) = inv.get(&hand_slot).cloned() else {
            return;
        };
        if count <= 1 {
            inv.remove(&hand_slot);
        } else {
            inv.insert(hand_slot, (held, count - 1, comps));
        }
    }
    inventory_slot_resync(me, hand_slot);
}

/// `Sheep.shear`'s `!isSheared()` gate, applied only to rules that ask to mark
/// the entity: an already-marked entity refuses the rule instead of dropping
/// twice.
fn mod_entity_already_marked(target: i32, outcome: &ModEntityInteractOutcome) -> bool {
    let ModEntityInteractOutcome::ShearDrops { mark_sheared, .. } = outcome else {
        return false;
    };
    *mark_sheared
        && sheared()
            .contains(&target)
}

/// Run one matched rule. Every world effect lands in the entity's own
/// dimension, never the interacting player's.
fn mod_entity_apply_rule(
    me: &Arc<Client>,
    mob: &Mob,
    hand_slot: i16,
    outcome: &ModEntityInteractOutcome,
) {
    let (mx, my, mz, ..) = *mob.pos.lock_unpoison();
    match outcome {
        ModEntityInteractOutcome::TransformHeldItem { output_item, sound } => {
            let Some(output) = name_to_item(output_item) else {
                return;
            };
            if let Some(sound) = sound {
                broadcast_entity_sound(mob.eid, sound, SOUND_SOURCE_NEUTRAL);
            }
            mod_entity_exchange_held_item(me, hand_slot, output);
        }
        ModEntityInteractOutcome::ShearDrops {
            drop_item,
            min_count,
            max_count,
            convert_to_entity,
            damage_tool,
            mark_sheared,
            sound,
        } => {
            let Some(item) = name_to_item(drop_item) else {
                return;
            };
            if let Some(sound) = sound {
                broadcast_entity_sound(mob.eid, sound, SOUND_SOURCE_PLAYERS);
            }
            let low = u32::from(*min_count);
            let high = u32::from(*max_count).max(low);
            let count = low + world_rng::next_below(high - low + 1);
            for _ in 0..count {
                drop_spawn_scattered(mob.dim, mx, my + 0.5, mz, item, 1, Vec::new(), 0, None, None);
            }
            if *mark_sheared {
                sheared()
                    .insert(mob.eid);
            }
            if *damage_tool {
                damage_inv_slot(me, hand_slot);
                inventory_slot_resync(me, hand_slot);
            }
            if let Some(name) = convert_to_entity {
                if let Some(etype) = name_to_etype(name) {
                    convert_live_mob(mob, mob.dim, etype);
                }
            }
        }
        ModEntityInteractOutcome::CustomEvent {
            hook_id,
            consume_item,
        } => {
            mod_entity_record_hook_fire(hook_id);
            if *consume_item {
                mod_entity_consume_held_item(me, hand_slot);
            }
        }
    }
}

/// Pre-interaction hook: the `UseEntityCallback` /
/// `PlayerInteractEvent.EntityInteract` answer for this entity, as a
/// [`LIVE_ENTITY_INTERACT_PASS`]/[`LIVE_ENTITY_INTERACT_CONSUME`]/
/// [`LIVE_ENTITY_INTERACT_CANCEL`] word. The first interceptor whose selector
/// matches decides, and its dispatch is recorded under the interceptor's
/// `hook_id`.
pub fn live_mod_dispatch_entity_interact_pre(target: i32) -> u8 {
    if mod_entity_interact_pending() == 0 {
        return LIVE_ENTITY_INTERACT_PASS;
    }
    let interceptors = {
        let registry = mod_entity_interact_registry()
            .lock_unpoison();
        registry.interceptors.clone()
    };
    if interceptors.is_empty() {
        return LIVE_ENTITY_INTERACT_PASS;
    }
    let Some(mob) = live_mod_entity_mob(target) else {
        return LIVE_ENTITY_INTERACT_PASS;
    };
    for interceptor in &interceptors {
        if !mod_entity_selector_matches(mob.etype, &interceptor.target) {
            continue;
        }
        mod_entity_record_hook_fire(&interceptor.hook_id);
        return match interceptor.verdict {
            ModInteractVerdict::Pass => LIVE_ENTITY_INTERACT_PASS,
            ModInteractVerdict::Consume => LIVE_ENTITY_INTERACT_CONSUME,
            ModInteractVerdict::Cancel => LIVE_ENTITY_INTERACT_CANCEL,
        };
    }
    LIVE_ENTITY_INTERACT_PASS
}

/// Pre-attack hook: the `AttackEntityCallback` / `AttackEntityEvent` answer for
/// this entity, as a [`LIVE_ENTITY_ATTACK_PASS`]/[`LIVE_ENTITY_ATTACK_CANCEL`]
/// word. The first matching hook decides, and its dispatch is recorded under
/// the hook's `hook_id`.
pub fn live_mod_dispatch_entity_attack_pre(target: i32) -> u8 {
    if mod_entity_interact_pending() == 0 {
        return LIVE_ENTITY_ATTACK_PASS;
    }
    let hooks = {
        let registry = mod_entity_interact_registry()
            .lock_unpoison();
        registry.attack_hooks.clone()
    };
    if hooks.is_empty() {
        return LIVE_ENTITY_ATTACK_PASS;
    }
    let Some(mob) = live_mod_entity_mob(target) else {
        return LIVE_ENTITY_ATTACK_PASS;
    };
    for hook in &hooks {
        if !mod_entity_selector_matches(mob.etype, &hook.target) {
            continue;
        }
        mod_entity_record_hook_fire(&hook.hook_id);
        return match hook.verdict {
            ModAttackVerdict::Pass | ModAttackVerdict::ModifyDamage(_) => LIVE_ENTITY_ATTACK_PASS,
            ModAttackVerdict::Cancel => LIVE_ENTITY_ATTACK_CANCEL,
        };
    }
    LIVE_ENTITY_ATTACK_PASS
}

/// Post-computation attack hook: the matching hook's chance to rescale or
/// cancel the damage the vanilla formula produced. `Some(damage)` applies it,
/// `None` cancels the hit. The dispatch itself was already recorded by
/// [`live_mod_dispatch_entity_attack_pre`].
///
/// Takes the *entity type* rather than the entity id on purpose: the caller
/// already holds the world mob list when it computes the hit, so this hook must
/// not take it again.
pub fn live_mod_entity_attack_damage_pre(etype: i64, damage: f32) -> Option<f32> {
    if mod_entity_interact_pending() == 0 {
        return Some(damage);
    }
    let hooks = {
        let registry = mod_entity_interact_registry()
            .lock_unpoison();
        registry.attack_hooks.clone()
    };
    for hook in &hooks {
        if !mod_entity_selector_matches(etype, &hook.target) {
            continue;
        }
        return match hook.verdict {
            ModAttackVerdict::Pass => Some(damage),
            ModAttackVerdict::Cancel => None,
            ModAttackVerdict::ModifyDamage(scale) => Some(if scale.is_finite() {
                damage * scale.max(0.0)
            } else {
                damage
            }),
        };
    }
    Some(damage)
}

/// Apply the first registered rule that matches this entity and held tool.
/// Returns whether a rule handled the interaction; the caller then skips every
/// vanilla right-click path for it.
pub(crate) fn live_mod_match_entity_interact_rule(
    me: &Arc<Client>,
    target: i32,
    hand_slot: i16,
) -> bool {
    if (mod_entity_interact_pending() & MOD_ENTITY_INTERACT_RULE_BITS) == 0 {
        return false;
    }
    let rules = {
        let registry = mod_entity_interact_registry()
            .lock_unpoison();
        registry.rules.clone()
    };
    let Some(mob) = live_mod_entity_mob(target) else {
        return false;
    };
    for rule in &rules {
        if !mod_entity_selector_matches(mob.etype, &rule.target) {
            continue;
        }
        if mod_entity_already_marked(target, &rule.outcome) {
            continue;
        }
        if !mod_entity_tool_matches(&rule.tool, me, hand_slot) {
            continue;
        }
        mod_entity_apply_rule(me, &mob, hand_slot, &rule.outcome);
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Universal block & item lifecycle hooks.
//
// The block/item half of the surface a mod's gameplay code attaches to. Every
// loader spells these seams differently — a break observer, a right-click
// interceptor, an item-use callback, a crafting-remainder property — but the
// engine-side shape is always the same three answers on a fixed set of dispatch
// points, so the bridge owns them once:
//
//   * `ModBlockBreakHook` / `ModBlockBreakPostHook` — the `block_dig`
//     completion, before the world write and after it.
//   * `ModBlockPlaceHook` / `ModBlockUseHook` / `ModItemUseHook` — the
//     `use_item_on` and `use_item` families.
//   * `ModCraftingRemainderRule` — `Item.Properties.craftRemainder` for modded
//     and datapack items, resolved through
//     `megu_core::data_map::DataMap<CraftRemainderEntry>`.
//
// Each seam is one `ExtGate` held in a single `SeamGateTable`, so an unmodded
// server answers a dispatch point with ONE relaxed `AtomicU32` load: no lock,
// no allocation, no handler walk. The first registration arms the seam and the
// last teardown parks it again, so a reload returns to the same zero-cost path.
//
// Teardown is `clear_mod_block_lifecycle_hooks` (and
// `clear_mod_crafting_remainders` for the remainder table alone). Both take the
// registry guard across the park, so a registration racing a reload either
// happens fully before it or fully after it — never between the empty list and
// the park.
// ---------------------------------------------------------------------------

// === Consolidated from live_mod_bridge_hooks_lifecycle.rs ===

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
    &server_stores_root().mod_block_lifecycle_registry
}

/// Record one dispatch of `hook_id` in the callback ledger. Called after the
/// hook list guard is released, so the two acquisitions never overlap.
fn mod_lifecycle_record_hook_fire(hook_id: &str) {
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
    *registry.fires.entry(hook_id.to_string()).or_default() += 1;
}

/// Dispatch count for one registered `hook_id`: the callback ledger a host
/// bridge drains after a tick, also read by tests.
pub fn mod_block_lifecycle_hook_fires(hook_id: &str) -> u64 {
    mod_block_lifecycle_registry()
        .lock_unpoison()
        .fires
        .get(hook_id)
        .copied()
        .unwrap_or(0)
}

/// Payload of the most recent lifecycle dispatch — the event a host bridge
/// forwards to its loader callback. `None` until a seam fires.
pub(crate) fn mod_block_lifecycle_last_dispatch() -> Option<LiveModHookContext> {
    mod_block_lifecycle_registry()
        .lock_unpoison()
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
        .lock_unpoison();
    registry.block_break.register(priority, hook).is_ok()
}

/// Register one post-break observer at `priority`. Same bound and vocabulary as
/// [`register_mod_block_break_hook`]; an observer never cancels a break.
pub fn register_mod_block_break_post_hook(priority: i32, hook: ModBlockBreakPostHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
    registry.block_break_post.register(priority, hook).is_ok()
}

/// Register one placement hook at `priority` — the veto a protection rule
/// attaches to. Returns `false` at the family bound or for an `Item` selector.
pub fn register_mod_block_place_hook(priority: i32, hook: ModBlockPlaceHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
    registry.block_place.register(priority, hook).is_ok()
}

/// Register one right-click hook at `priority`. Returns `false` at the family
/// bound or for an `Item` selector.
pub fn register_mod_block_use_hook(priority: i32, hook: ModBlockUseHook) -> bool {
    if !mod_hook_selector_allows_blocks(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
    registry.block_use.register(priority, hook).is_ok()
}

/// Register one item-use hook at `priority`. Returns `false` at the family bound
/// or for a `Block` selector.
pub fn register_mod_item_use_hook(priority: i32, hook: ModItemUseHook) -> bool {
    if !mod_hook_selector_allows_items(&hook.target) {
        return false;
    }
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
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
        .lock_unpoison();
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
        .lock_unpoison();
    registry.crafting_remainders.clear();
    let recipe = MOD_LIFECYCLE_SEAMS.gate(megu_core::ext_gate::ExtSeam::RecipeMatch);
    recipe.park_if_stable(recipe.snapshot());
}

/// Drop every block and item lifecycle hook plus the remainder table — the
/// mod-unload contract. Every seam returns to the one-load fast path.
pub fn clear_mod_block_lifecycle_hooks() {
    let mut registry = mod_block_lifecycle_registry()
        .lock_unpoison();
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
                .lock_unpoison();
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
            .lock_unpoison();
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
                .lock_unpoison();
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
            let players = clients().lock_unpoison();
            players.iter().find(|c| c.eid == player_id).cloned()
        };
        match channel {
            ch if ch == lmb_sync::MOD_SYNC_CHANNEL => {
                if let Some(client) = sender {
                    if data.is_empty() {
                        if let Some(probe) = live_mod_sync_root_hash_probe() {
                            let mut sock = client.sock.lock_unpoison();
                            let _ = live_mod_send_payload(&mut sock, ch, &probe);
                        }
                    } else if let Some(msy1) = live_mod_sync_manifest_for_client_probe(Some(data)) {
                        let mut sock = client.sock.lock_unpoison();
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
                        &mut recipient.sock.lock_unpoison(),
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
            .lock_unpoison();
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
            .lock_unpoison();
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
            .lock_unpoison();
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
            .lock_unpoison();
        registry.crafting_remainders.resolve(&name, &tags).cloned()
    }?;
    let item = name_to_item(&remainder.remainder)?;
    if item == item_id {
        Some(LiveCraftRemainder::Damage)
    } else {
        Some(LiveCraftRemainder::Replace(item))
    }
}

// === Consolidated from live_mod_bridge_respawn.rs ===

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
    &server_stores_root().mod_respawn_registry
}

/// Record one dispatch of a respawn `hook_id` in the callback ledger. Called
/// after the registry guard is released, so the two acquisitions never overlap.
fn mod_respawn_record_hook_fire(hook_id: &str) {
    let mut registry = mod_respawn_registry()
        .lock_unpoison();
    *registry.fires.entry(hook_id.to_string()).or_default() += 1;
}

/// Record the point the last `RespawnPoint` dispatch answered.
fn mod_respawn_record_point(point: Option<LiveRespawnPosition>) {
    let mut registry = mod_respawn_registry()
        .lock_unpoison();
    registry.last_point = point;
}

/// Record the position the last `Respawn` dispatch answered.
fn mod_respawn_record_respawn(point: LiveRespawnPosition) {
    let mut registry = mod_respawn_registry()
        .lock_unpoison();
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
        .lock_unpoison();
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
        .lock_unpoison();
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
        .lock_unpoison();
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
        .lock_unpoison();
    registry.roles.clear();
    registry.sync_gates();
}

/// Drop every block-role row `source` registered, returning how many went away
/// — the per-pack reload primitive, so reloading one datapack cannot take
/// another mod's rows with it.
pub fn clear_mod_respawn_block_roles_from(source: &str) -> usize {
    let mut registry = mod_respawn_registry()
        .lock_unpoison();
    let removed = registry.roles.remove_by_source(source);
    registry.sync_gates();
    removed
}

/// Drop every respawn row and hook — the mod-unload contract. Both seams return
/// to the one-load fast path and the ledger starts over.
pub fn clear_mod_respawn_hooks() {
    let mut registry = mod_respawn_registry()
        .lock_unpoison();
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
        .lock_unpoison();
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
            .lock_unpoison();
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
        .lock_unpoison();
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
            .lock_unpoison();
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
            .lock_unpoison();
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
        .lock_unpoison()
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
        .lock_unpoison();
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
        .lock_unpoison()
        .last_dispatch
}

const _: fn() -> Option<LiveModHookContext> = mod_respawn_last_dispatch;

/// The point the most recent `RespawnPoint` dispatch answered, `None` when a
/// hook refused it or before the first dispatch.
pub fn mod_respawn_last_point() -> Option<LiveRespawnPosition> {
    mod_respawn_registry()
        .lock_unpoison()
        .last_point
}

/// The position the most recent `Respawn` dispatch answered.
pub fn mod_respawn_last_respawn() -> Option<LiveRespawnPosition> {
    mod_respawn_registry()
        .lock_unpoison()
        .last_respawn
}
