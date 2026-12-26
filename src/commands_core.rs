use megu_command::item_predicate::{
    ComponentList as ItemPredComponentList, ComponentType as ItemPredComponentType,
    ItemComponentEnv as ItemPredComponentEnv,
};
use megu_core::nbt::NbtString as ItemPredCoreNbtString;
use megu_core::nbt::Tag as ItemPredCoreTag;

fn item_pred_to_core(tag: &ExecTag) -> ItemPredCoreTag {
    match tag {
        ExecTag::End => ItemPredCoreTag::End,
        ExecTag::Byte(v) => ItemPredCoreTag::Byte(*v),
        ExecTag::Short(v) => ItemPredCoreTag::Short(*v),
        ExecTag::Int(v) => ItemPredCoreTag::Int(*v),
        ExecTag::Long(v) => ItemPredCoreTag::Long(*v),
        ExecTag::Float(v) => ItemPredCoreTag::Float(*v),
        ExecTag::Double(v) => ItemPredCoreTag::Double(*v),
        ExecTag::ByteArray(v) => ItemPredCoreTag::ByteArray(v.clone()),
        ExecTag::String(s) => ItemPredCoreTag::String(ItemPredCoreNbtString(s.0.clone())),
        ExecTag::List(kind, items) => ItemPredCoreTag::List(
            *kind,
            items.iter().map(item_pred_to_core).collect(),
        ),
        ExecTag::Compound(fields) => ItemPredCoreTag::Compound(
            fields
                .iter()
                .map(|(k, v)| (ItemPredCoreNbtString(k.0.clone()), item_pred_to_core(v)))
                .collect(),
        ),
        ExecTag::IntArray(v) => ItemPredCoreTag::IntArray(v.clone()),
        ExecTag::LongArray(v) => ItemPredCoreTag::LongArray(v.clone()),
    }
}

fn item_pred_from_core(tag: &ItemPredCoreTag) -> ExecTag {
    match tag {
        ItemPredCoreTag::End => ExecTag::End,
        ItemPredCoreTag::Byte(v) => ExecTag::Byte(*v),
        ItemPredCoreTag::Short(v) => ExecTag::Short(*v),
        ItemPredCoreTag::Int(v) => ExecTag::Int(*v),
        ItemPredCoreTag::Long(v) => ExecTag::Long(*v),
        ItemPredCoreTag::Float(v) => ExecTag::Float(*v),
        ItemPredCoreTag::Double(v) => ExecTag::Double(*v),
        ItemPredCoreTag::ByteArray(v) => ExecTag::ByteArray(v.clone()),
        ItemPredCoreTag::String(s) => ExecTag::String(NbtString(s.0.clone())),
        ItemPredCoreTag::List(kind, items) => ExecTag::List(
            *kind,
            items.iter().map(item_pred_from_core).collect(),
        ),
        ItemPredCoreTag::Compound(fields) => ExecTag::Compound(
            fields
                .iter()
                .map(|(k, v)| (NbtString(k.0.clone()), item_pred_from_core(v)))
                .collect(),
        ),
        ItemPredCoreTag::IntArray(v) => ExecTag::IntArray(v.clone()),
        ItemPredCoreTag::LongArray(v) => ExecTag::LongArray(v.clone()),
    }
}

struct ItemPredicateRootEnv;

impl ItemPredComponentEnv for ItemPredicateRootEnv {
    type PotionEffect = CustomPotionEffect;

    fn parse_snbt(&self, raw: &str) -> Option<ItemPredCoreTag> {
        let mut reader = brigadier::StringReader::new(raw);
        let tag = execute_read_snbt(&mut reader, 0)?;
        if reader.can_read() {
            return None;
        }
        Some(item_pred_to_core(&tag))
    }

    fn render_snbt(&self, tag: &ItemPredCoreTag) -> String {
        execute_tag_snbt(&item_pred_from_core(tag))
    }

    fn write_network_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        crate::nbt::write_network_nbt(&item_pred_from_core(tag)).ok()
    }

    fn has_block_registry(&self) -> bool {
        breg().is_some()
    }

    fn block_state_of(&self, name: &str) -> u32 {
        breg().map(|reg| reg.state_of(name, None)).unwrap_or(0)
    }

    fn block_id_of(&self, state: u32) -> Option<i32> {
        breg().and_then(|reg| reg.block_id_of(state))
    }

    fn component_type(&self, kind: ItemPredComponentType) -> i64 {
        use megu_command::item_predicate::ComponentType::*;
        match kind {
            AttributeModifiers => COMP_ATTRIBUTE_MODIFIERS,
            BaseColor => COMP_BASE_COLOR,
            Bees => COMP_BEES,
            BlockEntityData => COMP_BLOCK_ENTITY_DATA,
            BlockState => COMP_BLOCK_STATE,
            BucketEntityData => COMP_BUCKET_ENTITY_DATA,
            BundleContents => COMP_BUNDLE_CONTENTS,
            ChargedProjectiles => COMP_CHARGED_PROJECTILES,
            Container => COMP_CONTAINER,
            ContainerLoot => COMP_CONTAINER_LOOT,
            CustomData => COMP_CUSTOM_DATA,
            CustomModelData => COMP_CUSTOM_MODEL_DATA,
            CustomName => COMP_CUSTOM_NAME,
            Damage => COMP_DAMAGE,
            DebugStickState => COMP_DEBUG_STICK_STATE,
            DyedColor => COMP_DYED_COLOR,
            Enchantments => COMP_ENCHANTMENTS,
            EnchantmentGlintOverride => COMP_ENCHANTMENT_GLINT_OVERRIDE,
            EntityData => COMP_ENTITY_DATA,
            FireworkExplosion => COMP_FIREWORK_EXPLOSION,
            Fireworks => COMP_FIREWORKS,
            FireResistant => COMP_FIRE_RESISTANT,
            Food => COMP_FOOD,
            HideAdditionalTooltip => COMP_HIDE_ADDITIONAL_TOOLTIP,
            HideTooltip => COMP_HIDE_TOOLTIP,
            Instrument => COMP_INSTRUMENT,
            ItemName => COMP_ITEM_NAME,
            JukeboxPlayable => COMP_JUKEBOX_PLAYABLE,
            LodestoneTracker => COMP_LODESTONE_TRACKER,
            Lore => COMP_LORE,
            MapColor => COMP_MAP_COLOR,
            MapId => COMP_MAP_ID,
            MaxDamage => COMP_MAX_DAMAGE,
            NoteBlockSound => COMP_NOTE_BLOCK_SOUND,
            OminousBottleAmplifier => COMP_OMINOUS_BOTTLE_AMPLIFIER,
            PotionContents => COMP_POTION_CONTENTS,
            Profile => COMP_PROFILE,
            Rarity => COMP_RARITY,
            Recipes => COMP_RECIPES,
            StoredEnchantments => COMP_STORED_ENCHANTMENTS,
            SuspiciousStewEffects => COMP_SUSPICIOUS_STEW_EFFECTS,
            Tool => COMP_TOOL,
            Trim => COMP_TRIM,
            Unbreakable => COMP_UNBREAKABLE,
            WritableBookContent => COMP_WRITABLE_BOOK_CONTENT,
            WrittenBookContent => COMP_WRITTEN_BOOK_CONTENT,
        }
    }

    fn comp_set(&self, comps: &mut ItemPredComponentList, ty: i64, data: Vec<u8>) {
        comp_set(comps, ty, data);
    }

    fn comp_set_varint(&self, comps: &mut ItemPredComponentList, ty: i64, v: i64) {
        comp_set_varint(comps, ty, v);
    }

    fn comp_set_passthrough(
        &self,
        comps: &mut ItemPredComponentList,
        key: &str,
        value: &ItemPredCoreTag,
    ) {
        comp_set_passthrough(comps, key, item_pred_from_core(value));
    }

    fn comp_write_string(&self, out: &mut Vec<u8>, text: &str) {
        comp_write_string(out, text);
    }

    fn enchant_id(&self, name: &str) -> Option<i64> {
        enchant_id(name)
    }

    fn enchantments_get(&self, comps: &ItemPredComponentList) -> Vec<(i64, i64)> {
        enchantments_get(comps)
    }

    fn wm_stored_enchantments_get(&self, comps: &ItemPredComponentList) -> Vec<(i64, i64)> {
        wm_stored_enchantments_get(comps)
    }

    fn enchantments_data(&self, list: &[(i64, i64)], show_tip: bool) -> Vec<u8> {
        enchantments_data(list, show_tip)
    }

    fn name_to_item(&self, name: &str) -> Option<i64> {
        name_to_item(name)
    }

    fn item_stack_max(&self, item: i64, comps: &ItemPredComponentList) -> i64 {
        item_stack_max(item, comps)
    }

    fn item_max_stack_size(&self, name: &str) -> Option<i32> {
        crate::item_max_stack_size(name)
    }

    fn nbt_string(&self, text: &str) -> Vec<u8> {
        nbt_string(text)
    }

    fn json_text(&self, s: &str) -> String {
        json_text(s)
    }

    fn encode_rarity_name(&self, name: &str) -> Option<i64> {
        encode_rarity_name(name)
    }

    fn encode_base_color_name(&self, name: &str) -> Option<i64> {
        encode_base_color_name(name)
    }

    fn encode_attribute_modifiers_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_attribute_modifiers_nbt(&item_pred_from_core(tag))
    }

    fn encode_bundle_contents_nbt(
        &self,
        tag: &ItemPredCoreTag,
        depth: usize,
    ) -> Option<Vec<u8>> {
        encode_bundle_contents_nbt(&item_pred_from_core(tag), depth)
    }

    fn encode_container_nbt(&self, tag: &ItemPredCoreTag, depth: usize) -> Option<Vec<u8>> {
        encode_container_nbt(&item_pred_from_core(tag), depth)
    }

    fn encode_dyed_color_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_dyed_color_nbt(&item_pred_from_core(tag))
    }

    fn jukebox_playable_data(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        jukebox_playable_data(&item_pred_from_core(tag))
    }

    fn encode_instrument_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_instrument_nbt(&item_pred_from_core(tag))
    }

    fn encode_bees_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_bees_nbt(&item_pred_from_core(tag))
    }

    fn encode_trim_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_trim_nbt(&item_pred_from_core(tag))
    }

    fn encode_recipes_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_recipes_nbt(&item_pred_from_core(tag))
    }

    fn encode_firework_explosion_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_firework_explosion_nbt(&item_pred_from_core(tag))
    }

    fn encode_fireworks_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_fireworks_nbt(&item_pred_from_core(tag))
    }

    fn encode_suspicious_stew_effects_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_suspicious_stew_effects_nbt(&item_pred_from_core(tag))
    }

    fn encode_food_nbt(&self, tag: &ItemPredCoreTag, depth: usize) -> Option<Vec<u8>> {
        encode_food_nbt(&item_pred_from_core(tag), depth)
    }

    fn encode_block_state_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_block_state_nbt(&item_pred_from_core(tag))
    }

    fn encode_container_loot_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_container_loot_nbt(&item_pred_from_core(tag))
    }

    fn encode_profile_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_profile_nbt(&item_pred_from_core(tag))
    }

    fn book_content_data(&self, ty: i64, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        book_content_data(ty, &item_pred_from_core(tag))
    }

    fn encode_lodestone_tracker_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_lodestone_tracker_nbt(&item_pred_from_core(tag))
    }

    fn encode_tool_component_nbt(&self, tag: &ItemPredCoreTag) -> Option<Vec<u8>> {
        encode_tool_component_nbt(&item_pred_from_core(tag))
    }

    fn parse_snbt_custom_potion_effect(
        &self,
        tag: &ItemPredCoreTag,
        depth: usize,
        require_id: bool,
    ) -> Option<CustomPotionEffect> {
        parse_snbt_custom_potion_effect(&item_pred_from_core(tag), depth, require_id)
    }

    fn encode_potion_contents_payload(
        &self,
        potion: Option<i64>,
        custom_color: Option<i32>,
        effects: &[CustomPotionEffect],
    ) -> Vec<u8> {
        encode_potion_contents_payload(potion, custom_color, effects)
    }

    fn potion_id(&self, name: &str) -> Option<i64> {
        LIVE_POTIONS
            .iter()
            .position(|&(cand, _)| cand == name)
            .map(|id| id as i64)
    }
}

fn parse_item_comps(arg: &str) -> Comps {
    megu_command::item_predicate::parse_item_comps(arg, &ItemPredicateRootEnv)
}

// /schedule: pending (function, due server-tick) — vanilla keeps
// scheduled functions in world data; persisted in the meta tail.
fn sched_fns() -> &'static Mutex<Vec<(String, u64)>> {
    static S: OnceLock<Mutex<Vec<(String, u64)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}
// entity tags for /tag + selector tag=: keyed "p:<playername>" for
// players (persisted by name) and "e:<eid>" for mobs (persisted by
// mob ordinal, same scheme as sheared — eids are re-issued on load).
fn tags() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    static T: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}
fn tag_orders() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static T: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}
fn record_tag_order_add(key: &str, tag: &str) {
    let mut orders = tag_orders().lock().unwrap_or_else(|e| e.into_inner());
    let list = orders.entry(key.to_owned()).or_default();
    if !list.iter().any(|t| t == tag) {
        list.push(tag.to_owned());
    }
}
fn record_tag_order_remove(key: &str, tag: &str) {
    let mut orders = tag_orders().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = orders.get_mut(key) {
        list.retain(|t| t != tag);
        if list.is_empty() {
            orders.remove(key);
        }
    }
}
fn record_tag_order_set(key: &str, new_list: Vec<String>) {
    let mut orders = tag_orders().lock().unwrap_or_else(|e| e.into_inner());
    if new_list.is_empty() {
        orders.remove(key);
    } else {
        orders.insert(key.to_owned(), new_list);
    }
}
fn ordered_entity_tags(key: &str) -> Vec<String> {
    let set = tags()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
        .unwrap_or_default();
    if set.is_empty() {
        return Vec::new();
    }
    let orders = tag_orders().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(set.len());
    if let Some(list) = orders.get(key) {
        for t in list {
            if set.contains(t) && !out.iter().any(|x| x == t) {
                out.push(t.clone());
            }
        }
    }
    let mut rem: Vec<String> = set.into_iter().filter(|t| !out.iter().any(|x| x == t)).collect();
    rem.sort();
    out.extend(rem);
    out
}

static FORCELOADED: OnceLock<Mutex<HashSet<(i32, i32)>>> = OnceLock::new();
fn forceloaded() -> &'static Mutex<HashSet<(i32, i32)>> {
    FORCELOADED.get_or_init(|| Mutex::new(HashSet::new()))
}

// ---------- block argument parsing ----------

fn state_from_arg(arg: &str) -> Option<u32> {
    #[cfg(feature = "neoforge-events")]
    if let Some(state) = neoforge_block_state(arg) {
        return Some(state);
    }
    // Modded names resolve through the same live mod registries `/fill`
    // consults (`modification_block_state`), so `/setblock` answers every
    // `create:*`/JAR block identically while vanilla names use the block registry.
    if let Some(state) = live_mod_state_for_arg(arg) {
        return Some(state);
    }
    let (name, props) = match arg.split_once('[') {
        Some((n, rest)) => (
            n.trim_start_matches("minecraft:").to_string(),
            rest.trim_end_matches(']').to_string(),
        ),
        None => return name_to_state(arg),
    };
    let name: &str = &name;
    let base = name_to_state(name)?;
    if breg().is_some_and(|reg| redstone_component(reg, base)) {
        return modification_block_state(arg);
    }
    // Generic `[k=v,...]` handling: resolve declared properties straight from
    // the authoritative block registry state table first so doors, trapdoors,
    // pistons, crops, and every other vanilla block match 1.21.1 state IDs.
    if let Some(reg) = breg() {
        let parsed_props: Vec<(String, String)> = props
            .split(',')
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                Some((k.trim().to_string(), v.trim().to_string()))
            })
            .collect();
        if let Some(st) = reg.checked_state(&format!("minecraft:{name}"), &parsed_props) {
            return Some(st);
        }
    }
    let get = |k: &str| -> Option<String> {
        props.split(',').find_map(|kv| {
            kv.trim()
                .strip_prefix(k)
                .and_then(|v| v.strip_prefix('=').map(|s| s.to_string()))
        })
    };
    if name == "piston" || name == "sticky_piston" {
        let lo = if name == "piston" { 2011u32 } else { 1992u32 };
        let fi = get("facing").map(|f| facing_idx(&f)).unwrap_or(0);
        let ext = match get("extended").as_deref() {
            Some("true") => 0,
            _ => 6,
        };
        return Some(lo + ext + fi);
    }
    if name == "piston_head" {
        let fi = get("facing").map(|f| facing_idx(&f)).unwrap_or(0);
        let ty = match get("type").as_deref() {
            Some("sticky") => 1,
            _ => 0,
        };
        return Some(2023 + fi * 4 + ty * 2);
    }
    if name == "wheat" {
        return Some(
            4278 + get("age")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0)
                .min(7),
        );
    }
    if door_base(base).is_some() {
        let mut st = base;
        if let Some(v) = get("open") {
            st = if v == "true" { st & !2 } else { st | 2 };
        }
        if let Some(v) = get("half") {
            st = if v == "upper" { st | 8 } else { st & !8 };
        }
        return Some(st);
    }
    if breg().is_some_and(|reg| reg.name_of(base).ends_with("_trapdoor")) {
        let mut st = base;
        if let Some(v) = get("open") {
            st = breg()?.with_prop(st, "open", &v);
        }
        if let Some(v) = get("facing") {
            st = breg()?.with_prop(st, "facing", &v);
        }
        if let Some(v) = get("half") {
            st = breg()?.with_prop(st, "half", &v);
        }
        if let Some(v) = get("waterlogged") {
            st = breg()?.with_prop(st, "waterlogged", &v);
        }
        return Some(st);
    }
    Some(base)
}

/// Ceiling on the stripped-build default-state table. The version pack names
/// ~1 100 blocks and a modded pack adds to that through
/// `block_registry::MAX_DYNAMIC_MOD_BLOCKS`, so this only catches a swapped or
/// malformed `blocks*.json`: a name past the ceiling is not indexed and answers
/// `None` exactly as an unknown block does.
const MAX_STRIPPED_BLOCK_DEFAULTS: usize = 1 << 16;

/// The default state id of a bare block name, read from the version pack the
/// runtime block registry indexes (`blocks*.json`'s `defaultState` column).
/// `reg.checked_state(name, &[])` stays the only source whenever `breg()` loaded;
/// this derivation answers the same column when the registry is unavailable — a
/// stripped build, or a pack whose auxiliary per-state tables are missing — so
/// the state ids have one owner and no second copy in code.
fn stripped_block_default(name: &str) -> Option<u32> {
    static DEFAULTS: OnceLock<HashMap<String, u32>> = OnceLock::new();
    let defaults = DEFAULTS.get_or_init(|| {
        let path = crate::block_registry::VersionAssetPaths::resolve().blocks;
        let Ok(bytes) = std::fs::read(path) else {
            return HashMap::new();
        };
        let Some(rows) = jparse(&bytes) else {
            return HashMap::new();
        };
        let Some(rows) = rows.as_arr() else {
            return HashMap::new();
        };
        rows.iter()
            .filter_map(|row| {
                Some((
                    crate::json::jstr(row, "name")?,
                    crate::json::jnum(row, "defaultState")? as u32,
                ))
            })
            .take(MAX_STRIPPED_BLOCK_DEFAULTS)
            .collect()
    });
    // `Block.BLOCK_STATE_REGISTRY` id 0 is air in every 1.21.1 world, and a
    // stripped build still has to place it.
    defaults
        .get(name)
        .copied()
        .or_else(|| (name == "air").then_some(0))
}

pub(crate) fn name_to_state(name: &str) -> Option<u32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    match name {
        "growth_lamp" => Some(ST_GROWTH_LAMP),
        // Modded names resolve in the command argument parsers. Reject any
        // remaining namespace here, including a second minecraft: prefix.
        _ if name.contains(':') => None,
        _ => match breg() {
            Some(reg) => reg.checked_state(name, &[]),
            None => stripped_block_default(name),
        },
    }
}

#[cfg(test)]
mod stripped_block_default_tests {
    use super::*;

    #[test]
    fn commands_core_name_to_state_keeps_alias_and_namespace_rules() {
        assert_eq!(name_to_state("growth_lamp"), Some(ST_GROWTH_LAMP));
        assert_eq!(name_to_state("minecraft:growth_lamp"), Some(ST_GROWTH_LAMP));
        assert_eq!(name_to_state("minecraft:minecraft:stone"), None);
        assert_eq!(name_to_state("minecraft:minecraft:growth_lamp"), None);
        assert_eq!(name_to_state("other:stone"), None);
    }

    /// The stripped-build fallback is the version pack's own `defaultState`
    /// column, not a second copy of it: every block the artifact names answers
    /// with the artifact's value, and a tree without the pack answers only the
    /// air id.
    #[test]
    fn commands_core_stripped_block_defaults_read_the_version_pack() {
        assert_eq!(stripped_block_default("air"), Some(0), "air is state 0 always");
        let pack = crate::block_registry::VersionAssetPaths::resolve().blocks;
        let Ok(bytes) = std::fs::read(pack) else {
            assert_eq!(
                stripped_block_default("stone"),
                None,
                "no pack, no derivation"
            );
            return;
        };
        let rows = jparse(&bytes).expect("valid block metadata");
        let rows = rows.as_arr().expect("block metadata array");
        assert!(rows.len() > 1_000, "{} blocks", rows.len());
        for row in rows {
            let name = crate::json::jstr(row, "name").expect("block name");
            let expected = crate::json::jnum(row, "defaultState").expect("default state") as u32;
            assert_eq!(stripped_block_default(&name), Some(expected), "{name}");
        }
        assert_eq!(stripped_block_default("not_a_real_block"), None);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn commands_core_name_to_state_matches_vanilla_registry() {
        let _world = world_guard();
        let reg = breg().expect("complete 1.21.1 block registry");
        for (name, state) in [
            ("air", 0),
            ("stone", 1),
            ("oak_log", 131),
            ("water", 80),
            ("lava", 96),
            ("chest", 2955),
            ("furnace", 4295),
            ("dried_kelp_block", 12787),
            ("command_block", 7912),
            ("trial_spawner", 26644),
            ("vault", 26654),
        ] {
            assert_eq!(name_to_state(name), Some(state), "{name}");
        }
        assert_eq!(name_to_state("not_a_real_block"), None);
        assert_eq!(name_to_state("minecraft:not_a_real_block"), None);

        let bytes = std::fs::read("assets/blocks_1211.json").expect("1.21.1 block metadata");
        let blocks = jparse(&bytes).expect("valid block metadata");
        let blocks = blocks.as_arr().expect("block metadata array");
        assert_eq!(blocks.len(), 1060);
        for block in blocks {
            let name = crate::json::jstr(block, "name").expect("block name");
            let expected =
                crate::json::jnum(block, "defaultState").expect("default state id") as u32;
            let namespaced = format!("minecraft:{name}");
            assert_eq!(reg.checked_state(&namespaced, &[]), Some(expected), "{name}");
            assert_eq!(name_to_state(&name), Some(expected), "{name}");
            assert_eq!(name_to_state(&namespaced), Some(expected), "{namespaced}");
        }
    }
}

// ---------- datapacks (directories and ZIP files under datapacks/) ----------
// Lane P3 extended tag/recipe registries + command stores live in the included
// file (same flat scope — no `mod`, keeping the 44-module layer gate).
include!("datapack.rs");
include!("jar_datapack.rs");
struct Datapack {
    name: String,
    functions: HashMap<String, Vec<String>>,
    load: Vec<Arc<str>>,
    tick: Vec<Arc<str>>,
}
static PACKS: OnceLock<Mutex<Vec<Datapack>>> = OnceLock::new();
fn packs() -> &'static Mutex<Vec<Datapack>> {
    PACKS.get_or_init(|| Mutex::new(Vec::new()))
}

// The extracted worldgen-only pack can be named vanilla without recipes.
static VANILLA_RECIPE_SOURCES: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct DatapackContent {
    vanilla_recipe_sources: bool,
    packs: Vec<Datapack>,
    recipes: Vec<JsonRecipe>,
    recipe_ids: std::collections::BTreeSet<String>,
    smelts: Vec<SmeltRecipe>,
    registry: DatapackRegistry,
    /// `{"id": ..., "required": false}` tag members, deferred until every pack
    /// has contributed — `resolve_optional_tags` drops the unresolved ones.
    optional_tags: Vec<(String, String, String)>,
    loot: HashMap<String, Vec<LootPool>>,
    loot_raw: HashMap<String, String>,
    mob_loot: HashMap<i64, Vec<LootPool>>,
    /// `data/<ns>/item_modifier/*.json` bodies keyed `ns:path`, verbatim. The
    /// owner that evaluates them (and resolves `reference` between them) is
    /// `chest_loot`, so the loader only transports the document; `publish`
    /// hands the whole set over in one call so a `/reload` that drops a file
    /// cannot leave the previous body behind.
    item_modifier_bodies: HashMap<String, String>,
    advancements: HashMap<String, Advancement>,
    advancement_extras: HashMap<String, AdvancementExtras>,
    predicates: HashMap<String, String>,
    /// Recipes whose `type` this port does not model (`mymod:crushing`), kept
    /// verbatim and bounded by `MAX_CUSTOM_RECIPES` — a mod's recipe type is
    /// preserved for whoever consumes it instead of being dropped at load.
    custom_recipes: Vec<CustomRecipeEntry>,
}

/// One `data/<ns>/tags/function/<hook>.json` file's `values` list, parsed with
/// the real JSON reader ([`jparse`]) rather than the `"values"`-split scraping
/// the hook loader used before. Members come back with the same normalization
/// [`DatapackContent::read_tag_entry`] applies: `#other_tag` keeps its `#`
/// prefix, a plain id gains `minecraft:` when it has no namespace, and a
/// `{"id": …, "required": false}` member is dropped here (the optional-member
/// resolver in `resolve_optional_tags` owns that case for the registry).
fn function_tag_values(body: &str) -> Vec<String> {
    let Some(J::Obj(fields)) = jparse(body.as_bytes()) else {
        return Vec::new();
    };
    let Some(J::Arr(items)) = fields
        .iter()
        .find(|(key, _)| key == "values")
        .map(|(_, value)| value)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let (id, required) = match item {
            J::Str(id) => (id.as_str(), true),
            J::Obj(fields) => {
                let mut id = None;
                let mut required = true;
                for (key, value) in fields {
                    match key.as_str() {
                        "id" => {
                            if let J::Str(text) = value {
                                id = Some(text.as_str());
                            }
                        }
                        "required" => required = !matches!(value, J::Num(n) if *n == 0.0),
                        _ => {}
                    }
                }
                match id {
                    Some(id) => (id, required),
                    None => continue,
                }
            }
            _ => continue,
        };
        let id = id.trim();
        if id.is_empty() || !required {
            continue;
        }
        out.push(match id.strip_prefix('#') {
            Some(reference) => format!("#{}", dp_norm_id(reference.trim())),
            None => dp_norm_id(id),
        });
    }
    out
}

/// Vanilla `TagLoader`'s recursive membership walk for one function tag:
/// `#other_tag` members are expanded against the same merged map, and `seen` is
/// the walk path so a `#` cycle terminates at the first repeat instead of
/// recursing forever. Duplicate function ids collapse to one entry, which is
/// what a function tag's `List<CommandFunction>` behaves like when run.
fn expand_function_tag(
    tags: &HashMap<String, Vec<String>>,
    tag: &str,
    seen: &mut Vec<String>,
    out: &mut Vec<Arc<str>>,
) {
    if seen.iter().any(|visited| visited == tag) {
        return;
    }
    let Some(members) = tags.get(tag) else {
        return;
    };
    seen.push(tag.to_owned());
    for member in members {
        match member.strip_prefix('#') {
            Some(nested) => expand_function_tag(tags, nested, seen, out),
            None if out.iter().any(|existing| existing.as_ref() == member.as_str()) => {}
            None => out.push(Arc::from(member.as_str())),
        }
    }
    seen.pop();
}

/// Both `ServerFunctionLibrary` hooks for the loaded pack set. A pack declaring
/// neither tag contributes nothing — vanilla's `ServerFunctionLibrary` treats a
/// missing `load`/`tick` tag as empty rather than as an error.
fn function_hook_lists(tags: &HashMap<String, Vec<String>>) -> (Vec<Arc<str>>, Vec<Arc<str>>) {
    let mut load = Vec::new();
    let mut tick = Vec::new();
    expand_function_tag(tags, "minecraft:load", &mut Vec::new(), &mut load);
    expand_function_tag(tags, "minecraft:tick", &mut Vec::new(), &mut tick);
    (load, tick)
}

impl DatapackContent {
    fn publish(mut self) {
        self.resolve_optional_tags();
        apply_live_mod_loot_underlay_to_content(&mut self);
        // `ServerFunctionLibrary`'s `load`/`tick` hooks are the members of the
        // `minecraft:load`/`minecraft:tick` *tags*, not the union of each pack's
        // own file: `read_tag_entry` already merged every pack's `values` with
        // its `"replace"` semantics, and a `#nested_tag` member may name a tag a
        // later pack defines. Resolve once here, after every pack contributed.
        // The list lands on the first pack because `packs()` flat-maps the hook
        // vectors — a per-pack copy would run every function once per pack.
        if let Some(function_tags) = self.registry.tags.get("function") {
            let (load, tick) = function_hook_lists(function_tags);
            for (index, pack) in self.packs.iter_mut().enumerate() {
                if index == 0 {
                    pack.load = load.clone();
                    pack.tick = tick.clone();
                } else {
                    pack.load.clear();
                    pack.tick.clear();
                }
            }
        }
        // `block`/`item` mirror into the legacy globals consumed elsewhere.
        let block_map = self
            .registry
            .tags
            .get("block")
            .cloned()
            .unwrap_or_default();
        let item_map = self
            .registry
            .tags
            .get("item")
            .cloned()
            .unwrap_or_default();
        // Item modifiers are a reference registry like `predicate/*`: the
        // evaluator that resolves `minecraft:reference` between `item_modifier`
        // files must own the store, so the whole set is published at once,
        // before the lock block below commits the rest of the content.
        chest_loot::publish_item_modifier_bodies(std::mem::take(
            &mut self.item_modifier_bodies,
        ));
        // Registries publish one store per statement: each swap is atomic under
        // its own guard, and no reader takes two registries at once, so holding
        // every guard together bought no reader-side consistency it did not
        // already have while creating the workspace's widest ABBA surface. The
        // tag stores land before the recipe/advancement stores that resolve
        // against them, so a reader that observes the swap sees the facts first.
        {
            let mut store = block_tags().lock().unwrap_or_else(|e| e.into_inner());
            *store = block_map;
        }
        {
            let mut store = item_tags().lock().unwrap_or_else(|e| e.into_inner());
            *store = item_map;
        }
        {
            let mut store = json_recipes().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.recipes;
        }
        {
            let mut store = recipe_ids().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.recipe_ids;
        }
        {
            let mut store = json_smelts().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.smelts;
        }
        {
            let mut store = loot_tables().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.loot;
        }
        {
            let mut store = raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.loot_raw;
        }
        {
            let mut store = mob_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.mob_loot;
        }
        drop_orphaned_advancement_extras(&mut self.advancement_extras, &self.advancements);
        {
            let mut store = advancements().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.advancements;
        }
        {
            let mut store = advancement_extras().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.advancement_extras;
        }
        {
            let mut store = predicates().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.predicates;
        }
        {
            let mut store = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.registry;
        }
        {
            let mut store = packs().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.packs;
        }
        {
            let mut store = custom_recipes().lock().unwrap_or_else(|e| e.into_inner());
            *store = self.custom_recipes;
        }
        VANILLA_RECIPE_SOURCES.store(self.vanilla_recipe_sources, Ordering::Relaxed);
        CONTENT_REVISION.fetch_add(1, Ordering::Release);
        // A content bump can flip a sleeping furnace's smelt/fuel verdict with
        // no slot write, so every registered furnace gets one settle visit. The
        // rebuild runs after the publish guards drop: it takes `furnaces()`
        // itself.
        rebuild_furnace_due_queue();
    }

    fn read_entry(&mut self, pack: &mut Datapack, path: &str, body: &str) {
        let Some(("data", path)) = path.split_once('/') else {
            return;
        };
        let Some((ns, path)) = path.split_once('/') else {
            return;
        };
        let Some((kind, rel)) = path.split_once('/') else {
            return;
        };
        if let "function" | "functions" = kind {
            if let Some(name) = rel.strip_suffix(".mcfunction") {
                pack.functions.insert(
                    format!("{ns}:{name}"),
                    body.lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        .map(str::to_owned)
                        .collect(),
                );
            }
            return;
        }
        let Some(rel) = rel.strip_suffix(".json") else {
            return;
        };
        let key = format!("{ns}:{rel}");
        match kind {
            "tags" => {
                let Some((category, name)) = split_tag_path(rel) else {
                    return;
                };
                if category == "function" {
                    // Function hooks: `read_tag_entry` below merges this file
                    // into the `function` tag registry, `"replace"` included,
                    // and `publish` resolves the `minecraft:load` /
                    // `minecraft:tick` hooks from that merged registry — a
                    // `#nested_tag` member can name a tag a *different* pack
                    // defines, so it cannot be expanded while this pack is the
                    // only one read. A pack's own file still seeds its
                    // `load`/`tick` with its direct members, so the parse log
                    // names what each pack declared.
                    match name {
                        "load" | "tick" => {
                            let members = function_tag_values(body);
                            let dst = if name == "load" {
                                &mut pack.load
                            } else {
                                &mut pack.tick
                            };
                            dst.extend(members.into_iter().map(Arc::from));
                        }
                        _ => {}
                    }
                }
                self.read_tag_entry(&category, &format!("{ns}:{name}"), body);
            }
            "recipe" | "recipes" => {
                self.recipe_ids.insert(key.clone());
                if self.read_extended_recipe(&key, body) {
                    return;
                }
                self.read_recipe(body)
            }
            "loot_table" | "loot_tables" => self.read_loot(key, rel, body),
            "item_modifier" | "item_modifiers" => {
                // `data/<ns>/item_modifier/*.json` is `LootItemFunctions.ROOT_CODEC`
                // territory: the single owner of that codec is `chest_loot`, so
                // the loader records the body and `/item modify` (and
                // `minecraft:reference` inside any modifier) evaluate it there.
                // `note_item_modifier_body` keeps the document verbatim; the
                // wholesale `publish` in this file replaces the set per reload.
                chest_loot::note_item_modifier_body(&key, body);
            }
            "advancement" | "advancements" => self.read_advancement(key, rel, body),
            "predicate" | "predicates" => {
                self.predicates.insert(key, body.to_owned());
            }
            _ => {}
        }
    }

    fn read_recipe(&mut self, body: &str) {
        let mk_ingr = |spec: &str| -> Option<Ingr> {
            if let Some(t) = jstr(spec, "tag") {
                let t = t.trim_start_matches('#');
                Some(Ingr::Tag(if t.contains(':') {
                    t.to_string()
                } else {
                    format!("minecraft:{}", t)
                }))
            } else if let Some(n) = jstr(spec, "item") {
                name_to_item(n.trim_start_matches("minecraft:")).map(Ingr::Item)
            } else {
                jstr(spec, "").and(None)
            } // object-less spec unsupported
        };
        let (out_id, out_cnt) = {
            let rblk = jblock(body, "result");
            let id = rblk
                .and_then(|b| jstr(b, "id"))
                .or_else(|| jstr(body, "result"));
            let cnt = rblk
                .and_then(|b| jnum(b, "count"))
                .or_else(|| jnum(body, "count"))
                .unwrap_or(1)
                .clamp(1, 64) as u8;
            (
                id.and_then(|i| name_to_item(i.trim_start_matches("minecraft:"))),
                cnt,
            )
        };
        let Some(out) = out_id else { return };
        if body.contains("crafting_shaped") {
            let mut rows: Vec<String> = Vec::new();
            if let Some(pa) = jarray(body, "pattern") {
                for m in pa.split('"').skip(1).step_by(2) {
                    if !m.is_empty() {
                        rows.push(m.to_string())
                    }
                }
            }
            let mut key: HashMap<char, Ingr> = HashMap::new();
            if let Some(kb) = jblock(body, "key") {
                let inner = &kb[1..kb.len() - 1];
                for entry in inner.split(',') {
                    let Some(col) = entry.find(':') else { continue };
                    let ch = entry[..col]
                        .trim()
                        .trim_matches('"')
                        .chars()
                        .next()
                        .unwrap_or(' ');
                    let spec = entry[col..].trim();
                    if let Some(ig) = mk_ingr(spec) {
                        key.insert(ch, ig);
                    }
                }
            }
            if !rows.is_empty() {
                self.recipes.push(JsonRecipe {
                    shaped: true,
                    rows,
                    key,
                    ing: Vec::new(),
                    out,
                    out_cnt,
                });
            }
        } else if body.contains("crafting_shapeless") {
            let mut ing: Vec<Ingr> = Vec::new();
            if let Some(ia) = jarray(body, "ingredients") {
                for spec in ia.split('{').skip(1) {
                    if let Some(ig) = mk_ingr(spec) {
                        ing.push(ig)
                    }
                }
                if ing.is_empty() {
                    // bare form: ["minecraft:x","minecraft:y"]
                    for m in ia.split('"').skip(1).step_by(2) {
                        if let Some(i) = name_to_item(m.trim_start_matches("minecraft:")) {
                            ing.push(Ingr::Item(i));
                        }
                    }
                }
            }
            if !ing.is_empty() {
                self.recipes.push(JsonRecipe {
                    shaped: false,
                    rows: Vec::new(),
                    key: HashMap::new(),
                    ing,
                    out,
                    out_cnt,
                });
            }
        } else if ["smelting", "blasting", "smoking", "campfire_cooking"]
            .iter()
            .any(|k| body.contains(k))
        {
            // "ingredient": {"item"|"tag":...} or bare "minecraft:x"
            let ig = jblock(body, "ingredient").and_then(mk_ingr).or_else(|| {
                jstr(body, "ingredient")
                    .and_then(|n| name_to_item(n.trim_start_matches("minecraft:")).map(Ingr::Item))
            });
            if let Some(ig) = ig {
                let xp = jstr(body, "experience")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                self.smelts.push((ig, out, out_cnt, xp));
            }
        }
    }

    fn read_loot(&mut self, key: String, rel: &str, body: &str) {
        // #197: keep the raw JSON even when the bounded pool parser below
        // cannot use it, so generic consumers can look a table up by id.
        self.loot_raw.insert(key.clone(), body.to_owned());
        let mut pools: Vec<LootPool> = Vec::new();
        if let Some(pa) = jarray(body, "pools") {
            for pb in jobjects(pa) {
                let rolls = jnum(pb, "rolls")
                    .or_else(|| jblock(pb, "rolls").and_then(|b| jnum(b, "max")))
                    .unwrap_or(1)
                    .clamp(1, 64) as u8;
                let mut chance = 1.0f32;
                if let Some(ca) = jarray(pb, "conditions") {
                    for cb in jobjects(ca) {
                        if cb.contains("random_chance") {
                            if let Some(c) =
                                jstr(cb, "chance").and_then(|x| x.parse::<f32>().ok())
                            {
                                chance *= c;
                            }
                        }
                    }
                }
                let mut entries: Vec<LootEntry> = Vec::new();
                if let Some(ea) = jarray(pb, "entries") {
                    for eb in jobjects(ea) {
                        if !eb.contains("\"item\"") && !eb.contains("item") {
                            continue;
                        }
                        let Some(n) = jstr(eb, "name") else { continue };
                        let Some(item) = name_to_item(n.trim_start_matches("minecraft:")) else {
                            continue;
                        };
                        let (mut lo, mut hi) = (1u8, 1u8);
                        let mut efuncs: Vec<LootFunc> = Vec::new();
                        if let Some(fa) = jarray(eb, "functions") {
                            for fb in jobjects(fa) {
                                if fb.contains("set_count") {
                                    if let Some(cb) = jblock(fb, "count") {
                                        lo = jnum(cb, "min").unwrap_or(1).clamp(0, 64) as u8;
                                        hi =
                                            jnum(cb, "max").unwrap_or(lo as i64).clamp(0, 64) as u8;
                                    } else if let Some(c) = jnum(fb, "count") {
                                        lo = c.clamp(0, 64) as u8;
                                        hi = lo;
                                    }
                                } else {
                                    efuncs.extend(parse_loot_funcs(fb));
                                }
                            }
                        }
                        entries.push(LootEntry {
                            item,
                            min: lo,
                            max: hi.max(lo),
                            funcs: efuncs,
                        });
                    }
                }
                let pfuncs: Vec<LootFunc> = jarray(pb, "functions")
                    .map(parse_loot_funcs)
                    .unwrap_or_default();
                if !entries.is_empty() {
                    pools.push(LootPool {
                        rolls,
                        chance,
                        entries,
                        funcs: pfuncs,
                    });
                }
            }
        }
        if !pools.is_empty() {
            if let Some(mob) = rel
                .strip_prefix("entities/")
                .and_then(|name| name.rsplit('/').next())
                .and_then(name_to_etype)
            {
                self.mob_loot.insert(
                    mob,
                    pools
                        .iter()
                        .map(|pool| LootPool {
                            rolls: pool.rolls,
                            chance: pool.chance,
                            funcs: pool.funcs.clone(),
                            entries: pool
                                .entries
                                .iter()
                                .map(|entry| LootEntry {
                                    item: entry.item,
                                    min: entry.min,
                                    max: entry.max,
                                    funcs: entry.funcs.clone(),
                                })
                                .collect(),
                        })
                        .collect(),
                );
            }
            self.loot.insert(key, pools);
        }
    }

    fn read_advancement(&mut self, key: String, rel: &str, body: &str) {
        let Some(parsed) = crate::json::jparse(body.as_bytes()) else {
            return;
        };
        let Some(criteria_obj) = parsed.get("criteria") else {
            return;
        };
        let crate::json::J::Obj(criteria_fields) = criteria_obj else {
            return;
        };
        let mut criteria: Vec<(String, String, Option<i64>)> = Vec::new();
        let mut predicates: HashMap<String, crate::json::J> = HashMap::new();
        for (cn, criterion) in criteria_fields {
            let tr = criterion
                .get("trigger")
                .map(|v| v.str().trim_start_matches("minecraft:").to_string())
                .unwrap_or_default();
            let conditions = criterion.get("conditions");
            let want = conditions
                .and_then(|cd| cd.get("entity"))
                .and_then(|en| en.get("type"))
                .and_then(|t| name_to_etype(t.str().trim_start_matches("minecraft:")));
            if let Some(conditions) = conditions {
                predicates.insert(cn.clone(), conditions.clone());
            }
            criteria.push((cn.clone(), tr, want));
        }
        // Vanilla encodes `requirements` as an outer AND of inner OR groups.
        // When absent every criterion is its own group, which degenerates to
        // the historical all-criteria rule.
        let mut requirements: Vec<Vec<String>> = Vec::new();
        if let Some(groups) = parsed.get("requirements").and_then(|v| v.as_arr()) {
            for group in groups {
                let alternatives = group
                    .as_arr()
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| item.str().to_string())
                            .filter(|item| !item.is_empty())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if !alternatives.is_empty() {
                    requirements.push(alternatives);
                }
            }
        }
        let title = parsed
            .get("display")
            .and_then(|d| {
                d.get("title")
                    .and_then(|t| {
                        t.get("text")
                            .map(|x| x.str().to_string())
                            .or_else(|| t.str().is_empty().then(String::new))
                    })
                    .filter(|t| !t.is_empty())
                    .or_else(|| d.get("title").map(|t| t.str().to_string()))
            })
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| rel.to_owned());
        let announce_to_chat = parsed.get("display").is_some_and(|d| {
            !matches!(d.get("announce_to_chat"), Some(crate::json::J::Num(n)) if *n == 0.0)
        });
        // `rewards`: experience points, recipe ids, loot tables, function. Kept
        // typed so the grant path pays exactly what the JSON states.
        let rewards = parsed
            .get("rewards")
            .map(|rewards| AdvancementRewards {
                experience: crate::json::jint(rewards, "experience", 0),
                recipes: rewards
                    .get("recipes")
                    .map(json_id_list)
                    .unwrap_or_default(),
                loot: rewards.get("loot").map(json_id_list).unwrap_or_default(),
                function: rewards
                    .get("function")
                    .map(|function| function.str().to_string())
                    .filter(|function| !function.is_empty()),
            })
            .unwrap_or_default();
        if !criteria.is_empty() {
            self.advancements
                .insert(key.clone(), Advancement { title, criteria });
            self.advancement_extras.insert(
                key,
                AdvancementExtras {
                    requirements,
                    predicates,
                    announce_to_chat: Some(announce_to_chat),
                    rewards,
                },
            );
        }
    }
}

// Zip datapack reader & pack-source state moved to `crate::pack_source`.

/// `(pack-relative path, body)` for every `data/**/*.json|mcfunction` file a
/// directory datapack contributes, the pack's own `data/` tree plus the `data/`
/// tree of every `overlays` directory its `pack.mcmeta` declares for
/// 1.21.1's data format.
///
/// Vanilla `MultiPackResourceManager` treats an applicable overlay as another
/// resource root of the same pack, so an entry list that only walked the pack
/// root could never express an overlay override. Readers that consume this list
/// apply the layering themselves: `DynamicDataRegistries::read_pack_entries`
/// strips the declared prefix and applies declaration order, while
/// `DatapackContent::read_entry` ignores anything that does not start with
/// `data/` (so overlay paths stay inert for the categories whose overlay support
/// is a separate lane).
fn directory_datapack_entries(
    base: &std::path::Path,
    mcmeta: Option<&str>,
) -> Vec<(String, String)> {
    let mut dirs = vec![base.join("data")];
    let rules = PackResourceRules::for_data_pack(mcmeta, DATAPACK_TARGET_PACK_FORMAT);
    dirs.extend(rules.overlays().iter().map(|dir| base.join(dir).join("data")));
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext == "json" || ext == "mcfunction")
            {
                files.push(path);
            }
        }
    }
    files.sort_unstable();
    let mut entries = Vec::new();
    for file in files {
        let Ok(path) = file.strip_prefix(base) else {
            continue;
        };
        if let (Some(path), Ok(body)) = (path.to_str(), std::fs::read_to_string(&file)) {
            entries.push((path.replace('\\', "/"), body));
        }
    }
    entries
}


/// One enabled datapack source reduced to `(relative-path, text)` entries:
/// `data/**/*.json|mcfunction` for directories and every UTF-8 archive member
/// for `.zip` packs. `pack.mcmeta` rides along separately so the DPC1
/// snapshot can record the pack-format verdicts.
struct RawDatapack {
    name: String,
    mcmeta: Option<String>,
    entries: Vec<(String, String)>,
}


/// The `pack.mcmeta` verdicts of the most recent reload, keyed by pack name —
/// on a DPC1 warm hit they come back verbatim from the snapshot.
fn pack_format_verdicts(
) -> &'static Mutex<std::collections::BTreeMap<String, PackFormatVerdict>> {
    static VERDICTS: OnceLock<
        Mutex<std::collections::BTreeMap<String, PackFormatVerdict>>,
    > = OnceLock::new();
    VERDICTS.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

/// Whether the most recent `reload_datapacks` was served by the DPC1 startup
/// cache — the probe the warm-path tests read.
static DPC1_LAST_RELOAD_WARM: AtomicBool = AtomicBool::new(false);

/// `true` for the entries a DPC1 warm reload may skip: `tags/` bodies outside
/// the `function` category. The snapshot already owns their registry state;
/// `tags/function/**` still re-parses because `load`/`tick` hooks are per-pack
/// data the snapshot does not carry.
fn dpc1_warm_entry_cached(path: &str) -> bool {
    let mut parts = path.split('/');
    if parts.next() != Some("data")
        || parts.next().is_none()
        || parts.next() != Some("tags")
    {
        return false;
    }
    parts
        .next()
        .is_some_and(|category| tag_category(category) != "function")
}

/// Feed one `RawDatapack` list through `read_entry` in load order. `warm`
/// skips the entries the DPC1 snapshot already covers; the caller overlays
/// `snapshot.registry` afterwards either way, so both paths publish the same
/// content. Only packs contribute here: the built-in tag maps are a fallback
/// layer, applied by `seed_builtin_tag_fallbacks` after the snapshot lands.
fn parse_raw_datapacks(
    raw_packs: &[RawDatapack],
    content: &mut DatapackContent,
    warm: bool,
) {
    for raw in raw_packs {
        if matches!(raw.name.as_str(), "vanilla" | "vanilla_jar") {
            content.vanilla_recipe_sources |= raw.entries.iter().any(|(path, _)| {
                path.strip_prefix("data/").and_then(|path| path.split_once('/'))
                    .is_some_and(|(_, path)| path.starts_with("recipe/"))
            });
        }
        let mut pack = Datapack {
            name: raw.name.clone(),
            functions: HashMap::new(),
            load: Vec::new(),
            tick: Vec::new(),
        };
        for (path, body) in &raw.entries {
            if warm && dpc1_warm_entry_cached(path) {
                continue;
            }
            content.read_entry(&mut pack, path, body);
        }
        eprintln!(
            "[spine] datapack {}: {} fn, load={:?}, tick={:?}",
            pack.name,
            pack.functions.len(),
            pack.load,
            pack.tick
        );
        content.packs.push(pack);
    }
    // Resolve here, before `dpc1_snapshot_of` moves the registry out: the
    // cached registry then contains only the resolved members, and the second
    // `resolve_optional_tags` inside `publish` is a no-op on both paths.
    content.resolve_optional_tags();
}

/// Extract the cacheable slice of a fully parsed `DatapackContent`: the whole
/// registry is moved out (restored by the caller from the returned snapshot),
/// loot JSON is copied, and pack verdicts + dynamic registries are read
/// straight off the raw inputs.
fn dpc1_snapshot_of(
    content: &mut DatapackContent,
    raw_packs: &[RawDatapack],
) -> Dpc1Snapshot {
    let mut snapshot = Dpc1Snapshot {
        registry: std::mem::take(&mut content.registry),
        loot_json: content.loot_raw.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        // The cache covers recipe files by path, so a warm reload never re-reads them:
        // the retained non-vanilla recipes travel in the snapshot or they would be lost.
        custom_recipes: content.custom_recipes.clone(),
        ..Dpc1Snapshot::default()
    };
    for raw in raw_packs {
        let verdict = raw.mcmeta.as_deref().map_or(
            PackFormatVerdict::Invalid,
            |mcmeta| {
                parse_and_check_pack_mcmeta(
                    mcmeta,
                    DATAPACK_TARGET_PACK_FORMAT,
                    DATAPACK_TARGET_PACK_FORMAT_TUPLE,
                )
                .unwrap_or(PackFormatVerdict::Invalid)
            },
        );
        snapshot.pack_verdicts.insert(raw.name.clone(), verdict);
        // One fold per pack, through the `pack.mcmeta` reader that owns
        // `overlays` + `filter.block` precedence: the dynamic registries then
        // see the same layered entry list vanilla's
        // `MultiPackResourceManager` resolves, and an overlay or a filter can no
        // longer be silently ignored on this path.
        snapshot
            .dynamic
            .read_pack_entries(raw.mcmeta.as_deref(), &raw.entries);
    }
    snapshot
}

static DATAPACK_RELOAD: Mutex<()> = Mutex::new(());

/// Where `/datapack enable <name>` files the pack. `first`/`last` insert at
/// the ends; `before`/`after` fail closed when the anchor pack is not enabled.
enum DatapackPlacement {
    First,
    Last,
    Before(String),
    After(String),
}

#[cfg(test)]
fn load_datapacks() {
    reload_datapacks(std::path::Path::new(DATAPACK_DIRECTORY), None, false).unwrap();
}

fn reload_datapacks(
    base: &std::path::Path,
    change: Option<(&str, bool, DatapackPlacement)>,
    run_load_functions: bool,
) -> Result<usize, String> {
    // Load functions can invoke commands, including another reload. Refuse an
    // overlapping reload while the current one publishes and runs its hooks.
    let _reload = DATAPACK_RELOAD
        .try_lock()
        .map_err(|_| "Datapack reload already in progress")?;
    let mut sources = datapack_sources(base);
    let mut disabled = disabled_datapacks().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((name, enable, _)) = &change {
        if !sources.iter().any(|(candidate, _, _)| candidate == name) {
            return Err(format!("Unknown datapack '{name}'"));
        }
        if *enable && !disabled.remove(*name) {
            return Err(format!("Datapack '{name}' is already enabled"));
        }
        if !*enable && !disabled.insert(name.to_string()) {
            return Err(format!("Datapack '{name}' is already disabled"));
        }
    }
    // #165 — reconcile the explicit enabled-pack order with the set about to
    // load, apply any placement request, then sort the source list so load
    // order (and `list enabled`) matches it. Failing on a bad anchor leaves
    // every store untouched: `disabled` above is still only a local copy.
    {
        let enabled: HashSet<&str> = sources
            .iter()
            .map(|(name, _, _)| name.as_str())
            .filter(|name| !disabled.contains(*name))
            .collect();
        let mut order = datapack_order().lock().unwrap_or_else(|e| e.into_inner());
        order.retain(|name| enabled.contains(name.as_str()));
        for (name, _, _) in &sources {
            if enabled.contains(name.as_str()) && !order.iter().any(|o| o == name) {
                order.push(name.clone());
            }
        }
        if let Some((name, true, placement)) = &change {
            order.retain(|n| n != name);
            match placement {
                DatapackPlacement::First => order.insert(0, name.to_string()),
                DatapackPlacement::Last => order.push(name.to_string()),
                DatapackPlacement::Before(anchor) => {
                    let Some(i) = order.iter().position(|n| n == anchor) else {
                        return Err(format!("Pack '{anchor}' is not enabled"));
                    };
                    order.insert(i, name.to_string());
                }
                DatapackPlacement::After(anchor) => {
                    let Some(i) = order.iter().position(|n| n == anchor) else {
                        return Err(format!("Pack '{anchor}' is not enabled"));
                    };
                    order.insert(i + 1, name.to_string());
                }
            }
        }
        let rank: HashMap<&str, usize> = order
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        sources.sort_by_key(|(name, _, _)| rank.get(name.as_str()).copied().unwrap_or(usize::MAX));
    }
    // Collect every enabled source as raw text entries first. With
    // `MEGU_DATAPACK_CACHE_DIR` set, `dpc1_load_or_build` then serves the
    // covered categories (tags, extended recipes, loot JSON, pack verdicts,
    // dynamic registries) from the DPC1 startup cache on a warm hit; the
    // residual warm parse below re-reads everything else, and a single changed
    // input byte invalidates the digest — so a cache hit can never change the
    // published content, only how it was obtained.
    let mut raw_packs: Vec<RawDatapack> = Vec::new();
    let mut dim_sources = Vec::new();
    for (name, path, zip) in sources {
        if disabled.contains(&name) {
            continue;
        }
        if zip {
            let Some(entries) = zip_datapack_file_entries(&path) else {
                eprintln!(
                    "[spine] rejecting invalid or unsupported datapack {}",
                    path.display()
                );
                continue;
            };
            dim_sources.push(worldgen::DatapackDimensionSource::Entries(
                entries
                    .iter()
                    .filter_map(|(path, body)| {
                        std::str::from_utf8(body)
                            .ok()
                            .map(|body| (path.clone(), body.to_string()))
                    })
                    .collect(),
            ));
            let mcmeta = entries
                .iter()
                .find(|(path, _)| path == "pack.mcmeta")
                .and_then(|(_, body)| std::str::from_utf8(body).ok().map(str::to_owned));
            raw_packs.push(RawDatapack {
                name,
                mcmeta,
                entries: entries
                    .iter()
                    .filter_map(|(path, body)| {
                        std::str::from_utf8(body)
                            .ok()
                            .map(|body| (path.clone(), body.to_owned()))
                    })
                    .collect(),
            });
        } else {
            dim_sources.push(worldgen::DatapackDimensionSource::Directory(
                path.clone(),
            ));
            let mcmeta = std::fs::read_to_string(path.join("pack.mcmeta")).ok();
            raw_packs.push(RawDatapack {
                entries: directory_datapack_entries(&path, mcmeta.as_deref()),
                name,
                mcmeta,
            });
        }
    }
    // An extracted vanilla directory remains authoritative whenever present.
    // Otherwise use the official JAR as the base pack before user packs.
    if let Some(data) = (!base.join("vanilla").is_dir()).then(vanilla_jar_data).flatten() {
        let entries: Vec<(String, String)> = data.entries.iter()
            .filter(|(path, _)| path.ends_with(".json"))
            .filter_map(|(path, body)| std::str::from_utf8(body).ok()
                .map(|body| (path.clone(), body.to_owned())))
            .collect();
        dim_sources.insert(0, worldgen::DatapackDimensionSource::Entries(entries.clone()));
        raw_packs.insert(0, RawDatapack {
            name: "vanilla_jar".into(),
            mcmeta: Some(r#"{"pack":{"pack_format":48,"description":"Official Minecraft 1.21.1 data"}}"#.into()),
            entries,
        });
    }
    let enabled_order: Vec<String> = raw_packs.iter().map(|raw| raw.name.clone()).collect();
    let mut content = DatapackContent::default();
    let cache_dir = dpc1_configured_cache_dir();
    let (snapshot, warm) = dpc1_load_or_build(
        base,
        &enabled_order,
        cache_dir.as_deref(),
        || {
            parse_raw_datapacks(&raw_packs, &mut content, false);
            Ok(dpc1_snapshot_of(&mut content, &raw_packs))
        },
    )?;
    if warm {
        DPC1_LAST_RELOAD_WARM.store(true, Ordering::Relaxed);
        eprintln!("[spine] datapack cache warm reload");
        parse_raw_datapacks(&raw_packs, &mut content, true);
    } else {
        DPC1_LAST_RELOAD_WARM.store(false, Ordering::Relaxed);
    }
    let Dpc1Snapshot {
        registry,
        pack_verdicts,
        dynamic,
        custom_recipes: retained_recipes,
        loot_json: _,
    } = snapshot;
    // The snapshot's registry is the complete one (every pack tag + extended
    // recipe, optional members already resolved): it overlays the parsed
    // staging registry identically on cold and warm reloads. The built-in tag
    // maps then fill in the tags no pack defined, below the pack layer.
    content.registry = registry;
    seed_builtin_tag_fallbacks(&mut content.registry.tags);
    // Same for the retained non-vanilla recipes: the warm path skipped every recipe
    // file, so the snapshot is the only place they can come from.
    content.custom_recipes = retained_recipes;
    *dynamic_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = dynamic;
    *pack_format_verdicts()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = pack_verdicts;
    if let Some((name, true, _)) = change {
        if !content.packs.iter().any(|pack| pack.name == name) {
            return Err(format!("Could not load datapack '{name}'"));
        }
    }
    let count = content.packs.len();
    {
        let mut disabled_packs = disabled_datapacks().lock().unwrap_or_else(|e| e.into_inner());
        content.publish();
        *disabled_packs = disabled;
    }
    // `publish` resolves the `minecraft:load` hook from the merged function-tag
    // registry (nested `#tag` members and `"replace"` included), so the hook
    // list is read back from the published packs rather than from the
    // pre-publish staging copy — on a warm reload the staging copy never re-read
    // the tag files at all.
    let loads: Vec<Arc<str>> = packs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .flat_map(|pack| pack.load.iter().cloned())
        .collect();
    // A recipe type this port does not model (`mymod:crushing`) is retained
    // verbatim rather than dropped, so a pack relying on one shows up in the log
    // with the type it needs a consumer for.
    let custom = custom_recipe_types();
    if !custom.is_empty() {
        eprintln!(
            "[spine] retained {} non-vanilla recipe type(s): {custom:?}",
            custom.len()
        );
    }
    if let Err(error) = worldgen::register_datapack_dimensions(&dim_sources, name_to_state)
    {
        eprintln!("[spine] {error}");
    }
    worldgen::set_datapack_worldgen_fallback(datapack_worldgen_json_bytes);
    let _ = reload_worldgen_registries(base);
    if run_load_functions {
        for function in loads {
            run_function(&function, None, &mut None);
        }
    }
    Ok(count)
}

fn run_datapack_command(args: &[&str]) -> String {
    let base = std::path::Path::new(DATAPACK_DIRECTORY);
    let names: Vec<String> = match args {
        ["list"] | ["list", "enabled"] => packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|p| p.name.clone())
            .collect(),
        ["list", "available"] => {
            let disabled = disabled_datapacks().lock().unwrap_or_else(|e| e.into_inner());
            datapack_sources(base)
                .into_iter()
                .filter_map(|(name, _, _)| disabled.contains(&name).then_some(name))
                .collect()
        }
        [action @ ("enable" | "disable"), name, rest @ ..] => {
            let name = name.strip_prefix("file/").unwrap_or(name);
            let enable = *action == "enable";
            // #165 — `enable` takes an optional placement: first|last
            // (default last) or before|after an already-enabled pack.
            let placement = if !enable {
                if !rest.is_empty() {
                    return "usage: /datapack disable <name>".into();
                }
                DatapackPlacement::Last
            } else {
                match rest {
                    [] | ["last"] => DatapackPlacement::Last,
                    ["first"] => DatapackPlacement::First,
                    ["before", anchor] => DatapackPlacement::Before(
                        anchor.strip_prefix("file/").unwrap_or(anchor).to_owned(),
                    ),
                    ["after", anchor] => DatapackPlacement::After(
                        anchor.strip_prefix("file/").unwrap_or(anchor).to_owned(),
                    ),
                    _ => {
                        return "usage: /datapack enable <name> [first|last|before <existing>|after <existing>]".into()
                    }
                }
            };
            return match reload_datapacks(base, Some((name, enable, placement)), true) {
                Ok(count) => format!(
                    "{} datapack '{name}'. Reloading! ({count} pack(s))",
                    if enable { "Enabled" } else { "Disabled" }
                ),
                Err(error) => error,
            };
        }
        _ => return "usage: /datapack list [enabled|available] | enable <name> [first|last|before <existing>|after <existing>] | disable <name>".into(),
    };
    format!("{} packs: {}", names.len(), names.join(", "))
}

// tiny json helpers for datapack files (no serde — dep-free loader)
fn jstr<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    // value of "key": "..." or bare token
    let rest = body.split(&format!("\"{}\"", key)).nth(1)?;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    if let Some(q) = rest.strip_prefix('"') {
        return Some(&q[..q.find('"')?]);
    }
    Some(rest.split([',', '}', ']']).next()?.trim())
}
fn jnum(body: &str, key: &str) -> Option<i64> {
    let value = jstr(body, key)?;
    value
        .parse::<i64>()
        .ok()
        .or_else(|| value.parse::<f64>().ok().map(|v| v.round() as i64))
}
fn jblock<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    // balanced-brace block after "key":
    let rest = body.split(&format!("\"{}\"", key)).nth(1)?;
    let start = rest.find('{')?;
    let mut d = 0i32;
    for (i, ch) in rest[start..].char_indices() {
        match ch {
            '{' => d += 1,
            '}' => {
                d -= 1;
                if d == 0 {
                    return Some(&rest[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}
// yields each top-level {...} object inside an array body
fn jobjects(arr: &str) -> Vec<&str> {
    let mut v = Vec::new();
    let mut d = 0i32;
    let mut st = 0usize;
    for (i, ch) in arr.char_indices() {
        match ch {
            '{' => {
                if d == 0 {
                    st = i
                }
                d += 1
            }
            '}' => {
                d -= 1;
                if d == 0 {
                    v.push(&arr[st..i + 1])
                }
            }
            _ => {}
        }
    }
    v
}
fn jarray<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let rest = body.split(&format!("\"{}\"", key)).nth(1)?;
    let start = rest.find('[')?;
    let mut d = 0i32;
    for (i, ch) in rest[start..].char_indices() {
        match ch {
            '[' => d += 1,
            ']' => {
                d -= 1;
                if d == 0 {
                    return Some(&rest[start + 1..start + i]);
                }
            }
            _ => {}
        }
    }
    None
}
fn lookup_function(name: &str) -> Option<Vec<String>> {
    let name = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{}", name)
    };
    packs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find_map(|p| p.functions.get(&name).cloned())
}
fn run_function(name: &str, me: Option<Arc<Client>>, s: &mut Option<&Client>) -> usize {
    run_function_depth(name, me, s, 0, None)
}
/// `/function <name> [with] <compound>` argument parsing: the compound's fields
/// become the macro substitutions `$`-prefixed lines consume.
fn function_macro_args(args: &[&str]) -> Result<Option<BTreeMap<String, String>>, String> {
    let text = match args {
        [] => return Ok(None),
        ["with", rest @ ..] => rest.join(" "),
        rest => rest.join(" "),
    };
    let mut reader = brigadier::StringReader::new(&text);
    let Some(tag) = execute_read_snbt(&mut reader, 0) else {
        return Err(format!("Expected macro arguments as a compound, got '{text}'"));
    };
    if reader.can_read() {
        return Err(format!("Unexpected trailing macro arguments '{text}'"));
    }
    macro_arguments_from_tag(&tag)
        .map(Some)
        .map_err(|_| format!("Expected macro arguments as a compound, got '{text}'"))
}

/// `MacroFunction`'s argument map for one resolved compound: every field becomes
/// a `$(name)` substitution, strings verbatim and every other tag in SNBT form.
fn macro_arguments_from_tag(tag: &ExecTag) -> Result<BTreeMap<String, String>, String> {
    let ExecTag::Compound(fields) = tag else {
        return Err("Expected a compound".to_owned());
    };
    let mut out = BTreeMap::new();
    for (name, tag) in fields {
        out.insert(
            String::from_utf16_lossy(&name.0),
            match tag {
                ExecTag::String(s) => String::from_utf16_lossy(&s.0),
                other => execute_tag_snbt(other),
            },
        );
    }
    Ok(out)
}

/// `/function <name> with <source>`: vanilla `FunctionCommand`'s `With`
/// sub-tree accepts a literal compound (`with <compound>`) or one of the three
/// NBT sources — `with block <x> <y> <z> [<path>]`, `with entity <target>
/// [<path>]` and `with storage <id> [<path>]`. The source forms resolve through
/// the `/data` reader (`data_parse_target` → `data_read_root` →
/// `ExecuteNbtPath`), so macro arguments and `/data get` can never disagree
/// about what a path names.
fn function_macro_arguments(
    ctx: &CmdCtx,
    args: &[&str],
) -> Result<Option<BTreeMap<String, String>>, String> {
    const USAGE: &str = "usage: /function <id> [with <compound>|with block <x> <y> <z> [<path>]|with entity <target> [<path>]|with storage <id> [<path>]]";
    let source_form = args.first() == Some(&"with")
        && matches!(args.get(1), Some(&("block" | "entity" | "storage")));
    if !source_form {
        return function_macro_args(args);
    }
    let source = ExecuteSource::new(ctx);
    let (target, rest) = data_parse_target(&source, &args[1..])?;
    let (_, root) = data_read_root(&source, &target)?;
    let resolved = match rest {
        [] => root,
        [path] => {
            let parsed = ExecuteNbtPath::parse(path)?;
            let values: Vec<ExecTag> = parsed
                .get(&root)
                .into_iter()
                .map(|value| value.into_owned())
                .collect();
            // `NbtPathArgument` resolves the path and the command needs exactly
            // one compound: zero is "found no elements", several is ambiguous.
            match values.as_slice() {
                [] => return Err(format!("Found no elements at '{path}'")),
                [value] => value.clone(),
                _ => return Err(format!("Expected a single element at '{path}'")),
            }
        }
        _ => return Err(USAGE.into()),
    };
    macro_arguments_from_tag(&resolved)
        .map(Some)
        .map_err(|_| "Expected the macro arguments to be a compound tag".to_owned())
}
thread_local! {
    /// Remaining `maxCommandChainLength` budget of the live command chain:
    /// the outermost `/function` entry installs the gamerule value and nested
    /// calls share it — one chain, one bounded queue, like vanilla's
    /// `ExecutionContext.commandQueue` cap.
    static COMMAND_CHAIN_BUDGET: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };
}

/// Run `run` under a `maxCommandChainLength` budget: the outermost chain
/// entry installs a fresh budget; nested entries share the caller's and a
/// `.mcfunction` chain can never spin past the gamerule.
fn with_command_chain_budget<T>(run: impl FnOnce() -> T) -> T {
    enum Restore {
        Installed,
        Shared,
    }
    impl std::ops::Drop for Restore {
        fn drop(&mut self) {
            if matches!(self, Restore::Installed) {
                COMMAND_CHAIN_BUDGET.with(|cell| cell.set(None));
            }
        }
    }
    let _restore = COMMAND_CHAIN_BUDGET.with(|cell| {
        if cell.get().is_none() {
            cell.set(Some(gr_max_command_chain_length()));
            Restore::Installed
        } else {
            Restore::Shared
        }
    });
    run()
}

/// Consume one chain command slot; `false` once `maxCommandChainLength` is
/// exhausted. Outside a chain (no installed budget) nothing is counted.
fn command_chain_consume() -> bool {
    COMMAND_CHAIN_BUDGET.with(|cell| match cell.get() {
        None => true,
        Some(0) => false,
        Some(remaining) => {
            cell.set(Some(remaining - 1));
            true
        }
    })
}

fn run_function_depth(
    name: &str,
    me: Option<Arc<Client>>,
    s: &mut Option<&Client>,
    depth: usize,
    macro_args: Option<&BTreeMap<String, String>>,
) -> usize {
    with_command_chain_budget(|| {
        if depth > 16 {
            return 0;
        }
        let Some(lines) = lookup_function(name) else {
            return 0;
        };
        // Vanilla instantiates a macro-bearing function before running it: called
        // without arguments, or with an unbound `$(var)`, the whole call fails and
        // no line runs.
        if lines.iter().any(|line| line.starts_with('$')) {
            let Some(args) = macro_args else {
                return 0;
            };
            let mut expanded = Vec::with_capacity(lines.len());
            for line in &lines {
                expanded.push(if line.starts_with('$') {
                    match expand_mcfunction_macro(line, args) {
                        Ok(line) => line,
                        Err(_) => return 0,
                    }
                } else {
                    line.clone()
                });
            }
            return run_function_lines(&expanded, me, s, depth);
        }
        run_function_lines(&lines, me, s, depth)
    })
}
fn run_function_lines(
    lines: &[String],
    me: Option<Arc<Client>>,
    s: &mut Option<&Client>,
    depth: usize,
) -> usize {
    with_command_chain_budget(|| {
        let mut n = 0;
        for line in lines {
            if !command_chain_consume() {
                // `maxCommandChainLength` exhausted — the chain stops cleanly
                // the way vanilla's bounded commandQueue drops the rest.
                break;
            }
            if let Some(rest) = line.strip_prefix("function ") {
                // `function <name> [with <compound>]` — a nested call may carry its
                // own macro arguments.
                let (inner, compound) = match rest.split_once(" with ") {
                    Some((name, compound)) => (name.trim(), Some(compound.trim())),
                    None => (rest.trim(), None),
                };
                let parsed = match compound {
                    Some(compound) => match function_macro_args(&["with", compound]) {
                        Ok(parsed) => parsed,
                        Err(_) => continue,
                    },
                    None => None,
                };
                n += run_function_depth(inner, me.clone(), s, depth + 1, parsed.as_ref());
            } else {
                run_command(me.as_ref(), &format!("/{}", line), s);
                n += 1;
                // `/return` ends the calling function's remaining lines like
                // Vanilla's discarded frame.
                if *line == "return" || line.starts_with("return ") {
                    break;
                }
            }
        }
        n
    })
}

fn player_command_targets(target: &str, source: Option<&Arc<Client>>) -> Vec<Arc<Client>> {
    let ids: HashSet<i32> = resolve_selector(target, source)
        .into_iter()
        .filter_map(|id| id.parse().ok())
        .collect();
    client_snapshot()
        .into_iter()
        .filter(|c| ids.contains(&c.eid))
        .collect()
}

// ---------------------------------------------------------------- /item (#225)
/// Vanilla 1.21.1 `SlotArgument` names for a player-style entity, mapped to
/// this server's window-0 slot keys. `hotbar.N` (0..8) lands in the hotbar
/// band 36..44 and `inventory.N` (0..26) in the main band 9..35 — the two can
/// never collide — while `container.N` walks the raw `Inventory` index the way
/// Vanilla resolves it on a player (0..8 hotbar, 9..35 main, 36..39 armor in
/// Vanilla order feet→legs→chest→head, 40 offhand).
fn entity_window_slot(spec: &str, held: i16) -> Option<i16> {
    Some(match spec {
        "weapon.mainhand" => 36 + held,
        "weapon.offhand" => 45,
        "armor.head" => 5,
        "armor.chest" => 6,
        "armor.legs" => 7,
        "armor.feet" => 8,
        _ => {
            if let Some(n) = spec
                .strip_prefix("hotbar.")
                .and_then(|v| v.parse::<i16>().ok())
            {
                (0..=8).contains(&n).then_some(36 + n)?
            } else if let Some(n) = spec
                .strip_prefix("inventory.")
                .and_then(|v| v.parse::<i16>().ok())
            {
                (0..=26).contains(&n).then_some(9 + n)?
            } else {
                let n = spec
                    .strip_prefix("container.")
                    .and_then(|v| v.parse::<i16>().ok())?;
                match n {
                    0..=8 => 36 + n,
                    9..=35 => n,
                    36..=39 => 44 - n,
                    40 => 45,
                    _ => return None,
                }
            }
        }
    })
}

// ---------------------------------------------------- chat components (#225)
/// JSON text-component fields that serialize as TAG_Byte flags on the wire.
const COMPONENT_BOOL_KEYS: &[&str] = &[
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
];

/// Convert one parsed JSON value into its wire component tag: strings stay
/// TAG_String, objects become compounds (nested objects and `extra`/`with`
/// arrays recurse), and arrays decode like Vanilla's Gson path — the first
/// element is the base component and the rest append as `extra` siblings.
/// Scalar/non-component input degrades to literal text rather than failing.
fn text_component_tag(value: &J) -> Option<ExecTag> {
    match value {
        J::Str(text) => Some(ExecTag::String(NbtString::text(text))),
        J::Num(n) => Some(ExecTag::String(NbtString::text(&n.to_string()))),
        J::Null => Some(ExecTag::String(NbtString::text(""))),
        J::Obj(fields) => {
            let mut compound = std::collections::BTreeMap::new();
            for (name, field) in fields {
                if matches!(field, J::Null) {
                    continue;
                }
                let tag = if COMPONENT_BOOL_KEYS.contains(&name.as_str()) {
                    let on = match field {
                        J::Num(n) => *n != 0.0,
                        J::Str(s) => s == "true",
                        _ => continue,
                    };
                    ExecTag::Byte(i8::from(on))
                } else {
                    match field {
                        J::Arr(items) => {
                            let mut elements = Vec::new();
                            for item in items {
                                elements.push(text_component_tag(item)?);
                            }
                            exec_tag_homogeneous_list(elements)
                        }
                        _ => text_component_tag(field)?,
                    }
                };
                compound.insert(NbtString::text(name), tag);
            }
            Some(ExecTag::Compound(compound))
        }
        J::Arr(items) => {
            let mut base = match items.first() {
                Some(first) => text_component_tag(first)?,
                None => ExecTag::String(NbtString::text("")),
            };
            let rest: Option<Vec<ExecTag>> =
                items[1..].iter().map(text_component_tag).collect();
            let rest = rest?;
            if rest.is_empty() {
                return Some(base);
            }
            if let ExecTag::String(text) = base {
                let mut compound = std::collections::BTreeMap::new();
                compound.insert(NbtString::text("text"), ExecTag::String(text));
                base = ExecTag::Compound(compound);
            }
            if let ExecTag::Compound(fields) = &mut base {
                let existing =
                    fields.entry(NbtString::text("extra")).or_insert_with(|| {
                        ExecTag::List(0, Vec::new())
                    });
                if let ExecTag::List(kind, elements) = existing {
                    for tag in rest {
                        if *kind == 0 && elements.is_empty() {
                            *kind = tag.id();
                        } else if tag.id() != *kind {
                            // Java NBT lists are homogeneous; a mixed
                            // component list keeps every element under a
                            // singleton compound like NbtOps does.
                            let mut wrapped = Vec::new();
                            for element in std::mem::take(elements) {
                                wrapped.push(exec_tag_wrap(element));
                            }
                            *elements = wrapped;
                            *kind = 10;
                            elements.push(exec_tag_wrap(tag));
                            continue;
                        }
                        elements.push(tag);
                    }
                }
                Some(base)
            } else {
                let mut compound = std::collections::BTreeMap::new();
                compound.insert(
                    NbtString::text("extra"),
                    exec_tag_homogeneous_list(rest),
                );
                Some(ExecTag::Compound(compound))
            }
        }
    }
}

/// Wrap one tag into a singleton compound (`{ "": tag }`) — the escape hatch
/// Java's NbtOps uses to keep a TAG_Compound list homogeneous.
fn exec_tag_wrap(tag: ExecTag) -> ExecTag {
    let mut wrapped = std::collections::BTreeMap::new();
    wrapped.insert(NbtString(Vec::new()), tag);
    ExecTag::Compound(wrapped)
}

/// A TAG_List whose element id is the first element's tag (0 when empty);
/// a heterogeneous set is re-normalized the way `nbt::registry_json_to_nbt`
/// lists are, wrapping non-uniform members into singleton compounds.
fn exec_tag_homogeneous_list(mut elements: Vec<ExecTag>) -> ExecTag {
    let kind = elements.first().map_or(0u8, ExecTag::id);
    if elements.iter().any(|tag| tag.id() != kind) {
        elements = elements.into_iter().map(exec_tag_wrap).collect();
        return ExecTag::List(10, elements);
    }
    ExecTag::List(kind, elements)
}

/// Serialize a `/tellraw`/`/title` JSON text-component argument into the
/// anonymous-NBT form protocol 767 carries: compounds go through
/// `nbt::write_network_nbt`, a literal component becomes a bare TAG_String.
/// Unparseable input degrades to literal text exactly like before.
fn text_component_nbt(input: &str) -> Vec<u8> {
    let Some(value) = jparse(input.as_bytes()) else {
        // The previous flat extractor stays the degradation path: for plain
        // text it emits the identical `{"text":...}` compound, and for
        // malformed JSON it keeps whatever fields it can find.
        return json_component_nbt(input);
    };
    match text_component_tag(&value) {
        Some(tag @ ExecTag::Compound(_)) => {
            nbt::write_network_nbt(&tag).unwrap_or_else(|_| chat_nbt(input))
        }
        Some(ExecTag::String(s)) => s
            .to_utf8()
            .map_or_else(|_| chat_nbt(input), |text| nbt_string(&text)),
        _ => chat_nbt(input),
    }
}

/// Reduce a text component to literal text — a `{"text":...}` object yields
/// its text, a JSON string itself, anything else the raw input. Used where
/// the live model stores plain names (summon `CustomName`).
fn component_literal_text(input: &str) -> String {
    match jparse(input.as_bytes()) {
        Some(value @ J::Obj(_)) => value
            .get("text")
            .map(|t| t.str().to_owned())
            .unwrap_or_else(|| input.to_owned()),
        Some(J::Str(s)) => s,
        _ => input.to_owned(),
    }
}

// ---------------------------------------------------------- /effect (#225)
/// `/effect` with the non-player half of `<targets>` (#225).
/// `run_effect_command` resolves players only; a `m:<eid>` selector result
/// lands here — instant effects act on the mob's health, sustained ones enter
/// the canonical `mob_effects()` table (shared with potions, arrows, `/data`,
/// and `LivingDamagePipeline` Resistance) and reach tracking clients through
/// the same entity-effect / remove-effect packets Vanilla sends.
fn run_effect_command_parity(args: &[&str], me: Option<&Arc<Client>>) -> String {
    let sub = args.first().copied().unwrap_or("");
    let sel = args.get(1).copied().unwrap_or("@s");
    let targets = if sel.starts_with('@') {
        resolve_selector(sel, me)
    } else {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|c| c.name == sel)
            .map(|c| vec![c.eid.to_string()])
            .unwrap_or_default()
    };
    let mob_eids: Vec<i32> = targets
        .iter()
        .filter_map(|t| t.strip_prefix("m:")?.parse().ok())
        .collect();
    // Instant health/damage (5|6) applies through `apply_signed_health_delta`
    // for players too, so the parity path must run even with no mob targets —
    // the shared `run_effect_command` still carries the raw `hp ±=` arms for
    // those ids and is only delegated for every other effect.
    let instant_give = sub == "give"
        && matches!(
            name_to_effect(args.get(2).copied().unwrap_or("")),
            Some(5 | 6)
        );
    if mob_eids.is_empty() && !instant_give {
        return run_effect_command(args, me);
    }
    // Validate exactly like run_effect_command before touching mob state: a
    // rejected command fails for every target, not just the player half.
    match sub {
        "give" => {
            let ename = args.get(2).copied().unwrap_or("");
            let Some(effect) = name_to_effect(ename) else {
                return format!("unknown effect '{ename}'");
            };
            let (secs, infinite) = match args.get(3) {
                None => (30, false),
                Some(&"infinite") => (0, true),
                Some(raw) => match raw.parse::<i32>() {
                    Ok(s) if (1..=1_000_000).contains(&s) => (s, false),
                    _ => return format!("Invalid duration '{raw}'"),
                },
            };
            let amp = match args.get(4) {
                None => 0,
                Some(raw) => match raw.parse::<i32>() {
                    Ok(a) if (0..=255).contains(&a) => a,
                    _ => return format!("Invalid amplifier '{raw}'"),
                },
            };
            let hide = match args.get(5) {
                None => false,
                Some(&"true") => true,
                Some(&"false") => false,
                Some(raw) => return format!("Invalid hideParticles '{raw}'"),
            };
            if args.len() > 6 {
                return "usage: /effect give <targets> <effect> [infinite|<seconds>] [<amplifier>] [<hideParticles>]".into();
            }
            let ticks = if infinite {
                i32::MAX
            } else {
                secs * TICKS_PER_SECOND as i32
            };
            // Drop entries for mobs that no longer exist so the map cannot
            // grow one stale record per summoned-and-killed entity.
            {
                let live: HashSet<i32> = mobs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|m| m.eid)
                    .collect();
                mob_effects()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|eid, _| live.contains(eid));
            }
            let mut touched = 0usize;
            let mut applied: Vec<(i32, Vec<u8>)> = Vec::new();
            for eid in &mob_eids {
                let mob = mobs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|m| m.eid == *eid)
                    .cloned();
                let Some(mob) = mob else { continue };
                // Vanilla `EffectCommands.giveEffect`: only `LivingEntity`
                // targets can receive mob effects (`boat`, `minecart`, etc. are
                // non-living and rejected).
                if !entity_spec_by_id(mob.etype).is_some_and(|s| s.max_health > 0.0) {
                    continue;
                }
                // Vanilla `WitherBoss.canBeAffected` / `EnderDragon.canBeAffected` /
                // `Spider.canBeAffected` / `WitherSkeleton.canBeAffected` /
                // `LivingEntity.canBeAffected` (`#minecraft:undead`).
                if etype_is(mob.etype, "wither") || etype_is(mob.etype, "ender_dragon") {
                    continue;
                }
                if (etype_is(mob.etype, "spider") || etype_is(mob.etype, "cave_spider"))
                    && Some(effect) == name_to_effect("minecraft:poison")
                {
                    continue;
                }
                if etype_is(mob.etype, "wither_skeleton")
                    && Some(effect) == name_to_effect("minecraft:wither")
                {
                    continue;
                }
                if enchantment_targets_undead(mob.etype)
                    && (Some(effect) == name_to_effect("minecraft:poison")
                        || Some(effect) == name_to_effect("minecraft:regeneration"))
                {
                    continue;
                }
                match effect {
                    // `HealOrHarmMobEffect`: `4 << amp` heal / `6 << amp`
                    // `magic` damage, the pair swapped on `#minecraft:undead`
                    // targets (`isInvertedHealAndHarm`) — the same canonical
                    // amount the player and potion paths read.
                    5 | 6 => {
                        let delta = effects::instant_effect_health_delta(
                            effect == 6,
                            amp,
                            enchantment_targets_undead(mob.etype),
                            1.0,
                        );
                        if delta > 0.0 {
                            // `LivingEntity.heal` caps at effective `generic.max_health`
                            // and is a no-op on a dead mob.
                            let max = (attr_effective_of(
                                &format!("e:{}", mob.eid),
                                "generic.max_health",
                            ) as f32)
                                .max(1.0);
                            let mut hp = mob.hp.lock().unwrap_or_else(|e| e.into_inner());
                            if *hp > 0.0 {
                                *hp = (*hp + delta).min(max);
                            }
                        } else {
                            // `hurt(damageSources().magic(), …)`: the mob hurt
                            // window, then shared `LivingDamagePipeline`
                            // (`mob_damage_source_mitigated` — honors
                            // `#minecraft:bypasses_armor`, Resistance,
                            // Protection EPF, and Witch magic resistance).
                            let amount = -delta;
                            if let Some(accepted) = mob_melee_hurt_gate(&mob, amount) {
                                let _ = apply_mob_damage_mitigated(
                                    &mob,
                                    accepted,
                                    &DamageSource::new("magic"),
                                    None,
                                    MobDeathMode::Kill(MobLootCredit::MemoryOnly),
                                );
                            }
                        }
                    }
                    _ => {
                        {
                            let mut store = mob_effects()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let list = store.entry(*eid).or_default();
                            if let Some(existing) =
                                list.iter().find(|e| e.id == effect && e.left > 0)
                            {
                                if amp < existing.amp
                                    || (amp == existing.amp && ticks <= existing.left)
                                {
                                    continue;
                                }
                            }
                            list.retain(|e| e.id != effect);
                            list.push(Eff {
                                id: effect,
                                amp,
                                left: ticks,
                            });
                        }
                        effect_set_particles_hidden(*eid, effect, hide);
                        if Some(effect) == name_to_effect("minecraft:absorption") {
                            let grant = 4.0 * (amp.saturating_add(1) as f32);
                            let mut abs = lk(mob_absorption_amounts());
                            let entry = abs.entry(*eid).or_insert(0.0);
                            if grant > *entry {
                                *entry = grant;
                            }
                        }
                        applied.push((
                            *eid,
                            entity_effect_pkt_flags(
                                *eid,
                                effect,
                                amp,
                                if infinite { -1 } else { ticks },
                                hide,
                            ),
                        ));
                    }
                }
                touched += 1;
            }
            // The player half applies through the shared path; the reply just
            // names the combined touch count Vanilla reports. Instant
            // health/damage (5|6) never reaches `run_effect_command`'s raw
            // `hp ±=` arms: `HealOrHarmMobEffect` on a player heals through
            // `LivingEntity.heal` or hurts through `indirect_magic`, the same
            // `apply_signed_health_delta` the potion path uses.
            let cls = client_snapshot();
            let player_touched = if effect == 5 || effect == 6 {
                let mut count = 0usize;
                for t in &targets {
                    let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else {
                        continue;
                    };
                    count += 1;
                    let delta = effects::instant_effect_health_delta(
                        effect == 6,
                        amp,
                        false,
                        1.0,
                    );
                    apply_signed_health_delta(c, delta);
                }
                count
            } else {
                let _ = run_effect_command(args, me);
                targets
                    .iter()
                    .filter(|t| cls.iter().any(|c| c.eid.to_string() == **t))
                    .count()
            };
            for (eid, pkt) in &applied {
                broadcast_seen(*eid, |_c| (0x76, pkt.clone()));
            }
            let applied_count = player_touched + touched;
            if applied_count == 0 {
                return "Unable to apply effect to any targets (nothing changed)".into();
            }
            record_command_result(applied_count as i32);
            if applied_count == 1 {
                let single_target = targets
                    .first()
                    .and_then(|t| cls.iter().find(|c| c.eid.to_string() == *t).map(|c| c.name.as_str()))
                    .unwrap_or_else(|| args.get(1).copied().unwrap_or(""));
                command_feedback_translate(
                    "commands.effect.give.success.single",
                    vec![
                        ExecTag::String(NbtString::text(args.get(2).copied().unwrap_or(""))),
                        ExecTag::String(NbtString::text(single_target)),
                    ],
                );
            } else if applied_count > 1 {
                command_feedback_translate(
                    "commands.effect.give.success.multiple",
                    vec![
                        ExecTag::String(NbtString::text(args.get(2).copied().unwrap_or(""))),
                        ExecTag::String(NbtString::text(&applied_count.to_string())),
                    ],
                );
            }
            if applied_count == 0 {
                return "Unable to apply this effect (target is either immune to effects, or has something stronger)".into();
            }
            format!("Applied effect to {} target(s)", applied_count)
        }
        "clear" => {
            let ename = args.get(2).copied().unwrap_or("");
            let want: Option<i32> = if ename.is_empty() {
                None
            } else {
                match name_to_effect(ename) {
                    Some(effect) => Some(effect),
                    None => return format!("unknown effect '{ename}'"),
                }
            };
            let mut touched = 0usize;
            for eid in &mob_eids {
                if mobs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .all(|m| m.eid != *eid)
                {
                    continue;
                }
                let gone: Vec<i32> = {
                    let mut store = mob_effects()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let list = store.entry(*eid).or_default();
                    let removed: Vec<i32> = list
                        .iter()
                        .filter(|e| want.map(|w| w == e.id).unwrap_or(true))
                        .map(|e| e.id)
                        .collect();
                    list.retain(|e| want.map(|w| w != e.id).unwrap_or(false));
                    removed
                };
                effect_clear_particles_hidden(*eid, want);
                if gone.is_empty() {
                    continue;
                }
                for id in gone {
                    if Some(id) == name_to_effect("minecraft:absorption") {
                        lk(mob_absorption_amounts()).remove(eid);
                    }
                    if Some(id) == name_to_effect("minecraft:health_boost") {
                        let mob_opt = mobs()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .find(|m| m.eid == *eid)
                            .cloned();
                        if let Some(m) = mob_opt {
                            let max_hp = (attr_effective_of(
                                &format!("e:{}", m.eid),
                                "generic.max_health",
                            ) as f32)
                                .max(1.0);
                            let mut hp = m.hp.lock().unwrap_or_else(|e| e.into_inner());
                            if *hp > max_hp {
                                *hp = max_hp;
                            }
                        }
                    }
                    broadcast_seen(*eid, move |_c| {
                        (0x43, remove_effect_pkt(*eid, id))
                    });
                }
                touched += 1;
            }
            let _ = run_effect_command(args, me);
            let cls = client_snapshot();
            let player_touched = targets
                .iter()
                .filter(|t| cls.iter().any(|c| c.eid.to_string() == **t))
                .count();
            let cleared_count = player_touched + touched;
            if cleared_count == 0 {
                return "Target doesn't have the requested effect".into();
            }
            record_command_result(cleared_count as i32);
            if cleared_count == 1 {
                let single_target = targets
                    .first()
                    .and_then(|t| cls.iter().find(|c| c.eid.to_string() == *t).map(|c| c.name.as_str()))
                    .unwrap_or_else(|| args.get(1).copied().unwrap_or(""));
                if want.is_some() {
                    command_feedback_translate(
                        "commands.effect.clear.specific.success.single",
                        vec![
                            ExecTag::String(NbtString::text(ename)),
                            ExecTag::String(NbtString::text(single_target)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.effect.clear.everything.success.single",
                        vec![ExecTag::String(NbtString::text(single_target))],
                    );
                }
            } else if cleared_count > 1 {
                if want.is_some() {
                    command_feedback_translate(
                        "commands.effect.clear.specific.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(ename)),
                            ExecTag::String(NbtString::text(&cleared_count.to_string())),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.effect.clear.everything.success.multiple",
                        vec![ExecTag::String(NbtString::text(&cleared_count.to_string()))],
                    );
                }
            }
            format!(
                "Cleared effects from {} target(s)",
                cleared_count
            )
        }
        _ => run_effect_command(args, me),
    }
}

// ---------------------------------------------------------- /summon (#225)
/// Merge one `/summon` SNBT compound into a freshly spawned mob — Vanilla's
/// `Entity#load` applied to the live record. Fields with live homes
/// (`Health`, `Pos`, `Motion`, `Air`, `Fire`, `Tags`, equipment) land through
/// the shared `/data` writer; `CustomName` additionally feeds the name-tag
/// store so the metadata packet renders it; `active_effects` feeds the
/// command-effect store; the rest are filed as entity extras (`NoAI`,
/// `Silent`, `Invulnerable`, `PersistenceRequired`, arbitrary keys).
fn summon_apply_mob_nbt(mob: &Arc<Mob>, tag: &ExecTag) {
    let ExecTag::Compound(fields) = tag else {
        return;
    };
    let entity = ExecuteEntity::Mob(mob.clone());
    for (key, value) in fields {
        let Ok(name) = key.to_utf8() else {
            continue;
        };
        match name.as_str() {
            "CustomName" => {
                if let Some(raw) = value
                    .string()
                    .and_then(|s| s.to_utf8().ok())
                {
                    let text = component_literal_text(&raw);
                    mob_custom_names()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(mob.eid, text.clone());
                    broadcast_mob_custom_name(mob.eid, &text);
                }
            }
            "active_effects" => summon_apply_mob_effects(mob.eid, value),
            "Items" if container_vehicle_menu_of(mob.etype).is_some() => {
                if let Ok(slots) = items_nbt_to_stacks(value) {
                    if !slots.is_empty() {
                        chests()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(ContainerKey::Cart(mob.uuid), slots);
                    }
                }
            }
            "Color" if etype_is(mob.etype, "sheep") => {
                if let Some(color) = data_nbt_f64(value) {
                    w1_wool_colors()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(mob.eid, (color as i32 & 0x0f) as u8);
                }
            }
            "ignited" if etype_is(mob.etype, "creeper") => {
                if data_nbt_f64(value).is_some_and(|v| v != 0.0) {
                    ignite_creeper(mob.eid);
                }
            }
            "powered" if etype_is(mob.etype, "creeper") => {
                if data_nbt_f64(value).is_some_and(|v| v != 0.0) {
                    creeper_set_powered(mob.eid);
                    broadcast_mob_meta(mob.eid, 17, MetaValue::Boolean(true));
                }
            }
            "Fuse" if etype_is(mob.etype, "creeper") => {
                if let Some(fuse) = data_nbt_f64(value) {
                    set_creeper_fuse_limit(mob.eid, (fuse.round() as i64).clamp(0, 32_767) as u64);
                }
            }
            "DrownedConversionTime" if etype_any(mob.etype, &["zombie", "husk"]) => {
                if let Some(ticks) = data_nbt_f64(value) {
                    let ticks = ticks.round() as i64;
                    if ticks > 0 {
                        set_zombie_drown_conversion_ticks(
                            mob.eid,
                            ticks.min(i64::from(u32::MAX)) as u32,
                        );
                    }
                }
            }
            "StrayConversionTime" if etype_is(mob.etype, "skeleton") => {
                if let Some(ticks) = data_nbt_f64(value) {
                    let ticks = ticks.round() as i64;
                    if ticks > 0 {
                        set_skeleton_stray_conversion_ticks(
                            mob.eid,
                            ticks.min(i64::from(u32::MAX)) as u32,
                        );
                    }
                }
            }
            "TimeInOverworld" if etype_any(mob.etype, &["piglin", "piglin_brute", "hoglin"]) => {
                if let Some(ticks) = data_nbt_f64(value) {
                    let ticks = (ticks.round() as i64).clamp(0, u16::MAX as i64) as u16;
                    let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
                    let entry = states
                        .entry(mob.eid)
                        .or_insert_with(|| LiveMobState::new(mob.etype));
                    if let Some(behavior) = entry.behavior.as_mut() {
                        behavior.set_time_in_overworld(ticks);
                    }
                }
            }
            "IsImmuneToZombification"
                if etype_any(mob.etype, &["piglin", "piglin_brute", "hoglin"]) =>
            {
                if let Some(flag) = data_nbt_f64(value) {
                    let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
                    let entry = states
                        .entry(mob.eid)
                        .or_insert_with(|| LiveMobState::new(mob.etype));
                    if let Some(behavior) = entry.behavior.as_mut() {
                        behavior.set_immune_to_zombification(flag != 0.0);
                    }
                }
            }
            "Owner" => {
                let resolved_uuid: Option<[u8; 16]> = match value {
                    ExecTag::IntArray(words) if words.len() == 4 => {
                        let mut uuid = [0u8; 16];
                        for (i, w) in words.iter().enumerate() {
                            uuid[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
                        }
                        Some(uuid)
                    }
                    ExecTag::String(s) => s.to_utf8().ok().and_then(|name| {
                        let online = clients()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .find(|c| c.name == name)
                            .map(|c| c.uuid);
                        online.or_else(|| {
                            let clean: String = name.chars().filter(|c| *c != '-').collect();
                            if clean.len() == 32 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
                                let mut out = [0u8; 16];
                                for i in 0..16 {
                                    out[i] = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16).ok()?;
                                }
                                Some(out)
                            } else {
                                let mut out = generation_math::md5(
                                    format!("OfflinePlayer:{name}").as_bytes(),
                                );
                                out[6] = (out[6] & 0x0f) | 0x30;
                                out[8] = (out[8] & 0x3f) | 0x80;
                                Some(out)
                            }
                        })
                    }),
                    _ => None,
                };
                if let Some(uuid) = resolved_uuid {
                    if etype_any(mob.etype, &["wolf", "cat", "parrot"]) {
                        let mut states =
                            live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
                        let state = states
                            .entry(mob.eid)
                            .or_insert_with(|| LiveMobState::new(mob.etype));
                        if let Some(
                            MobBehaviorState::Wolf(pet)
                            | MobBehaviorState::Cat(pet)
                            | MobBehaviorState::Parrot(pet),
                        ) = &mut state.behavior
                        {
                            pet.owner = Some(uuid);
                        }
                    }
                }
            }
            "Sitting" => {
                if let Some(val) = data_nbt_f64(value) {
                    if etype_any(mob.etype, &["wolf", "cat", "parrot"]) {
                        let mut states =
                            live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
                        let state = states
                            .entry(mob.eid)
                            .or_insert_with(|| LiveMobState::new(mob.etype));
                        if let Some(
                            MobBehaviorState::Wolf(pet)
                            | MobBehaviorState::Cat(pet)
                            | MobBehaviorState::Parrot(pet),
                        ) = &mut state.behavior
                        {
                            pet.sitting = val != 0.0;
                        }
                    }
                }
            }
            _ => {}
        }
        data_apply_entity_field(&entity, &name, value);
    }
    // Vanilla `/summon minecraft:wither` defaults `Invul` to 0 (only soul-sand
    // construction invokes `makeInvulnerable()` with 220 ticks).
    if etype_is(mob.etype, "wither") {
        let invul = tag
            .get("Invul")
            .and_then(data_nbt_f64)
            .map(|v| (v.round() as i64).clamp(0, i64::from(u16::MAX)) as u16)
            .unwrap_or(0);
        let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
        let entry = states
            .entry(mob.eid)
            .or_insert_with(|| LiveMobState::new(mob.etype));
        if let Some(MobBehaviorState::Wither(wither)) = &mut entry.behavior {
            wither.spawn_ticks = invul;
            wither.hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
        }
    }
    if etype_is(mob.etype, "villager")
        && (tag.get("VillagerData").is_some()
            || tag.get("Offers").is_some()
            || tag.get("Xp").is_some())
    {
        summon_apply_villager_nbt(mob, tag);
    }
    if etype_is(mob.etype, "bogged") {
        if let Some(v) = tag.get("sheared").and_then(data_nbt_f64) {
            set_bogged_sheared(mob.eid, v != 0.0);
        }
    }
    if let Some(kind) = equine_kind_of(mob.etype) {
        let tamed = tag
            .get("Tame")
            .and_then(data_nbt_f64)
            .is_some_and(|v| v != 0.0);
        if tamed {
            let mut states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let state = states.entry(mob.eid).or_insert_with(|| {
                let roll = || f64::from(world_rng::next_below(10_000)) / 10_000.0;
                NativeUtilityState::Equine(EquineState::spawned(
                    kind,
                    [roll(), roll(), roll()],
                    [roll(), roll(), roll()],
                    [roll(), roll()],
                ))
            });
            if let NativeUtilityState::Equine(equine) = state {
                equine.tamed = true;
            }
        }
    }
}

/// Parse `VillagerData`, `Xp`, and `Offers.Recipes` from a `/summon villager`
/// SNBT compound and register the live `Villager` merchant record.
fn summon_apply_villager_nbt(mob: &Arc<Mob>, tag: &ExecTag) {
    let mut profession = VillagerProfession::None;
    let mut level: i32 = 1;
    if let Some(vdata) = tag.get("VillagerData") {
        if let Some(raw_prof) = vdata
            .get("profession")
            .and_then(ExecTag::string)
            .and_then(|s| s.to_utf8().ok())
        {
            if let Some(parsed) = VillagerProfession::from_id(&raw_prof) {
                profession = parsed;
            }
        }
        if let Some(lvl) = vdata.get("level").and_then(data_nbt_f64) {
            level = (lvl as i32).clamp(1, 5);
        }
    }
    let level_min_xp = match level {
        ..=1 => 0,
        2 => 10,
        3 => 70,
        4 => 150,
        _ => 250,
    };
    let villager_xp = tag
        .get("Xp")
        .and_then(data_nbt_f64)
        .map(|v| (v as i32).max(0))
        .unwrap_or(level_min_xp);

    let parse_item_cost = |entry: &ExecTag| -> Option<ItemCost> {
        let id = entry
            .get("id")
            .and_then(ExecTag::string)
            .and_then(|s| s.to_utf8().ok())?;
        let item = name_to_item(&id)?;
        let count = entry
            .get("count")
            .or_else(|| entry.get("Count"))
            .and_then(data_nbt_f64)
            .map_or(1, |v| (v as i32).clamp(1, 64));
        Some(ItemCost {
            item,
            count,
            components: Vec::new(),
        })
    };

    let mut offers = Vec::new();
    if let Some(recipes) = tag
        .get("Offers")
        .and_then(|o| o.get("Recipes"))
        .and_then(ExecTag::list)
    {
        for rec in recipes {
            let Some(cost_a) = rec.get("buy").and_then(parse_item_cost) else {
                continue;
            };
            let cost_b = rec.get("buyB").and_then(parse_item_cost);
            let Some(sell_cost) = rec.get("sell").and_then(parse_item_cost) else {
                continue;
            };
            let result: Stack = (sell_cost.item, sell_cost.count.clamp(1, 64) as u8, Vec::new());
            let uses = rec
                .get("uses")
                .and_then(data_nbt_f64)
                .map_or(0, |v| (v as i32).max(0));
            let max_uses = rec
                .get("maxUses")
                .and_then(data_nbt_f64)
                .map_or(12, |v| (v as i32).max(1));
            let xp_reward = rec
                .get("xp")
                .and_then(data_nbt_f64)
                .map_or(1, |v| (v as i32).max(0));
            let price_multiplier = rec
                .get("priceMultiplier")
                .and_then(data_nbt_f64)
                .map_or(0.05, |v| v as f32);
            let demand = rec
                .get("demand")
                .and_then(data_nbt_f64)
                .map_or(0, |v| v as i32);
            let special_price_diff = rec
                .get("specialPrice")
                .and_then(data_nbt_f64)
                .map_or(0, |v| v as i32);
            offers.push(MerchantOffer {
                cost_a,
                cost_b,
                result,
                uses,
                max_uses,
                xp_reward,
                price_multiplier,
                demand,
                special_price_diff,
            });
        }
    }

    let mut villager = Villager::new(mob.uuid, profession);
    villager.villager_xp = villager_xp;
    villager.offers = offers;
    live_villagers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(mob.eid, villager);
}

/// Recursively spawn and mount `Passengers` entries from a `/summon` NBT
/// compound onto `vehicle_eid`, matching Vanilla `EntityType.loadEntityRecursive`.
fn summon_spawn_passengers(
    vehicle_eid: i32,
    vehicle_etype: i64,
    dim: DimId,
    pos: (f64, f64, f64),
    passengers: &[ExecTag],
) {
    let kind = match entity_spec_by_id(vehicle_etype).map(|s| s.name) {
        Some("minecraft:pig") => VehicleKind::Pig,
        Some("minecraft:strider") => VehicleKind::Strider,
        Some("minecraft:camel") => VehicleKind::Camel,
        Some("minecraft:donkey") => VehicleKind::Donkey,
        Some("minecraft:mule") => VehicleKind::Mule,
        Some("minecraft:llama" | "minecraft:trader_llama") => VehicleKind::Llama,
        Some("minecraft:minecart") => VehicleKind::Minecart,
        Some(n) if n.ends_with("_chest_boat") => VehicleKind::ChestBoat,
        Some(n) if n.ends_with("_boat") => VehicleKind::Boat,
        _ => VehicleKind::Horse,
    };
    let (vx, vy, vz) = pos;
    for passenger in passengers {
        let Some(id_str) = passenger
            .get("id")
            .and_then(ExecTag::string)
            .and_then(|s| s.to_utf8().ok())
        else {
            continue;
        };
        let Some(p_etype) = name_to_etype(id_str.trim_start_matches("minecraft:")) else {
            continue;
        };
        let Some(p_mob) = spawn_live_mob_canonical(CanonicalMobSpawn {
            etype: p_etype,
            dim,
            pos: (vx, vy, vz, 0.0, 0.0),
            hp: None,
            slime_size: None,
            nbt: Some(passenger),
            broadcast: true,
            register_despawn: false,
        }) else {
            continue;
        };
        let seat_opt = {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.registry.register_vehicle(vehicle_eid, kind, [vx, vy, vz]);
            live.registry.register_rider(p_mob.eid, [vx, vy, vz]);
            if live.registry.mount(vehicle_eid, p_mob.eid).is_ok() {
                Some(live.registry.passengers_of(vehicle_eid).len().saturating_sub(1))
            } else {
                None
            }
        };
        if let Some(seat) = seat_opt {
            let off = kind.seat_offset(seat);
            {
                let mut mp = p_mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                mp.0 = vx + off[0];
                mp.1 = vy + off[1];
                mp.2 = vz + off[2];
            }
            let packet = mounts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registry
                .encode_set_passengers(vehicle_eid);
            broadcast_seen(vehicle_eid, |_c| (0x5f, packet.clone()));
        }
        if let Some(ExecTag::List(_, sub)) = passenger.get("Passengers") {
            summon_spawn_passengers(p_mob.eid, p_etype, dim, pos, sub);
        }
    }
}

/// The `active_effects` list of a summon compound — Vanilla writes
/// `{id:"minecraft:x", amplifier:N, duration:N}` per entry; a negative or
/// missing duration stores the never-expiring sentinel like `infinite`.
fn summon_apply_mob_effects(eid: i32, value: &ExecTag) {
    let Some(entries) = value.list() else {
        return;
    };
    let mut parsed = Vec::new();
    for entry in entries {
        let Some(name) = entry
            .get("id")
            .and_then(ExecTag::string)
            .and_then(|s| s.to_utf8().ok())
        else {
            continue;
        };
        let Some(id) = name_to_effect(&name) else {
            continue;
        };
        let amp = entry
            .get("amplifier")
            .and_then(data_nbt_f64)
            .unwrap_or(0.0) as i32;
        let left = entry
            .get("duration")
            .and_then(data_nbt_f64)
            .map(|v| v as i32)
            .filter(|v| *v >= 0)
            .unwrap_or(i32::MAX);
        parsed.push(Eff { id, amp, left });
    }
    if !parsed.is_empty() {
        mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(eid)
            .or_default()
            .extend(parsed);
    }
}

// ----------------------------------------------------------- /clear (#225)
/// One `/clear` component test — `[k]` requires the component, `[!k]` forbids
/// Validate Vanilla 1.21.1 numeric bounds on item component specs for `/give`
/// and `/item replace` (`max_stack_size` 1..=99, `damage` >= 0,
/// `ominous_bottle_amplifier` 0..=4).
fn validate_item_comp_spec(arg: &str) -> Result<(), String> {
    let Some(lb) = arg.find('[') else {
        return Ok(());
    };
    let Some(body) = arg[lb + 1..].strip_suffix(']') else {
        return Err(format!("Invalid item component syntax '{arg}'"));
    };
    for kv in split_top_level_commas(body) {
        let kv = kv.trim();
        if kv.is_empty() || kv.starts_with('!') {
            continue;
        }
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        let kn = k.trim().trim_start_matches("minecraft:");
        let val = v.trim();
        match kn {
            "max_stack_size" => match val.parse::<i64>() {
                Ok(n) if (1..=99).contains(&n) => {}
                _ => return Err(format!("Invalid max_stack_size '{val}' (must be 1..=99)")),
            },
            "damage" => match val.parse::<i64>() {
                Ok(n) if n >= 0 => {}
                _ => return Err(format!("Invalid damage '{val}' (must be >= 0)")),
            },
            "ominous_bottle_amplifier" => match val.parse::<i64>() {
                Ok(n) if (0..=4).contains(&n) => {}
                _ => return Err(format!("Invalid ominous_bottle_amplifier '{val}' (must be 0..=4)")),
            },
            _ => {}
        }
    }
    Ok(())
}

fn split_top_level_delim(body: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (i, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            c if c == delim && depth == 0 => {
                parts.push(&body[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    parts
}

fn split_top_level_commas(body: &str) -> Vec<&str> {
    split_top_level_delim(body, ',')
}

/// it, `[k=v]` compares it.
enum ClearCompTest {
    Has(String),
    Lacks(String),
    Equals(String, String),
    Sub(String, String),
    Not(Box<ClearCompTest>),
    Or(Vec<ClearCompTest>),
}

/// The component names the inventory model can store and therefore compare;
/// `/clear` fails closed on any other key instead of over-matching.
fn clear_component_key(raw: &str) -> Result<String, String> {
    let key = raw.trim().trim_start_matches("minecraft:");
    if key == "count" {
        return Ok("count".to_owned());
    }
    clear_component_type(key)
        .map(|_| key.to_owned())
        .ok_or_else(|| format!("Unknown component '{key}'"))
}

fn clear_component_type(key: &str) -> Option<i64> {
    Some(match key {
        "custom_name" => COMP_CUSTOM_NAME,
        "item_name" => COMP_ITEM_NAME,
        "enchantments" => COMP_ENCHANTMENTS,
        "stored_enchantments" => COMP_STORED_ENCHANTMENTS,
        "unbreakable" => COMP_UNBREAKABLE,
        "lore" => COMP_LORE,
        "custom_data" => COMP_CUSTOM_DATA,
        "custom_model_data" => COMP_CUSTOM_MODEL_DATA,
        "enchantment_glint_override" => COMP_ENCHANTMENT_GLINT_OVERRIDE,
        "fire_resistant" => COMP_FIRE_RESISTANT,
        "rarity" => COMP_RARITY,
        "hide_tooltip" => COMP_HIDE_TOOLTIP,
        "hide_additional_tooltip" => COMP_HIDE_ADDITIONAL_TOOLTIP,
        "map_id" => COMP_MAP_ID,
        "map_color" => COMP_MAP_COLOR,
        "base_color" => COMP_BASE_COLOR,
        "note_block_sound" => COMP_NOTE_BLOCK_SOUND,
        "attribute_modifiers" => COMP_ATTRIBUTE_MODIFIERS,
        "dyed_color" => COMP_DYED_COLOR,
        "jukebox_playable" => COMP_JUKEBOX_PLAYABLE,
        "bundle_contents" => COMP_BUNDLE_CONTENTS,
        "charged_projectiles" => COMP_CHARGED_PROJECTILES,
        "container" => COMP_CONTAINER,
        "damage" => COMP_DAMAGE,
        "max_damage" => COMP_MAX_DAMAGE,
        "potion_contents" => COMP_POTION_CONTENTS,
        "food" => COMP_FOOD,
        "ominous_bottle_amplifier" => COMP_OMINOUS_BOTTLE_AMPLIFIER,
        "instrument" => COMP_INSTRUMENT,
        "tool" => COMP_TOOL,
        "trim" => COMP_TRIM,
        "bees" => COMP_BEES,
        "intangible_projectile" => 19,
        "repair_cost" => 16,
        "max_stack_size" => 1,
        _ => return None,
    })
}

fn find_top_level_op(part: &str) -> Option<(usize, char)> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in part.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            '=' | '~' if depth == 0 => return Some((i, ch)),
            _ => {}
        }
    }
    None
}

fn parse_single_comp_test(part: &str) -> Result<ClearCompTest, String> {
    let part = part.trim();
    if let Some(rest) = part.strip_prefix('!') {
        let rest = rest.trim();
        if let Some((idx, op)) = find_top_level_op(rest) {
            let key = clear_component_key(&rest[..idx])?;
            let val = rest[idx + 1..].trim().trim_matches(['\'', '"']).to_owned();
            let inner = if op == '~' {
                ClearCompTest::Sub(key, val)
            } else {
                ClearCompTest::Equals(key, val)
            };
            return Ok(ClearCompTest::Not(Box::new(inner)));
        }
        return Ok(ClearCompTest::Lacks(clear_component_key(rest)?));
    }
    if let Some((idx, op)) = find_top_level_op(part) {
        let key = clear_component_key(&part[..idx])?;
        let val = part[idx + 1..].trim().trim_matches(['\'', '"']).to_owned();
        return Ok(if op == '~' {
            ClearCompTest::Sub(key, val)
        } else {
            ClearCompTest::Equals(key, val)
        });
    }
    Ok(ClearCompTest::Has(clear_component_key(part)?))
}

fn parse_clear_comp_tests(body: &str) -> Result<Vec<ClearCompTest>, String> {
    let mut tests = Vec::new();
    for part in split_top_level_commas(body) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let alts = split_top_level_delim(part, '|');
        if alts.len() > 1 {
            let mut branches = Vec::with_capacity(alts.len());
            for alt in alts {
                branches.push(parse_single_comp_test(alt)?);
            }
            tests.push(ClearCompTest::Or(branches));
        } else {
            tests.push(parse_single_comp_test(part)?);
        }
    }
    Ok(tests)
}

/// Parse the `item[predicate]` argument of `/clear`: the item id plus the
/// component tests the `[k=v,!k,k,k~v,a|b]` body names.
fn clear_item_filter(arg: &str) -> Result<(Option<i64>, Vec<ClearCompTest>), String> {
    let (name, predicate) = match arg.split_once('[') {
        Some((name, rest)) => match rest.strip_suffix(']') {
            Some(body) => (name, Some(body)),
            None => return Err(format!("Invalid item predicate '{arg}'")),
        },
        None => (arg, None),
    };
    let item = if name == "*" {
        None
    } else {
        let Some(id) = name_to_item(name) else {
            return Err(format!("Unknown item '{name}'"));
        };
        Some(id)
    };
    let tests = match predicate {
        Some(body) => parse_clear_comp_tests(body)?,
        None => Vec::new(),
    };
    Ok((item, tests))
}

/// The literal text stored inside a `COMP_CUSTOM_NAME` payload
/// (`nbt_string`'s `[8][len][mutf8]` blob), or `None` when malformed.
fn decode_comp_name(data: &[u8]) -> Option<String> {
    if data.len() < 3 || data[0] != 8 {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([data[1], data[2]]));
    if data.len() < 3 + len {
        return None;
    }
    Some(String::from_utf8_lossy(&data[3..3 + len]).into_owned())
}

fn clear_int_range_matches(value: i64, spec: &str) -> bool {
    let spec = spec.trim();
    if let Ok(exact) = spec.parse::<i64>() {
        return value == exact;
    }
    let mut reader = brigadier::StringReader::new(spec);
    let Some(ExecTag::Compound(fields)) = execute_read_snbt(&mut reader, 0) else {
        return false;
    };
    let as_i64 = |tag: &ExecTag| match tag {
        ExecTag::Byte(v) => Some(i64::from(*v)),
        ExecTag::Short(v) => Some(i64::from(*v)),
        ExecTag::Int(v) => Some(i64::from(*v)),
        ExecTag::Long(v) => Some(*v),
        _ => None,
    };
    if let Some(min) = fields.get(&NbtString::text("min")).and_then(as_i64) {
        if value < min {
            return false;
        }
    }
    if let Some(max) = fields.get(&NbtString::text("max")).and_then(as_i64) {
        if value > max {
            return false;
        }
    }
    true
}

fn clear_single_test_matches(stack: &Stack, test: &ClearCompTest) -> bool {
    let present = |key: &str| {
        if key == "count" {
            return stack.1 > 0;
        }
        clear_component_type(key).is_some_and(|ty| comp_get(&stack.2, ty).is_some())
    };
    match test {
        ClearCompTest::Has(key) => present(key),
        ClearCompTest::Lacks(key) => !present(key),
        ClearCompTest::Not(inner) => !clear_single_test_matches(stack, inner),
        ClearCompTest::Or(branches) => branches.iter().any(|b| clear_single_test_matches(stack, b)),
        ClearCompTest::Sub(key, value) => match key.as_str() {
            "count" => clear_int_range_matches(i64::from(stack.1), value),
            "damage" => comp_varint(&stack.2, COMP_DAMAGE).is_some_and(|d| {
                    let mut reader = brigadier::StringReader::new(value);
                    if let Some(ExecTag::Compound(fields)) = execute_read_snbt(&mut reader, 0) {
                        if let Some(dmg) = fields.get(&NbtString::text("damage")) {
                            return clear_int_range_matches(d, &execute_tag_snbt(dmg));
                        }
                    }
                    clear_int_range_matches(d, value)
                }),
            "custom_data" => {
                let mut reader = brigadier::StringReader::new(value);
                let Some(pattern) = execute_read_snbt(&mut reader, 0) else {
                    return false;
                };
                comp_get(&stack.2, COMP_CUSTOM_DATA).is_some_and(|data| {
                    let mut rest = data;
                    crate::nbt::read_network_nbt(&mut rest)
                        .ok()
                        .is_some_and(|stored| execute_nbt_matches(&pattern, &stored))
                })
            }
            "enchantments" | "stored_enchantments" => {
                let have = if key == "stored_enchantments" {
                    wm_stored_enchantments_get(&stack.2)
                } else {
                    enchantments_get(&stack.2)
                };
                let mut reader = brigadier::StringReader::new(value);
                let Some(ExecTag::List(_, preds)) = execute_read_snbt(&mut reader, 0) else {
                    return false;
                };
                preds.iter().all(|pred| {
                    let ExecTag::Compound(fields) = pred else { return false };
                    let ench_ok = match fields.get(&NbtString::text("enchantments")) {
                        Some(ExecTag::String(s)) => s
                            .to_utf8()
                            .ok()
                            .and_then(|n| enchant_id(&n))
                            .map(|id| vec![id])
                            .unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    have.iter().any(|(id, lvl)| {
                        if !ench_ok.is_empty() && !ench_ok.contains(id) {
                            return false;
                        }
                        if let Some(lv) = fields.get(&NbtString::text("levels")) {
                            clear_int_range_matches(*lvl, &execute_tag_snbt(lv))
                        } else {
                            true
                        }
                    })
                })
            }
            _ => clear_single_test_matches(
                stack,
                &ClearCompTest::Equals(key.clone(), value.clone()),
            ),
        },
        ClearCompTest::Equals(key, value) => match key.as_str() {
            "count" => value.trim().parse::<i64>().ok() == Some(i64::from(stack.1)),
            "custom_name" => comp_get(&stack.2, COMP_CUSTOM_NAME)
                .is_some_and(|data| {
                    decode_comp_name(data).is_some_and(|stored| {
                        component_literal_text(&stored) == component_literal_text(value)
                    })
                }),
            "item_name" => comp_get(&stack.2, COMP_ITEM_NAME)
                .is_some_and(|data| {
                    decode_comp_name(data).is_some_and(|stored| {
                        component_literal_text(&stored) == component_literal_text(value)
                    })
                }),
            "dyed_color" => {
                let mut reader = brigadier::StringReader::new(value.trim());
                let Some(tag) = execute_read_snbt(&mut reader, 0) else {
                    return false;
                };
                let Some(expected) = encode_dyed_color_nbt(&tag) else {
                    return false;
                };
                comp_get(&stack.2, COMP_DYED_COLOR).is_some_and(|data| {
                    data.len() >= 4 && expected.len() >= 4 && data[..4] == expected[..4]
                })
            }
            "map_color" => value.trim().parse::<i32>().ok().is_some_and(|n| {
                comp_get(&stack.2, COMP_MAP_COLOR) == Some(&n.to_be_bytes()[..])
            }),
            "instrument" => {
                let raw = value.trim();
                let mut reader = brigadier::StringReader::new(raw);
                let parsed = execute_read_snbt(&mut reader, 0)
                    .filter(|_| !reader.can_read())
                    .unwrap_or_else(|| ExecTag::String(NbtString::text(raw)));
                let Some(expected) = encode_instrument_nbt(&parsed) else {
                    return false;
                };
                comp_get(&stack.2, COMP_INSTRUMENT) == Some(expected.as_slice())
            }
            "potion_contents" => {
                let mut reader = brigadier::StringReader::new(value.trim());
                let Some(pattern) = execute_read_snbt(&mut reader, 0) else {
                    return false;
                };
                comp_get(&stack.2, COMP_POTION_CONTENTS)
                    .and_then(potion_contents_nbt)
                    .is_some_and(|stored| execute_nbt_matches(&pattern, &stored))
            }
            "max_stack_size" => value
                .trim()
                .parse::<i64>()
                .ok()
                .is_some_and(|v| item_stack_max(stack.0, &stack.2) == v),
            "damage" | "max_damage" | "repair_cost" | "custom_model_data"
            | "map_id" | "ominous_bottle_amplifier" => value
                .parse::<i64>()
                .ok()
                .is_some_and(|v| {
                    clear_component_type(key).and_then(|ty| comp_varint(&stack.2, ty)) == Some(v)
                }),
            "rarity" => encode_rarity_name(value.trim().trim_matches(['\'', '"']))
                .is_some_and(|id| comp_varint(&stack.2, COMP_RARITY) == Some(id)),
            "enchantment_glint_override" => {
                let expected = match value.trim() {
                    "true" | "1" | "1b" | "1B" => Some(1u8),
                    "false" | "0" | "0b" | "0B" => Some(0u8),
                    _ => None,
                };
                expected.is_some_and(|b| {
                    comp_get(&stack.2, COMP_ENCHANTMENT_GLINT_OVERRIDE) == Some(&[b][..])
                })
            }
            "enchantments" => {
                let have = enchantments_get(&stack.2);
                let raw = value.trim();
                if raw.starts_with('{') {
                    let mut reader = brigadier::StringReader::new(raw);
                    if let Some(ref tag @ ExecTag::Compound(ref root)) =
                        execute_read_snbt(&mut reader, 0)
                    {
                        if !reader.can_read() {
                            let entries = match tag.get("levels") {
                                Some(ExecTag::Compound(levels)) => levels,
                                _ => root,
                            };
                            if entries.is_empty() {
                                return present(key);
                            }
                            return entries.iter().all(|(name, val)| {
                                let k = String::from_utf16_lossy(&name.0);
                                let lvl = match val {
                                    ExecTag::Int(n) => Some(i64::from(*n)),
                                    ExecTag::Byte(n) => Some(i64::from(*n)),
                                    ExecTag::Short(n) => Some(i64::from(*n)),
                                    ExecTag::Long(n) => Some(*n),
                                    _ => None,
                                };
                                match (enchant_id(&k), lvl) {
                                    (Some(id), Some(l)) => have.contains(&(id, l)),
                                    _ => false,
                                }
                            });
                        }
                    }
                }
                let inner = raw.trim_start_matches('{').trim_end_matches('}');
                if inner.trim().is_empty() {
                    return present(key);
                }
                inner.split(',').all(|entry| {
                    let entry = entry.trim();
                    let Some((name, level)) = entry.rsplit_once(':') else {
                        return enchant_id(entry.trim_matches(['\'', '"']))
                            .is_some_and(|id| have.iter().any(|(x, _)| *x == id));
                    };
                    match (
                        enchant_id(name.trim().trim_matches(['\'', '"'])),
                        level.trim().parse::<i64>(),
                    ) {
                        (Some(id), Ok(lvl)) => have.contains(&(id, lvl)),
                        _ => false,
                    }
                })
            }
            "custom_data" => {
                let mut reader = brigadier::StringReader::new(value);
                let Some(pattern) = execute_read_snbt(&mut reader, 0) else {
                    return false;
                };
                comp_get(&stack.2, COMP_CUSTOM_DATA).is_some_and(|data| {
                    let mut rest = data;
                    crate::nbt::read_network_nbt(&mut rest)
                        .ok()
                        .is_some_and(|stored| stored == pattern)
                })
            }
            _ => present(key),
        },
    }
}

/// Whether one stored stack satisfies every `/clear` component test.
fn clear_stack_matches(stack: &Stack, tests: &[ClearCompTest]) -> bool {
    tests.iter().all(|test| clear_single_test_matches(stack, test))
}

/// `/clear [<targets>] [<item>[predicate]] [<maxCount>]` (#225): the item
/// argument accepts a `[component]` predicate, and `maxCount = 0` is Vanilla's
/// dry-run that counts without removing (the shared
/// `run_clear_command` keeps the plain-argument path byte-identical).
fn run_clear_command_parity(args: &[&str], me: Option<&Arc<Client>>) -> String {
    // The component-aware path is only needed for `item[predicate]` item
    // arguments or an item-shaped first token; the plain grammar delegates
    // to the shared implementation unchanged.
    let has_predicate = args.iter().any(|a| a.contains('[') || *a == "*");
    let item_shaped_first = args
        .first()
        .map(|a| {
            !a.starts_with('@')
                && name_to_item(a.split('[').next().unwrap_or(a)).is_some()
        })
        .unwrap_or(false);
    if !has_predicate && !item_shaped_first {
        return run_clear_command(args, me);
    }
    if args.len() > 3 {
        return "usage: /clear [target] [item] [maxCount]".into();
    }
    // Vanilla's first positional argument is the entity argument; an
    // item-shaped first token is a player lookup that fails — but before it
    // fails it must not clear an unfiltered inventory either. The `me`
    // fallback keeps the bare `/clear` and `/clear <item>` console paths.
    let (targets, item_arg, count_arg): (Vec<String>, Option<&str>, Option<&str>) =
        match args {
            [] => (
                me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(),
                None,
                None,
            ),
            [first, rest @ ..] if first.starts_with('@') => (
                resolve_selector(first, me),
                rest.first().copied(),
                rest.get(1).copied(),
            ),
            [first, rest @ ..] => {
                let item_shaped = name_to_item(first.split('[').next().unwrap_or(first)).is_some();
                if item_shaped {
                    (
                        me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(),
                        Some(*first),
                        rest.first().copied(),
                    )
                } else {
                    let found = clients()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|c| c.name == *first)
                        .map(|c| vec![c.eid.to_string()])
                        .unwrap_or_default();
                    (found, rest.first().copied(), rest.get(1).copied())
                }
            }
        };
    let want = match item_arg {
        Some(arg) => match clear_item_filter(arg) {
            Ok(filter) => Some(filter),
            Err(error) => return error,
        },
        None => None,
    };
    let max = match count_arg {
        Some(count) => match count.parse::<u32>() {
            Ok(value) => Some(value),
            Err(_) => return "Invalid maximum count".into(),
        },
        None => None,
    };
    let mut removed = 0i64;
    let mut matched_players: Vec<String> = Vec::new();
    let cls: Vec<Arc<Client>> = client_snapshot();
    for t in &targets {
        if let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) {
            matched_players.push(c.name.clone());
            let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<i16> = inv
                .iter()
                .filter(|(_, stack)| {
                    want.as_ref()
                        .map(|(item, tests)| {
                            item.is_none_or(|id| stack.0 == id)
                                && stack.0 > 0
                                && clear_stack_matches(stack, tests)
                        })
                        .unwrap_or(true)
                })
                .map(|(&k, _)| k)
                .collect();
            let mut player_removed = 0u32;
            for k in keys {
                let (it, cnt, comps) = inv[&k].clone();
                let take = if max == Some(0) {
                    u32::from(cnt)
                } else {
                    max.map(|m| u32::from(cnt).min(m.saturating_sub(player_removed)))
                        .unwrap_or(u32::from(cnt))
                };
                if take == 0 {
                    break;
                }
                player_removed += take;
                removed += i64::from(take);
                if max != Some(0) {
                    if take == u32::from(cnt) {
                        inv.remove(&k);
                    } else {
                        inv.insert(k, (it, cnt - take as u8, comps));
                    }
                }
            }
            if max != Some(0) {
                *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
            }
            // resync window 0 so the client drops the cleared items
            let mut q = vec![0u8];
            write_varint(&mut q, i64::from(inv_state_next(c)));
            write_varint(&mut q, 46);
            for i in 0..46i16 {
                let (it2, c2, cc2) = inv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
                q.extend_from_slice(&slot_wire(&(it2, c2, cc2)));
            }
            q.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
            if let Ok(mut w) = c.sock.lock() {
                let _ = send_packet(&mut w, 0x13, q);
            }
            drop(inv);
            if max != Some(0) {
                refresh_equip_attrs(c);
            }
        }
    }
    record_command_result(removed.min(i64::from(i32::MAX)) as i32);
    if matched_players.len() == 1 {
        command_feedback_translate(
            "commands.clear.success.single",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players[0])),
            ],
        );
    } else if matched_players.len() > 1 {
        command_feedback_translate(
            "commands.clear.success.multiple",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players.len().to_string())),
            ],
        );
    }
    format!("Cleared {} item(s)", removed)
}

// ------------------------------------------------------- /attribute (#225)
/// `/attribute` accepts Vanilla 1.21.1's operation ids
/// (`add_value`/`add_multiplied_base`/`add_multiplied_total`); the shared
/// store kept the pre-1.21 spellings, so the parity layer translates them
/// (the legacy spellings stay accepted — a strict superset).
fn run_attribute_command_parity(args: &[&str], me: Option<&Arc<Client>>) -> String {
    let mut translated: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    if translated.len() == 7 && translated[2] == "modifier" && translated[3] == "add" {
        translated[6] = match translated[6].as_str() {
            "add_value" => "add",
            "add_multiplied_base" => "multiply_base",
            "add_multiplied_total" => "multiply",
            other => other,
        }
        .to_owned();
    }
    let args: Vec<&str> = translated.iter().map(String::as_str).collect();
    run_attribute_command(&args, me)
}

/// Whether a `PersistenceRequired` flag was filed on the entity (a `/summon`
/// tag or `/data merge`) — the mark Vanilla's `Mob#persistenceRequired`
/// consults before a peaceful-difficulty despawn.
fn mob_is_persistent(eid: i32) -> bool {
    data_entity_extras()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&format!("e:{eid}"))
        .and_then(|tag| tag.get("PersistenceRequired"))
        .and_then(data_nbt_f64)
        .is_some_and(|v| v != 0.0)
}

/// `/damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from
/// <cause>]]` (#225). The shared `run_damage_command` already resolves the
/// `by`/`from` entity arguments and the damage type; the `at` clause needs
/// the strictness Vanilla's Vec3 argument has — a malformed coordinate fails
/// instead of silently parsing as 0.
fn run_damage_command_parity(
    ctx: &CmdCtx,
    args: &[&str],
    me: Option<&Arc<Client>>,
) -> String {
    if let ["at", x, y, z] = args.get(3..).unwrap_or_default() {
        let strict = |tok: &str, base: f64| -> bool {
            if let Some(off) = tok.strip_prefix('~') {
                off.parse::<f64>().map(|v| base + v).unwrap_or(base)
            } else {
                tok.parse::<f64>()
                    .unwrap_or(f64::NAN)
            }
            .is_finite()
        };
        if !strict(x, ctx.x) || !strict(y, ctx.y) || !strict(z, ctx.z) {
            return "Invalid damage source position".into();
        }
    }
    run_damage_command(ctx, args, me)
}

fn run_experience_command(args: &[&str], source: Option<&Arc<Client>>) -> String {
    if let ["query", target, unit @ ("points" | "levels")] = args {
        let targets = player_command_targets(target, source);
        let [player] = targets.as_slice() else {
            return "Expected one player".into();
        };
        let sessions = player_mechanism_sessions().lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = sessions.get(&player.eid) else {
            return "Player experience is unavailable".into();
        };
        let xp = PlayerXpState {
            level: session.xp_bar.0,
            progress: session.xp_bar.1,
            total_experience: 0,
        };
        // Vanilla's ExperienceCommand.Type.POINTS reports
        // `Mth.floor(experienceProgress * getXpNeededForNextLevel())` for
        // points and `experienceLevel` for levels.
        let amount = if *unit == "levels" {
            xp.query_experience_levels()
        } else {
            xp.query_experience_points()
        };
        record_command_result(amount);
        let query_key = if *unit == "levels" {
            "commands.experience.query.levels"
        } else {
            "commands.experience.query.points"
        };
        command_feedback_translate(
            query_key,
            vec![
                ExecTag::String(NbtString::text(&player.name)),
                ExecTag::String(NbtString::text(&amount.to_string())),
            ],
        );
        return format!("{} has {} experience {}", player.name, amount, unit);
    }
    let [action @ ("add" | "set"), target, amount, units @ ..] = args else {
        return "Usage: /xp add|set <target> <amount> [points|levels]".into();
    };
    let Ok(amount) = amount.parse::<i32>() else {
        return "Invalid experience amount".into();
    };
    let levels = match units {
        [] | ["points"] => false,
        ["levels"] => true,
        _ => return "Expected points or levels".into(),
    };
    if *action == "set" && amount < 0 {
        return "Experience amount must be nonnegative".into();
    }
    let targets = player_command_targets(target, source);
    if targets.is_empty() {
        return "No player found".into();
    }
    let mut changed = 0;
    let mut first_target_name = String::new();
    for c in targets {
        let old_level = player_mechanism_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&c.eid)
            .map_or(0, |s| s.xp_bar.0);
        let result = send_player_xp(&c, |xp| {
            if *action == "set" {
                xp.set(
                    amount,
                    if levels {
                        ExperienceUnit::Levels
                    } else {
                        ExperienceUnit::Points
                    },
                )
            } else {
                if levels {
                    xp.give_experience_levels(amount);
                    Ok(())
                } else {
                    add_player_xp_points(xp, amount)
                }
            }
        });
        if result.is_ok() {
            if changed == 0 {
                first_target_name = c.name.clone();
            }
            changed += 1;
            if *action == "add" {
                let new_level = player_mechanism_sessions()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&c.eid)
                    .map_or(old_level, |s| s.xp_bar.0);
                maybe_play_player_levelup_sound(&c, old_level, new_level);
            }
        }
    }
    if changed == 0 && *action == "set" {
        "Experience points must be below the amount required for the next level".into()
    } else if changed == 0 {
        "Experience level is too large to add points".into()
    } else {
        record_command_result(changed);
        let unit_key = if levels { "levels" } else { "points" };
        if changed == 1 {
            command_feedback_translate(
                &format!("commands.experience.{action}.{unit_key}.success.single"),
                vec![
                    ExecTag::String(NbtString::text(&amount.to_string())),
                    ExecTag::String(NbtString::text(&first_target_name)),
                ],
            );
        } else {
            command_feedback_translate(
                &format!("commands.experience.{action}.{unit_key}.success.multiple"),
                vec![
                    ExecTag::String(NbtString::text(&amount.to_string())),
                    ExecTag::String(NbtString::text(&changed.to_string())),
                ],
            );
        }
        format!("{action} xp for {changed} target(s)")
    }
}

// Rules without a dedicated runtime consumer are kept in process-local world state.
const COMMAND_GAMERULE_DEFAULTS: &[(&str, bool, i32)] = &[
    ("announceAdvancements", true, 1),
    ("blockExplosionDropDecay", true, 1),
    ("commandBlockOutput", true, 1),
    ("commandModificationBlockLimit", false, 32768),
    ("disableElytraMovementCheck", true, 0),
    ("disableRaids", true, 0),
    ("doDaylightCycle", true, 1),
    ("doEntityDrops", true, 1),
    ("doFireTick", true, 1),
    ("doImmediateRespawn", true, 0),
    ("doInsomnia", true, 1),
    ("doLimitedCrafting", true, 0),
    ("doMobLoot", true, 1),
    ("doMobSpawning", true, 1),
    ("doPatrolSpawning", true, 1),
    ("doTileDrops", true, 1),
    ("doTraderSpawning", true, 1),
    ("doVinesSpread", true, 1),
    ("doWardenSpawning", true, 1),
    ("doWeatherCycle", true, 1),
    ("drowningDamage", true, 1),
    ("enderPearlsVanishOnDeath", true, 1),
    ("fallDamage", true, 1),
    ("fireDamage", true, 1),
    ("forgiveDeadPlayers", true, 1),
    ("freezeDamage", true, 1),
    ("globalSoundEvents", true, 1),
    ("keepInventory", true, 0),
    ("lavaSourceConversion", true, 0),
    ("logAdminCommands", true, 1),
    ("maxCommandChainLength", false, 65536),
    ("maxCommandForkCount", false, 65536),
    ("maxEntityCramming", false, 24),
    ("mobExplosionDropDecay", true, 1),
    ("mobGriefing", true, 1),
    ("naturalRegeneration", true, 1),
    ("playersNetherPortalCreativeDelay", false, 1),
    ("playersNetherPortalDefaultDelay", false, 80),
    ("playersSleepingPercentage", false, 100),
    ("projectilesCanBreakBlocks", true, 1),
    ("randomTickSpeed", false, 3),
    ("reducedDebugInfo", true, 0),
    ("sendCommandFeedback", true, 1),
    ("showDeathMessages", true, 1),
    ("snowAccumulationHeight", false, 1),
    ("spawnChunkRadius", false, 2),
    ("spawnRadius", false, 10),
    ("spectatorsGenerateChunks", true, 1),
    ("tntExplosionDropDecay", true, 0),
    ("universalAnger", true, 0),
    ("waterSourceConversion", true, 1),
];

fn command_gamerules() -> &'static Mutex<HashMap<&'static str, i32>> {
    static RULES: OnceLock<Mutex<HashMap<&'static str, i32>>> = OnceLock::new();
    // Defaults come from the shared `megu_core::gamerules` registry, so the
    // stored-only rules and the vanilla table cannot drift apart.
    RULES.get_or_init(|| Mutex::new(megu_core::gamerules::GameruleId::ALL.iter()
        .map(|&id| {
            let default = match id.default_value() {
                megu_core::gamerules::GameruleValue::Bool(b) => i32::from(b),
                megu_core::gamerules::GameruleValue::Int(v) => v,
            };
            (id.name(), default)
        })
        .collect()))
}

/// `maxCommandChainLength` — the hard bound on chained command-block
/// executions per trigger (vanilla default 65536). Negative settings clamp
/// to zero, which still lets the triggering block run but stops every chain.
fn gr_max_command_chain_length() -> u32 {
    command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("maxCommandChainLength")
        .copied()
        .unwrap_or(65536)
        .max(0) as u32
}

/// `maxCommandForkCount` — the hard bound on `/execute` branch fanout
/// (vanilla default 65536): `as @e as @e` squares the source list, and the
/// queue check cuts the fork before the count can pin a tick. Negative
/// settings clamp to zero, refusing every branch like an empty queue.
fn gr_max_command_fork_count() -> u32 {
    command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("maxCommandForkCount")
        .copied()
        .unwrap_or(65536)
        .max(0) as u32
}

/// `commandBlockOutput` — whether a command block's reply is echoed to online
/// operators on the "@" admin channel (vanilla default true). The block's own
/// `last_output`/`track_output` bookkeeping is unaffected by the rule.
fn gr_command_block_output() -> bool {
    command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("commandBlockOutput")
        .copied()
        .unwrap_or(1)
        != 0
}

/// `logAdminCommands` — whether player-issued operator commands are echoed to
/// the server console (vanilla default true).
fn gr_log_admin_commands() -> bool {
    command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("logAdminCommands")
        .copied()
        .unwrap_or(1)
        != 0
}

/// `logAdminCommands` sink: `eprintln!` is the console half; a bounded ring
/// mirrors the most recent lines for in-process tooling and tests.
fn admin_command_log() -> &'static Mutex<std::collections::VecDeque<String>> {
    static LOG: OnceLock<Mutex<std::collections::VecDeque<String>>> = OnceLock::new();
    LOG.get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
}

/// Echo one operator command to the server console as `[admin] <player>: /<cmd>`.
fn log_admin_command(player: &str, input: &str) {
    let line = format!("[admin] {player}: /{input}");
    {
        let mut log = admin_command_log().lock().unwrap_or_else(|e| e.into_inner());
        while log.len() >= 64 {
            log.pop_front();
        }
        log.push_back(line.clone());
    }
    eprintln!("{line}");
}

// Resolve core command targets through the same Brigadier snapshot as /execute.
//
// This helper only supplies the caller-derived context; the resolution itself
// lives in `resolve_selector_in`, so the legacy arms and the `/execute`
// evaluator share one parser (`SelectorSpec::parse`) and one candidate scan.
fn resolve_selector(sel: &str, ctx: Option<&Arc<Client>>) -> Vec<String> {
    let (x, y, z) = ctx.map(|c| {
        let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        (p.0, p.1, p.2)
    }).unwrap_or((0.5, 16.0, 0.5));
    resolve_selector_in(&CmdCtx { me: ctx.cloned(), x, y, z }, sel)
}

/// Resolve one selector at a command's real execution context: the source
/// position, dimension and executor all reach `SelectorScope`, which is what
/// makes `@n` (1.21's nearest entity), `distance`, the volume arguments and
/// `limit`/`sort` answer the same way under `/execute ... run <command>` and
/// under the bare command. Every legacy arm that accepts a selector goes
/// through here — there is no second, lossy selector parser.
fn resolve_selector_in(ctx: &CmdCtx, sel: &str) -> Vec<String> {
    let source = ExecuteSource::new(ctx);
    // Preserve the legacy extension that permits @r[type=...] for non-players:
    // it is a retarget onto the equivalent `@e` spec, not a second grammar.
    let random_entities = sel.strip_prefix("@r[").and_then(|args| args.strip_suffix(']'))
        .filter(|args| args.split(',').any(|part| part.trim_start().starts_with("type=")))
        .map(|args| {
            let sort = if args.split(',').any(|part| part.trim_start().starts_with("sort=")) { "" } else { ",sort=random" };
            let limit = if args.split(',').any(|part| part.trim_start().starts_with("limit=")) { "" } else { ",limit=1" };
            format!("@e[{args}{sort}{limit}]")
        });
    source.select(random_entities.as_deref().unwrap_or(sel)).unwrap_or_default().into_iter().filter_map(|entity| {
        match entity {
            ExecuteEntity::Player(player) => Some(player.eid.to_string()),
            ExecuteEntity::Mob(mob) => Some(format!("m:{}", mob.eid)),
            other @ ExecuteEntity::Other { .. } => {
                let key = other.tag_key();
                matches!(
                    key.as_bytes().first(),
                    Some(b'd' | b't' | b'a' | b'p' | b'b' | b'x' | b's' | b'y' | b'f' | b'c' | b'o' | b'l')
                )
                .then_some(key)
            }
        }
    }).collect()
}

// execution context: who + where (for ~ coords)
#[derive(Clone)]
struct CmdCtx {
    me: Option<Arc<Client>>,
    x: f64,
    y: f64,
    z: f64,
}

fn coord(tok: &str, base: f64) -> f64 {
    if let Some(off) = tok.strip_prefix('~') {
        base + off.parse::<f64>().unwrap_or(0.0)
    } else {
        tok.parse::<f64>().unwrap_or(0.0)
    }
}

fn spawn_yaw(token: Option<&str>, source: Option<&Arc<Client>>) -> Option<f32> {
    let Some(token) = token else {
        return Some(0.0);
    };
    let angle = if let Some(relative) = token.strip_prefix('~') {
        let yaw = source.map_or(0.0, |player| player.pos.lock().unwrap_or_else(|e| e.into_inner()).3);
        yaw + if relative.is_empty() {
            0.0
        } else {
            relative.parse::<f32>().ok()?
        }
    } else {
        token.parse::<f32>().ok()?
    };
    if !angle.is_finite() {
        return None;
    }
    let angle = angle % 360.0;
    Some(if angle >= 180.0 {
        angle - 360.0
    } else if angle < -180.0 {
        angle + 360.0
    } else {
        angle
    })
}

// ---------- scoreboard ----------
fn scoreboard_criterion_name(criterion: &ScoreboardCriteria) -> &str {
    criterion.name()
}

fn scoreboard() -> &'static Mutex<ScoreboardEngine> {
    static SCORES: OnceLock<Mutex<ScoreboardEngine>> = OnceLock::new();
    SCORES.get_or_init(|| Mutex::new(ScoreboardEngine::default()))
}

fn world_border() -> &'static Mutex<WorldBorderState> {
    static BORDER: OnceLock<Mutex<WorldBorderState>> = OnceLock::new();
    BORDER.get_or_init(|| Mutex::new(WorldBorderState::default()))
}

fn border_now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn run_world_border_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let mut border = world_border().lock().unwrap_or_else(|e| e.into_inner());
    let now_ms = border_now_ms();
    let old_size = border.current_size(now_ms);
    let result = WorldBorderCommand::parse(args, ctx.x, ctx.z)
        .and_then(|cmd| cmd.execute(&mut border, None, now_ms));
    let feedback = match result {
        Ok(result) => {
            if let Some((id, body)) = result.packet {
                broadcast_packet(-1, id, &body);
            }
            result.feedback
        }
        Err(WorldBorderCommandError::Rejected(feedback)) => feedback,
        Err(WorldBorderCommandError::Syntax) => {
            return "Usage: /worldborder add|center|damage|get|set|warning".into()
        }
        Err(error) => return format!("Invalid world border argument: {error:?}"),
    };
    command_feedback_translate(
        feedback.key,
        feedback
            .arguments
            .iter()
            .map(|a| ExecTag::String(NbtString::text(a)))
            .collect(),
    );
    match (feedback.key, feedback.arguments.as_slice()) {
        ("commands.worldborder.set.immediate", [size]) => {
            if let Ok(v) = size.parse::<f64>() {
                record_command_result((v - old_size).abs().round() as i32);
            }
            format!("Set the world border to {size} blocks wide")
        }
        ("commands.worldborder.set.grow" | "commands.worldborder.set.shrink", [size, seconds]) => {
            if let Ok(v) = size.parse::<f64>() {
                record_command_result((v - old_size).abs().round() as i32);
            }
            format!("Resizing the world border to {size} blocks over {seconds} seconds")
        }
        ("commands.worldborder.get", [size]) => {
            if let Ok(v) = size.parse::<f64>() {
                record_command_result(v.round() as i32);
            }
            format!("The world border is {size} blocks wide")
        }
        ("commands.worldborder.center.success", [x, z]) => {
            record_command_result(0);
            format!("Set the world border center to {x}, {z}")
        }
        ("commands.worldborder.warning.distance.success", [blocks]) => {
            if let Ok(v) = blocks.parse::<i32>() {
                record_command_result(v);
            }
            format!("Set the world border warning distance to {blocks} blocks")
        }
        ("commands.worldborder.warning.time.success", [seconds]) => {
            if let Ok(v) = seconds.parse::<i32>() {
                record_command_result(v);
            }
            format!("Set the world border warning time to {seconds} seconds")
        }
        ("commands.worldborder.damage.amount.success", [amount]) => {
            format!("Set the world border damage to {amount} per block")
        }
        ("commands.worldborder.damage.buffer.success", [blocks]) => {
            format!("Set the world border damage buffer to {blocks} blocks")
        }
        (key, arguments) => [key, &arguments.join(" ")].join(" ").trim_end().into(),
    }
}

// Also used by the GP-7 packet encoder.
fn display_pkt(slot: i64, obj: &str) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, slot);
    write_str(&mut p, obj);
    p
}

/// Vanilla `ServerScoreboard` tracking: an objective only reaches a client's
/// wire while it is bound to a display slot (`startTrackingObjective` runs on
/// `setDisplayObjective`, not on `addObjective`). All objective and score
/// packet fanouts are gated on this.
fn scoreboard_tracked(board: &ScoreboardEngine, objective: &str) -> bool {
    board
        .display_slots
        .iter()
        .flatten()
        .any(|slot| slot.as_str() == objective)
}

/// `ScoreboardDisplaySlot` indexed by protocol id, for slot-clear packets.
const SCOREBOARD_SLOTS: [ScoreboardDisplaySlot; 19] = [
    ScoreboardDisplaySlot::List,
    ScoreboardDisplaySlot::Sidebar,
    ScoreboardDisplaySlot::BelowName,
    ScoreboardDisplaySlot::TeamBlack,
    ScoreboardDisplaySlot::TeamDarkBlue,
    ScoreboardDisplaySlot::TeamDarkGreen,
    ScoreboardDisplaySlot::TeamDarkAqua,
    ScoreboardDisplaySlot::TeamDarkRed,
    ScoreboardDisplaySlot::TeamDarkPurple,
    ScoreboardDisplaySlot::TeamGold,
    ScoreboardDisplaySlot::TeamGray,
    ScoreboardDisplaySlot::TeamDarkGray,
    ScoreboardDisplaySlot::TeamBlue,
    ScoreboardDisplaySlot::TeamGreen,
    ScoreboardDisplaySlot::TeamAqua,
    ScoreboardDisplaySlot::TeamRed,
    ScoreboardDisplaySlot::TeamLightPurple,
    ScoreboardDisplaySlot::TeamYellow,
    ScoreboardDisplaySlot::TeamWhite,
];

/// `ServerScoreboard.getStartTrackingPackets`: create, a display packet per
/// slot bound to the objective (in `DisplaySlot` order), then every score.
fn scoreboard_start_tracking_packets(
    board: &ScoreboardEngine,
    name: &str,
) -> Vec<WorldMechanismsPacket> {
    let Some(objective) = board.objective(name) else {
        return Vec::new();
    };
    // `ServerScoreboard.getStartTrackingPackets` builds the create packet from
    // the live `Objective`, whose `numberFormat` is carried along, so a display
    // slot bound *after* `modify … numberformat` still sends the format.
    let wire = objective_number_format_wire(name);
    let mut packets = vec![encode_scoreboard_objective(
        ScoreboardObjectivePacket::Create(objective, wire.as_ref().map(ObjectiveNumberFormatWire::wire)),
    )];
    for slot in SCOREBOARD_SLOTS {
        if board.display(slot) == Some(name) {
            packets.push(encode_scoreboard_display(slot, Some(name)));
        }
    }
    if let Some(scores) = board.scores.get(name) {
        for (owner, score) in scores {
            let display = score_entry_display_wire(name, owner);
            let format = score_entry_number_format_wire(name, owner);
            packets.push(encode_scoreboard_score(
                owner,
                name,
                score.value,
                display.as_deref(),
                format.as_ref().map(ObjectiveNumberFormatWire::wire),
            ));
        }
    }
    packets
}

fn broadcast_score(board: &ScoreboardEngine, owner: &str, objective: &str) {
    if !scoreboard_tracked(board, objective) {
        return;
    }
    if let Some(score) = board.get(owner, objective) {
        let display = score_entry_display_wire(objective, owner);
        let format = score_entry_number_format_wire(objective, owner);
        let (id, body) = encode_scoreboard_score(
            owner,
            objective,
            score,
            display.as_deref(),
            format.as_ref().map(ObjectiveNumberFormatWire::wire),
        );
        broadcast_packet(-1, id, &body);
    }
}

// `SCOREBOARD_ENTRY_LIMIT` is defined once in `world_mechanisms` beside the
// engine — the same module sees it here.
fn scoreboard_entry_available(board: &ScoreboardEngine, owner: &str, objective: &str) -> bool {
    board
        .scores
        .get(objective)
        .is_none_or(|scores| scores.len() < SCOREBOARD_ENTRY_LIMIT || scores.contains_key(owner))
}

/// `NumberFormat` (`Objective.numberFormat`) as `/scoreboard objectives modify
/// <obj> numberformat` writes it. `Blank` is `NumberFormat.blank()`,
/// `Styled`/`Fixed` carry the `Style`/`Component` JSON text the argument parsed.
#[derive(Clone, Debug, Default, PartialEq)]
enum ObjectiveNumberFormat {
    /// No override — the objective's own `NumberFormat` default.
    #[default]
    Default,
    Blank,
    Styled(String),
    Fixed(String),
}

/// One stored `NumberFormat` in the shape the `0x5e` codec takes: the variant
/// names the `minecraft:number_format_type` registry id and the payload is the
/// anonymous NBT its stream codec writes. Owns the bytes because
/// `ScoreboardNumberFormat` borrows them.
#[derive(Clone, Debug, PartialEq)]
enum ObjectiveNumberFormatWire {
    Blank,
    Styled(Vec<u8>),
    Fixed(Vec<u8>),
}

impl ObjectiveNumberFormatWire {
    /// The borrowed form the packet codec takes.
    fn wire(&self) -> ScoreboardNumberFormat<'_> {
        match self {
            Self::Blank => ScoreboardNumberFormat::Blank,
            Self::Styled(style) => ScoreboardNumberFormat::Styled(style),
            Self::Fixed(component) => ScoreboardNumberFormat::Fixed(component),
        }
    }
}

/// Encode the parsed `styled`/`fixed` JSON as the anonymous NBT the vanilla
/// stream codecs write, or report why it cannot be encoded.
///
/// Vanilla owners: `StyledFormat`'s codec is `Style.Serializer` and
/// `FixedFormat`'s is `ComponentSerialization` (`yo$1`/`ys$1` `<clinit>`), both
/// `StreamCodec.a(Codec)` over `NbtOps`, so the payload is the JSON shape
/// re-spelled as NBT (`{"bold":true}` -> `{bold:1b}`, a literal -> TAG_String).
/// [`loot_text_nbt`] is this repo's one component-text NBT encoder, so the
/// scoreboard number format and an item's `custom_name`/`lore` cannot disagree
/// about how a component is spelled.
fn number_format_payload(json: &str) -> Option<Vec<u8>> {
    // The component codec's own JSON reader: `loot_text_nbt` speaks
    // `chest_loot::J`, the shape every loot/component document is parsed into.
    let value = crate::chest_loot::jparse(json.as_bytes())?;
    loot_text_nbt(&value).ok()
}

/// The `0x5e` form of the objective's stored number format, if it has one.
fn objective_number_format_wire(name: &str) -> Option<ObjectiveNumberFormatWire> {
    let formats = scoreboard_objective_number_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match formats.get(name)? {
        ObjectiveNumberFormat::Default => None,
        ObjectiveNumberFormat::Blank => Some(ObjectiveNumberFormatWire::Blank),
        ObjectiveNumberFormat::Styled(style) => Some(ObjectiveNumberFormatWire::Styled(
            number_format_payload(style)?,
        )),
        ObjectiveNumberFormat::Fixed(component) => Some(ObjectiveNumberFormatWire::Fixed(
            number_format_payload(component)?,
        )),
    }
}

/// Ceiling on the two command-layer objective override tables
/// ([`scoreboard_objective_auto_update`], [`scoreboard_objective_number_formats`]).
/// Both mirror live objectives and are dropped with them, so this bounds a
/// scoreboard that outgrows any real objective set: the write is then refused
/// and the command reports why instead of the override going missing silently.
const MAX_SCOREBOARD_OBJECTIVE_OVERRIDES: usize = 4096;

/// `Objective.displayAutoUpdate`: a command-writable `Objective` field the
/// scoreboard engine record (`ScoreboardObjective` in `world_mechanisms.rs`)
/// does not model. Keyed by objective name, dropped with the objective.
fn scoreboard_objective_auto_update() -> &'static Mutex<HashMap<String, bool>> {
    static AUTO_UPDATE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    AUTO_UPDATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `Objective.numberFormat`, same ownership split as [`scoreboard_objective_auto_update`].
fn scoreboard_objective_number_formats(
) -> &'static Mutex<HashMap<String, ObjectiveNumberFormat>> {
    static FORMATS: OnceLock<Mutex<HashMap<String, ObjectiveNumberFormat>>> = OnceLock::new();
    FORMATS.get_or_init(|| Mutex::new(HashMap::new()))
}

const MAX_SCOREBOARD_ENTRY_OVERRIDES: usize = 65_536;

type ScoreboardEntryDisplayMap = HashMap<(String, String), Vec<u8>>;

/// Vanilla 1.21.1 per-score `display` component overrides written by
/// `/scoreboard players display name <targets> <obj> [<json>]`, stored as
/// anonymous NBT bytes ready for `ClientboundSetScorePacket`.
fn scoreboard_entry_display_names() -> &'static Mutex<ScoreboardEntryDisplayMap> {
    static NAMES: OnceLock<Mutex<ScoreboardEntryDisplayMap>> = OnceLock::new();
    NAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Vanilla 1.21.1 per-score `numberFormat` overrides written by
/// `/scoreboard players display numberformat <targets> <obj> [blank|styled|fixed]`.
fn scoreboard_entry_number_formats(
) -> &'static Mutex<HashMap<(String, String), ObjectiveNumberFormat>> {
    static FORMATS: OnceLock<Mutex<HashMap<(String, String), ObjectiveNumberFormat>>> =
        OnceLock::new();
    FORMATS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn score_entry_display_wire(objective: &str, owner: &str) -> Option<Vec<u8>> {
    scoreboard_entry_display_names()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(objective.to_owned(), owner.to_owned()))
        .cloned()
}

fn score_entry_number_format_wire(
    objective: &str,
    owner: &str,
) -> Option<ObjectiveNumberFormatWire> {
    let formats = scoreboard_entry_number_formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match formats.get(&(objective.to_owned(), owner.to_owned()))? {
        ObjectiveNumberFormat::Default => None,
        ObjectiveNumberFormat::Blank => Some(ObjectiveNumberFormatWire::Blank),
        ObjectiveNumberFormat::Styled(style) => {
            Some(ObjectiveNumberFormatWire::Styled(number_format_payload(style)?))
        }
        ObjectiveNumberFormat::Fixed(component) => Some(ObjectiveNumberFormatWire::Fixed(
            number_format_payload(component)?,
        )),
    }
}

/// `ScoreboardCommand.parseNumberFormat` / `ScoreboardCommand.addNumberFormats`:
/// a bare `blank` (`BlankFormat`), `styled <style>` (`StyleArgument`, which is a
/// JSON *object* — `Style.Serializer` is a map codec), or `fixed <component>`
/// (`ComponentArgument`, any text component). No argument at all clears the
/// override, because vanilla's `numberformat` literal itself executes with a
/// null format (`aoe.a(ep, ArgumentBuilder, aoe$a)` bytecode).
fn parse_objective_number_format(rest: &[&str]) -> Result<ObjectiveNumberFormat, String> {
    let (kind, payload) = match rest {
        [] => return Ok(ObjectiveNumberFormat::Default),
        [kind, rest @ ..] => (*kind, rest.join(" ")),
    };
    let parsed = |text: &str| -> Result<J, String> {
        if text.trim().is_empty() {
            return Err("Expected a JSON text component".into());
        }
        match jparse(text.as_bytes()) {
            Some(value) if !matches!(value, J::Null) => Ok(value),
            _ => Err(format!("Invalid JSON text component '{text}'")),
        }
    };
    let component = |text: &str| parsed(text).map(|_| text.trim().to_owned());
    match kind {
        "blank" if payload.is_empty() => Ok(ObjectiveNumberFormat::Blank),
        "styled" => match parsed(&payload)? {
            // `Style.Serializer` is a map codec: a bare string or a list cannot
            // decode client-side, so it is refused at parse time rather than
            // sent as a payload the client would fail to read.
            J::Obj(_) => Ok(ObjectiveNumberFormat::Styled(payload.trim().to_owned())),
            _ => Err(format!("Expected a JSON style object '{payload}'")),
        },
        "fixed" => component(&payload).map(ObjectiveNumberFormat::Fixed),
        other => Err(format!("Unknown number format '{other}'")),
    }
}

fn apply_scoreboard_command(board: &mut ScoreboardEngine, args: &[&str]) -> Result<String, String> {
    // Vanilla `ObjectiveCriteria` accepts every core, team-kill and stat
    // criterion name at parse time; `ScoreboardCriteria::parse` owns that
    // registry, so no alias is rewritten here.
    let entries = match args {
        ["players", "operation", owner, objective, _, source, source_objective] => {
            &[(*owner, *objective), (*source, *source_objective)][..]
        }
        ["players", "set" | "add" | "remove" | "enable", owner, objective, ..] => {
            &[(*owner, *objective)][..]
        }
        _ => &[],
    };
    if entries
        .iter()
        .any(|&(owner, objective)| !scoreboard_entry_available(board, owner, objective))
    {
        return Err("Too many scores for objective".into());
    }
    if let [(first, objective), (second, other)] = entries {
        if objective == other
            && first != second
            && board.scores.get(*objective).is_some_and(|scores| {
                scores.len() == SCOREBOARD_ENTRY_LIMIT - 1
                    && !scores.contains_key(*first)
                    && !scores.contains_key(*second)
            })
        {
            return Err("Too many scores for objective".into());
        }
    }
    // Vanilla `ServerScoreboard` keeps a tracked set — objectives bound to a
    // display slot — and only sends objective/score/reset packets to clients
    // tracking that objective. Snapshot the slots before the command mutates
    // them so `remove` can still tell whether its audience existed.
    let prior_display = board.display_slots.clone();
    let reset_all_tracked = if let ["players", "reset", owner] = args {
        prior_display.iter().flatten().any(|slot| {
            board
                .scores
                .get(slot.as_str())
                .is_some_and(|scores| scores.contains_key(*owner))
        })
    } else {
        false
    };
    let reply = match args {
        ["objectives", "modify", name, "displayname", text @ ..] if !text.is_empty() => {
            let Some(objective) = board.objectives.get_mut(*name) else {
                return Err(format!("Unknown objective: {name}"));
            };
            objective.display_name = text.join(" ");
            format!("Changed display name of objective {name}")
        }
        ["objectives", "modify", name, "rendertype", kind] => {
            let render_type = match *kind {
                "integer" => ScoreboardRenderType::Integer,
                "hearts" => ScoreboardRenderType::Hearts,
                _ => return Err(format!("Unknown render type: {kind}")),
            };
            let Some(objective) = board.objectives.get_mut(*name) else {
                return Err(format!("Unknown objective: {name}"));
            };
            objective.render_type = render_type;
            format!("Changed render type of objective {name}")
        }
        ["objectives", "modify", name, "displayautoupdate", flag] => {
            let auto_update = match *flag {
                "true" => true,
                "false" => false,
                other => return Err(format!("Invalid boolean '{other}'")),
            };
            if !board.objectives.contains_key(*name) {
                return Err(format!("Unknown objective: {name}"));
            }
            let mut overrides = scoreboard_objective_auto_update()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if overrides.len() >= MAX_SCOREBOARD_OBJECTIVE_OVERRIDES
                && !overrides.contains_key(*name)
            {
                return Err(format!(
                    "Objective auto-update overrides are capped at \
                     {MAX_SCOREBOARD_OBJECTIVE_OVERRIDES}; remove an objective before adding \
                     another"
                ));
            }
            overrides.insert((*name).to_owned(), auto_update);
            format!("Changed auto-update of objective {name}")
        }
        ["objectives", "modify", name, "numberformat", rest @ ..] => {
            let format = parse_objective_number_format(rest)?;
            if !board.objectives.contains_key(*name) {
                return Err(format!("Unknown objective: {name}"));
            }
            // The payload the client receives has to exist before the store can
            // report success: a `styled`/`fixed` text the NBT encoder cannot
            // spell is refused here instead of leaving a format that can never
            // reach `0x5e` (AGENTS.md: no unobservable fallback).
            if let ObjectiveNumberFormat::Styled(text) | ObjectiveNumberFormat::Fixed(text) = &format {
                if number_format_payload(text).is_none() {
                    return Err(format!("Invalid number format payload '{text}'"));
                }
            }
            let mut formats = scoreboard_objective_number_formats()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if matches!(format, ObjectiveNumberFormat::Default) {
                formats.remove(*name);
            } else if formats.len() >= MAX_SCOREBOARD_OBJECTIVE_OVERRIDES
                && !formats.contains_key(*name)
            {
                return Err(format!(
                    "Objective number formats are capped at \
                     {MAX_SCOREBOARD_OBJECTIVE_OVERRIDES}; remove an objective before adding \
                     another"
                ));
            } else {
                formats.insert((*name).to_owned(), format);
            }
            format!("Changed number format of objective {name}")
        }
        ["players", "display", "name", owner, objective, rest @ ..] => {
            if !board.objectives.contains_key(*objective) {
                return Err(format!("Unknown objective: {objective}"));
            }
            let key = ((*objective).to_owned(), (*owner).to_owned());
            if rest.is_empty() {
                scoreboard_entry_display_names()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                broadcast_score(board, owner, objective);
                format!("Cleared display name for {owner} in {objective}")
            } else {
                let text = rest.join(" ");
                let Some(nbt) = number_format_payload(&text) else {
                    return Err(format!("Invalid JSON text component '{text}'"));
                };
                let mut names = scoreboard_entry_display_names()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if names.len() >= MAX_SCOREBOARD_ENTRY_OVERRIDES && !names.contains_key(&key) {
                    return Err(format!(
                        "Score display overrides are capped at {MAX_SCOREBOARD_ENTRY_OVERRIDES}"
                    ));
                }
                names.insert(key, nbt);
                drop(names);
                broadcast_score(board, owner, objective);
                format!("Changed display name for {owner} in {objective}")
            }
        }
        ["players", "display", "numberformat", owner, objective, rest @ ..] => {
            let format = parse_objective_number_format(rest)?;
            if !board.objectives.contains_key(*objective) {
                return Err(format!("Unknown objective: {objective}"));
            }
            if let ObjectiveNumberFormat::Styled(text) | ObjectiveNumberFormat::Fixed(text) =
                &format
            {
                if number_format_payload(text).is_none() {
                    return Err(format!("Invalid number format payload '{text}'"));
                }
            }
            let key = ((*objective).to_owned(), (*owner).to_owned());
            let mut formats = scoreboard_entry_number_formats()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let cleared = matches!(format, ObjectiveNumberFormat::Default);
            if cleared {
                formats.remove(&key);
            } else if formats.len() >= MAX_SCOREBOARD_ENTRY_OVERRIDES
                && !formats.contains_key(&key)
            {
                return Err(format!(
                    "Score number format overrides are capped at {MAX_SCOREBOARD_ENTRY_OVERRIDES}"
                ));
            } else {
                formats.insert(key, format);
            }
            drop(formats);
            broadcast_score(board, owner, objective);
            if cleared {
                format!("Cleared number format for {owner} in {objective}")
            } else {
                format!("Changed number format for {owner} in {objective}")
            }
        }
        ["players", "list"] => {
            let mut holders: Vec<String> = board
                .scores
                .values()
                .flat_map(|scores| scores.keys().cloned())
                .collect();
            holders.sort_unstable();
            holders.dedup();
            record_command_result(holders.len() as i32);
            format!("{} score holders: {}", holders.len(), holders.join(", "))
        }
        ["players", "list", holder] => {
            let mut entries: Vec<(&str, i32)> = board
                .scores
                .iter()
                .filter_map(|(objective, scores)| {
                    scores.get(*holder).map(|score| (objective.as_str(), score.value))
                })
                .collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            record_command_result(entries.len() as i32);
            format!(
                "{} scores for {holder}: {}",
                entries.len(),
                entries
                    .iter()
                    .map(|(objective, value)| format!("[{value}] {objective}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        ["objectives", "list"] => {
            let reply = execute_scoreboard_command(board, args)?;
            record_command_result(board.objectives.len() as i32);
            reply
        }
        _ => execute_scoreboard_command(board, args)?,
    };
    // `ServerScoreboard.removeObjective` drops the objective record; the
    // command-layer facts follow it out.
    if let ["objectives", "remove", name] = args {
        scoreboard_objective_auto_update()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(*name);
        scoreboard_objective_number_formats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(*name);
        scoreboard_entry_display_names()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(obj, _), _| obj != name);
        scoreboard_entry_number_formats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(obj, _), _| obj != name);
    }
    match args {
        ["players", "reset", owner] => {
            scoreboard_entry_display_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, holder), _| holder != owner);
            scoreboard_entry_number_formats()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, holder), _| holder != owner);
        }
        ["players", "reset", owner, objective] => {
            let key = ((*objective).to_owned(), (*owner).to_owned());
            scoreboard_entry_display_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            scoreboard_entry_number_formats()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        _ => {}
    }
    for &(owner, objective) in entries {
        broadcast_score(board, owner, objective);
    }
    let tracked = |name: &str| scoreboard_tracked(board, name);
    let was_tracked =
        |name: &str| prior_display.iter().flatten().any(|slot| slot.as_str() == name);
    let packet = match args {
        ["objectives", "add", name, ..] => {
            if !tracked(name) {
                return Ok(reply);
            }
            // `tracked` reads the display slots, so the objective normally
            // exists here; a slot naming an objective the board has already
            // dropped has nothing to advertise.
            let Some(objective) = board.objective(name) else {
                return Ok(reply);
            };
            encode_scoreboard_objective(ScoreboardObjectivePacket::Create(objective, None))
        }
        ["objectives", "remove", name] => {
            if !was_tracked(name) {
                return Ok(reply);
            }
            // The client was tracking the objective through every slot that
            // showed it: vanilla clears those slots before the remove lands.
            for (index, slot) in prior_display.iter().enumerate() {
                if slot.as_deref() == Some(*name) {
                    let (_, body) = encode_scoreboard_display(SCOREBOARD_SLOTS[index], None);
                    broadcast_packet(-1, 0x57, &body);
                }
            }
            encode_scoreboard_objective(ScoreboardObjectivePacket::Remove(name))
        }
        ["objectives", "setdisplay", slot, ..] => {
            // `ServerScoreboard.setDisplayObjective`: an objective leaving the
            // slot either keeps another slot (the slot's new binding is
            // broadcast) or stops being tracked (`getStopTrackingPackets`:
            // the remove packet); the new objective then gets a display
            // packet when already tracked, or `getStartTrackingPackets`.
            // The command handler already parsed this slot when it executed, so
            // an unparsable name here is a slot the board cannot hold: there is
            // no display packet to broadcast for it.
            let Some(slot) = ScoreboardDisplaySlot::parse(slot) else {
                return Ok(reply);
            };
            let old = prior_display[slot as usize].clone();
            let new = board.display(slot);
            if let Some(old) = old.as_deref().filter(|old| Some(*old) != new) {
                if board.display_slots.iter().flatten().any(|s| s.as_str() == old) {
                    let (id, body) = encode_scoreboard_display(slot, new);
                    broadcast_packet(-1, id, &body);
                } else {
                    let (id, body) =
                        encode_scoreboard_objective(ScoreboardObjectivePacket::Remove(old));
                    broadcast_packet(-1, id, &body);
                }
            }
            match new {
                Some(name) if !was_tracked(name) => {
                    for (id, body) in scoreboard_start_tracking_packets(board, name) {
                        broadcast_packet(-1, id, &body);
                    }
                    return Ok(reply);
                }
                Some(_) => encode_scoreboard_display(slot, new),
                None => return Ok(reply),
            }
        }
        ["objectives", "modify", name, ..] => {
            if !tracked(name) {
                return Ok(reply);
            }
            // mode 2: display name, render type and `numberFormat` changed in
            // place (`ClientboundSetObjectivePacket(Objective, METHOD_CHANGE)`
            // reads all three off the `Objective`).
            let wire = objective_number_format_wire(name);
            let Some(objective) = board.objective(name) else {
                return Ok(reply);
            };
            encode_scoreboard_objective(ScoreboardObjectivePacket::Update(
                objective,
                wire.as_ref().map(ObjectiveNumberFormatWire::wire),
            ))
        }
        ["players", "reset", owner, objective @ ..] => {
            let reached_client = match objective.first() {
                Some(&name) => tracked(name),
                None => reset_all_tracked,
            };
            if !reached_client {
                return Ok(reply);
            }
            encode_scoreboard_reset(owner, objective.first().copied())
        }
        _ => return Ok(reply),
    };
    broadcast_packet(-1, packet.0, &packet.1);
    Ok(reply)
}

fn scoreboard_holders(holder: &str, source: Option<&Arc<Client>>) -> Vec<String> {
    if holder == "*" {
        let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = board
            .scores
            .values()
            .flat_map(|entries| entries.keys().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if names.is_empty() {
            names = Vec::new();
        }
        return names;
    }
    if holder.starts_with('@') {
        let (x, y, z) = source.map_or((0.0, 0.0, 0.0), |c| {
            let p = c.pos.lock().unwrap_or_else(|e| e.into_inner());
            (p.0, p.1, p.2)
        });
        let ctx = CmdCtx {
            me: source.cloned(),
            x,
            y,
            z,
        };
        ExecuteSource::new(&ctx)
            .select(holder)
            .unwrap_or_default()
            .into_iter()
            .map(|entity| entity.score_holder())
            .collect()
    } else {
        vec![holder.chars().take(64).collect()]
    }
}

fn run_scoreboard_command(args: &[&str], source: Option<&Arc<Client>>) -> String {
    if let ["players", "display", "name" | "numberformat", holder, ..] = args {
        let holders = scoreboard_holders(holder, source);
        if holders.is_empty() {
            return "No score holders found".into();
        }
        let mut args = args.to_vec();
        let mut replies = Vec::new();
        let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        for holder in &holders {
            args[3] = holder;
            replies.push(apply_scoreboard_command(&mut board, &args).unwrap_or_else(|err| err));
        }
        return replies.join("; ");
    }
    let ["players", _, holder, ..] = args else {
        let res = apply_scoreboard_command(
            &mut scoreboard().lock().unwrap_or_else(|e| e.into_inner()),
            args,
        );
        if res.is_ok() {
            match args {
                ["objectives", "add", name, ..] => command_feedback_translate(
                    "commands.scoreboard.objectives.add.success",
                    vec![ExecTag::String(NbtString::text(name))],
                ),
                ["objectives", "remove", name] => command_feedback_translate(
                    "commands.scoreboard.objectives.remove.success",
                    vec![ExecTag::String(NbtString::text(name))],
                ),
                _ => {}
            }
        }
        return res.unwrap_or_else(|err| err);
    };
    let holders = scoreboard_holders(holder, source);
    let mut args = args.to_vec();
    let sources = if let ["players", "operation", _, _, _, from, _] = args.as_slice() {
        scoreboard_holders(from, source)
            .into_iter()
            .map(Some)
            .collect()
    } else {
        vec![None]
    };
    if holders.is_empty() || sources.is_empty() {
        return "No score holders found".into();
    }
    let mut replies = Vec::new();
    let mut ok_count = 0usize;
    let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    for holder in &holders {
        args[2] = holder;
        for from in &sources {
            if let Some(from) = from {
                args[5] = from;
            }
            match apply_scoreboard_command(&mut board, &args) {
                Ok(msg) => {
                    ok_count += 1;
                    replies.push(msg);
                }
                Err(err) => replies.push(err),
            }
        }
    }
    if ok_count > 0 {
        let single = holders.len() == 1;
        let first_holder = holders[0].as_str();
        let count_str = holders.len().to_string();
        match args.as_slice() {
            ["players", "set", _, objective, value] => {
                if single {
                    command_feedback_translate(
                        "commands.scoreboard.players.set.success.single",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(first_holder)),
                            ExecTag::String(NbtString::text(value)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.scoreboard.players.set.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(&count_str)),
                            ExecTag::String(NbtString::text(value)),
                        ],
                    );
                }
            }
            ["players", op @ ("add" | "remove"), _, objective, amount] => {
                let verb = if *op == "add" { "add" } else { "remove" };
                if single {
                    let now = board.get(first_holder, objective).unwrap_or(0).to_string();
                    command_feedback_translate(
                        &format!("commands.scoreboard.players.{verb}.success.single"),
                        vec![
                            ExecTag::String(NbtString::text(amount)),
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(first_holder)),
                            ExecTag::String(NbtString::text(&now)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        &format!("commands.scoreboard.players.{verb}.success.multiple"),
                        vec![
                            ExecTag::String(NbtString::text(amount)),
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(&count_str)),
                        ],
                    );
                }
            }
            ["players", "get", _, objective] => {
                let score_val = board.get(first_holder, objective).unwrap_or(0);
                record_command_result(score_val);
                let score = score_val.to_string();
                command_feedback_translate(
                    "commands.scoreboard.players.get.success",
                    vec![
                        ExecTag::String(NbtString::text(first_holder)),
                        ExecTag::String(NbtString::text(&score)),
                        ExecTag::String(NbtString::text(objective)),
                    ],
                );
            }
            ["players", "reset", _, objective] => {
                if single {
                    command_feedback_translate(
                        "commands.scoreboard.players.reset.specific.single",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(first_holder)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.scoreboard.players.reset.specific.multiple",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(&count_str)),
                        ],
                    );
                }
            }
            ["players", "reset", _] => {
                if single {
                    command_feedback_translate(
                        "commands.scoreboard.players.reset.all.single",
                        vec![ExecTag::String(NbtString::text(first_holder))],
                    );
                } else {
                    command_feedback_translate(
                        "commands.scoreboard.players.reset.all.multiple",
                        vec![ExecTag::String(NbtString::text(&count_str))],
                    );
                }
            }
            ["players", "enable", _, objective] => {
                if single {
                    command_feedback_translate(
                        "commands.scoreboard.players.enable.success.single",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(first_holder)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.scoreboard.players.enable.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(objective)),
                            ExecTag::String(NbtString::text(&count_str)),
                        ],
                    );
                }
            }
            ["players", "operation", _, target_obj, _, _, _] => {
                if single {
                    let now = board.get(first_holder, target_obj).unwrap_or(0).to_string();
                    command_feedback_translate(
                        "commands.scoreboard.players.operation.success.single",
                        vec![
                            ExecTag::String(NbtString::text(target_obj)),
                            ExecTag::String(NbtString::text(first_holder)),
                            ExecTag::String(NbtString::text(&now)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.scoreboard.players.operation.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(target_obj)),
                            ExecTag::String(NbtString::text(&count_str)),
                        ],
                    );
                }
            }
            _ => {}
        }
    }
    replies.join("; ")
}

fn run_trigger_command(args: &[&str], source: Option<&Arc<Client>>) -> String {
    let Some(player) = source else {
        return "trigger: player only".into();
    };
    let (objective, set, amount) = match args {
        [objective] => (*objective, false, 1),
        [objective, op @ ("set" | "add"), amount] => {
            let Ok(amount) = amount.parse::<i32>() else {
                return "Invalid trigger amount".into();
            };
            (*objective, *op == "set", amount)
        }
        _ => return "Usage: /trigger <objective> [add|set <amount>]".into(),
    };
    let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    let delta = if set {
        amount.wrapping_sub(board.get(&player.name, objective).unwrap_or(0))
    } else {
        amount
    };
    match board.trigger_add(&player.name, objective, delta) {
        Ok(value) => {
            broadcast_score(&board, &player.name, objective);
            record_command_result(value);
            format!("Triggered {objective}: now {value}")
        }
        Err(error) => scoreboard_command_error(error),
    }
}

fn facing_idx(v: &str) -> u32 {
    ["north", "east", "south", "west", "up", "down"]
        .iter()
        .position(|&x| x == v)
        .unwrap_or(0) as u32
}
/// `BlockState.is(Block)` for one state id and one block name, read from the
/// loaded registry: `Registries.BLOCK` identity, so `st` matching any state of
/// `name` — not only the block's default state — answers `true`, and no
/// property is decoded. `false` when the registry does not know the name.
fn state_is_block(reg: &crate::block_registry::BReg, st: u32, name: &str) -> bool {
    reg.checked_state(&dp_norm_id(name), &[])
        .is_some_and(|want| reg.block_id_of(st) == reg.block_id_of(want))
}
// block tags: vanilla `#namespace:tag` predicates. The enabled packs are the
// authority (vanilla `TagLoader`); `builtin_block_tags` is the fallback used
// only for tags no pack defines, and its members are the 1.21.1 jar data —
// drop them for a tag a pack resolves.
fn block_tags() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static T: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(builtin_block_tags()))
}
/// Resolve the bare (`minecraft:`-stripped) member names of a vanilla block
/// tag directly from the loaded [`BReg`] datapack tag table (`tag_members` +
/// `default_state`).
fn breg_tag_block_names(tag: &str) -> Vec<String> {
    let Some(reg) = breg() else {
        return Vec::new();
    };
    reg.tag_members(tag)
        .iter()
        .map(|&bi| {
            let name = reg.name_of(reg.default_state(bi));
            name.strip_prefix("minecraft:").unwrap_or(name).to_owned()
        })
        .filter(|name| !name.is_empty())
        .collect()
}

fn builtin_block_tags() -> HashMap<String, Vec<String>> {
    const DEFAULT_BLOCK_TAGS: [&str; 8] = [
        "minecraft:logs",
        "minecraft:planks",
        "minecraft:leaves",
        "minecraft:wool",
        "minecraft:sand",
        "minecraft:dirt",
        "minecraft:flowers",
        "minecraft:crops",
    ];
    DEFAULT_BLOCK_TAGS
        .iter()
        .map(|&tag| (tag.to_owned(), breg_tag_block_names(tag)))
        .collect()
}

// datapack entity loot tables: data/<ns>/loot_table[s]/entities/<mob>.json
//
// `LootFunc` is the bounded 5-function subset of the legacy *pool* model
// (`loot_tables()`/`mob_loot_tables()`, lowered by `read_loot` and rolled by
// `roll_loot_seeded`). It is NOT the loot-function owner any more: the evaluator
// that applies a real `LootItemFunctions` document — 40/40 ids, `sequence`,
// `filtered`, `reference`, `item_modifier/*` — is `crate::chest_loot`, reached
// from `/item modify` through `apply_item_modifier_to_stack` and from every drop
// path through `chest_loot::evaluate_loot_table_by_id`. Retiring this subset
// means deleting `LootEntry.funcs`/`LootPool.funcs`, which `combat_and_health.rs`
// (`roll_loot_seeded`), `container_tests.rs` and `primitives_tests.rs` still
// name **and** which the live world-container fill still applies to real drops
// (`menus_and_items.rs::roll_loot_container_slots_at`, reached from the
// chest/barrel generation sites in `main.rs`), so it is a follow-up in those
// files rather than a second parser here. That fill is the one remaining place
// a rolled container sees only this 4-function subset instead of `chest_loot`.
// `set_count` folds into min/max at parse time.
#[derive(Clone)]
// the variants are the vanilla loot-function ids (set_name, set_lore, set_enchantments,
// set_damage); shortening them would hide which function each one is
#[allow(clippy::enum_variant_names)]
enum LootFunc {
    SetName(String),
    SetLore(Vec<String>, bool),        // replace | append
    SetEnchant(Vec<(i64, i64)>, bool), // entries, add?
    SetDamage(f32),                    // fraction of max damage
}
struct LootEntry {
    item: i64,
    min: u8,
    max: u8,
    funcs: Vec<LootFunc>,
}
struct LootPool {
    rolls: u8,
    chance: f32,
    entries: Vec<LootEntry>,
    funcs: Vec<LootFunc>,
}
fn parse_loot_funcs(json: &str) -> Vec<LootFunc> {
    // accepts an object {"function":...} or an array of them
    let t = json.trim();
    let objs: Vec<&str> = if t.starts_with('[') {
        jobjects(t)
    } else {
        vec![t]
    };
    let mut out = Vec::new();
    for o in objs {
        let Some(f) = jstr(o, "function") else {
            continue;
        };
        match f.trim_start_matches("minecraft:") {
            "set_name" => {
                let n = jblock(o, "name")
                    .and_then(|b| jstr(b, "text"))
                    .or_else(|| jstr(o, "name"))
                    .unwrap_or_default();
                if !n.is_empty() {
                    out.push(LootFunc::SetName(n.to_string()))
                }
            }
            "set_lore" => {
                let append = jstr(o, "mode")
                    .map(|m| m.contains("append"))
                    .unwrap_or(false);
                let mut ls = Vec::new();
                if let Some(la) = jarray(o, "lore") {
                    for lb2 in jobjects(la) {
                        let t = jstr(lb2, "text")
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| lb2.trim_matches('"').to_string());
                        if !t.is_empty() {
                            ls.push(t)
                        }
                    }
                }
                out.push(LootFunc::SetLore(ls, append));
            }
            "set_enchantments" => {
                let add = o.contains("\"add\":true") || o.contains("\"add\": true");
                let mut ls = Vec::new();
                if let Some(eb) = jblock(o, "enchantments") {
                    let eb = eb.trim_start_matches('{').trim_end_matches('}');
                    for kv in eb.split(',') {
                        if let Some((en, lv)) = kv.rsplit_once(':') {
                            let en = en.trim().trim_matches('"').trim_start_matches("minecraft:");
                            if let (Some(id), Ok(l)) = (enchant_id(en), lv.trim().parse::<i64>()) {
                                ls.push((id, l.max(1)));
                            }
                        }
                    }
                }
                out.push(LootFunc::SetEnchant(ls, add));
            }
            "set_damage" => {
                // damage is a float fraction of max durability
                let mut val = jstr(o, "damage").and_then(|x| x.parse::<f32>().ok());
                if val.is_none() {
                    if let Some(ki) = o.find("\"damage\":") {
                        let tail = &o[ki + 9..];
                        let num: String = tail
                            .chars()
                            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                            .collect();
                        val = num.parse::<f32>().ok();
                    }
                }
                if let Some(d) = val {
                    out.push(LootFunc::SetDamage(d))
                }
            }
            _ => {}
        }
    }
    out
}
fn apply_loot_funcs(st: &mut Stack, funcs: &[LootFunc]) {
    for f in funcs {
        match f {
            LootFunc::SetName(t) => comp_set(&mut st.2, COMP_CUSTOM_NAME, nbt_string(t)),
            LootFunc::SetLore(ls, append) => {
                let mut elems: Vec<Vec<u8>> = Vec::new();
                if *append {
                    if let Some(d) = comp_get(&st.2, COMP_LORE) {
                        let (n, mut p) = read_varint_at(d, 0);
                        for _ in 0..n.min(64) {
                            if p + 3 > d.len() || d[p] != 8 {
                                break;
                            }
                            let ln = u16::from_be_bytes([d[p + 1], d[p + 2]]) as usize;
                            let end = p + 3 + ln;
                            if end > d.len() {
                                break;
                            }
                            // Existing StringTag bytes may contain Java lone surrogates.
                            // Appending lore must not round-trip them through Rust String.
                            elems.push(d[p..end].to_vec());
                            p = end;
                        }
                    }
                }
                elems.extend(ls.iter().map(|text| nbt_string(text)));
                let mut d = Vec::new();
                write_varint(&mut d, elems.len() as i64);
                for tag in &elems {
                    d.extend_from_slice(tag);
                }
                comp_set(&mut st.2, COMP_LORE, d);
            }
            LootFunc::SetEnchant(ls, add) => {
                let mut cur = if *add {
                    enchantments_get(&st.2)
                } else {
                    Vec::new()
                };
                for (id, lv) in ls {
                    cur.retain(|(x, _)| x != id);
                    cur.push((*id, *lv));
                }
                comp_set(&mut st.2, COMP_ENCHANTMENTS, enchantments_data(&cur, true));
            }
            LootFunc::SetDamage(frac) => {
                if let Some(maxd) = tool_max_damage(st.0)
                    .or_else(|| armor_max_damage(st.0))
                    .or_else(|| comp_varint(&st.2, COMP_MAX_DAMAGE))
                {
                    comp_set_varint(&mut st.2, COMP_DAMAGE, (frac * maxd as f32) as i64);
                }
            }
        }
    }
}
// path-keyed tables for /loot (entities/* also mirror into mob_loot_tables)
fn loot_tables() -> &'static Mutex<HashMap<String, Vec<LootPool>>> {
    static R: OnceLock<Mutex<HashMap<String, Vec<LootPool>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
// #197: raw `data/<ns>/loot_table[s]/**.json` bodies keyed `ns:path`, kept so
// consumers that need fields the pool parser drops can resolve a table by
// resource id. Replaced wholesale on every datapack publish, so /reload and
// datapack enable/disable keep it in step with the parsed registries.
fn raw_loot_tables() -> &'static Mutex<HashMap<String, String>> {
    static R: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
/// The raw JSON body of the loot table `ns:path` (a bare path reads as
/// `minecraft:`), or `None` when no enabled datapack provides it. This is what
/// `chest_loot`'s datapack-override half reads on every roll, so a `/reload` is
/// visible immediately.
fn loot_table_json(id: &str) -> Option<String> {
    let id = if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    };
    raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
}
/// `entities/<mob>` tables in the bounded pool shape, keyed by entity type.
///
/// No roll path reads this any more: mob death, `/loot kill`, and every other
/// entity producer resolve the raw document through
/// `chest_loot::evaluate_loot_table_by_id`. It survives as the datapack-load
/// seam the reload test observes (and the mod-underlay publish target), so the
/// entity-table parser stays covered; new consumers must not roll from it.
fn mob_loot_tables() -> &'static Mutex<HashMap<i64, Vec<LootPool>>> {
    static R: OnceLock<Mutex<HashMap<i64, Vec<LootPool>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
// item modifiers: data/<ns>/item_modifier/*.json are owned by `chest_loot`
// (`note_item_modifier_body` / `publish_item_modifier_bodies`), not by a
// command-layer parsed list.

// datapack advancements: id -> criteria set (name -> trigger[, entity type])
struct Advancement {
    title: String,
    criteria: Vec<(String, String, Option<i64>)>,
}

/// Requirement groups and trigger condition payloads belonging to a datapack
/// advancement. `Advancement` keeps its long-standing tuple shape for the
/// fast-path tests and cross-module users; this side table carries the JSON
/// structure those tuples cannot represent.
#[derive(Clone, Default)]
struct AdvancementExtras {
    /// Outer AND of inner OR alternative criterion names.
    requirements: Vec<Vec<String>>,
    /// Criterion name -> its unparsed `conditions` object. Retaining the JSON
    /// preserves item/entity/location/recipe predicates even when a trigger
    /// currently supplies only part of that runtime context.
    predicates: HashMap<String, crate::json::J>,
    /// Vanilla `DisplayInfo.shouldAnnounceChat()`: `Some(false)` for display-less
    /// recipe advancements or advancements with `display.announce_to_chat: false`.
    announce_to_chat: Option<bool>,
    /// The advancement's `rewards` block, paid once on completion
    /// (`Advancement.performRewards`): experience points, recipe unlocks, loot
    /// tables and a function hook.
    rewards: AdvancementRewards,
}
fn advancements() -> &'static Mutex<HashMap<String, Advancement>> {
    static R: OnceLock<Mutex<HashMap<String, Advancement>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
fn advancement_extras() -> &'static Mutex<HashMap<String, AdvancementExtras>> {
    static R: OnceLock<Mutex<HashMap<String, AdvancementExtras>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
fn drop_orphaned_advancement_extras(
    extras: &mut HashMap<String, AdvancementExtras>,
    advancements: &HashMap<String, Advancement>,
) {
    extras.retain(|id, _| advancements.contains_key(id));
}
// player -> granted adv ids (persisted); player -> adv -> completed criteria
fn adv_done() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    static R: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
fn player_advancements() -> &'static Mutex<AdvancementTracker> {
    static TRACKER: OnceLock<Mutex<AdvancementTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(AdvancementTracker::default()))
}

fn advancement_time_ms() -> i64 {
    // This is the protocol's earned-at timestamp, independent of simulation time.
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis() as i64
}

fn send_advancement_delta(tracker: &mut AdvancementTracker, c: &Client, reset: bool) {
    if let Some(delta) = tracker.take_delta(&c.name, reset) {
        let (id, body) = delta.into_packet();
        let mut socket = c.sock.lock().unwrap_or_else(|e| e.into_inner());
        if send_packet(&mut socket, id, body).is_err() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn restore_player_advancements(tracker: &mut AdvancementTracker, name: &str) {
    if let Some(earned) = adv_done().lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        let now = advancement_time_ms();
        for id in earned {
            // A legacy save records only completed IDs. Preserve precise criteria
            // and timestamps when this tracker already has progress for the ID.
            if !tracker
                .progress
                .get(name)
                .is_some_and(|rows| rows.contains_key(id.as_str()))
            {
                tracker.grant_only(name, id, now);
            }
        }
    }
}

fn run_advancement_command(args: &[&str], source: Option<&Arc<Client>>) -> String {
    let [action @ ("grant" | "revoke" | "query"), target, scope @ ..] = args else {
        return "Usage: /advancement grant|revoke|query <target> <scope>".into();
    };
    let targets = player_command_targets(target, source);
    if targets.is_empty() {
        return "No player found".into();
    }
    let mut tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
    if *action == "query" {
        return run_advancement_query(&tracker, &targets, scope);
    }
    let now = advancement_time_ms();
    let mut replies = Vec::new();
    let mut succeeded = 0usize;
    let mut total_changed = 0usize;
    let mut resolved = args.to_vec();
    for c in targets.iter() {
        resolved[1] = &c.name;
        let reply = execute_advancement_command(&mut tracker, &resolved, now);
        let ok_for_target = reply.is_ok();
        let datapack_ids = match scope {
            ["everything"] => advancements()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .filter(|id| tracker.definition(id).is_none())
                .cloned()
                .collect(),
            ["only", id] => {
                let id = if id.contains(':') {
                    (*id).into()
                } else {
                    format!("minecraft:{id}")
                };
                if tracker.definition(&id).is_none()
                    && advancements().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&id)
                {
                    vec![id]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        {
            let mut done = adv_done().lock().unwrap_or_else(|e| e.into_inner());
            let earned = done.entry(c.name.clone()).or_default();
            let before_len = earned.len();
            if reply.is_ok() {
                let progress = tracker.progress.get(&c.name);
                for definition in tracker.definitions {
                    // The legacy save records completion independently of parent visibility.
                    let complete = progress
                        .and_then(|rows| rows.get(definition.id))
                        .is_some_and(|criteria| {
                            definition
                                .requirements
                                .iter()
                                .all(|group| group.iter().any(|name| criteria.contains_key(name)))
                        });
                    if complete {
                        earned.insert(definition.id.to_owned());
                    } else {
                        earned.remove(definition.id);
                    }
                }
            }
            for id in &datapack_ids {
                if *action == "grant" {
                    earned.insert(id.clone());
                    #[cfg(feature = "mod-suite")]
                    let _ = live_progression_grant(&c.name, id);
                } else {
                    earned.remove(id);
                }
            }
            let after_len = earned.len();
            total_changed += after_len.abs_diff(before_len);
        }
        send_advancement_delta(&mut tracker, c, false);
        if ok_for_target || !datapack_ids.is_empty() {
            succeeded += 1;
        }
        replies.push(match reply {
            Err(_) if !datapack_ids.is_empty() => format!("{action} applied for {}", c.name),
            Ok(text) | Err(text) => text,
        });
    }
    if succeeded > 0 {
        record_command_result(total_changed.max(succeeded) as i32);
        let single_adv = matches!(scope, ["only", _] | ["only", _, _]);
        let single_target = targets.len() == 1;
        let key = match (*action, single_adv, single_target) {
            ("grant", true, true) => "commands.advancement.grant.one.to.one.success",
            ("grant", true, false) => "commands.advancement.grant.one.to.many.success",
            ("grant", false, true) => "commands.advancement.grant.many.to.one.success",
            ("grant", false, false) => "commands.advancement.grant.many.to.many.success",
            (_, true, true) => "commands.advancement.revoke.one.to.one.success",
            (_, true, false) => "commands.advancement.revoke.one.to.many.success",
            (_, false, true) => "commands.advancement.revoke.many.to.one.success",
            (_, false, false) => "commands.advancement.revoke.many.to.many.success",
        };
        let first_arg = match scope {
            ["only", id] | ["only", id, _] => (*id).to_owned(),
            _ => succeeded.to_string(),
        };
        let second_arg = if single_target {
            targets[0].name.clone()
        } else {
            targets.len().to_string()
        };
        command_feedback_translate(
            key,
            vec![
                ExecTag::String(NbtString::text(&first_arg)),
                ExecTag::String(NbtString::text(&second_arg)),
            ],
        );
    }
    replies.join("; ")
}

struct Bossbar {
    name: String,
    color: u8,
    style: u8,
    value: i32,
    max: i32,
    visible: bool,
    /// Vanilla `BossEvent` properties — `/bossbar` never exposes them, but
    /// boss-event producers (raids, dragon fight) set them and they ride the
    /// wire in the add packet's flag byte and UPDATE_PROPERTIES (action 5).
    darken_screen: bool,
    play_boss_music: bool,
    create_world_fog: bool,
    players: HashSet<[u8; 16]>,
}
impl Bossbar {
    fn progress(&self) -> f32 {
        (self.value as f32 / self.max as f32).clamp(0.0, 1.0)
    }

    /// Vanilla `ClientboundBossEventPacket` flag byte:
    /// `darkenScreen | playBossMusic << 1 | createWorldFog << 2`.
    fn flags(&self) -> u8 {
        u8::from(self.darken_screen)
            | (u8::from(self.play_boss_music) << 1)
            | (u8::from(self.create_world_fog) << 2)
    }

    fn shown_to(&self, player: &Client) -> bool {
        self.visible && self.players.contains(&player.uuid)
    }
}
fn bossbars() -> &'static Mutex<HashMap<String, Bossbar>> {
    static R: OnceLock<Mutex<HashMap<String, Bossbar>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
fn bossbar_uuid(id: &str) -> [u8; 16] {
    // stable uuid: double FNV-ish hash of the id string
    let mut ha = megu_core::hash::Fnv1a64::new();
    ha.update_str(id);
    let a = ha.finish();
    let mut b: u64 = 0x9e3779b97f4a7c15;
    for ch in id.bytes() {
        b = (b ^ ch as u64).wrapping_mul(0xc6a4a7935bd1e995);
    }
    let mut u = [0u8; 16];
    u[..8].copy_from_slice(&a.to_be_bytes());
    u[8..].copy_from_slice(&b.to_be_bytes());
    u
}
fn bossbar_pkt(id: &str, action: u8, bar: Option<&Bossbar>) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&bossbar_uuid(id));
    write_varint(&mut p, action as i64);
    match (action, bar) {
        (0, Some(b)) => {
            // add: title, health, color, dividers, flags
            p.extend_from_slice(&chat_nbt(&b.name));
            p.extend_from_slice(&b.progress().to_be_bytes());
            write_varint(&mut p, b.color as i64);
            write_varint(&mut p, b.style as i64);
            p.push(b.flags());
        }
        (2, Some(b)) => p.extend_from_slice(&b.progress().to_be_bytes()),
        (3, Some(b)) => p.extend_from_slice(&chat_nbt(&b.name)),
        (4, Some(b)) => {
            write_varint(&mut p, b.color as i64);
            write_varint(&mut p, b.style as i64);
        }
        // UPDATE_PROPERTIES: the darken-screen / boss-music / world-fog flag
        // byte alone, sent to every player the bar is currently shown to.
        (5, Some(b)) => p.push(b.flags()),
        _ => {}
    }
    p
}
/// Vanilla `ClientboundBossEventPacket` (`0x0a`) for entity-owned boss bars
/// (`EndDragonFight` / `WitherBoss`): carries a translatable component title
/// (`entity.minecraft.ender_dragon` / `entity.minecraft.wither`), progress,
/// color, overlay, and flags keyed by a deterministic entity UUID.
fn entity_bossbar_pkt(
    id: &str,
    action: u8,
    title_key: &str,
    progress: f32,
    color: u8,
    style: u8,
    flags: u8,
) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&bossbar_uuid(id));
    write_varint(&mut p, action as i64);
    match action {
        0 => {
            p.extend_from_slice(&translate_component_nbt(title_key));
            p.extend_from_slice(&progress.clamp(0.0, 1.0).to_be_bytes());
            write_varint(&mut p, color as i64);
            write_varint(&mut p, style as i64);
            p.push(flags);
        }
        2 => p.extend_from_slice(&progress.clamp(0.0, 1.0).to_be_bytes()),
        _ => {}
    }
    p
}
fn run_bossbar_command(args: &[&str], source: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /bossbar add|remove|set|list|get";
    let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
    if args == ["list"] {
        let mut ids: Vec<_> = bars.keys().cloned().collect();
        ids.sort();
        record_command_result(ids.len() as i32);
        return format!("{} bossbars: {}", ids.len(), ids.join(", "));
    }
    let [operation, raw_id, rest @ ..] = args else {
        return USAGE.into();
    };
    let id = if raw_id.contains(':') {
        raw_id.to_string()
    } else {
        format!("minecraft:{raw_id}")
    };
    if *operation == "add" && !rest.is_empty() {
        if bars.contains_key(&id) {
            return format!("Bossbar '{id}' already exists");
        }
        bars.insert(
            id.clone(),
            Bossbar {
                name: rest.join(" "),
                color: 6,
                style: 0,
                value: 0,
                max: 100,
                visible: true,
                // Vanilla `BossEvent` defaults: all three properties on.
                darken_screen: true,
                play_boss_music: true,
                create_world_fog: true,
                players: HashSet::new(),
            },
        );
        command_feedback_translate(
            "commands.bossbar.create.success",
            vec![ExecTag::String(NbtString::text(&id))],
        );
        // Vanilla BossBarCommands.createBar returns total custom bossbar count.
        record_command_result(bars.len() as i32);
        return format!("Created bossbar {id}");
    }
    let Some(bar) = bars.get_mut(&id) else {
        return format!("Unknown bossbar '{id}'");
    };
    let online = client_snapshot();
    let send = |player: &Client, action, bar: Option<&Bossbar>| {
        let _ = send_packet(
            &mut player.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x0a,
            bossbar_pkt(&id, action, bar),
        );
    };
    match (*operation, rest) {
        ("remove", []) => {
            for player in online.iter().filter(|p| bar.shown_to(p)) {
                send(player, 1, None);
            }
            bars.remove(&id);
            record_command_result(bars.len() as i32);
            command_feedback_translate(
                "commands.bossbar.remove.success",
                vec![ExecTag::String(NbtString::text(&id))],
            );
            return format!("Removed bossbar {id}");
        }
        ("get", ["max"]) => {
            record_command_result(bar.max);
            return format!("Bossbar {id} max is {}", bar.max);
        }
        ("get", ["value"]) => {
            record_command_result(bar.value);
            return format!("Bossbar {id} value is {}", bar.value);
        }
        ("get", ["visible"]) => {
            record_command_result(i32::from(bar.visible));
            return format!("Bossbar {id} visible is {}", bar.visible);
        }
        ("get", ["players"]) => {
            let mut names: Vec<_> = online
                .iter()
                .filter(|p| bar.players.contains(&p.uuid))
                .map(|p| p.name.as_str())
                .collect();
            names.sort_unstable();
            // The player count is Vanilla's `bossbar get players` result;
            // reporting it here is what `/execute store result` records.
            record_command_result(names.len() as i32);
            return format!(
                "{} player(s) on bossbar {id}: {}",
                names.len(),
                names.join(", ")
            );
        }
        ("set", ["players", targets @ ..]) if targets.len() <= 1 => {
            let players = if let Some(selector) = targets.first() {
                let selected = resolve_selector(selector, source);
                let players: HashSet<_> = online
                    .iter()
                    .filter(|p| selected.iter().any(|eid| *eid == p.eid.to_string()))
                    .map(|p| p.uuid)
                    .collect();
                if players.is_empty() {
                    return "No players found".into();
                }
                players
            } else {
                HashSet::new()
            };
            if bar.players == players {
                return "Nothing changed. Those players are already on the bossbar".into();
            }
            let old = std::mem::replace(&mut bar.players, players);
            if bar.visible {
                for player in &online {
                    match (
                        old.contains(&player.uuid),
                        bar.players.contains(&player.uuid),
                    ) {
                        (false, true) => send(player, 0, Some(bar)),
                        (true, false) => send(player, 1, None),
                        _ => {}
                    }
                }
            }
        }
        ("set", ["visible", "true" | "false"]) => {
            let visible = rest[1] == "true";
            if bar.visible == visible {
                return if visible {
                    "Nothing changed. The bossbar is already visible".into()
                } else {
                    "Nothing changed. The bossbar is already hidden".into()
                };
            }
            bar.visible = visible;
            record_command_result(0);
            for player in online.iter().filter(|p| bar.players.contains(&p.uuid)) {
                send(player, if visible { 0 } else { 1 }, Some(bar));
            }
        }
        ("set", [field @ ("value" | "max"), number]) => {
            let min = i32::from(*field == "max");
            let Ok(number) = number.parse::<i32>() else {
                return format!("{field} must be an integer of at least {min}");
            };
            if number < min {
                return format!("{field} must be an integer of at least {min}");
            }
            let previous = bar.progress();
            if (*field == "max" && bar.max == number) || (*field == "value" && bar.value == number) {
                return "Nothing changed. That is already the value of the bossbar".into();
            }
            if *field == "max" {
                bar.max = number;
            } else {
                bar.value = number;
            }
            record_command_result(number);
            if bar.progress() != previous {
                for player in online.iter().filter(|p| bar.shown_to(p)) {
                    send(player, 2, Some(bar));
                }
            }
        }
        ("set", ["name", name @ ..]) if !name.is_empty() => {
            let new_name = name.join(" ");
            if bar.name == new_name {
                return "Nothing changed. That is already the name of the bossbar".into();
            }
            bar.name = new_name;
            for player in online.iter().filter(|p| bar.shown_to(p)) {
                send(player, 3, Some(bar));
            }
        }
        ("set", [field @ ("color" | "style"), value]) => {
            if *field == "color" {
                // Vanilla `BossBarColor.values()` order — the ordinal is the wire id and the
                // names are the enum's `StringRepresentable` spellings. The pinned 1.21.1 jar
                // keeps both in the class initializer, so they come from the behaviour artifact's
                // `boss_bar_colors` section (the same enum dump shape as `chat_formattings`); a
                // checkout without the artifact rejects the colour rather than accepting one it
                // cannot encode.
                let Some(color) = crate::block_behaviour_facts()
                    .and_then(|facts| facts.boss_bar_color_id(value))
                else {
                    return "Unknown bossbar color".into();
                };
                if bar.color == color {
                    return "Nothing changed. That is already the color of the bossbar".into();
                }
                bar.color = color;
            } else {
                let styles = [
                    "progress",
                    "notched_6",
                    "notched_10",
                    "notched_12",
                    "notched_20",
                ];
                let Some(style) = styles.iter().position(|name| name == value) else {
                    return "Unknown bossbar style".into();
                };
                if bar.style == style as u8 {
                    return "Nothing changed. That is already the style of the bossbar".into();
                }
                bar.style = style as u8;
            }
            for player in online.iter().filter(|p| bar.shown_to(p)) {
                send(player, 4, Some(bar));
            }
        }
        _ => return USAGE.into(),
    }
    format!("Updated bossbar {id}")
}

#[cfg(test)]
mod w26_scoreboard_bossbar_tests {
    use super::*;

    fn test_client_pair(eid: i32, name: &str, uuid_byte: u8) -> (Arc<Client>, TcpStream) {
        let (mut client, rx) = crate::effect_tests::client_pair_with_eid(eid);
        client.name = name.into();
        client.uuid = [uuid_byte; 16];
        let _ = rx.set_read_timeout(Some(Duration::from_millis(200)));
        (Arc::new(client), rx)
    }

    fn drain_packets(rx: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(250);
        while let Some(pkt) = read_packet(rx, deadline) {
            out.push(pkt);
        }
        out
    }

    #[test]
    fn scoreboard_objectives_modify_and_players_display_sync_wire() {
        let _world = world_guard();
        let (client, mut rx) = test_client_pair(926_001, "w26_sb_viewer", 0x61);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        let obj = "w26_sb_obj";
        let _ = run_scoreboard_command(&["objectives", "remove", obj], None);
        assert!(run_scoreboard_command(&["objectives", "add", obj, "dummy", "Initial"], None)
            .contains("Added objective"));
        let _ = run_scoreboard_command(&["objectives", "setdisplay", "sidebar", obj], None);
        let _ = drain_packets(&mut rx);

        // objectives modify: displayname, rendertype, displayautoupdate, numberformat (+ clear)
        assert!(
            run_scoreboard_command(&["objectives", "modify", obj, "displayname", "NewTitle"], None)
                .contains("Changed display name")
        );
        assert!(
            run_scoreboard_command(&["objectives", "modify", obj, "rendertype", "hearts"], None)
                .contains("Changed render type")
        );
        assert!(run_scoreboard_command(
            &["objectives", "modify", obj, "displayautoupdate", "true"],
            None,
        )
        .contains("Changed auto-update"));
        assert!(run_scoreboard_command(
            &["objectives", "modify", obj, "numberformat", "blank"],
            None,
        )
        .contains("Changed number format"));
        let obj_pkts = drain_packets(&mut rx);
        assert!(
            obj_pkts.iter().any(|(id, _)| *id == 0x5e),
            "objectives modify must broadcast 0x5e SetObjective"
        );
        assert!(run_scoreboard_command(&["objectives", "modify", obj, "numberformat"], None)
            .contains("Changed number format"));
        assert!(objective_number_format_wire(obj).is_none());

        // players display name & numberformat (+ wire sync & clear)
        let _ = run_scoreboard_command(&["players", "set", "w26_sb_viewer", obj, "42"], None);
        let _ = drain_packets(&mut rx);

        assert!(run_scoreboard_command(
            &[
                "players",
                "display",
                "name",
                "w26_sb_viewer",
                obj,
                "{\"text\":\"Hero\"}",
            ],
            None,
        )
        .contains("Changed display name"));
        assert!(score_entry_display_wire(obj, "w26_sb_viewer").is_some());

        assert!(run_scoreboard_command(
            &[
                "players",
                "display",
                "numberformat",
                "w26_sb_viewer",
                obj,
                "fixed",
                "{\"text\":\"42pts\"}",
            ],
            None,
        )
        .contains("Changed number format"));
        assert!(matches!(
            score_entry_number_format_wire(obj, "w26_sb_viewer"),
            Some(ObjectiveNumberFormatWire::Fixed(_))
        ));
        let score_pkts = drain_packets(&mut rx);
        let (expected_id, _) = encode_scoreboard_score("w26_sb_viewer", obj, 42, None, None);
        assert!(
            score_pkts.iter().any(|(id, _)| *id == expected_id),
            "players display updates must broadcast SetScore"
        );

        // Clear display name and numberformat
        assert!(
            run_scoreboard_command(&["players", "display", "name", "w26_sb_viewer", obj], None)
                .contains("Cleared display name")
        );
        assert!(score_entry_display_wire(obj, "w26_sb_viewer").is_none());
        assert!(run_scoreboard_command(
            &["players", "display", "numberformat", "w26_sb_viewer", obj],
            None,
        )
        .contains("Cleared number format"));
        assert!(score_entry_number_format_wire(obj, "w26_sb_viewer").is_none());

        let _ = run_scoreboard_command(&["objectives", "remove", obj], None);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != client.eid);
    }

    #[test]
    fn bossbar_set_players_syncs_add_and_remove_packets_live() {
        let _world = world_guard();
        let (alice, mut rx_alice) = test_client_pair(926_010, "w26_bb_alice", 0x71);
        let (bob, mut rx_bob) = test_client_pair(926_011, "w26_bb_bob", 0x72);
        {
            let mut list = clients().lock().unwrap_or_else(|e| e.into_inner());
            list.push(alice.clone());
            list.push(bob.clone());
        }

        let bar_id = "w26:boss";
        let _ = run_bossbar_command(&["remove", bar_id], None);
        assert_eq!(
            run_bossbar_command(&["add", bar_id, "W26 Boss"], None),
            "Created bossbar w26:boss"
        );

        // Add Alice -> Alice gets Add (action 0), Bob gets nothing.
        assert_eq!(
            run_bossbar_command(&["set", bar_id, "players", "w26_bb_alice"], None),
            "Updated bossbar w26:boss"
        );
        let alice_add = drain_packets(&mut rx_alice);
        let bob_none = drain_packets(&mut rx_bob);
        assert!(
            alice_add
                .iter()
                .any(|(id, body)| *id == 0x0a && body.get(16) == Some(&0)),
            "Alice must receive BossEvent Add (0x0a action 0): {alice_add:?}"
        );
        assert!(bob_none.is_empty(), "Bob must not receive Add yet");

        // Switch players to Bob -> Alice gets Remove (action 1), Bob gets Add (action 0).
        assert_eq!(
            run_bossbar_command(&["set", bar_id, "players", "w26_bb_bob"], None),
            "Updated bossbar w26:boss"
        );
        let alice_rem = drain_packets(&mut rx_alice);
        let bob_add = drain_packets(&mut rx_bob);
        assert!(
            alice_rem
                .iter()
                .any(|(id, body)| *id == 0x0a && body.get(16) == Some(&1)),
            "Alice must receive BossEvent Remove (0x0a action 1): {alice_rem:?}"
        );
        assert!(
            bob_add
                .iter()
                .any(|(id, body)| *id == 0x0a && body.get(16) == Some(&0)),
            "Bob must receive BossEvent Add (0x0a action 0): {bob_add:?}"
        );

        // Clear players -> Bob gets Remove (action 1).
        assert_eq!(
            run_bossbar_command(&["set", bar_id, "players"], None),
            "Updated bossbar w26:boss"
        );
        let bob_rem = drain_packets(&mut rx_bob);
        assert!(
            bob_rem
                .iter()
                .any(|(id, body)| *id == 0x0a && body.get(16) == Some(&1)),
            "Bob must receive BossEvent Remove on clear: {bob_rem:?}"
        );

        let _ = run_bossbar_command(&["remove", bar_id], None);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != alice.eid && c.eid != bob.eid);
    }
}

fn adv_prog() -> &'static Mutex<Advancements> {
    static R: OnceLock<Mutex<Advancements>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
// event -> mark matching criteria, grant when ALL criteria done, announce
/// Event name → the (advancement id, criterion name) pairs that can fire on it.
///
/// `adv_event` used to scan every loaded advancement (and every criterion of each) on
/// every event, and the tick loop fires the `tick` event once per player per tick.
/// Measured: `env/effects` — which is `effects::tick_effects` → `adv_event(name,
/// "tick")` — was 8.87 ms of a 9.3 ms tick body under one moving viewer, i.e. most of
/// the tick thread's CPU, for a lookup that can be a map hit.
///
/// The rest of the scan only exists to find advancements whose criteria all hold; an
/// advancement can only newly complete on an event that matches one of its criteria, so
/// visiting the matching ones is equivalent. The index follows the datapack revision.
type AdvancementEventIndex = HashMap<String, Vec<(String, String)>>;

/// Cached view of what an `adv_event(pname, "tick", None)` call can touch,
/// rebuilt lazily when the advancement set moves.
struct TickAdvIndex {
    /// `content_revision()` at the last re-derivation.
    revision: u64,
    /// `adv_key_fingerprint(advancements())` then: a republish bumps
    /// `revision`, but the tests that edit the map directly
    /// (`advancements().insert`, a whole-map snapshot swap) do not — the id-set
    /// fingerprint still betrays insert/remove/rename, even a same-length
    /// swap a `len()` check cannot see.
    advs_fp: u64,
    /// `(advancement id, criteria the etype=None call can record, all criteria)`
    /// for every advancement holding at least one recordable criterion — the
    /// only advancements the call can `touched`-mark and therefore grant. The
    /// full criterion list decides whether a replay would grant: an
    /// advancement whose criteria already all sit in `adv_prog` but not in
    /// `adv_done` (a revoked one) is granted again by the next call.
    candidates: Vec<(String, Vec<String>, Vec<String>)>,
    /// Whether any advancement carries a "tick" criterion at all — including
    /// etype-typed ones an `etype=None` call can never record. When none do,
    /// the full path returns before its `adv_prog` row creation and so must
    /// this verdict.
    any_tick: bool,
}

static TICK_ADV_INDEX: Mutex<TickAdvIndex> = Mutex::new(TickAdvIndex {
    revision: u64::MAX,
    advs_fp: u64::MAX,
    candidates: Vec::new(),
    any_tick: false,
});

/// Order-independent FNV-1a fingerprint of the advancement id set: an
/// insert/remove/rename changes it with or without a `content_revision()`
/// bump and regardless of the map length, so a same-length swap cannot hide
/// from the index the way `len()` would. `0` for an empty map.
fn adv_key_fingerprint(advs: &HashMap<String, Advancement>) -> u64 {
    advs.keys().fold(0u64, |acc, id| {
        acc ^ megu_core::hash::fnv1a64_str(id)
    })
}

/// The `(id, recordable criteria, all criteria)` triples an `etype=None`
/// "tick" event can mark for each advancement that has any — exactly the
/// `tr == event && (want.is_none() || *want == etype)` match the full path
/// applies — plus whether "tick" appears at all (etype-typed criteria
/// included).
type TickAdvCandidates = (Vec<(String, Vec<String>, Vec<String>)>, bool);

fn tick_adv_candidates(
    advs: &HashMap<String, Advancement>,
) -> TickAdvCandidates {
    let mut any_tick = false;
    let candidates = advs
        .iter()
        .filter_map(|(id, advancement)| {
            let mut recordable = Vec::new();
            for (criterion, trigger, want) in &advancement.criteria {
                if trigger == "tick" {
                    any_tick = true;
                    if want.is_none() {
                        recordable.push(criterion.clone());
                    }
                }
            }
            if recordable.is_empty() {
                return None;
            }
            let all: Vec<String> = advancement
                .criteria
                .iter()
                .map(|(criterion, _, _)| criterion.clone())
                .collect();
            Some((id.clone(), recordable, all))
        })
        .collect();
    (candidates, any_tick)
}

/// Fast verdict for the per-player-per-tick `adv_event(pname, "tick", None)`
/// call. Returns `true` only when replaying the full path could not record a
/// criterion or grant anything for this player: either no advancement can
/// fire on "tick" at all, or every tick criterion the call could record is
/// already in `adv_prog` (and every grantable advancement already in
/// `adv_done`). The verdict reads the same tables the full path does on every
/// call — `content_revision()` plus the id-set fingerprint for
/// `advancements()`, and `adv_prog()`/`adv_done()` directly — so
/// `/advancement grant|revoke`, a
/// datapack republish, a save load or a direct test-side mutation is seen on
/// the very next call.
fn tick_adv_settled(pname: &str) -> bool {
    let revision = content_revision();
    let mut index = TICK_ADV_INDEX.lock().unwrap_or_else(|e| e.into_inner());
    let advs = match advancements().try_lock() {
        Ok(advs) => advs,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        // The map is being republished under us; take the full path.
        Err(std::sync::TryLockError::WouldBlock) => return false,
    };
    let advs_fp = adv_key_fingerprint(&advs);
    if index.revision != revision || advs_fp != index.advs_fp {
        index.revision = revision;
        index.advs_fp = advs_fp;
        (index.candidates, index.any_tick) = tick_adv_candidates(&advs);
    }
    if !index.any_tick {
        // `by_event.get("tick")` is empty: the full path returns before even
        // the per-player `adv_prog` row exists.
        return true;
    }
    // The full path's all-granted early-out, checked with the same lock held —
    // it returns without touching `adv_prog`.
    let all_done = adv_done()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(pname)
        .map(|g| g.len() >= advs.len() && advs.keys().all(|id| g.contains(id)))
        .unwrap_or(false);
    if all_done {
        return true;
    }
    drop(advs);
    // Lock order matches the full path (`adv_prog` before `adv_done`).
    let mut prog = adv_prog().lock().unwrap_or_else(|e| e.into_inner());
    let done = adv_done().lock().unwrap_or_else(|e| e.into_inner());
    let earned = done.get(pname);
    let progress = prog.get(pname);
    let extras = advancement_extras().lock().unwrap_or_else(|e| e.into_inner());
    let settled = index
        .candidates
        .iter()
        .all(|(id, recordable, all)| {
            if earned.is_some_and(|grants| grants.contains(id)) {
                return true;
            }
            let Some(marked) = progress.and_then(|p| p.get(id)) else {
                return false;
            };
            // A replay is a no-op only when it can neither record a new
            // criterion nor grant: all recordable criteria already marked,
            // and at least one requirement group still has no completed
            // alternative (otherwise the grant scan would award it right now).
            recordable.iter().all(|criterion| marked.contains(criterion))
                && !advancement_requirements_met(id, all, marked, &extras)
        });
    if settled {
        // The full path's only unconditional side effect past the candidate
        // check is the per-player progress row; keep it identical.
        prog.entry(pname.to_string()).or_default();
    }
    settled
}

#[cfg(test)]
mod perf_adv_tick_tests {
    use super::*;

    fn cleanup(pname: &str, id: &str) {
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pname);
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pname);
    }

    /// `/advancement revoke` clears `adv_done` but leaves the criteria
    /// `adv_event` recorded in `adv_prog`; the next tick call must notice a
    /// replay would grant again rather than treating the player as settled.
    #[test]
    fn tick_adv_settled_replays_a_revoked_full_progress_grant() {
        let _guard = crate::world_guard();
        let id = "test:tick_rev";
        let pname = "TickRevTester";
        cleanup(pname, id);
        advancements().lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_string(),
            Advancement {
                title: "tick_rev".to_string(),
                criteria: vec![("seen".to_string(), "tick".to_string(), None)],
            },
        );
        assert!(!tick_adv_settled(pname));
        adv_event(pname, "tick", None);
        assert!(
            adv_done().lock().unwrap_or_else(|e| e.into_inner())[pname].contains(id)
        );
        assert!(tick_adv_settled(pname));
        // The command path clears the grant but keeps `adv_prog`: replaying
        // marks nothing new yet still grants — the verdict must say unsettled.
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(pname)
            .unwrap()
            .remove(id);
        assert!(!tick_adv_settled(pname));
        adv_event(pname, "tick", None);
        assert!(
            adv_done().lock().unwrap_or_else(|e| e.into_inner())[pname].contains(id)
        );
        assert!(tick_adv_settled(pname));
        cleanup(pname, id);
    }

    /// The one shape the settled verdict may fast-return on: every tick
    /// criterion recorded and at least one criterion a tick call can never
    /// complete, so a replay records nothing and grants nothing. Once the
    /// missing criterion lands through its own event the verdict must turn
    /// unsettled until the grant is applied.
    #[test]
    fn tick_adv_settled_on_unfinishable_progress() {
        let _guard = crate::world_guard();
        let id = "test:tick_partial";
        let pname = "TickPartialTester";
        cleanup(pname, id);
        advancements().lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_string(),
            Advancement {
                title: "tick_partial".to_string(),
                criteria: vec![
                    ("seen".to_string(), "tick".to_string(), None),
                    ("placed".to_string(), "place".to_string(), None),
                ],
            },
        );
        adv_event(pname, "tick", None);
        {
            let prog = adv_prog().lock().unwrap_or_else(|e| e.into_inner());
            assert!(prog[pname][id].contains("seen"));
            assert!(!prog[pname][id].contains("placed"));
        }
        assert!(
            !adv_done()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(pname)
                .is_some_and(|done| done.contains(id))
        );
        assert!(tick_adv_settled(pname));
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(pname)
            .unwrap()
            .get_mut(id)
            .unwrap()
            .insert("placed".to_string());
        assert!(!tick_adv_settled(pname));
        adv_event(pname, "tick", None);
        assert!(
            adv_done().lock().unwrap_or_else(|e| e.into_inner())[pname].contains(id)
        );
        assert!(tick_adv_settled(pname));
        cleanup(pname, id);
    }
}

fn advancement_requirement_groups(
    id: &str,
    criteria: &[String],
    extras: &HashMap<String, AdvancementExtras>,
) -> Vec<Vec<String>> {
    let explicit = extras
        .get(id)
        .map(|extra| extra.requirements.clone())
        .unwrap_or_default();
    if !explicit.is_empty() {
        return explicit;
    }
    // Missing `requirements` is vanilla's implicit all-criteria form: one
    // singleton OR group per criterion, ANDed together.
    criteria.iter().cloned().map(|criterion| vec![criterion]).collect()
}

fn advancement_requirements_met(
    id: &str,
    criteria: &[String],
    marked: &HashSet<String>,
    extras: &HashMap<String, AdvancementExtras>,
) -> bool {
    let groups = advancement_requirement_groups(id, criteria, extras);
    !groups.is_empty()
        && groups
            .iter()
            .all(|group| group.iter().any(|criterion| marked.contains(criterion)))
}

fn json_id_list(value: &crate::json::J) -> Vec<String> {
    match value {
        crate::json::J::Str(one) => vec![one.clone()],
        crate::json::J::Arr(items) => items
            .iter()
            .filter_map(|item| match item {
                crate::json::J::Str(one) => Some(one.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Live player state one `adv_event` call evaluates a JSON `conditions` object
/// against.
///
/// Vanilla answers these predicates from the entity that fired the trigger; this
/// event API carries only `(player, trigger, entity type, item?)`, so every
/// player-side predicate — inventory, dimension, position, biome, active
/// effects, bed occupancy — is read from the live client once per call instead
/// of once per criterion. `location`-style criteria are the common case
/// (`adventure/adventuring_time` has one criterion per biome), so the biome
/// probe is resolved on first use and shared by every criterion in the call.
///
/// Capture order matters: `adv_event` builds these facts *before* it locks
/// `advancements`/`adv_prog`/`adv_done`, because the probe takes the client
/// table, the world generator and the datapack tag maps.
#[derive(Default)]
struct AdvPlayerFacts {
    dim: Option<DimId>,
    pos: Option<(f64, f64, f64)>,
    /// `minecraft:biome` id under the player, resolved lazily.
    biome: std::cell::OnceCell<Option<String>>,
    /// Item id -> summed stack count across the player's inventory.
    items: HashMap<i64, i32>,
    /// `minecraft:mob_effect` registry ids currently active.
    effects: HashSet<i32>,
}

impl AdvPlayerFacts {
    fn capture(pname: &str) -> Self {
        let Some(client) = client_snapshot()
            .into_iter()
            .find(|client| client.name == pname)
        else {
            return Self::default();
        };
        let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
        let (x, y, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: HashMap<i64, i32> = HashMap::new();
        for stack in client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            if stack.1 > 0 {
                let count = items.entry(stack.0).or_insert(0);
                *count = count.saturating_add(i32::from(stack.1));
            }
        }
        // `Eff.id` is the internal (registry id - 1) form; the criteria name
        // registry ids, which is what the loaded effect registry answers.
        let effects = client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|effect| effect.left != 0)
            .filter_map(|effect| effects::effect_registry_id_of_internal(effect.id))
            .collect();
        Self {
            dim: Some(dim),
            pos: Some((x, y, z)),
            biome: std::cell::OnceCell::new(),
            items,
            effects,
        }
    }

    /// `minecraft:biome` id under the player, or `None` before any position is
    /// known (an offline player, or a synthetic client in a unit test).
    fn biome(&self) -> Option<&str> {
        self.biome
            .get_or_init(|| {
                let (dim, pos) = (self.dim?, self.pos?);
                worldgen::biome_name_at_dim_lockfree(
                    dim,
                    pos.0.floor() as i32,
                    pos.1.floor() as i32,
                    pos.2.floor() as i32,
                )
            })
            .as_deref()
    }
}

/// A predicate arm this event API has no carrier for, reported once per
/// `(trigger, key)` so a data path that cannot answer is never silent.
fn note_unverifiable_advancement_condition(event: &str, key: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    if note_once(&SEEN, &format!("{event}/{key}"), MAX_NOTICE_KEYS) {
        eprintln!(
            "megu-server: advancement conditions: the {event} trigger carries no {key} \
             predicate value, so that arm fails closed until the carrier exists"
        );
    }
}

/// An arm the evaluator cannot answer: vanilla grants only on a *satisfied*
/// predicate, so an unanswered arm must not decide for the trigger. It fails
/// closed and names itself once — a fabricated advancement is worse than a
/// missing one, and the notice is the carrier still to be added.
fn advancement_unanswered(event: &str, key: &str) -> bool {
    note_unverifiable_advancement_condition(event, key);
    false
}

/// `true` when every arm of one JSON object is one the evaluator answers.
/// `allowed` is the handled key set for the object's kind.
fn advancement_object_keys_known(
    value: &crate::json::J,
    allowed: &[&str],
    event: &str,
) -> bool {
    let crate::json::J::Obj(entries) = value else {
        return true;
    };
    entries
        .iter()
        .all(|(key, _)| allowed.contains(&key.as_str()) || advancement_unanswered(event, key))
}

/// Split an item-predicate id list into resolved item ids and `#tag` ids.
fn advancement_item_ids_into(
    value: &crate::json::J,
    ids: &mut Vec<i64>,
    tags: &mut Vec<String>,
) {
    // A predicate object nests its alternatives (`{"items": "x"}`,
    // `{"items": ["x", "#y"]}`), so descend before reading the literal list.
    if let Some(inner) = value.get("items").or_else(|| value.get("item")) {
        advancement_item_ids_into(inner, ids, tags);
        return;
    }
    for raw in json_id_list(value) {
        if let Some(tag) = raw.strip_prefix('#') {
            let canonical = dp_norm_id(tag);
            if !tags.contains(&canonical) {
                tags.push(canonical);
            }
        } else if let Some(item) = name_to_item(raw.trim_start_matches("minecraft:")) {
            if !ids.contains(&item) {
                ids.push(item);
            }
        }
    }
}

/// The `(item ids, #tag ids, min count, max count)` one item predicate states.
/// Vanilla's `ItemPredicate` defaults `count` to `min: 1, max: unset`.
fn advancement_item_predicate(value: &crate::json::J) -> (Vec<i64>, Vec<String>, i32, Option<i32>) {
    let mut ids: Vec<i64> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for key in ["items", "item"] {
        if let Some(node) = value.get(key) {
            advancement_item_ids_into(node, &mut ids, &mut tags);
        }
    }
    if ids.is_empty() && tags.is_empty() {
        advancement_item_ids_into(value, &mut ids, &mut tags);
    }
    let count = value.get("count");
    let min = count
        .and_then(|count| count.get("min"))
        .map_or(1, |min| min.num().max(0.0) as i32);
    let max = count
        .and_then(|count| count.get("max"))
        .map(|max| max.num() as i32);
    (ids, tags, min, max)
}

/// `true` when the summed inventory count for the items a predicate names falls
/// in its count range. `#tag` membership resolves through the loaded item-tag
/// registry (`item_in_tag`), never a literal member list.
fn advancement_item_predicate_matches(
    items: &HashMap<i64, i32>,
    predicate: &crate::json::J,
) -> bool {
    let (ids, tags, min, max) = advancement_item_predicate(predicate);
    if ids.is_empty() && tags.is_empty() {
        // No item constraint: the rest of the predicate (components, NBT) is a
        // shape this event API has no carrier for, so it cannot falsify.
        return true;
    }
    let mut total: i32 = 0;
    for (item, count) in items {
        if ids.contains(item) || tags.iter().any(|tag| item_in_tag(*item, tag)) {
            total = total.saturating_add(*count);
        }
    }
    total >= min && max.is_none_or(|max| total <= max)
}

/// `true` when one concrete stack — the item an event fired for — satisfies a
/// predicate's items/count range. The stack counts as one.
fn advancement_item_matches_given(predicate: &crate::json::J, item: i64) -> bool {
    let (ids, tags, min, max) = advancement_item_predicate(predicate);
    if ids.is_empty() && tags.is_empty() {
        return true;
    }
    let named = ids.contains(&item) || tags.iter().any(|tag| item_in_tag(item, tag));
    named && 1 >= min && max.is_none_or(|max| 1 <= max)
}

fn advancement_range_contains(range: &crate::json::J, value: f64) -> bool {
    match range {
        crate::json::J::Num(exact) => (value - *exact).abs() < 1.0e-9,
        _ => {
            range.get("min").is_none_or(|min| value >= min.num())
                && range.get("max").is_none_or(|max| value <= max.num())
        }
    }
}

/// One `predicate.location` object: dimension, biomes (plain id or `#tag` via
/// the loaded biome tags) and position bounds. A key with no carrier in this
/// event API (light, block, fluid, structures, ...) fails closed through
/// [`advancement_object_keys_known`].
fn advancement_location_matches(
    facts: &AdvPlayerFacts,
    location: &crate::json::J,
    event: &str,
) -> bool {
    if !advancement_object_keys_known(
        location,
        &["dimension", "biomes", "position"],
        event,
    ) {
        return false;
    }
    if let Some(dimension) = location.get("dimension") {
        let Some(wanted) = DimId::parse_dimension_id(dimension.str()) else {
            return false;
        };
        if facts.dim != Some(wanted) {
            return false;
        }
    }
    if let Some(biomes) = location.get("biomes") {
        let wanted = json_id_list(biomes);
        if !wanted.is_empty() {
            let Some(actual) = facts.biome() else {
                return false;
            };
            let actual = dp_norm_id(actual);
            let matched = wanted.iter().any(|want| match want.strip_prefix('#') {
                Some(tag) => biome_in_tag(Some(&actual), tag),
                None => dp_norm_id(want) == actual,
            });
            if !matched {
                return false;
            }
        }
    }
    if let Some(position) = location.get("position") {
        if !advancement_object_keys_known(position, &["x", "y", "z"], event) {
            return false;
        }
        let Some((x, y, z)) = facts.pos else {
            return false;
        };
        for (axis, value) in [("x", x), ("y", y), ("z", z)] {
            if let Some(range) = position.get(axis) {
                if !advancement_range_contains(range, value) {
                    return false;
                }
            }
        }
    }
    true
}

/// The type a `minecraft:entity_properties` body names, from either the plain
/// `type` field or the 1.21 `type_specific.type` carrier.
fn advancement_entity_type_name(body: &crate::json::J) -> Option<&str> {
    body.get("type")
        .map(|value| value.str())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            body.get("type_specific")
                .and_then(|specific| specific.get("type"))
                .map(|value| value.str())
                .filter(|name| !name.is_empty())
        })
}

/// `true` when one entity predicate accepts `etype`. A predicate without a type
/// arm accepts any entity; a predicate with a type arm and no event entity
/// fails closed, exactly as vanilla's `EntityPredicate` does.
fn advancement_entity_predicate_matches(
    etype: Option<i64>,
    entry: &crate::json::J,
    event: &str,
) -> bool {
    let body = entry.get("predicate").unwrap_or(entry);
    // The body carries the arms; `condition`/`entity` name the context slot.
    // Only the type arms are answerable from an entity id: a location, effect
    // set, equipment, distance or NBT arm describes facts about the *other*
    // entity that no event carrier here describes, so each fails closed.
    if !advancement_object_keys_known(body, &["type", "type_specific"], event) {
        return false;
    }
    // `type_specific` narrows to a sub-kind (a wolf variant, a game mode). Only
    // its `type` is carried here; any other field is a missing carrier.
    if let Some(specific) = body.get("type_specific") {
        if !advancement_object_keys_known(specific, &["type"], event) {
            return false;
        }
    }
    let Some(wanted) = advancement_entity_type_name(body) else {
        return true;
    };
    let Some(etype) = etype else {
        return false;
    };
    if let Some(tag) = wanted.strip_prefix('#') {
        let Some(name) = entity_spec_by_id(etype).map(|spec| spec.name) else {
            return false;
        };
        return datapack_tag_contains("entity_type", &dp_norm_id(tag), &dp_norm_id(name));
    }
    name_to_etype(wanted.trim_start_matches("minecraft:")) == Some(etype)
}

/// An `EntityPredicate` JSON value: one predicate object, or an array of
/// alternatives (`any_of`), which is how vanilla spells several accepted types.
fn advancement_entity_predicates_match(
    etype: Option<i64>,
    value: &crate::json::J,
    event: &str,
) -> bool {
    match value {
        crate::json::J::Arr(entries) => {
            entries.is_empty()
                || entries
                    .iter()
                    .any(|entry| advancement_entity_predicate_matches(etype, entry, event))
        }
        other => advancement_entity_predicate_matches(etype, other, event),
    }
}

/// The `player` predicate list: `entity_properties` entries whose
/// `entity` is `this` (the triggering player) and whose `location` the live
/// dimension/biome/position answers. An entry aimed at another context entity
/// (`killer`, `direct_killer`, ...) is not this event's subject and cannot
/// falsify it.
fn advancement_player_predicates_match(
    facts: &AdvPlayerFacts,
    player: &crate::json::J,
    event: &str,
) -> bool {
    let entry_matches = |entry: &crate::json::J| {
        if let Some(target) = entry.get("entity") {
            if !matches!(target.str(), "this" | "") {
                return true;
            }
        }
        let Some(body) = entry.get("predicate") else {
            return true;
        };
        if !advancement_object_keys_known(body, &["type", "location"], event) {
            return false;
        }
        if let Some(kind) = body.get("type") {
            // The subject of a player predicate is the player itself.
            if !kind.str().is_empty() && name_to_etype("player") != name_to_etype(kind.str()) {
                return false;
            }
        }
        match body.get("location") {
            Some(location) => advancement_location_matches(facts, location, event),
            None => true,
        }
    };
    match player {
        crate::json::J::Arr(entries) => entries.iter().all(entry_matches),
        other => entry_matches(other),
    }
}

/// The `effects` map of `effects_changed`: every named effect must be active.
/// An amplifier/duration arm inside an entry has no carrier here, so such an
/// entry fails closed.
fn advancement_effects_match(
    facts: &AdvPlayerFacts,
    effects: &crate::json::J,
    event: &str,
) -> bool {
    let crate::json::J::Obj(entries) = effects else {
        return true;
    };
    entries.iter().all(|(name, predicate)| {
        if !advancement_object_keys_known(predicate, &[], event) {
            return false;
        }
        let Some(wanted) = effects::effect_registry_id(name) else {
            return false;
        };
        facts.effects.contains(&wanted)
    })
}

/// An item arm of a triggered event. A concrete stack from `adv_event_item`
/// answers it exactly; `inventory_changed` answers it from the live inventory;
/// any other trigger has no item carrier, so the arm fails closed and names the
/// missing carrier once. `list` selects the `items` (predicate list, ANDed)
/// versus `item` (single predicate) shape.
fn advancement_item_condition_matches(
    facts: &AdvPlayerFacts,
    event: &str,
    item: Option<i64>,
    predicate: &crate::json::J,
    list: bool,
) -> bool {
    let entries: Vec<&crate::json::J> = match (list, predicate) {
        (true, crate::json::J::Arr(entries)) => entries.iter().collect(),
        _ => vec![predicate],
    };
    for entry in entries {
        let matched = if let Some(item) = item {
            advancement_item_matches_given(entry, item)
        } else if event == "inventory_changed" {
            advancement_item_predicate_matches(&facts.items, entry)
        } else {
            return advancement_unanswered(event, "item");
        };
        if !matched {
            return false;
        }
    }
    true
}

/// Evaluate a loaded advancement criterion's JSON `conditions` for one event.
///
/// Every arm is read from the JSON the pack defines — never from a per-advancement
/// table — so a datapack's own advancement tree evaluates with the same code the
/// vanilla tree does. An arm the evaluator has no carrier for fails closed
/// through [`advancement_unanswered`]; `conditions` is a closed vocabulary, so a
/// key this list does not name is exactly such an arm.
fn advancement_conditions_match(
    facts: &AdvPlayerFacts,
    event: &str,
    etype: Option<i64>,
    item: Option<i64>,
    conditions: &crate::json::J,
) -> bool {
    if !advancement_object_keys_known(
        conditions,
        &[
            "entity", "victim", "killer", "parent", "child", "player", "to", "effects", "items",
            "item",
        ],
        event,
    ) {
        return false;
    }
    for key in ["entity", "victim", "killer"] {
        if let Some(entity) = conditions.get(key) {
            if !advancement_entity_predicates_match(etype, entity, event) {
                return false;
            }
        }
    }
    // `bred_animals` names the two parents and the child separately; vanilla
    // breeds within one species, so the keys form a single any-of group.
    let mut bred: Vec<&crate::json::J> = Vec::new();
    for key in ["parent", "child"] {
        if let Some(entries) = conditions.get(key).and_then(|value| value.as_arr()) {
            bred.extend(entries.iter());
        }
    }
    if !bred.is_empty()
        && !bred
            .iter()
            .any(|entry| advancement_entity_predicate_matches(etype, entry, event))
    {
        return false;
    }
    if let Some(player) = conditions.get("player") {
        if !advancement_player_predicates_match(facts, player, event) {
            return false;
        }
    }
    // `changed_dimension.to`: the dimension the player is in now.
    if let Some(to) = conditions.get("to") {
        let Some(wanted) = DimId::parse_dimension_id(to.str()) else {
            return false;
        };
        if facts.dim != Some(wanted) {
            return false;
        }
    }
    if let Some(effects) = conditions.get("effects") {
        if !advancement_effects_match(facts, effects, event) {
            return false;
        }
    }
    if let Some(items) = conditions.get("items") {
        if !advancement_item_condition_matches(facts, event, item, items, true) {
            return false;
        }
    }
    if let Some(predicate) = conditions.get("item") {
        if !advancement_item_condition_matches(facts, event, item, predicate, false) {
            return false;
        }
    }
    true
}

fn advancement_criterion_matches(
    facts: &AdvPlayerFacts,
    event: &str,
    etype: Option<i64>,
    item: Option<i64>,
    want: Option<i64>,
    conditions: Option<&crate::json::J>,
) -> bool {
    if want.is_some() && want != etype {
        return false;
    }
    let Some(conditions) = conditions else {
        return true;
    };
    advancement_conditions_match(facts, event, etype, item, conditions)
}

/// The `(advancement id, criterion)` pairs an `event` trigger can fire, read
/// from a one-entry cache keyed by the datapack revision and the id-set
/// fingerprint. The cache guard lives inside this helper so `adv_event` never
/// holds it across `adv_done`/`adv_prog`/`advancement_extras`.
fn adv_event_candidates(
    advs: &HashMap<String, Advancement>,
    event: &str,
) -> Option<Vec<(String, String)>> {
    static INDEX: Mutex<Option<(u64, u64, AdvancementEventIndex)>> = Mutex::new(None);
    let revision = content_revision();
    let mut index = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    // A datapack republish bumps `revision`; tests and command paths that
    // edit the map directly do not, so the id-set fingerprint is the
    // second key — an insert/remove/rename at any length still re-derives.
    let advs_fp = adv_key_fingerprint(advs);
    if index
        .as_ref()
        .is_none_or(|(cached, fp, _)| *cached != revision || *fp != advs_fp)
    {
        let mut by_event = AdvancementEventIndex::new();
        for (id, advancement) in advs.iter() {
            for (criterion, trigger, _) in &advancement.criteria {
                by_event
                    .entry(trigger.clone())
                    .or_default()
                    .push((id.clone(), criterion.clone()));
            }
        }
        *index = Some((revision, advs_fp, by_event));
    }
    index
        .as_ref()
        .and_then(|(_, _, by_event)| by_event.get(event))
        .cloned()
}

fn adv_event(pname: &str, event: &str, etype: Option<i64>) {
    adv_event_with(pname, event, etype, None);
}

/// `adv_event` for a trigger that fires *for an item*: `consume_item`,
/// `used_totem`, `shot_crossbow`, `enchanted_item`, `filled_bucket`,
/// `item_used_on_block`, `placed_block`. The stack answers the criterion's
/// `item`/`items` predicates, which the entity-only form cannot see.
fn adv_event_item(pname: &str, event: &str, item: i64) {
    adv_event_with(pname, event, None, Some(item));
}

/// The full form: the item a trigger fired for *and* the entity it is about
/// (`player_interacted_with_entity` — shearing, brushing, leashing, milking,
/// wolf armor). Both carriers are needed to answer a criterion that names each.
fn adv_event_item_entity(pname: &str, event: &str, item: i64, etype: i64) {
    adv_event_with(pname, event, Some(etype), Some(item));
}

fn adv_event_with(pname: &str, event: &str, etype: Option<i64>, item: Option<i64>) {
    let __t = tickprof::enabled().then(std::time::Instant::now);
    if event == "tick" && etype.is_none() && tick_adv_settled(pname) {
        if let Some(t) = __t {
            tickprof::add("adv/total", t.elapsed());
        }
        return;
    }
    // Events with no loaded criterion return before the player facts are read:
    // the tick path pays nothing for a tree that cannot fire on it.
    {
        let advs = advancements().lock().unwrap_or_else(|e| e.into_inner());
        if adv_event_candidates(&advs, event).is_none() {
            if let Some(t) = __t {
                tickprof::add("adv/total", t.elapsed());
            }
            return;
        }
    }
    // The live facts a criterion's JSON `conditions` are evaluated against are
    // captured up front, so the matcher never nests the client table, the world
    // generator or the datapack tag maps inside the advancement store locks.
    let facts = AdvPlayerFacts::capture(pname);
    let mut grants: Vec<String> = Vec::new();
    {
        let advs = advancements().lock().unwrap_or_else(|e| e.into_inner());
        let Some(candidates) = adv_event_candidates(&advs, event) else {
            return;
        };
        if adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pname)
            .map(|g| g.len() >= advs.len() && advs.keys().all(|id| g.contains(id)))
            .unwrap_or(false)
        {
            if let Some(t) = __t {
                tickprof::add("adv/total", t.elapsed());
            }
            return;
        }
        let mut prog = adv_prog().lock().unwrap_or_else(|e| e.into_inner());
        let pp = prog.entry(pname.to_string()).or_default();
        // Only the advancements that can fire on this event: their criteria are the
        // only ones this call can complete. The completion test still walks *all* of an
        // advancement's criteria, so a partially satisfied one is judged as before.
        let done = adv_done().lock().unwrap_or_else(|e| e.into_inner());
        let granted = done.get(pname);
        // (advancement id -> the criteria this event satisfied), so an advancement
        // reached by several criteria is only walked once.
        let extras = advancement_extras().lock().unwrap_or_else(|e| e.into_inner());
        let mut touched: HashMap<&str, ()> = HashMap::new();
        for (id, cn) in &candidates {
            if granted.is_some_and(|g| g.contains(id)) {
                continue;
            }
            let Some(a) = advs.get(id) else { continue };
            let Some((_, tr, want)) = a.criteria.iter().find(|(name, _, _)| name == cn) else {
                continue;
            };
            let conditions = extras.get(id).and_then(|extra| extra.predicates.get(cn));
            if tr == event
                && advancement_criterion_matches(&facts, event, etype, item, *want, conditions)
            {
                let p = pp.entry(id.clone()).or_default();
                p.insert(cn.clone());
                touched.insert(id.as_str(), ());
            }
        }
        drop(done);
        for id in touched.keys() {
            let Some(a) = advs.get(*id) else { continue };
            let p = pp.entry((*id).to_string()).or_default();
            let criteria: Vec<String> = a.criteria.iter().map(|(cn, _, _)| cn.clone()).collect();
            if advancement_requirements_met(id, &criteria, p, &extras) {
                grants.push((*id).to_string());
            }
        }
    }
    if let Some(t) = __t {
        tickprof::add("adv/total", t.elapsed());
    }
    for id in grants {
        {
            let mut tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
            let inserted = adv_done()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(pname.to_string())
                .or_default()
                .insert(id.clone());
            if !inserted {
                continue;
            }
            if tracker.grant_only(pname, &id, advancement_time_ms()) > 0 {
                for c in client_snapshot().iter().filter(|c| c.name == pname) {
                    send_advancement_delta(&mut tracker, c, false);
                }
            }
        }
        let t = advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .map(|a| a.title.clone())
            .unwrap_or(id.clone());
        let should_announce = advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .and_then(|extra| extra.announce_to_chat)
            .unwrap_or(true);
        if should_announce && GR_ANNOUNCE_ADVANCEMENTS.load(Ordering::Relaxed) != 0 {
            let line = system_chat(&format!("{} has made the advancement [{}]", pname, t));
            broadcast_packet(-1, 0x6c, &line);
        }
        // `Advancement.performRewards`: the completed advancement's `rewards`
        // block pays out once, from the JSON the pack defines.
        let rewards = advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .map(|extra| extra.rewards.clone())
            .unwrap_or_default();
        for c in client_snapshot().iter().filter(|c| c.name == pname) {
            apply_advancement_rewards(c, &rewards);
        }
    }
}

fn check_modification_bounds(dim: DimId, (x, y, z): BlockPos) -> Result<(), String> {
    if (-30_000_000..30_000_000).contains(&x)
        && (-30_000_000..30_000_000).contains(&z)
        && (dim.min_y()..dim.min_y() + dim.height()).contains(&y)
    {
        Ok(())
    } else {
        command_feedback_translate("argument.pos.outofworld", vec![]);
        Err("Block position is outside the world".into())
    }
}

fn block_modification_error(error: BlockModificationError) -> String {
    match error {
        BlockModificationError::VolumeLimit { volume, limit } => {
            format!("Too many blocks ({volume}, maximum {limit})")
        }
        BlockModificationError::DestinationOverflow => {
            "Clone destination is outside the world".into()
        }
        BlockModificationError::OverlappingClone => "Clone regions overlap".into(),
    }
}

#[cfg(feature = "neoforge-events")]
fn neoforge_block_state(name: &str) -> Option<u32> {
    java_compat::NEOFORGE
        .get()?
        .registry
        .runtime_id(landing_types::ModRegistry::Block, name)
}

fn modification_block_state(argument: &str) -> Option<u32> {
    let argument = argument.split_once('{').map_or(argument, |(head, _)| head);
    let Some(registry) = breg() else {
        return state_from_arg(argument);
    };
    let Some((name, properties)) = argument.split_once('[') else {
        #[cfg(feature = "neoforge-events")]
        if let Some(state) = neoforge_block_state(argument) {
            return Some(state);
        }
        return registry
            .checked_state(argument, &[])
            .or_else(|| live_mod_state_for_arg(argument));
    };
    let properties = properties.strip_suffix(']')?;
    if properties.is_empty() {
        return registry
            .checked_state(name, &[])
            .or_else(|| live_mod_state_for_arg(argument));
    }
    let properties = properties
        .split(',')
        .map(|entry| {
            let (key, value) = entry.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect::<Option<Vec<_>>>()?;
    registry
        .checked_state(name, &properties)
        .or_else(|| live_mod_state_for_arg(argument))
}

fn run_block_modification(ctx: &CmdCtx, cmd: &str, args: &[&str]) -> Result<String, String> {
    let origin = (
        ctx.x.floor() as i32,
        ctx.y.floor() as i32,
        ctx.z.floor() as i32,
    );
    let dim = cmd_dim(ctx);
    let read = |(x, y, z)| block_at_dim(dim, x, y, z);
    // commandModificationBlockLimit is a live gamerule: /fill and /clone read
    // it here, not the compiled default.
    let mod_limit = GR_COMMAND_MODIFICATION_BLOCK_LIMIT
        .load(Ordering::Relaxed)
        .clamp(1, i32::MAX) as usize;
    with_save_guard(|| {
        let mut cloned_block_entities: Vec<((i32, i32, i32), ExecTag)> = Vec::new();
        let fill_nbt: Option<ExecTag> = if cmd == "fill" {
            args.get(6)
                .and_then(|spec| spec.split_once('{').map(|(_, body)| format!("{{{body}")))
                .and_then(|snbt| {
                    let mut reader = brigadier::StringReader::new(&snbt);
                    execute_read_snbt(&mut reader, 0)
                })
        } else {
            None
        };
        let mut clone_reported_count: Option<usize> = None;
        let changes = if cmd == "fill" {
            let fill = parse_fill_command(args, origin, modification_block_state)?;
            check_modification_bounds(dim, fill.from)?;
            check_modification_bounds(dim, fill.to)?;
            eval_fill(
                fill.from,
                fill.to,
                fill.state,
                fill.mode,
                mod_limit,
                read,
            )
        } else {
            let clone = parse_clone_command(args, origin, modification_block_state)?;
            check_modification_bounds(dim, clone.from)?;
            check_modification_bounds(dim, clone.to)?;
            check_modification_bounds(dim, clone.destination)?;
            let source = ModificationBox::between(clone.from, clone.to);
            let destination = ModificationBox::between(clone.destination, clone.destination);
            let far_corner = destination
                .at_offset(source.offset(source.max))
                .ok_or_else(|| {
                    block_modification_error(BlockModificationError::DestinationOverflow)
                })?;
            check_modification_bounds(dim, far_corner)?;
            let dest_box = ModificationBox::between(clone.destination, far_corner);
            let clone_offset = (
                dest_box.min.0 - source.min.0,
                dest_box.min.1 - source.min.1,
                dest_box.min.2 - source.min.2,
            );
            let is_masked = clone.filter == CloneFilter::Masked;
            let evaluated = eval_clone(
                clone.from,
                clone.to,
                clone.destination,
                clone.filter,
                clone.mode,
                mod_limit,
                |pos| {
                    let state = read(pos);
                    if is_masked && breg().is_some_and(|reg| reg.is_air(state)) {
                        COMMAND_AIR_STATE
                    } else {
                        state
                    }
                },
            );
            if let Ok(ref mods) = evaluated {
                let mut dest_placed = 0usize;
                for m in mods {
                    let (dx, dy, dz) = m.pos;
                    let in_dest = (dest_box.min.0..=dest_box.max.0).contains(&dx)
                        && (dest_box.min.1..=dest_box.max.1).contains(&dy)
                        && (dest_box.min.2..=dest_box.max.2).contains(&dz);
                    if !in_dest {
                        continue;
                    }
                    dest_placed += 1;
                    let src_pos = (
                        dx - clone_offset.0,
                        dy - clone_offset.1,
                        dz - clone_offset.2,
                    );
                    let src_key = (dim, src_pos.0, src_pos.1, src_pos.2);
                    let ov = data_block_overrides()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&src_key)
                        .cloned();
                    let live = execute_block_data(dim, src_pos);
                    let merged = match (ov, live) {
                        (Some(mut base), Some(ExecTag::Compound(live_fields))) => {
                            if let ExecTag::Compound(base_fields) = &mut base {
                                for (k, v) in live_fields {
                                    base_fields.insert(k, v);
                                }
                            }
                            Some(base)
                        }
                        (Some(base), _) => Some(base),
                        (None, Some(live)) => Some(live),
                        (None, None) => None,
                    };
                    if let Some(mut tag) = merged {
                        if let ExecTag::Compound(fields) = &mut tag {
                            fields.insert(NbtString::text("x"), ExecTag::Int(dx));
                            fields.insert(NbtString::text("y"), ExecTag::Int(dy));
                            fields.insert(NbtString::text("z"), ExecTag::Int(dz));
                        }
                        cloned_block_entities.push((m.pos, tag));
                    }
                }
                if clone.mode == CloneMode::Move {
                    clone_reported_count = Some(dest_placed);
                }
            }
            evaluated
        }
        .map_err(block_modification_error)?;
        let count = clone_reported_count.unwrap_or(changes.len());
        let mut written: Vec<((i32, i32, i32), u32)> = Vec::with_capacity(changes.len());
        for BlockModification {
            pos: (x, y, z),
            state,
            destroyed,
        } in changes
        {
            // OPS-ADMIN-BUILTIN: snapshot the pre-edit state before the
            // destroy/replace writes so the audit ring records the true
            // old -> new transition for every touched cell.
            let audit_before = block_at_dim(dim, x, y, z);
            if let Some(previous) = destroyed {
                set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                // Vanilla `FillCommand` destroys via `Level.destroyBlock` ->
                // `Block.dropResources` in every dimension when `doTileDrops` is on.
                if GR_DO_TILE_DROPS.load(Ordering::Relaxed) != 0 {
                    let remaining = {
                        let ds = drops().lock().unwrap_or_else(|e| e.into_inner());
                        DROP_CAP.saturating_sub(ds.len())
                    };
                    let spawned: Vec<Drop> = block_destroy_drops(previous)
                        .into_iter()
                        .take(remaining)
                        .map(|item| {
                            Drop {
                                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                                x: f64::from(x) + 0.5,
                                y: f64::from(y) + 0.5,
                                z: f64::from(z) + 0.5,
                                item,
                                cnt: 1,
                                comps: Vec::new(),
                                age: 0,
                                target: None,
                                thrower: None,
                            }
                            .world_scatter(dim)
                        })
                        .collect();
                    for drop in &spawned {
                        note_drop_dim(drop.eid, dim);
                    }
                    if !spawned.is_empty() {
                        drops()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend(spawned);
                    }
                }
            }
            if destroyed.is_none() {
                suppress_block_entity_spill_scope(|| set_block_dim(dim, x, y, z, state));
            } else {
                set_block_dim(dim, x, y, z, state);
            }
            written.push(((x, y, z), state));
            record_live_block_audit(
                dim,
                (x, y, z),
                &command_source_name(ctx),
                audit_before,
                state,
                TICK.load(Ordering::Relaxed),
            );
        }
        for (dest_pos, tag) in cloned_block_entities {
            data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((dim, dest_pos.0, dest_pos.1, dest_pos.2), tag.clone());
            data_sync_block_items(dim, dest_pos, &tag);
            data_sync_live_block_entity(dim, dest_pos, &tag);
            update_neighbour_for_output_signal(dim, dest_pos);
        }
        if let Some(ref tag) = fill_nbt {
            for &((x, y, z), _) in &written {
                let mut cell_tag = tag.clone();
                if let ExecTag::Compound(fields) = &mut cell_tag {
                    fields.insert(NbtString::text("x"), ExecTag::Int(x));
                    fields.insert(NbtString::text("y"), ExecTag::Int(y));
                    fields.insert(NbtString::text("z"), ExecTag::Int(z));
                }
                data_block_overrides()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((dim, x, y, z), cell_tag.clone());
                data_sync_block_items(dim, (x, y, z), &cell_tag);
                data_sync_live_block_entity(dim, (x, y, z), &cell_tag);
            }
        }
        // Vanilla FillCommand/CloneCommand run blockUpdated in a second pass
        // after all cells in the box have been written. `updateShape` /
        // `neighborChanged` only fires on a cell when one of its 6 neighbors
        // was also modified (a 1x1x1 `/clone` or `/fill` never notifies itself).
        let written_set: std::collections::HashSet<(i32, i32, i32)> =
            written.iter().map(|&(pos, _)| pos).collect();
        for ((x, y, z), state) in written {
            let mut live_state = block_at_dim(dim, x, y, z);
            let has_written_neighbor = [
                (1, 0, 0),
                (-1, 0, 0),
                (0, 1, 0),
                (0, -1, 0),
                (0, 0, 1),
                (0, 0, -1),
            ]
            .into_iter()
            .any(|(dx, dy, dz)| written_set.contains(&(x + dx, y + dy, z + dz)));
            if let Some(reg) = crate::block_registry::breg() {
                if reg.name_of(live_state) == "minecraft:soul_fire" {
                    // `BaseFireBlock.onPlace` runs unconditionally during `setBlock`
                    // (even on a 1x1x1 `/fill` or `/clone`), removing soul fire unless
                    // `SoulFireBlock.canSurvive` sees `#minecraft:soul_fire_base_blocks` below.
                    let below = block_at_dim(dim, x, y - 1, z);
                    if !reg.in_tag(below, "minecraft:soul_fire_base_blocks") {
                        set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                        live_state = COMMAND_AIR_STATE;
                    }
                } else if reg.name_of(live_state) == "minecraft:redstone_wire" {
                    // `RedStoneWireBlock.updateShape` checks `canSurvive` (rigid top
                    // face or hopper below) even on a 1x1x1 `/fill` or `/clone`.
                    let below = block_at_dim(dim, x, y - 1, z);
                    let ok = reg.is_face_sturdy(below, 1, crate::block_registry::Support::Rigid)
                        || reg.name_of(below) == "minecraft:hopper";
                    if !ok {
                        set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                        live_state = COMMAND_AIR_STATE;
                    }
                } else if has_written_neighbor {
                    // `BaseRailBlock.neighborChanged`: unsupported rails over air
                    // pop off during `/fill`'s second-pass neighbor notifications.
                    if reg.in_tag(live_state, "minecraft:rails") {
                        let below = block_at_dim(dim, x, y - 1, z);
                        if !reg.is_face_sturdy(below, 1, crate::block_registry::Support::Rigid) {
                            set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                            live_state = COMMAND_AIR_STATE;
                        }
                    } else if reg.in_tag(live_state, "minecraft:small_flowers")
                        || reg.in_tag(live_state, "minecraft:saplings")
                    {
                        // `FlowerBlock`/`SaplingBlock`/`BushBlock.mayPlaceOn`: requires
                        // `#minecraft:dirt` or `minecraft:farmland` below (with `wither_rose`
                        // accepting nether soul/netherrack and `mangrove_propagule` accepting
                        // `minecraft:clay`).
                        let below = block_at_dim(dim, x, y - 1, z);
                        let bname = reg.name_of(below);
                        let lname = reg.name_of(live_state);
                        let ok = reg.in_tag(below, "minecraft:dirt")
                            || bname == "minecraft:farmland"
                            || (lname == "minecraft:mangrove_propagule"
                                && bname == "minecraft:clay")
                            || (lname == "minecraft:wither_rose"
                                && matches!(
                                    bname,
                                    "minecraft:netherrack"
                                        | "minecraft:soul_sand"
                                        | "minecraft:soul_soil"
                                ));
                        if !ok {
                            set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                            live_state = COMMAND_AIR_STATE;
                        }
                    }
                }
            }
            note_block_update_dim(dim, x, y, z, live_state);
            if let Some(reg) = crate::block_registry::breg() {
                if let Some(lb) = leaf_block(reg, live_state) {
                    schedule_block_tick_gt(dim, x, y, z, lb, 1);
                } else if is_growing_plant_block_name(reg.name_of(live_state))
                    && !growing_plant_can_survive_dim(reg, dim, x, y, z, live_state)
                {
                    schedule_block_tick_gt(dim, x, y, z, live_state, 1);
                }
            }
            if live_state != COMMAND_AIR_STATE
                && !breg().is_some_and(|reg| reg.name_of(state) == "minecraft:bubble_column")
            {
                apply_placed_fluid_hooks(dim, x, y, z, state);
            }
        }
        let action = if cmd == "fill" { "filled" } else { "cloned" };
        if count == 0 {
            return Err(format!("No blocks were {action}"));
        }
        // Vanilla's `/fill` (`commands.fill.success`) and `/clone`
        // (`commands.clone.success`) report the number of blocks they changed;
        // that count is the command's result.
        record_command_result(count as i32);
        let translate_key = if cmd == "fill" {
            "commands.fill.success"
        } else {
            "commands.clone.success"
        };
        command_feedback_translate(
            translate_key,
            vec![ExecTag::String(NbtString::text(&count.to_string()))],
        );
        Ok(format!("Successfully {action} {count} block(s)"))
    })
}

/// Vanilla `Block.updateFromNeighbourShapes` for `/setblock`: unified
/// property-driven neighbor-shape update inspecting the placed block's actual
/// properties from `block_states_1211.json` (`north`/`south`/`east`/`west`,
/// `up`, `snowy`, `signal_fire`, `in_wall`, `attached`, and support checks)
/// against the live surrounding blocks.
fn setblock_update_from_neighbour_shapes(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) -> u32 {
    use crate::block_registry::Support;

    let Some(reg) = crate::block_registry::breg() else {
        return st;
    };
    let name = reg.name_of(st);

    // Survival / support checks first — unsupported blocks collapse to air.
    // Note: `BaseRailBlock.updateShape` does NOT break plain `rail` on single-block
    // `/setblock` (only `neighborChanged` in multi-block `/fill` does), whereas
    // `DetectorRailBlock.onPlace` triggers `checkPressed` -> neighbor update -> break.
    if name == "minecraft:detector_rail" {
        let below = block_at_dim(dim, x, y - 1, z);
        if !reg.is_face_sturdy(below, 1, Support::Rigid) {
            return COMMAND_AIR_STATE;
        }
    }
    if name == "minecraft:redstone_wire" {
        let below = block_at_dim(dim, x, y - 1, z);
        if !reg.is_face_sturdy(below, 1, Support::Rigid)
            && reg.name_of(below) != "minecraft:hopper"
        {
            return COMMAND_AIR_STATE;
        }
    }
    // `GrowingPlantBodyBlock.updateShape`: when the growth-direction neighbor
    // is neither the body nor the head, the body converts into its head block.
    let body_to_head: Option<(i32, &str, bool)> = match name {
        "minecraft:cave_vines_plant" => Some((-1, "minecraft:cave_vines", true)),
        "minecraft:weeping_vines_plant" => Some((-1, "minecraft:weeping_vines", false)),
        "minecraft:twisting_vines_plant" => Some((1, "minecraft:twisting_vines", false)),
        "minecraft:kelp_plant" => Some((1, "minecraft:kelp", false)),
        _ => None,
    };
    if let Some((dy, head_name, copy_berries)) = body_to_head {
        let tip = reg.name_of(block_at_dim(dim, x, y + dy, z));
        if tip != name && tip != head_name {
            if let Some(mut head_st) = name_to_state(head_name.trim_start_matches("minecraft:")) {
                if copy_berries {
                    if let Some(berries) = reg.get_prop(st, "berries") {
                        head_st = reg.with_prop(head_st, "berries", &berries);
                    }
                }
                return head_st;
            }
        }
    }
    if name == "minecraft:tripwire_hook" && reg.has_prop(name, "facing") {
        if let Some(facing) = reg.get_prop(st, "facing") {
            let (dir, dx, dz) = match facing.as_str() {
                "north" => (2u8, 0, 1),
                "south" => (3u8, 0, -1),
                "west" => (4u8, 1, 0),
                "east" => (5u8, -1, 0),
                _ => return st,
            };
            let behind = block_at_dim(dim, x + dx, y, z + dz);
            if !reg.is_face_sturdy(behind, dir, Support::Full) {
                return COMMAND_AIR_STATE;
            }
        }
    }

    if name == "minecraft:scaffolding" {
        let dist = scaffolding_distance(reg, dim, x, y, z);
        let below = block_at_dim(dim, x, y - 1, z);
        let bottom = dist > 0 && !reg.is_face_sturdy(below, 1, Support::Full);
        let mut s = reg.with_prop(st, "distance", &dist.to_string());
        s = reg.with_prop(s, "bottom", if bottom { "true" } else { "false" });
        return s;
    }

    let mut adjusted = st;
    let horiz_dirs = [
        (2u8, "north", (0, -1)),
        (3u8, "south", (0, 1)),
        (4u8, "west", (-1, 0)),
        (5u8, "east", (1, 0)),
    ];
    let has_horiz = reg.has_prop(name, "north")
        && reg.has_prop(name, "south")
        && reg.has_prop(name, "west")
        && reg.has_prop(name, "east");

    // Horizontal connection properties driven by block properties and tags.
    if has_horiz {
        let is_wall = reg.in_tag(st, "minecraft:walls") || name.ends_with("_wall");
        let is_fence = reg.in_tag(st, "minecraft:fences") || name.ends_with("_fence");
        let is_pane = name.ends_with("_pane") || name == "minecraft:iron_bars";
        let is_tripwire = name == "minecraft:tripwire";

        if is_wall && reg.has_prop(name, "up") {
            let above = block_at_dim(dim, x, y + 1, z);
            let above_name = reg.name_of(above);
            let above_tall = reg.is_face_sturdy(above, 0, Support::Full)
                || reg.in_tag(above, "minecraft:walls")
                || above_name.ends_with("_wall");
            let mut sides = [false; 4];
            for (idx, (dir, prop, (dx, dz))) in horiz_dirs.into_iter().enumerate() {
                let neighbor = block_at_dim(dim, x + dx, y, z + dz);
                let nname = reg.name_of(neighbor);
                let connect = reg.is_face_sturdy(neighbor, dir ^ 1, Support::Full)
                    || reg.in_tag(neighbor, "minecraft:walls")
                    || nname.ends_with("_wall")
                    || nname.ends_with("_pane")
                    || nname == "minecraft:iron_bars"
                    || reg.in_tag(neighbor, "minecraft:fence_gates")
                    || nname.ends_with("_fence_gate");
                sides[idx] = connect;
                let side_val = if !connect {
                    "none"
                } else if above_tall {
                    "tall"
                } else {
                    "low"
                };
                adjusted = reg.with_prop(adjusted, prop, side_val);
            }
            let straight = (sides[0] && sides[1] && !sides[2] && !sides[3])
                || (sides[2] && sides[3] && !sides[0] && !sides[1]);
            let raise_post = !straight || !reg.is_air(above);
            adjusted = reg.with_prop(adjusted, "up", if raise_post { "true" } else { "false" });
        } else if is_fence {
            let is_wooden = reg.in_tag(st, "minecraft:wooden_fences")
                || (name.ends_with("_fence") && name != "minecraft:nether_brick_fence");
            for (dir, prop, (dx, dz)) in horiz_dirs {
                let neighbor = block_at_dim(dim, x + dx, y, z + dz);
                let nname = reg.name_of(neighbor);
                let n_is_fence = reg.in_tag(neighbor, "minecraft:fences") || nname.ends_with("_fence");
                let n_is_wooden = reg.in_tag(neighbor, "minecraft:wooden_fences")
                    || (nname.ends_with("_fence") && nname != "minecraft:nether_brick_fence");
                let same_fence = n_is_fence && (n_is_wooden == is_wooden);
                let connect = reg.is_face_sturdy(neighbor, dir ^ 1, Support::Full)
                    || same_fence
                    || reg.in_tag(neighbor, "minecraft:fence_gates")
                    || nname.ends_with("_fence_gate");
                adjusted = reg.with_prop(adjusted, prop, if connect { "true" } else { "false" });
            }
        } else if is_pane {
            for (dir, prop, (dx, dz)) in horiz_dirs {
                let neighbor = block_at_dim(dim, x + dx, y, z + dz);
                let nname = reg.name_of(neighbor);
                let connect = reg.is_face_sturdy(neighbor, dir ^ 1, Support::Full)
                    || nname.ends_with("_pane")
                    || nname == "minecraft:iron_bars"
                    || reg.in_tag(neighbor, "minecraft:walls")
                    || nname.ends_with("_wall");
                adjusted = reg.with_prop(adjusted, prop, if connect { "true" } else { "false" });
            }
        } else if is_tripwire {
            for (_, prop, (dx, dz)) in horiz_dirs {
                let neighbor = block_at_dim(dim, x + dx, y, z + dz);
                let nname = reg.name_of(neighbor);
                let connect = nname == "minecraft:tripwire" || nname == "minecraft:tripwire_hook";
                adjusted = reg.with_prop(adjusted, prop, if connect { "true" } else { "false" });
            }
        }
    }

    // Orthogonal property-driven updates.
    if reg.has_prop(name, "snowy") {
        let above = block_at_dim(dim, x, y + 1, z);
        let snowy = reg.in_tag(above, "minecraft:snow");
        adjusted = reg.with_prop(adjusted, "snowy", if snowy { "true" } else { "false" });
    }
    if reg.has_prop(name, "signal_fire") {
        let below = block_at_dim(dim, x, y - 1, z);
        let signal = reg.name_of(below) == "minecraft:hay_block";
        adjusted = reg.with_prop(
            adjusted,
            "signal_fire",
            if signal { "true" } else { "false" },
        );
    }
    if reg.has_prop(name, "in_wall") && reg.has_prop(name, "facing") {
        if let Some(facing) = reg.get_prop(adjusted, "facing") {
            let perp = match facing.as_str() {
                "north" | "south" => [(-1, 0), (1, 0)],
                "east" | "west" => [(0, -1), (0, 1)],
                _ => [(0, 0), (0, 0)],
            };
            let in_wall = perp.into_iter().any(|(dx, dz)| {
                if dx == 0 && dz == 0 {
                    return false;
                }
                let neighbor = block_at_dim(dim, x + dx, y, z + dz);
                reg.in_tag(neighbor, "minecraft:walls")
                    || reg.name_of(neighbor).ends_with("_wall")
            });
            adjusted = reg.with_prop(adjusted, "in_wall", if in_wall { "true" } else { "false" });
        }
    }
    // Vanilla `SculkSensorBlock.onPlace`: a newly placed sculk sensor with
    // `power > 0` and no pending scheduled tick resets `power` back to `0`.
    if matches!(
        name,
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor"
    ) && reg.get_prop(adjusted, "power").as_deref() != Some("0")
    {
        adjusted = reg.with_prop(adjusted, "power", "0");
    }
    // Vanilla `PointedDripstoneBlock.calculateDripstoneThickness`: recompute
    // `thickness` from vertical dripstone neighbors (`tip` when isolated).
    if name == "minecraft:pointed_dripstone" {
        if let Some(vdir) = reg.get_prop(adjusted, "vertical_direction") {
            let tip_dy = if vdir == "up" { 1 } else { -1 };
            let tip_nb = block_at_dim(dim, x, y + tip_dy, z);
            let base_nb = block_at_dim(dim, x, y - tip_dy, z);
            let is_same = |st: u32| {
                reg.name_of(st) == "minecraft:pointed_dripstone"
                    && reg.get_prop(st, "vertical_direction").as_deref() == Some(vdir.as_str())
            };
            let is_opposite = |st: u32| {
                reg.name_of(st) == "minecraft:pointed_dripstone"
                    && reg.get_prop(st, "vertical_direction").as_deref() != Some(vdir.as_str())
            };
            let thickness = if is_opposite(tip_nb) {
                "tip_merge"
            } else if !is_same(tip_nb) {
                "tip"
            } else {
                let tip_thick = reg.get_prop(tip_nb, "thickness");
                if matches!(tip_thick.as_deref(), Some("tip" | "tip_merge")) {
                    "frustum"
                } else if !is_same(base_nb) {
                    "base"
                } else {
                    "middle"
                }
            };
            adjusted = reg.with_prop(adjusted, "thickness", thickness);
        }
    }
    if name.ends_with("_stairs") {
        if let Some(shaped) =
            reg.stair_after_neighbors(adjusted, (x, y, z), |p| block_at_dim(dim, p.0, p.1, p.2))
        {
            adjusted = shaped;
        }
    }
    if name == "minecraft:note_block" {
        let above = reg.name_of(block_at_dim(dim, x, y + 1, z));
        let below = reg.name_of(block_at_dim(dim, x, y - 1, z));
        let inst = note_block_update_instrument(above, below);
        adjusted = reg.with_prop(adjusted, "instrument", inst.state_name());
    }
    adjusted
}

/// #97/#167 — attach the `{snbt}` payload `/setblock` parsed to the block
/// entity that owns it: `Items` lists file into the container store the chunk
/// packet serializes, and the typed block-entity kinds (beacon, lectern,
/// jukebox, banner, …) take the whole tag through the live-entity restore path.
fn setblock_attach_nbt(dim: DimId, x: i32, y: i32, z: i32, tag: ExecTag) {
    let ExecTag::Compound(mut fields) = tag else {
        return;
    };
    let key = (dim, x, y, z);
    let state = block_at_dim(dim, x, y, z);
    let block_name = breg().map(|reg| reg.name_of(state).to_string());
    if block_name.as_deref() == Some("minecraft:brewing_stand") {
        hydrate_live_brewing_stand_from_nbt(key, &fields);
        let extras: std::collections::BTreeMap<NbtString, ExecTag> = fields
            .into_iter()
            .filter(|(k, _)| {
                !matches!(
                    k.to_utf8().ok().as_deref(),
                    Some("Items" | "BrewTime" | "Fuel" | "id" | "x" | "y" | "z")
                )
            })
            .collect();
        if !extras.is_empty() {
            data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, ExecTag::Compound(extras));
        }
        return;
    }
    if furnace_named(state) {
        hydrate_furnace_from_nbt(key, &fields);
        let extras: std::collections::BTreeMap<NbtString, ExecTag> = fields
            .into_iter()
            .filter(|(k, _)| {
                !matches!(
                    k.to_utf8().ok().as_deref(),
                    Some(
                        "Items"
                            | "BurnTime"
                            | "CookTime"
                            | "CookTimeTotal"
                            | "RecipesUsed"
                            | "id"
                            | "x"
                            | "y"
                            | "z"
                    )
                )
            })
            .collect();
        if !extras.is_empty() {
            data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, ExecTag::Compound(extras));
        }
        return;
    }
    if matches!(
        block_name.as_deref(),
        Some("minecraft:beehive" | "minecraft:bee_nest")
    ) {
        let has_nbt_honey = fields.contains_key(&NbtString::text("honey_level"));
        let compound = ExecTag::Compound(fields);
        if let Some(mut hive) = BeehiveState::from_nbt(&compound) {
            if !has_nbt_honey {
                if let Some(hl) = breg()
                    .and_then(|reg| reg.get_prop(state, "honey_level"))
                    .and_then(|v| v.parse::<u8>().ok())
                {
                    hive.honey_level = hl.min(BEEHIVE_MAX_HONEY_LEVEL);
                }
            }
            lock_world_block_entities().insert(key, VanillaBlockEntity::Beehive(hive));
        }
        return;
    }
    if is_sign_block_state(state) {
        let mut meta = sign_meta_at(dim, x, y, z);
        if let Some(waxed) = fields.get(&NbtString::text("is_waxed")).and_then(data_nbt_f64) {
            meta.is_waxed = waxed != 0.0;
        }
        let parse_side = |side_tag: &ExecTag, side_meta: &mut SignSideMeta| -> Option<[String; 4]> {
            let ExecTag::Compound(sf) = side_tag else { return None };
            if let Some(ExecTag::String(col)) = sf.get(&NbtString::text("color")) {
                if let Ok(c) = col.to_utf8() {
                    side_meta.color = c;
                }
            }
            if let Some(glow) = sf.get(&NbtString::text("has_glowing_text")).and_then(data_nbt_f64) {
                side_meta.has_glowing_text = glow != 0.0;
            }
            if let Some(ExecTag::List(_, msgs)) = sf.get(&NbtString::text("messages")) {
                let mut lines: [String; 4] = Default::default();
                for (i, m) in msgs.iter().take(4).enumerate() {
                    if let ExecTag::String(s) = m {
                        if let Ok(raw) = s.to_utf8() {
                            let plain = match jparse(raw.as_bytes()) {
                                Some(J::Str(t)) => t,
                                Some(J::Obj(entries)) => entries
                                    .into_iter()
                                    .find(|(k, _)| k == "text")
                                    .and_then(|(_, v)| match v {
                                        J::Str(t) => Some(t),
                                        _ => None,
                                    })
                                    .unwrap_or_else(|| raw.trim_matches('"').to_owned()),
                                _ => raw.trim_matches('"').to_owned(),
                            };
                            lines[i] = plain;
                        }
                    }
                }
                return Some(lines);
            }
            None
        };
        if let Some(ft) = fields.get(&NbtString::text("front_text")) {
            if let Some(lines) = parse_side(ft, &mut meta.front) {
                signs().lock().unwrap_or_else(|e| e.into_inner()).insert((dim, x, y, z, 1), lines);
            }
        }
        if let Some(bt) = fields.get(&NbtString::text("back_text")) {
            if let Some(lines) = parse_side(bt, &mut meta.back) {
                signs().lock().unwrap_or_else(|e| e.into_inner()).insert((dim, x, y, z, 0), lines);
            }
        }
        sign_meta().lock().unwrap_or_else(|e| e.into_inner()).insert(key, meta);
        return;
    }
    if block_name.as_deref() == Some("minecraft:comparator") {
        if let Some(sig) = fields.get(&NbtString::text("OutputSignal")).and_then(data_nbt_f64) {
            live_redstone()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(dim)
                .or_default()
                .comparator_outputs
                .insert(RsPos(x, y, z), (sig as i32).clamp(0, 15) as u8);
        }
        return;
    }
    if block_name.as_deref().is_some_and(command_block_name) {
        let mut rec = live_command_blocks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(dim, x, y, z))
            .cloned()
            .unwrap_or_else(|| CommandBlockRecord::new(dim, (x, y, z)));
        if let Some(ExecTag::String(cmd)) = fields.get(&NbtString::text("Command")) {
            if let Ok(text) = cmd.to_utf8() {
                rec.command = text;
            }
        }
        if let Some(sc) = fields.get(&NbtString::text("SuccessCount")).and_then(data_nbt_f64) {
            rec.success_count = sc as i32;
        }
        if let Some(auto) = fields.get(&NbtString::text("auto")).and_then(data_nbt_f64) {
            rec.automatic = auto != 0.0;
        }
        if let Some(track) = fields.get(&NbtString::text("TrackOutput")).and_then(data_nbt_f64) {
            rec.track_output = track != 0.0;
        }
        upsert_command_block(rec);
        wake_comparator_output_signals(dim, &[(x, y, z)]);
        return;
    }
    let Some(reg) = breg() else { return };
    if let Some(id) = live_block_entity_id(reg.name_of(state)) {
        let mut extras: std::collections::BTreeMap<NbtString, ExecTag> =
            std::collections::BTreeMap::new();
        for keep in ["Lock", "CustomName", "triggered"] {
            if let Some(v) = fields.get(&NbtString::text(keep)) {
                extras.insert(NbtString::text(keep), v.clone());
            }
        }
        block_entity_put(&mut fields, "id", block_entity_string(id));
        for (k, value) in [("x", x), ("y", y), ("z", z)] {
            block_entity_put(&mut fields, k, ExecTag::Int(value));
        }
        if restore_live_block_entity(key, &ExecTag::Compound(fields)) {
            update_neighbour_for_output_signal(dim, (x, y, z));
        }
        if !extras.is_empty() {
            data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, ExecTag::Compound(extras));
        }
        return;
    }
    if let Some(items) = fields.remove(&NbtString::text("Items")) {
        if let Ok(slots) = items_nbt_to_stacks(&items) {
            if !slots.is_empty() {
                chests()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ContainerKey::Block(key), slots);
                update_neighbour_for_output_signal(dim, (x, y, z));
            }
        }
    }
    if !fields.is_empty()
        && block_name
            .as_deref()
            .is_some_and(|full| vanilla_block_entity_defaults().contains_key(full))
    {
        data_block_overrides()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, ExecTag::Compound(fields));
    }
}

#[cfg(feature = "neoforge-events")]
fn run_neoforge_command(
    runtime: &java_compat::NeoForgeRuntime,
    ctx: &CmdCtx,
    literal: &str,
) -> Result<String, String> {
    let source = ctx.me.as_deref();
    let dim = cmd_dim(ctx);
    let pos = (
        ctx.x.floor() as i32,
        ctx.y.floor() as i32,
        ctx.z.floor() as i32,
    );
    check_modification_bounds(dim, pos)?;
    let outcome = runtime.event(java_compat::S1Event::Command {
        dim: dim.index() as u8,
        pos,
        name: source.map_or("Rcon", |client| client.name.as_str()).into(),
        literal: literal.into(),
    })?;
    let report = java_compat::apply_s1_outcome(outcome)?;
    let mut reply = Vec::new();
    let mut messages = Vec::new();
    for (eid, message) in report.system_messages {
        // The Java shim creates its synthetic command sender with entity ID 0.
        match (eid, source) {
            (0, Some(client)) => messages.push((client.eid, message)),
            (0, None) => reply.push(message),
            _ => messages.push((eid, message)),
        }
    }
    deliver_neoforge_messages(source, messages);
    Ok(reply.join("\n"))
}

/// Vanilla `TimeArgument`: a non-negative number with an optional `t`/`s`/`d`
/// suffix (1s = 20t, 1d = 24000t; a bare number is already ticks). Returns
/// `None` on anything the vanilla parser would reject — a malformed number,
/// a negative value, or a non-finite result.
fn time_argument_ticks(time: &str) -> Option<i64> {
    let (num, mult) = time
        .strip_suffix('t')
        .map(|n| (n, 1.0f64))
        .or_else(|| time.strip_suffix('s').map(|n| (n, TICKS_PER_SECOND as f64)))
        .or_else(|| time.strip_suffix('d').map(|n| (n, 24_000.0)))
        .unwrap_or((time, 1.0));
    let value = num.parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some((value * mult) as i64)
}

fn schedule_delay_ticks(time: &str) -> u64 {
    let (num, mult) = time
        .strip_suffix('t')
        .map(|n| (n, 1.0f64))
        .or_else(|| time.strip_suffix('s').map(|n| (n, TICKS_PER_SECOND as f64)))
        .or_else(|| time.strip_suffix('d').map(|n| (n, 24_000.0)))
        .unwrap_or((time, 1.0));
    (num.parse::<f64>().unwrap_or(1.0) * mult) as u64
}

/// #96/#173 — vanilla `/weather` duration: a `TimeArgument` whose `t`/`s`/`d`
/// suffixes keep their usual tick meanings, but whose bare number is SECONDS
/// (the 1.21.1 parser reads a count of seconds and multiplies by 20 — not the
/// 4-tick quarter-second some ports use).
fn weather_time_argument(value: &str) -> Option<i64> {
    let (num, mult) = value
        .strip_suffix('t')
        .map(|n| (n, 1.0f64))
        .or_else(|| value.strip_suffix('s').map(|n| (n, TICKS_PER_SECOND as f64)))
        .or_else(|| value.strip_suffix('d').map(|n| (n, 24_000.0)))
        .unwrap_or((value, TICKS_PER_SECOND as f64));
    let parsed = num.parse::<f64>().ok()?;
    (parsed.is_finite() && parsed >= 0.0).then_some((parsed * mult) as i64)
}

/// The duration vanilla rolls when `/weather` omits `<duration>`: uniform in
/// `ServerLevel.RAIN_DELAY` (clear), `RAIN_DURATION`, or `THUNDER_DURATION`.
/// Drawn from the seeded world stream so a replayed run sees the same rolls —
/// never the wall clock.
fn weather_default_ticks(mode: &str) -> i64 {
    let (lo, hi) = match mode {
        "rain" => (12_000u32, 24_000u32),
        "thunder" => (3_600, 15_600),
        _ => (12_000, 180_000),
    };
    i64::from(lo + world_rng::next_below(hi - lo + 1))
}

#[cfg(test)]
fn weather_duration_ticks(seconds: Option<&str>) -> i32 {
    seconds
        .and_then(weather_time_argument)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(6000)
}

fn add_world_time(current: u64, ticks: i64) -> u64 {
    current.wrapping_add(ticks as u64)
}

fn schedule_function(
    scheduled: &mut Vec<(String, u64)>,
    function: &str,
    due_tick: u64,
    append: bool,
) {
    if !append {
        scheduled.retain(|(name, _)| name != function);
    }
    scheduled.push((function.to_string(), due_tick));
}

fn clear_scheduled_functions(scheduled: &mut Vec<(String, u64)>, function: Option<&str>) -> usize {
    let before = scheduled.len();
    if let Some(function) = function {
        scheduled.retain(|(name, _)| name != function);
    } else {
        scheduled.clear();
    }
    before - scheduled.len()
}

fn run_command(me: Option<&Arc<Client>>, msg: &str, s: &mut Option<&Client>) {
    let ctx = match me {
        Some(c) => {
            let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
            CmdCtx {
                me: Some(c.clone()),
                x: p.0,
                y: p.1,
                z: p.2,
            }
        }
        None => CmdCtx {
            me: None,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        },
    };
    run_command_ctx(&ctx, msg, s);
}
fn command_allowed_for_player(cmd: &str, args: &[&str]) -> bool {
    if cmd == "random" && args.first().copied() == Some("reset") {
        return false;
    }
    command_allowed_at_level(cmd, 0)
        || (cmd == "time" && matches!(args.first().copied(), Some("query" | "get")))
        // OPS-ADMIN-BUILTIN: `/megu claim` self-management is the one
        // player-facing corner of the OP-4 `/megu` root — chunk claims for
        // your own land. Every other `/megu` subcommand stays behind the
        // level-4 source gate, and the claim handler re-checks ownership and
        // quota itself, so this exception cannot widen into admin access.
        || (cmd == "megu" && megu_claim_player_subcommand(args))
}
/// `/megu` is a server-added owner command: `required_permission_level` lives
/// in `server_ops.rs`, outside this lane, so the OP-4 mapping is applied at
/// the dispatch/advertise boundary instead of falling through to the default
/// level-2 gate.
fn required_permission_level_for_source(cmd: &str) -> u8 {
    if cmd == "megu" || cmd == "restart" {
        4
    } else {
        required_permission_level(cmd)
    }
}
fn command_allowed_for_source(cmd: &str, level: u8) -> bool {
    level >= required_permission_level_for_source(cmd)
}
fn command_usage(name: &str) -> String {
    // Exact usage for every literal `native_command_dispatcher` registers.
    // Anything missing here is not a command the server knows, so /help
    // reports it as unknown rather than pretending a usage line exists.
    let usage = match name.trim_start_matches('/') {
        "advancement" => "/advancement grant|revoke|query <target> everything|from|through|until|only <id> [<criterion>]",
        "aero" => "/aero list | assemble <x> <y> <z> <radius> | throttle <id> <val> | steer <id> <pitch> <yaw> <roll> | disassemble <id> | schematic <path> <x> <y> <z>",
        "attribute" => "/attribute <target> <attribute> get|base get|base set|modifier add|modifier remove|modifier value get ...",
        "ban" => "/ban <player> [<reason>]",
        "ban-ip" => "/ban-ip <target> [<reason>]",
        "banlist" => "/banlist [ips|players]",
        "bossbar" => "/bossbar add <id> <name> | remove <id> | list | set <id> name|color|style|value|max|visible|players [<targets>] | get <id> max|players|value|visible",
        "clear" => "/clear [<target>] [<item>] [<count>]",
        "clone" => "/clone <from> <to> <destination> [replace|masked|filtered <block>] [force|move|normal]",
        "counts" => "no arguments; debug entity/store census",
        "damage" => "/damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from <cause>]]",
        "data" => "/data get|merge|modify|remove block <x> <y> <z>|entity <target>|storage <id> [<path>] [<nbt|source|scale>]",
        "datapack" => "/datapack list [enabled|available] | enable <name> | disable <name>",
        "debug" => "/debug start|stop | function <name>",
        "defaultgamemode" => "/defaultgamemode <survival|creative|adventure|spectator>",
        "deop" => "/deop <player>",
        "difficulty" => "/difficulty [peaceful|easy|normal|hard]",
        "effect" => "/effect give <target> <effect> [infinite|<seconds>] [<amplifier>] [<hideParticles>] | clear [<target>] [<effect>]",
        "enchant" => "/enchant <target> <enchantment> [<level>]",
        "execute" => "/execute <subcommand> ... run <command>",
        "experience" | "xp" => "/experience add|set <player> <amount> [points|levels] | query <player> points|levels",
        "fill" => "/fill <from> <to> <block> [replace|destroy|keep|hollow|outline]",
        "fillbiome" => "/fillbiome <from> <to> <biome> [replace <filter>]",
        "forceload" => "/forceload add|remove <x> <z> [<x2> <z2>] | remove all | query [<x> <z>]",
        "function" => "/function <name> [with <compound>|with block <x> <y> <z> [<path>]|with entity <target> [<path>]|with storage <id> [<path>]]",
        "gamemode" => "/gamemode <survival|creative|adventure|spectator> [player]",
        "gamerule" => "/gamerule <rule> [<value>]",
        "give" => "/give <player> <item> [<count>]",
        "help" => "/help [<command>]",
        "item" => "/item modify|replace <target> <slot> ...",
        "jfr" => "/jfr start|stop",
        "kick" => "/kick <player> [<reason>]",
        "kill" => "/kill [<targets>]",
        "list" => "/list [uuids]",
        "locate" => "/locate structure|biome|poi <id>",
        "loot" => "/loot spawn|give|insert|replace <target> <source>",
        "me" => "/me <action>",
        "megu" => "/megu policy list|get <key>|set <key> <value>|reset|audit [player] [radius]|rollback <player> <radius> [max_blocks]|rollback status|claim here|unclaim|trust <player>|untrust <player>|info|admin-unclaim|spawn-radius <n>|backup plan|status|metrics|mod add|remove|list|snapshot|restart|diff|shadowlight [on|off|status]|lazycatchup [on|off|status]",
        "msg" | "tell" | "w" => "/msg <player> <message>",
        "op" => "/op <player>",
        "pardon" => "/pardon <player>",
        "pardon-ip" => "/pardon-ip <target>",
        "particle" => "/particle <particle> [<options>] [<x> <y> <z> [<dx> <dy> <dz> [<speed> [<count> [<mode> [<viewers>]]]]]]",
        "perf" => "/perf start|stop",
        "place" => "/place feature <id> [<pos>] | /place jigsaw <pool> <target> <max_depth> [<pos>] | /place structure <id> [<pos>] | /place template <id> [<pos>] [<rotation>] [<mirror>] [<integrity>] [<seed>]",
        "player" => "/player <name> spawn|look|attack|use|stop|kill",
        "profile" => "/profile [<top_n>|reset]",
        "playsound" => "/playsound <sound> [<source>] [<target>] [<pos>] [<volume>] [<pitch>] [<minVolume>]",
        "publish" => "/publish [<allowCommands>] [<gamemode>] [<port>]",
        "random" => "/random value|roll <range> [<sequence>] | reset <sequence> [*]",
        "recipe" => "/recipe give|take <target> <recipe|*>",
        "reload" => "no arguments; reload datapacks",
        "return" => "/return [<value>] | fail",
        "ride" => "/ride <target> mount <vehicle> | /ride <target> dismount",
        "save-on" | "save-off" => "no arguments",
        "save-all" | "save" => "no arguments; force a world save",
        "say" => "/say <message>",
        "schedule" => "/schedule function <id> <time>[t|s|d] [append|replace] | /schedule clear [<id>]",
        "scoreboard" => "/scoreboard objectives add|remove|list|setdisplay|modify | players set|add|remove|reset|get|list|enable|operation",
        "seed" => "no arguments; print the world seed",
        "server" => "/server [<name>] — list hub servers or transfer to one",
        "hub" => "no arguments; transfer to the hub server",
        "setblock" => "/setblock <x> <y> <z> <block> [replace|destroy|keep]",
        "setidletimeout" => "/setidletimeout <minutes>",
        "setworldspawn" => "/setworldspawn [x y z] [angle]",
        "spawnpoint" => "/spawnpoint [player] [x y z] [angle]",
        "spectate" => "/spectate [<target>] [<player>]",
        "spreadplayers" => "/spreadplayers <x> <z> <spreadDistance> <maxRange> [under <maxHeight>] <respectTeams> <targets>",
        "stop" => "no arguments; stop the server",
        "restart" => "/restart [seconds|now|cancel|status] [reason]",
        "stopsound" => "/stopsound [<target>] [<source>] [<sound>]",
        "summon" => "/summon <entity> [<x> <y> <z>] [<nbt>]",
        "tag" => "/tag <target> add|remove <tag> | list",
        "team" => "/team list [<team>] | add|remove|empty <team> | join <team> [<members>] | leave <members> | modify <team> <option> [<value>]",
        "teammsg" | "tm" => "/teammsg <message>",
        "teleport" | "tp" => "/teleport [<target>] <destination|x> [<y> <z>] [<rotation>]",
        "tellraw" => "/tellraw <target> <json message>",
        "tick" => "/tick query|rate|freeze|unfreeze|step|sprint ...",
        "time" => "/time add <time>[t|s|d] | set <day|noon|night|midnight|ticks> | query <day|daytime|gametime>",
        "title" => "/title <target> title|subtitle|actionbar|times|clear|reset ...",
        "transfer" => "/transfer <hostname> [<port>] [<players>]",
        "trigger" => "/trigger <objective> [add|set <value>]",
        "weather" => "/weather clear|rain|thunder [<duration>]",
        "whitelist" => "/whitelist on|off|list|add|remove|reload [<player>]",
        "worldborder" => "/worldborder center|add|set|damage|get|warning|buffer ...",
        "world" => "/world list | create <name> [overworld|flat|void|nether|end] | tp <name> | setspawn [<name>]",
        "?" => "/? [<command>]",
        _ => return "Unknown command or insufficient permissions".into(),
    };
    if usage.starts_with('/') {
        format!("Usage: {usage}")
    } else {
        format!("Usage: /{} {usage}", name.trim_start_matches('/'))
    }
}
fn allow_unsafe_player_admin() -> bool {
    std::env::var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS")
        .ok()
        .as_deref()
        == Some("1")
}

const OPS_FILE: &str = "ops.json";
type Operators = std::collections::BTreeSet<String>;
static OPERATORS: Mutex<Operators> = Mutex::new(Operators::new());

/// The leveled view of `ops.json`: `OpsRegistry` accepts both the legacy flat
/// name array (read as level-4 operators, what the old schema meant) and the
/// Vanilla object form. `OPERATORS` stays the plain name set the older helpers
/// and fixtures already know; the two are written together.
fn ops_registry() -> &'static Mutex<OpsRegistry> {
    static OPS: OnceLock<Mutex<OpsRegistry>> = OnceLock::new();
    OPS.get_or_init(|| Mutex::new(OpsRegistry::default()))
}

fn ban_registry() -> &'static Mutex<BanRegistry> {
    static BANS: OnceLock<Mutex<BanRegistry>> = OnceLock::new();
    BANS.get_or_init(|| Mutex::new(BanRegistry::default()))
}

fn whitelist_registry() -> &'static Mutex<WhitelistRegistry> {
    static LIST: OnceLock<Mutex<WhitelistRegistry>> = OnceLock::new();
    LIST.get_or_init(|| Mutex::new(WhitelistRegistry::default()))
}

/// The recipe ids every loaded datapack declared (`data/<ns>/recipe/**.json`),
/// published with the same content swap as `json_recipes`.
fn recipe_ids() -> &'static Mutex<std::collections::BTreeSet<String>> {
    static IDS: OnceLock<Mutex<std::collections::BTreeSet<String>>> = OnceLock::new();
    IDS.get_or_init(|| Mutex::new(std::collections::BTreeSet::new()))
}

fn valid_player_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Vanilla permission level `0..=4` for a player name: `4` for the console and
/// the unsafe test escape, the operator entry's level otherwise.
fn player_permission_level(name: &str) -> u8 {
    verified_permission_level("", name, false)
}

/// Repin a console-seeded offline-UUID op entry to the verified online UUID
/// at identity-check time: `/op` on a player who has never logged in seeds the
/// offline derivation as a placeholder, and the first verified login turns it
/// into a real pin. The file write is production-only so unit tests keep the
/// mutation in memory and no `ops.json` leaks into the checkout.
fn reconcile_ops_uuid(name: &str, uuid: &str, authenticated: bool, registry: &mut OpsRegistry) {
    if !authenticated || !registry.reconcile_op_uuid_on_online_login(name, uuid) {
        return;
    }
    persist_ops_registry(registry);
}

#[cfg(not(test))]
fn persist_ops_registry(registry: &OpsRegistry) {
    if let Err(error) = registry.save(std::path::Path::new(OPS_FILE)) {
        eprintln!("[spine] could not save reconciled {OPS_FILE}: {error}");
    }
}

#[cfg(test)]
fn persist_ops_registry(_: &OpsRegistry) {}

/// `player_permission_level` for an identity the server verified: `uuid` is the
/// session/forwarded UUID (dashed or plain hex) and `authenticated` says it can
/// be trusted. The registry judges the UUID before the name; a stored-UUID
/// conflict never grants operator level (see `OpsRegistry::find_authenticated`),
/// and it also bars the legacy name-only fallback below — a different verified
/// UUID claiming an op's name is name-recycling, not authentication.
fn verified_permission_level(uuid: &str, name: &str, authenticated: bool) -> u8 {
    if allow_unsafe_player_admin() {
        return 4;
    }
    let mut registry = ops_registry().lock().unwrap_or_else(|e| e.into_inner());
    reconcile_ops_uuid(name, uuid, authenticated, &mut registry);
    let level = registry.op_level_of_authenticated(uuid, name, authenticated);
    if level > 0 {
        return level;
    }
    if authenticated && registry.has_uuid_conflict(name, uuid) {
        return 0;
    }
    drop(registry);
    // The legacy name set is written by `set_operator` alongside the registry;
    // a name present only there is still a level-4 operator.
    if OPERATORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&name.to_ascii_lowercase())
    {
        return 4;
    }
    0
}

/// The permission level a live connection carries: its verified UUID and the
/// authenticated mark login stamped on it decide together.
fn client_permission_level(client: &Client) -> u8 {
    verified_permission_level(
        &uuid_text(&client.uuid),
        &client.name,
        authenticated_player(client.eid),
    )
}

fn player_is_admin(name: &str) -> bool {
    // The server's offline login claims a name. The same case folding is used
    // by the login reservation and operator list. Vanilla's `hasPermission(2)`
    // is the gate that splits cheat commands from the everyone set.
    player_permission_level(name) >= 2
}

fn client_is_admin(client: &Client) -> bool {
    client_permission_level(client) >= 2
}

fn set_difficulty(difficulty: u8) {
    if difficulty > 3 {
        return;
    }
    DIFFICULTY.store(difficulty, Ordering::Relaxed);
    if difficulty == 0 {
        let gone: Vec<i32> = {
            let mut mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
            let gone: Vec<i32> = mobs
                .iter()
                .filter(|mob| {
                    entity_category_1211(mob.etype) == EntityMobCategory::Monster
                        && !etype_any(mob.etype, &["ender_dragon", "wither"]) // Ender Dragon and Wither persist in Peaceful.
                        && !mob_is_persistent(mob.eid) // `PersistenceRequired` mobs persist too.
                })
                .map(|mob| mob.eid)
                .collect();
            mobs.retain(|mob| !gone.contains(&mob.eid));
            gone
        };
        for eid in gone {
            broadcast_seen_destroy(eid);
        }
    }
    let packet = vec![difficulty, 0]; // difficulty, difficulty-locked
    for client in client_snapshot() {
        if let Ok(mut sock) = client.sock.lock() {
            let _ = send_packet(&mut sock, 0x0b, packet.clone());
        }
    }
}

#[cfg(test)]
fn read_operators(path: &std::path::Path) -> std::io::Result<Operators> {
    // `set_operator` writes the Vanilla object schema; `OpsRegistry::load`
    // still reads the legacy flat name array the old fixtures used.
    OpsRegistry::load(path).map(|registry| {
        registry
            .entries
            .iter()
            .map(|entry| entry.name.to_ascii_lowercase())
            .collect()
    })
}

fn load_operators(path: &std::path::Path) -> std::io::Result<()> {
    // `OpsRegistry::load` accepts both the Vanilla object schema and the legacy
    // flat name array, so it is the single parse both views are fed from.
    let mut operators = OPERATORS.lock().unwrap_or_else(|e| e.into_inner());
    match OpsRegistry::load(path) {
        Ok(registry) => {
            *operators = registry
                .entries
                .iter()
                .map(|e| e.name.to_ascii_lowercase())
                .collect();
            *ops_registry().lock().unwrap_or_else(|e| e.into_inner()) = registry;
            Ok(())
        }
        Err(error) => {
            operators.clear();
            ops_registry().lock().unwrap_or_else(|e| e.into_inner()).entries.clear();
            Err(error)
        }
    }
}

fn set_operator(path: &std::path::Path, name: &str, enable: bool) -> std::io::Result<bool> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let mut operators = OPERATORS.lock().unwrap_or_else(|e| e.into_inner());
    let mut proposed = operators.clone();
    let name = name.to_ascii_lowercase();
    let changed = if enable {
        proposed.insert(name.clone())
    } else {
        proposed.remove(&name)
    };
    if !changed {
        return Ok(false);
    }
    // The file is the Vanilla `ops.json` object schema, so the body comes from
    // the registry — a `/op` grants `op-permission-level`, not a hard 4.
    let mut registry = ops_registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut proposed_registry = registry.clone();
    if enable {
        proposed_registry.set(&name, live_op_permission_level(), false);
        // An authenticated player is opped under their verified UUID, not the
        // offline seed `/op` writes for a name it cannot check — the seat is
        // pinned before the file lands, so a later name-recycling login cannot
        // inherit it.
        if let Some(client) = client_snapshot()
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(&name) && authenticated_player(c.eid))
        {
            proposed_registry.reconcile_op_uuid_on_online_login(&name, &uuid_text(&client.uuid));
        }
    } else {
        proposed_registry.remove(&name);
    }
    let temp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = writeln!(file, "{}", ops_registry_json(&proposed_registry))
        .and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = written.and_then(|_| std::fs::rename(&temp, path)) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    *operators = proposed;
    *registry = proposed_registry;
    Ok(true)
}

type PlayCommandBuilder = brigadier::ArgumentBuilder<()>;

#[derive(Default)]
struct CommandCompletions {
    players: Vec<String>,
    operators: Vec<String>,
    enabled_packs: Vec<String>,
    disabled_packs: Vec<String>,
}

fn completion_argument(
    name: &str,
    parser: brigadier::StringArgumentType,
    candidates: Option<&[String]>,
) -> PlayCommandBuilder {
    let argument = PlayCommandBuilder::argument(name, Box::new(parser)).executes(|_| Ok(0));
    if let Some(candidates) = candidates {
        let names = candidates.to_vec();
        argument.suggests(Arc::new(move |_, builder| {
            let prefix = builder.remaining().to_ascii_lowercase();
            for name in &names {
                if name.to_ascii_lowercase().starts_with(&prefix) {
                    builder.suggest(name);
                }
            }
            Ok(builder.build())
        }))
    } else {
        argument
    }
}

fn policy_command_argument(name: &str) -> PlayCommandBuilder {
    PlayCommandBuilder::argument(name, Box::new(brigadier::StringArgumentType::word()))
}

// ---------------------------------------------------------------------------
// The advertised grammar (`ClientboundCommandsPacket`, protocol 767 `0x11`)
//
// Vanilla has one owner: `Commands.<init>` builds typed `ArgumentType` nodes and
// the same tree both advertises and executes. Megu keeps the execution in
// `run_command_ctx` (a hand-written matcher), but the *advertised* shape has to
// be the grammar that matcher already accepts — otherwise a vanilla client gets
// no subcommand completion and no red-squiggle validation for the command.
//
// What is a literal here and what is an argument follows one rule: the command
// *grammar* (the keywords vanilla's own command class registers, e.g. `grant`,
// `only`, `from`) is code, exactly as it is code in `Commands.<init>`; a
// position where vanilla accepts a *registry* value (an entity selector, a
// block-state, a dimension, a sound source, a chat colour) is one word argument,
// because its membership is content that must come from the loaded registry
// rather than from a literal list here. Parser ids above `brigadier:string` are
// also refused by `brigadier_wire` (`PARSER_STRING` is the last implemented id),
// so a selector/coordinate/NBT leaf is advertised as a single word.
// ---------------------------------------------------------------------------

/// One advertised child node: a literal or a typed word argument, plus the
/// nodes below it.
struct AdvertisedNode {
    name: &'static str,
    /// `true` when `name` is an argument node, `false` when it is a literal.
    argument: bool,
    /// `true` for the free-text leaves `run_command_ctx` reads as the rest of
    /// the line (`/tellraw … <message>`): those advertise a greedy string, so a
    /// message with spaces still parses and completes. Never set on a node with
    /// children — a greedy argument consumes the remainder of the line.
    greedy: bool,
    children: &'static [AdvertisedNode],
}

const fn shape(name: &'static str, children: &'static [AdvertisedNode]) -> AdvertisedNode {
    AdvertisedNode {
        name,
        argument: false,
        greedy: false,
        children,
    }
}

const fn shape_arg(name: &'static str, children: &'static [AdvertisedNode]) -> AdvertisedNode {
    AdvertisedNode {
        name,
        argument: true,
        greedy: false,
        children,
    }
}

/// A leaf argument that runs to the end of the line — see `AdvertisedNode::greedy`.
const fn shape_greedy(name: &'static str) -> AdvertisedNode {
    AdvertisedNode {
        name,
        argument: true,
        greedy: true,
        children: &[],
    }
}

fn advertised_builder(spec: &AdvertisedNode) -> PlayCommandBuilder {
    let mut builder = if spec.argument {
        let parser = if spec.greedy {
            brigadier::StringArgumentType::greedy_string()
        } else {
            brigadier::StringArgumentType::word()
        };
        PlayCommandBuilder::argument(spec.name, Box::new(parser))
    } else {
        PlayCommandBuilder::literal(spec.name)
    };
    if spec.children.is_empty() {
        // A leaf is a complete command; an intermediate literal is not.
        return builder.executes(|_| Ok(0));
    }
    for child in spec.children {
        builder = builder.then(advertised_builder(child));
    }
    builder
}

/// Chain one `/execute` clause path (literal/argument steps) and attach every
/// node of `next` below its deepest step — `next` is passed as a slice of
/// already-built nodes so a level's subtrees are shared (the node handles are
/// `Arc`s; `brigadier_wire::index_nodes` indexes each one once).
fn chain_node(
    steps: &[(&'static str, bool)],
    next: &[brigadier::CommandNode<()>],
) -> brigadier::CommandNode<()> {
    let (name, is_argument) = steps[0];
    let mut builder = if is_argument {
        PlayCommandBuilder::argument(name, Box::new(brigadier::StringArgumentType::word()))
    } else {
        PlayCommandBuilder::literal(name)
    };
    if steps.len() > 1 {
        builder = builder.then_node(chain_node(&steps[1..], next));
    } else {
        for node in next {
            builder = builder.then_node(node.clone());
        }
        if next.is_empty() {
            builder = builder.executes(|_| Ok(0));
        }
    }
    builder.build()
}

/// How many `/execute` clauses the advertised tree unrolls. Vanilla's tree is
/// cyclic — every clause redirects back to the `execute` root — and
/// `brigadier::ArgumentBuilder` owns its children, so a redirect back to an
/// ancestor cannot be constructed here. Unrolling a fixed depth keeps completion
/// and validation for every realistic chain while staying a finite, shared
/// (DAG-shaped) tree; `run_command_ctx` still parses an unbounded pipeline.
const EXECUTE_ADVERTISEMENT_DEPTH: usize = 3;

/// The `if`/`unless` condition paths, without the leading check literal
/// (`ExecuteConditionKind` in `src/brigadier.rs`).
const EXECUTE_CONDITION_PATHS: &[&[(&str, bool)]] = &[
    &[("block", false), ("pos", true), ("block_predicate", true)],
    &[
        ("blocks", false),
        ("start", true),
        ("end", true),
        ("destination", true),
        ("all", false),
    ],
    &[
        ("blocks", false),
        ("start", true),
        ("end", true),
        ("destination", true),
        ("masked", false),
    ],
    &[
        ("data", false),
        ("block", false),
        ("pos", true),
        ("path", true),
        ("nbt", true),
    ],
    &[
        ("data", false),
        ("entity", false),
        ("target", true),
        ("path", true),
        ("nbt", true),
    ],
    &[
        ("data", false),
        ("storage", false),
        ("id", true),
        ("path", true),
        ("nbt", true),
    ],
    &[("dimension", false), ("dimension", true)],
    &[("entity", false), ("targets", true)],
    &[("function", false), ("id", true)],
    &[
        ("items", false),
        ("block", false),
        ("pos", true),
        ("slot", true),
        ("item_predicate", true),
    ],
    &[
        ("items", false),
        ("entity", false),
        ("target", true),
        ("slot", true),
        ("item_predicate", true),
    ],
    &[("loaded", false), ("pos", true)],
    &[("predicate", false), ("id", true)],
    &[
        ("score", false),
        ("target", true),
        ("objective", true),
        ("matches", false),
        ("range", true),
    ],
    &[
        ("score", false),
        ("target", true),
        ("objective", true),
        ("operation", true),
        ("source", true),
        ("source_objective", true),
    ],
    &[("biome", false), ("pos", true), ("biome", true)],
];

/// The non-terminal `/execute` modifiers (`ExecuteModifier`).
const EXECUTE_MODIFIER_PATHS: &[&[(&str, bool)]] = &[
    &[("as", false), ("targets", true)],
    &[("at", false), ("targets", true)],
    &[("positioned", false), ("pos", true)],
    &[("positioned", false), ("as", false), ("targets", true)],
    &[("positioned", false), ("over", false), ("heightmap", true)],
    &[("rotated", false), ("yaw", true), ("pitch", true)],
    &[("rotated", false), ("as", false), ("targets", true)],
    &[("facing", false), ("pos", true)],
    &[
        ("facing", false),
        ("entity", false),
        ("targets", true),
        ("anchor", true),
    ],
    &[("align", false), ("axes", true)],
    &[("anchored", false), ("anchor", true)],
    &[("in", false), ("dimension", true)],
    &[("summon", false), ("entity", true)],
    &[("on", false), ("relation", true)],
];

/// The `/execute store` paths (`ExecuteStore`): `<result|success>` then one of
/// the five targets.
const EXECUTE_STORE_PATHS: &[&[(&str, bool)]] = &[
    &[
        ("store", false),
        ("result", false),
        ("block", false),
        ("pos", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("result", false),
        ("entity", false),
        ("target", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("result", false),
        ("storage", false),
        ("id", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("result", false),
        ("score", false),
        ("targets", true),
        ("objective", true),
    ],
    &[
        ("store", false),
        ("result", false),
        ("bossbar", false),
        ("id", true),
        ("value", false),
    ],
    &[
        ("store", false),
        ("success", false),
        ("block", false),
        ("pos", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("success", false),
        ("entity", false),
        ("target", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("success", false),
        ("storage", false),
        ("id", true),
        ("path", true),
        ("type", true),
        ("scale", true),
    ],
    &[
        ("store", false),
        ("success", false),
        ("score", false),
        ("targets", true),
        ("objective", true),
    ],
    &[
        ("store", false),
        ("success", false),
        ("bossbar", false),
        ("id", true),
        ("value", false),
    ],
];

/// One `/execute` pipeline level's clause nodes, merged by literal name before
/// returning so every parent level attaches each distinct child (`if`, `unless`,
/// `store`, ...) once rather than re-merging shared DAG tails exponentially.
fn execute_level_nodes(remaining: usize) -> Vec<brigadier::CommandNode<()>> {
    let next = if remaining == 0 {
        Vec::new()
    } else {
        execute_level_nodes(remaining - 1)
    };
    let mut level = PlayCommandBuilder::literal("execute")
        // `run <command>` is terminal: its argument is the whole rest of the
        // line, so vanilla offers no completion there either.
        .then_node(
            PlayCommandBuilder::literal("run")
                .then(
                    PlayCommandBuilder::argument(
                        "command",
                        Box::new(brigadier::StringArgumentType::greedy_string()),
                    )
                    .executes(|_| Ok(0)),
                )
                .build(),
        );
    for &path in EXECUTE_MODIFIER_PATHS {
        level = level.then_node(chain_node(path, &next));
    }
    for &path in EXECUTE_STORE_PATHS {
        level = level.then_node(chain_node(path, &next));
    }
    for check in ["if", "unless"] {
        for &path in EXECUTE_CONDITION_PATHS {
            let mut steps: Vec<(&'static str, bool)> = Vec::with_capacity(path.len() + 1);
            steps.push((check, false));
            steps.extend_from_slice(path);
            level = level.then_node(chain_node(&steps, &next));
        }
    }
    level.build().children()
}

/// The `/execute` node: the root literal plus the first pipeline level.
fn execute_command_node() -> PlayCommandBuilder {
    let mut builder = PlayCommandBuilder::literal("execute");
    for node in execute_level_nodes(EXECUTE_ADVERTISEMENT_DEPTH) {
        builder = builder.then_node(node);
    }
    builder
}

/// A command whose advertised sub-tree is another command's: `/xp` is
/// `/experience` and `/tp` is `/teleport`, and vanilla registers the alias on
/// the same node.
const COMMAND_SHAPE_ALIASES: &[(&str, &str)] = &[("tp", "teleport"), ("xp", "experience")];

/// One command's advertised children, or `None` for a name the table does not
/// describe.
fn advertised_shape(name: &str) -> Option<&'static [AdvertisedNode]> {
    COMMAND_SHAPES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, children)| *children)
}

/// The advertised node of one root literal `native_command_dispatcher`
/// registers: `/execute`'s clause grammar, the `COMMAND_SHAPES` row for the
/// name, or — for an alias — its target's row. A name the table does not
/// describe is a complete command on its own.
fn advertised_command_node(name: &str) -> PlayCommandBuilder {
    if name == "execute" {
        return execute_command_node();
    }
    if name == "gamerule" {
        let mut node = PlayCommandBuilder::literal("gamerule");
        for &(rule, is_bool, _) in COMMAND_GAMERULE_DEFAULTS {
            let value_arg = if is_bool {
                PlayCommandBuilder::argument(
                    "value",
                    Box::new(brigadier::BoolArgumentType::bool()),
                )
                .executes(|_| Ok(0))
            } else {
                PlayCommandBuilder::argument(
                    "value",
                    Box::new(brigadier::IntegerArgumentType::integer_at_least(0)),
                )
                .executes(|_| Ok(0))
            };
            node = node.then(
                PlayCommandBuilder::literal(rule)
                    .executes(|_| Ok(0))
                    .then(value_arg),
            );
        }
        return node;
    }
    let alias_target = COMMAND_SHAPE_ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map(|(_, target)| *target);
    let children = advertised_shape(name).or_else(|| alias_target.and_then(advertised_shape));
    let mut node = PlayCommandBuilder::literal(name);
    let Some(children) = children else {
        return node.executes(|_| Ok(0));
    };
    for child in children {
        node = node.then(advertised_builder(child));
    }
    if children.is_empty() {
        node = node.executes(|_| Ok(0));
    }
    node
}

/// The advertised sub-tree of every command whose children `run_command_ctx`
/// already accepts. Provenance: each command class's `register` method reached
/// from `Commands.<init>` (the extraction the audit lane recorded in
/// `/data/tmp/cmd_table.json`); the argument *names* follow vanilla's own
/// `argument("…")` calls. Registry-valued positions stay single word arguments
/// — see the block comment above.
static COMMAND_SHAPES: &[(&str, &[AdvertisedNode])] = &[
    (
        "advancement",
        &[
            shape(
                "grant",
                &[shape_arg(
                    "targets",
                    &[
                        shape("only", &[shape_arg("advancement", &[shape_arg("criterion", &[])])]),
                        shape("from", &[shape_arg("advancement", &[])]),
                        shape("until", &[shape_arg("advancement", &[])]),
                        shape("through", &[shape_arg("advancement", &[])]),
                        shape("everything", &[]),
                    ],
                )],
            ),
            shape(
                "revoke",
                &[shape_arg(
                    "targets",
                    &[
                        shape("only", &[shape_arg("advancement", &[shape_arg("criterion", &[])])]),
                        shape("from", &[shape_arg("advancement", &[])]),
                        shape("until", &[shape_arg("advancement", &[])]),
                        shape("through", &[shape_arg("advancement", &[])]),
                        shape("everything", &[]),
                    ],
                )],
            ),
        ],
    ),
    (
        "attribute",
        &[shape_arg(
            "target",
            &[shape_arg(
                "attribute",
                &[
                    shape("get", &[shape_arg("scale", &[])]),
                    shape(
                        "base",
                        &[shape("set", &[shape_arg("value", &[])]), shape("get", &[shape_arg("scale", &[])])],
                    ),
                    shape(
                        "modifier",
                        &[
                            shape(
                                "add",
                                &[shape_arg(
                                    "id",
                                    &[shape_arg(
                                        "value",
                                        &[
                                            shape("add_value", &[]),
                                            shape("add_multiplied_base", &[]),
                                            shape("add_multiplied_total", &[]),
                                        ],
                                    )],
                                )],
                            ),
                            shape("remove", &[shape_arg("id", &[])]),
                            shape(
                                "value",
                                &[shape("get", &[shape_arg("id", &[shape_arg("scale", &[])])])],
                            ),
                        ],
                    ),
                ],
            )],
        )],
    ),
    (
        "bossbar",
        &[
            shape("add", &[shape_arg("id", &[shape_greedy("name")])]),
            shape("remove", &[shape_arg("id", &[])]),
            shape("list", &[]),
            shape(
                "get",
                &[shape_arg(
                    "id",
                    &[
                        shape("value", &[]),
                        shape("max", &[]),
                        shape("players", &[]),
                        shape("visible", &[]),
                    ],
                )],
            ),
            shape(
                "set",
                &[shape_arg(
                    "id",
                    &[
                        // `BossBarColor`/`BossBarOverlay` membership is registry
                        // content, not grammar.
                        shape("color", &[shape_arg("color", &[])]),
                        shape("style", &[shape_arg("style", &[])]),
                        shape("value", &[shape_arg("value", &[])]),
                        shape("max", &[shape_arg("value", &[])]),
                        shape("visible", &[shape_arg("visible", &[])]),
                        shape("players", &[shape_arg("targets", &[])]),
                    ],
                )],
            ),
        ],
    ),
    (
        "clear",
        &[shape_arg("targets", &[shape_arg("item", &[])])],
    ),
    (
        "clone",
        &[
            shape(
                "from",
                &[
                    shape_arg("sourceDimension", &[shape_arg("begin", &[shape_arg("end", &[shape("to", &[shape_arg("targetDimension", &[shape_arg("destination", &[])])])])])]),
                ],
            ),
            shape_arg(
                "begin",
                &[shape_arg(
                    "end",
                    &[shape_arg(
                        "destination",
                        &[
                            shape("replace", &[shape("force", &[]), shape("move", &[]), shape("normal", &[])]),
                            shape("masked", &[shape("force", &[]), shape("move", &[]), shape("normal", &[])]),
                        ],
                    )],
                )],
            ),
        ],
    ),
    (
        "damage",
        &[shape_arg(
            "target",
            &[shape_arg(
                "amount",
                &[
                    shape("at", &[shape_arg("location", &[])]),
                    shape("by", &[shape_arg("entity", &[shape("from", &[shape_arg("cause", &[])])])]),
                ],
            )],
        )],
    ),
    (
        "data",
        &[
            shape(
                "get",
                &[
                    shape("block", &[shape_arg("targetPos", &[shape_arg("path", &[shape_arg("scale", &[])])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("path", &[shape_arg("scale", &[])])])]),
                    shape("storage", &[shape_arg("target", &[shape_arg("path", &[shape_arg("scale", &[])])])]),
                ],
            ),
            shape(
                "merge",
                &[
                    shape("block", &[shape_arg("targetPos", &[shape_arg("nbt", &[])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("nbt", &[])])]),
                    shape("storage", &[shape_arg("target", &[shape_arg("nbt", &[])])]),
                ],
            ),
            shape(
                "modify",
                &[
                    shape("block", &[shape_arg("targetPos", &[shape_arg("path", &[shape("set", &[shape_arg("value", &[])]), shape("merge", &[shape_arg("value", &[])]), shape("append", &[shape_arg("value", &[])]), shape("prepend", &[shape_arg("value", &[])]), shape("insert", &[shape_arg("index", &[shape_arg("value", &[])])])])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("path", &[shape("set", &[shape_arg("value", &[])]), shape("merge", &[shape_arg("value", &[])]), shape("append", &[shape_arg("value", &[])]), shape("prepend", &[shape_arg("value", &[])]), shape("insert", &[shape_arg("index", &[shape_arg("value", &[])])])])])]),
                    shape("storage", &[shape_arg("target", &[shape_arg("path", &[shape("set", &[shape_arg("value", &[])]), shape("merge", &[shape_arg("value", &[])]), shape("append", &[shape_arg("value", &[])]), shape("prepend", &[shape_arg("value", &[])]), shape("insert", &[shape_arg("index", &[shape_arg("value", &[])])])])])]),
                ],
            ),
            shape(
                "remove",
                &[
                    shape("block", &[shape_arg("targetPos", &[shape_arg("path", &[])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("path", &[])])]),
                    shape("storage", &[shape_arg("target", &[shape_arg("path", &[])])]),
                ],
            ),
        ],
    ),
    (
        "datapack",
        &[
            shape("list", &[shape("enabled", &[]), shape("available", &[])]),
            shape(
                "enable",
                &[shape_arg(
                    "name",
                    &[
                        shape("first", &[]),
                        shape("last", &[]),
                        shape("before", &[shape_arg("existing", &[])]),
                        shape("after", &[shape_arg("existing", &[])]),
                    ],
                )],
            ),
            shape("disable", &[shape_arg("name", &[])]),
        ],
    ),
    (
        "effect",
        &[
            shape(
                "give",
                &[shape_arg(
                    "targets",
                    &[shape_arg(
                        "effect",
                        &[
                            shape("infinite", &[shape_arg("amplifier", &[shape_arg("hideParticles", &[])])]),
                            shape_arg("seconds", &[shape_arg("amplifier", &[shape_arg("hideParticles", &[])])]),
                        ],
                    )],
                )],
            ),
            shape(
                "clear",
                &[shape_arg("targets", &[shape_arg("effect", &[])])],
            ),
        ],
    ),
    (
        "enchant",
        &[shape_arg(
            "targets",
            &[shape_arg("enchantment", &[shape_arg("level", &[])])],
        )],
    ),
    (
        "experience",
        &[
            shape(
                "add",
                &[shape_arg("targets", &[shape_arg("amount", &[shape("points", &[]), shape("levels", &[])])])],
            ),
            shape(
                "set",
                &[shape_arg("targets", &[shape_arg("amount", &[shape("points", &[]), shape("levels", &[])])])],
            ),
            shape(
                "query",
                &[shape_arg("target", &[shape("points", &[]), shape("levels", &[])])],
            ),
        ],
    ),
    (
        "fill",
        &[shape_arg(
            "from",
            &[shape_arg(
                "to",
                &[shape_arg(
                    "block",
                    &[
                        shape("destroy", &[]),
                        shape("hollow", &[]),
                        shape("keep", &[]),
                        shape("outline", &[]),
                        shape("replace", &[shape_arg("filter", &[])]),
                    ],
                )],
            )],
        )],
    ),
    (
        "fillbiome",
        &[shape_arg(
            "from",
            &[shape_arg("to", &[shape_arg("biome", &[shape("replace", &[shape_arg("filter", &[])])])])],
        )],
    ),
    (
        "forceload",
        &[
            shape("add", &[shape_arg("from", &[shape_arg("to", &[])])]),
            shape("remove", &[shape("all", &[]), shape_arg("from", &[shape_arg("to", &[])])]),
            shape("query", &[shape_arg("pos", &[])]),
        ],
    ),
    (
        "function",
        &[shape_arg(
            "name",
            &[shape(
                "with",
                &[
                    shape("block", &[shape_arg("pos", &[shape_arg("path", &[])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("path", &[])])]),
                    shape("storage", &[shape_arg("id", &[shape_arg("path", &[])])]),
                    shape_arg("compound", &[]),
                ],
            )],
        )],
    ),
    (
        "gamerule",
        &[shape_arg("rule", &[shape_arg("value", &[])])],
    ),
    (
        "item",
        &[
            shape(
                "replace",
                &[
                    shape("block", &[shape_arg("pos", &[shape_arg("slot", &[shape("with", &[shape_arg("item", &[shape_arg("count", &[])])]), shape("from", &[shape_arg("source", &[shape_arg("modifier", &[])])])])])]),
                    shape("entity", &[shape_arg("targets", &[shape_arg("slot", &[shape("with", &[shape_arg("item", &[shape_arg("count", &[])])]), shape("from", &[shape_arg("source", &[shape_arg("modifier", &[])])])])])]),
                ],
            ),
            shape(
                "modify",
                &[
                    shape("block", &[shape_arg("pos", &[shape_arg("slot", &[shape_arg("modifier", &[])])])]),
                    shape("entity", &[shape_arg("targets", &[shape_arg("slot", &[shape_arg("modifier", &[])])])]),
                ],
            ),
        ],
    ),
    (
        "locate",
        &[
            shape("structure", &[shape_arg("structure", &[])]),
            shape("biome", &[shape_arg("biome", &[])]),
            shape("poi", &[shape_arg("poi", &[])]),
        ],
    ),
    (
        "loot",
        &[
            shape("give", &[shape_arg("players", &[shape_arg("loot_table", &[])])]),
            shape(
                "insert",
                &[shape_arg("targetPos", &[shape_arg("slot", &[shape_arg("loot_table", &[])])])],
            ),
            shape("spawn", &[shape_arg("targetPos", &[shape_arg("loot_table", &[])])]),
            shape(
                "replace",
                &[
                    shape("block", &[shape_arg("targetPos", &[shape_arg("slot", &[shape_arg("loot_table", &[])])])]),
                    shape("entity", &[shape_arg("target", &[shape_arg("slot", &[shape_arg("loot_table", &[])])])]),
                ],
            ),
        ],
    ),
    (
        "particle",
        &[shape_arg(
            "name",
            &[shape_arg(
                "pos",
                &[shape_arg(
                    "delta",
                    &[shape_arg(
                        "speed",
                        &[shape_arg(
                            "count",
                            &[
                                shape("force", &[shape_arg("viewers", &[])]),
                                shape("normal", &[shape_arg("viewers", &[])]),
                            ],
                        )],
                    )],
                )],
            )],
        )],
    ),
    (
        "place",
        &[
            shape("feature", &[shape_arg("feature", &[shape_arg("pos", &[])])]),
            shape(
                "jigsaw",
                &[shape_arg(
                    "pool",
                    &[shape_arg(
                        "target",
                        &[shape_arg("max_depth", &[shape_arg("pos", &[])])],
                    )],
                )],
            ),
            shape(
                "structure",
                &[shape_arg("structure", &[shape_arg("pos", &[])])],
            ),
            shape(
                "template",
                &[shape_arg(
                    "template",
                    &[shape_arg(
                        "pos",
                        &[shape_arg(
                            "rotation",
                            &[shape_arg(
                                "mirror",
                                &[shape_arg(
                                    "integrity",
                                    &[shape_arg("seed", &[])],
                                )],
                            )],
                        )],
                    )],
                )],
            ),
        ],
    ),
    (
        "playsound",
        &[shape_arg(
            "sound",
            &[shape_arg(
                "source",
                &[shape_arg(
                    "targets",
                    &[shape_arg(
                        "pos",
                        &[shape_arg(
                            "volume",
                            &[shape_arg("pitch", &[shape_arg("minVolume", &[])])],
                        )],
                    )],
                )],
            )],
        )],
    ),
    (
        "random",
        &[
            shape(
                "value",
                &[shape("sequence", &[shape_arg("seed", &[])]), shape_arg("range", &[])],
            ),
            shape("roll", &[shape("sequence", &[shape_arg("seed", &[])]), shape_arg("range", &[])]),
            shape(
                "reset",
                &[shape("sequence", &[shape_arg("seed", &[])])],
            ),
        ],
    ),
    (
        "recipe",
        &[
            shape("give", &[shape_arg("targets", &[shape_arg("recipe", &[])])]),
            shape("take", &[shape_arg("targets", &[shape_arg("recipe", &[])])]),
        ],
    ),
    ("reload", &[]),
    (
        "return",
        &[
            shape_arg("value", &[]),
            shape("fail", &[]),
            shape("run", &[shape_arg("command", &[])]),
        ],
    ),
    (
        "ride",
        &[shape_arg(
            "target",
            &[shape("mount", &[shape_arg("vehicle", &[])]), shape("dismount", &[])],
        )],
    ),
    (
        "save-all",
        &[shape("flush", &[])],
    ),
    (
        "schedule",
        &[
            shape(
                "function",
                &[shape_arg(
                    "function",
                    &[shape_arg(
                        "time",
                        &[shape("append", &[]), shape("replace", &[])],
                    )],
                )],
            ),
            shape("clear", &[shape_arg("function", &[])]),
        ],
    ),
    (
        "scoreboard",
        &[
            shape(
                "objectives",
                &[
                    shape("list", &[]),
                    shape(
                        "add",
                        &[shape_arg(
                            "objective",
                            &[shape_arg("criteria", &[shape_arg("displayName", &[])])],
                        )],
                    ),
                    shape("remove", &[shape_arg("objective", &[])]),
                    shape(
                        "modify",
                        &[shape_arg(
                            "objective",
                            &[
                                shape("displayname", &[shape_arg("displayName", &[])]),
                                shape(
                                    "rendertype",
                                    &[shape("hearts", &[]), shape("integer", &[])],
                                ),
                                shape(
                                    "displayautoupdate",
                                    &[shape("true", &[]), shape("false", &[])],
                                ),
                                shape(
                                    "numberformat",
                                    &[
                                        shape("blank", &[]),
                                        shape("styled", &[shape_arg("style", &[])]),
                                        shape("fixed", &[shape_arg("component", &[])]),
                                    ],
                                ),
                            ],
                        )],
                    ),
                    shape(
                        "setdisplay",
                        &[shape_arg("slot", &[shape_arg("objective", &[])])],
                    ),
                ],
            ),
            shape(
                "players",
                &[
                    shape("list", &[shape_arg("target", &[])]),
                    shape(
                        "set",
                        &[shape_arg("targets", &[shape_arg("objective", &[shape_arg("score", &[])])])],
                    ),
                    shape(
                        "get",
                        &[shape_arg("target", &[shape_arg("objective", &[])])],
                    ),
                    shape(
                        "add",
                        &[shape_arg("targets", &[shape_arg("objective", &[shape_arg("score", &[])])])],
                    ),
                    shape(
                        "remove",
                        &[shape_arg("targets", &[shape_arg("objective", &[shape_arg("score", &[])])])],
                    ),
                    shape(
                        "reset",
                        &[shape_arg("targets", &[shape_arg("objective", &[])])],
                    ),
                    shape(
                        "enable",
                        &[shape_arg("targets", &[shape_arg("objective", &[])])],
                    ),
                    shape(
                        "display",
                        &[
                            shape("name", &[shape_arg("targets", &[shape_arg("objective", &[shape_arg("displayName", &[])])])]),
                            shape("numberformat", &[shape_arg("targets", &[shape_arg("objective", &[shape_arg("format", &[])])])]),
                        ],
                    ),
                    shape(
                        "operation",
                        &[shape_arg(
                            "targets",
                            &[shape_arg(
                                "targetObjective",
                                &[shape_arg(
                                    "operation",
                                    &[shape_arg(
                                        "source",
                                        &[shape_arg("sourceObjective", &[])],
                                    )],
                                )],
                            )],
                        )],
                    ),
                ],
            ),
        ],
    ),
    (
        "setblock",
        &[shape_arg(
            "pos",
            &[shape_arg(
                "block",
                &[shape("destroy", &[]), shape("keep", &[]), shape("replace", &[])],
            )],
        )],
    ),
    (
        "setworldspawn",
        &[shape_arg("pos", &[shape_arg("angle", &[])])],
    ),
    (
        "spawnpoint",
        &[shape_arg(
            "targets",
            &[shape_arg("pos", &[shape_arg("angle", &[])])],
        )],
    ),
    (
        "spectate",
        &[shape_arg("target", &[shape_arg("player", &[])])],
    ),
    (
        "spreadplayers",
        &[shape_arg(
            "center",
            &[shape_arg(
                "spreadDistance",
                &[shape_arg(
                    "maxRange",
                    &[shape_arg(
                        "targets",
                        &[
                            shape("under", &[shape_arg("maxHeight", &[])]),
                            shape_arg("respectTeams", &[]),
                        ],
                    )],
                )],
            )],
        )],
    ),
    (
        "stopsound",
        &[shape_arg(
            "targets",
            &[shape_arg("source", &[shape_arg("sound", &[])])],
        )],
    ),
    (
        "summon",
        &[shape_arg(
            "entity",
            &[shape_arg("pos", &[shape_arg("nbt", &[])])],
        )],
    ),
    (
        "tag",
        &[shape_arg(
            "targets",
            &[
                shape("add", &[shape_arg("name", &[])]),
                shape("remove", &[shape_arg("name", &[])]),
                shape("list", &[]),
            ],
        )],
    ),
    (
        "team",
        &[
            shape("list", &[shape_arg("team", &[])]),
            shape("add", &[shape_arg("team", &[shape_greedy("displayName")])]),
            shape("remove", &[shape_arg("team", &[])]),
            shape("empty", &[shape_arg("team", &[])]),
            shape("join", &[shape_arg("team", &[shape_arg("members", &[])])]),
            shape("leave", &[shape_arg("members", &[])]),
            shape(
                "modify",
                &[shape_arg(
                    "team",
                    &[
                        shape("displayName", &[shape_greedy("displayName")]),
                        shape("color", &[shape_arg("value", &[])]),
                        shape("friendlyfire", &[shape_arg("allowed", &[])]),
                        shape("collisionRule", &[shape_arg("rule", &[])]),
                        shape("nametagVisibility", &[shape_arg("rule", &[])]),
                        shape("deathMessageVisibility", &[shape_arg("rule", &[])]),
                        shape("prefix", &[shape_greedy("prefix")]),
                        shape("suffix", &[shape_greedy("suffix")]),
                        shape("members", &[shape_arg("members", &[])]),
                    ],
                )],
            ),
        ],
    ),
    (
        "teleport",
        &[
            shape_arg("destination", &[]),
            shape_arg("location", &[]),
            shape_arg(
                "targets",
                &[
                    shape_arg("destination", &[]),
                    shape_arg(
                        "location",
                        &[shape_arg("rotation", &[]), shape("facing", &[shape_arg("pos", &[]), shape("entity", &[shape_arg("anchor", &[])])])],
                    ),
                ],
            ),
        ],
    ),
    (
        "tellraw",
        &[shape_arg("targets", &[shape_greedy("message")])],
    ),
    (
        "tick",
        &[
            shape("query", &[]),
            shape("rate", &[shape_arg("rate", &[])]),
            shape("freeze", &[]),
            shape("unfreeze", &[]),
            shape("step", &[shape("stop", &[]), shape_arg("time", &[])]),
            shape("sprint", &[shape("stop", &[]), shape_arg("time", &[])]),
        ],
    ),
    (
        "title",
        &[shape_arg(
            "targets",
            &[
                shape("clear", &[]),
                shape("reset", &[]),
                shape("title", &[shape_greedy("title")]),
                shape("subtitle", &[shape_greedy("subtitle")]),
                shape("actionbar", &[shape_greedy("actionbar")]),
                shape(
                    "times",
                    &[shape_arg("fadeIn", &[shape_arg("stay", &[shape_arg("fadeOut", &[])])])],
                ),
            ],
        )],
    ),
    (
        "trigger",
        &[shape_arg(
            "objective",
            &[
                shape("add", &[shape_arg("value", &[])]),
                shape("set", &[shape_arg("value", &[])]),
            ],
        )],
    ),
    (
        "worldborder",
        &[
            shape("add", &[shape_arg("distance", &[])]),
            shape("center", &[shape_arg("pos", &[])]),
            shape("damage", &[shape("amount", &[shape_arg("damagePerBlock", &[])]), shape("buffer", &[shape_arg("distance", &[])])]),
            shape("get", &[]),
            shape(
                "set",
                &[shape_arg("distance", &[shape_arg("time", &[]), shape_arg("seconds", &[])])],
            ),
            shape("warning", &[shape("distance", &[shape_arg("distance", &[])]), shape("time", &[shape_arg("seconds", &[])])]),
        ],
    ),
    (
        "list",
        &[shape("uuids", &[])],
    ),
];

#[cfg(test)]
fn command_tree(admin: bool) -> brigadier::CommandNode<()> {
    command_tree_at_level(if admin { 4 } else { 0 })
}

/// The literal tree Vanilla's 1.21.1 `Commands` packet sends a source at
/// `level`: only literals whose `hasPermission` gate the level passes.
fn command_tree_at_level(level: u8) -> brigadier::CommandNode<()> {
    command_dispatcher_at_level(level, None).root().clone()
}

fn command_dispatcher_at_level(
    level: u8,
    completions: Option<&CommandCompletions>,
) -> brigadier::CommandDispatcher<()> {
    let dispatcher = native_command_dispatcher(level, completions);
    // Issue #125 — literals registered through `register_mod_command` advertise at their
    // `required_op_level` and above, with a greedy `arguments` tail so any mod syntax
    // parses. A level-0 tree gains nothing unless a mod explicitly registers for it.
    for (name, required) in mod_command_literals() {
        if required <= level {
            dispatcher
                .register(
                    PlayCommandBuilder::literal(name)
                        .executes(|_| Ok(0))
                        .then(completion_argument(
                            "arguments",
                            brigadier::StringArgumentType::greedy_string(),
                            None,
                        )),
                )
                .expect("registered mod command literal");
        }
    }
    #[cfg(feature = "neoforge-events")]
    if let Some(runtime) = java_compat::NEOFORGE.get() {
        for name in &runtime.commands {
            dispatcher.register(PlayCommandBuilder::literal(name))
                .expect("validated NeoForge command literal");
        }
    }
    dispatcher
}

#[cfg(feature = "neoforge-events")]
fn exclude_native_neoforge_literals(literals: &mut Vec<String>) {
    let dispatcher = native_command_dispatcher(4, None);
    literals.retain(|name| dispatcher.root().child(name).is_none());
}

// ---------------------------------------------------------------------------
// Issue #125 — custom (NeoForge / mod) command registration and live dispatch
// ---------------------------------------------------------------------------

/// What a registered mod handler sees when its literal runs: the parsed line plus the
/// executor's identity and position — the same context `CmdCtx` hands the vanilla
/// handlers. Field reads happen inside the registered `dyn Fn` handlers, which
/// dead-code analysis cannot see.
#[derive(Clone)]
pub(crate) struct ModCommandCall {
    /// The root literal as invoked.
    pub(crate) literal: String,
    /// The whole line, without the leading `/`.
    pub(crate) input: String,
    /// Everything after the literal, leading whitespace stripped.
    pub(crate) arguments: String,
    /// The names of every Brigadier node the walk consumed, root literal first.
    pub(crate) parsed_nodes: Vec<String>,
    /// The executor's name: the player name, `"Server"` for the console, or
    /// `"CommandBlock"` for a non-player source (a command block or an
    /// `/execute as` branch), which carries no player identity and never the
    /// console's.
    pub(crate) executor_name: String,
    /// The executor's permission level (4 for the console, the ops.json level otherwise).
    pub(crate) op_level: u8,
    /// The position `~`/`^` coordinates resolve against.
    pub(crate) position: (f64, f64, f64),
}

/// What a mod handler returns: the exact reply string shown to the source and the
/// command's exit code — the value `mod_command_last_result` reports after the run.
pub(crate) struct ModCommandOutcome {
    pub(crate) message: String,
    pub(crate) result: i32,
}

type ModCommandHandler =
    Arc<dyn Fn(&ModCommandCall) -> Result<ModCommandOutcome, String> + Send + Sync>;

/// The live execution table half of `register_mod_command`: literal -> required op level
/// and handler. The Brigadier-tree half lives in `command_dispatcher_at_level`, which reads
/// the same registry so advertisement and execution never disagree.
#[derive(Default)]
struct CustomModCommandRegistry {
    handlers: HashMap<String, (u8, ModCommandHandler)>,
}

fn mod_command_registry() -> &'static Mutex<CustomModCommandRegistry> {
    static REGISTRY: OnceLock<Mutex<CustomModCommandRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(CustomModCommandRegistry::default()))
}

/// `true` when `literal` can serve as a Brigadier literal name: the characters vanilla's
/// unquoted-string rule accepts, plus `:` for the `modid:name` form mods register.
fn valid_mod_command_literal(literal: &str) -> bool {
    !literal.is_empty()
        && literal
            .chars()
            .all(|c| brigadier::StringReader::is_allowed_in_unquoted_string(c) || c == ':')
}

/// Issue #125 — register `literal` in BOTH the advertised Brigadier tree (it appears in
/// `command_tree_at_level` at `required_op_level` and up) and the live execution table
/// `run_command_ctx` consults after `parse_command_for_level` accepts the line.
///
/// A loader registers through this in a release build too: the registry is the only
/// place a mod literal can enter the tree, so it must never be test-only.
pub(crate) fn register_mod_command(
    literal: &str,
    required_op_level: u8,
    handler: ModCommandHandler,
) -> Result<(), String> {
    if !valid_mod_command_literal(literal) {
        return Err(format!("Invalid command literal '{literal}'"));
    }
    // A mod literal must not shadow a native command: the mod outcome wins the
    // live dispatch, so a collision would silently replace the vanilla handler.
    if native_command_dispatcher(4, None)
        .root()
        .child(literal)
        .is_some()
    {
        return Err(format!("Command literal '{literal}' already exists"));
    }
    mod_command_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handlers
        .insert(literal.to_owned(), (required_op_level.min(4), handler));
    Ok(())
}

/// Remove a previously registered literal; `true` when one existed. A loader calls
/// this when it unloads a mod so a dead literal stops advertising and resolving.
pub(crate) fn unregister_mod_command(literal: &str) -> bool {
    mod_command_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handlers
        .remove(literal)
        .is_some()
}

/// Every registered mod literal, sorted. The tree merge and any introspection a
/// loader performs read the registry through this one accessor.
pub(crate) fn mod_command_names() -> Vec<String> {
    let mut names: Vec<String> = mod_command_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handlers
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

// The two loader entry points below have no in-tree caller: a loader outside this
// crate registers and unregisters its own commands. Pinning their signatures here
// keeps the published surface type-checked in release builds instead of letting the
// reference disappear with the `#[cfg(test)]` gate that used to carry it.
const _: fn(&str, u8, ModCommandHandler) -> Result<(), String> = register_mod_command;
const _: fn(&str) -> bool = unregister_mod_command;

/// The registered `required_op_level` for `literal`, or `None` for a vanilla/unknown name.
fn mod_command_required_level(literal: &str) -> Option<u8> {
    mod_command_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handlers
        .get(literal)
        .map(|entry| entry.0)
}

/// The permission check for mod literals: a registered literal runs at its
/// `required_op_level` and above. Unregistered names are not mod commands, so the vanilla
/// `command_allowed_at_level` gate decides for them.
fn mod_command_permitted(literal: &str, level: u8) -> bool {
    mod_command_required_level(literal).is_some_and(|required| level >= required)
}

/// The literal -> required level table `command_dispatcher_at_level` merges into the tree.
/// Sorted so the merge order — and the resulting node ordering — is deterministic.
fn mod_command_literals() -> Vec<(String, u8)> {
    mod_command_names()
        .into_iter()
        .filter_map(|name| mod_command_required_level(&name).map(|required| (name, required)))
        .collect()
}

/// The live front-end: the level-4 superset dispatcher (every vanilla literal plus every
/// registered mod literal) wrapped with the `root literal -> required op level` gate. Mod
/// literals report their own level; everything else defers to the vanilla
/// `required_permission_level` table.
fn live_brigadier_tree() -> brigadier::BrigadierTree<()> {
    brigadier::BrigadierTree::new(command_dispatcher_at_level(4, None), |literal| {
        mod_command_required_level(literal)
            .unwrap_or_else(|| required_permission_level_for_source(literal))
    })
}

/// The exit code the most recent mod command returned — the result channel
/// `/execute store result` observes through.
static MOD_COMMAND_LAST_RESULT: AtomicI32 = AtomicI32::new(0);

#[cfg(test)]
fn mod_command_last_result() -> i32 {
    MOD_COMMAND_LAST_RESULT.load(Ordering::Relaxed)
}

/// Issue #125 — dispatch a parsed line to the handler `register_mod_command` stored for its
/// root literal. `None` means the literal is not a mod command and vanilla dispatch
/// continues; the `required_op_level` re-check mirrors the parse-stage gate for callers that
/// reach the table without it.
fn run_custom_mod_command(
    ctx: &CmdCtx,
    parsed: &brigadier::ParsedBrigadierCommand<()>,
    level: u8,
) -> Option<ModCommandOutcome> {
    let (required, handler) = mod_command_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handlers
        .get(parsed.root_literal())
        .cloned()?;
    if level < required {
        MOD_COMMAND_LAST_RESULT.store(0, Ordering::Relaxed);
        return Some(ModCommandOutcome {
            message: "You do not have permission to run that command".into(),
            result: 0,
        });
    }
    let call = ModCommandCall {
        literal: parsed.root_literal().to_owned(),
        input: parsed.input().to_owned(),
        arguments: parsed
            .input()
            .split_once(char::is_whitespace)
            .map(|(_, tail)| tail.trim_start().to_owned())
            .unwrap_or_default(),
        parsed_nodes: parsed.path(),
        executor_name: command_source_name(ctx),
        op_level: level,
        position: (ctx.x, ctx.y, ctx.z),
    };
    // The dispatch itself is the one place this crate reads the call payload: the
    // registered `dyn Fn` handlers are the loaders' code, so without this line a
    // command that reached a mod is invisible in a server log and the payload's
    // fields look unread to the compiler. Off unless asked for.
    if crate::trace_env::env_flag!("MEGU_TRACE_MOD_COMMANDS") {
        eprintln!(
            "megu-server: mod command `{}` args `{}` from `/{input}` by {} (op {}) \
             at {:.1} {:.1} {:.1} via {:?}",
            call.literal,
            call.arguments,
            call.executor_name,
            call.op_level,
            call.position.0,
            call.position.1,
            call.position.2,
            call.parsed_nodes,
            input = call.input,
        );
    }
    let outcome = match handler(&call) {
        Ok(outcome) => outcome,
        Err(message) => ModCommandOutcome { message, result: 0 },
    };
    MOD_COMMAND_LAST_RESULT.store(outcome.result, Ordering::Relaxed);
    Some(outcome)
}

/// The level-`level` advertised command tree, minus every mod literal
/// (`command_dispatcher_at_level` merges those in).
///
/// The release-server literal set is 78 primary commands / 83 root nodes. The
/// eight `Commands.<init>` registrations guarded by
/// `SharedConstants.IS_RUNNING_IN_IDE` **do not exist on a release dedicated
/// server**, so they are intentionally absent here and must not be re-filed as
/// missing: `test`, `raid`, `debugpath`, `debugmobspawning`,
/// `warden_spawn_tracker`, `spawn_armor_trims`, `serverpack`, `debugconfig`
/// (the last additionally gated on `Commands$CommandSelection.e`). `/jfr` is
/// registered, matching this server's always-available profiler rather than
/// vanilla's `JvmProfiler.isAvailable()` gate.
fn native_command_dispatcher(
    level: u8,
    completions: Option<&CommandCompletions>,
) -> brigadier::CommandDispatcher<()> {
    // Execution remains in run_command_ctx. Executable nodes describe the
    // syntax and allow the client to distinguish complete from partial input.
    let dispatcher = brigadier::CommandDispatcher::new();
    let literal = |name: &str| PlayCommandBuilder::literal(name);
    let done = |name: &str| literal(name).executes(|_| Ok(0));
    let choices = |node: PlayCommandBuilder, names: &[&str]| {
        names
            .iter()
            .fold(node, |parent, name| parent.then(done(name)))
    };
    let word = brigadier::StringArgumentType::word;
    let greedy = brigadier::StringArgumentType::greedy_string;
    let args = |name: &str| completion_argument(name, greedy(), None);
    let message = || completion_argument("message", greedy(), None);
    let player =
        || completion_argument("player", word(), completions.map(|c| c.players.as_slice()));
    let mut time = literal("time")
        .then(choices(done("query"), &["daytime", "gametime", "day"]));
    if level >= 2 {
        let ticks = PlayCommandBuilder::argument(
            "ticks",
            Box::new(brigadier::LongArgumentType::long_at_least(0)),
        )
        .executes(|_| Ok(0));
        time =
            time.then(choices(literal("set"), &["day", "night", "noon", "midnight"]).then(ticks));
        time = time.then(
            literal("add")
                .then(PlayCommandBuilder::argument(
                    "amount",
                    Box::new(brigadier::LongArgumentType::long_arg()),
                ).executes(|_| Ok(0))),
        );
    }
    let register = |node: PlayCommandBuilder| {
        dispatcher
            .register(node)
            .expect("play command is a literal");
    };
    // Every literal below this point obeys Vanilla's per-command
    // `hasPermission(level)` gate, so a level-2 operator never sees the
    // level-3/4 literals its `required_permission_level` does not pass.
    let register_at_level = |name: &str, node: PlayCommandBuilder| {
        if command_allowed_at_level(name, level) {
            register(node);
        }
    };
    let help = literal("help").executes(|_| Ok(0)).then(completion_argument("command", word(), None));
    // `/list [uuids]` is a level-0 command (`ListPlayersCommand` carries no
    // `requires`), so its one literal child is advertised at every level. The
    // node is built outside the loop so `uuids` stays a child literal: a string
    // inside the loop's array reads as a root registration to
    // `tools/vanilla_parity_audit.py`.
    let list = done("list").then(done("uuids"));
    for node in [help, list] {
        register(node);
    }
    register(done("me").then(message()));
    register(literal("msg").then(player().then(message())));
    if let Some(msg_node) = dispatcher.root().child("msg") {
        for alias in ["tell", "w"] {
            register(literal(alias).redirect(msg_node.clone()));
        }
    }
    register(literal("teammsg").then(message()));
    if let Some(teammsg_node) = dispatcher.root().child("teammsg") {
        register(literal("tm").redirect(teammsg_node));
    }
    register(
        literal("trigger").then(
            completion_argument("objective", word(), None)
                .then(literal("add").then(args("value")))
                .then(literal("set").then(args("value"))),
        ),
    );
    // Vanilla `RandomCommand.register` advertises `value` and `roll` at level 0
    // (only `reset` requires level 2, which merges in from `COMMAND_SHAPES` below).
    register(
        literal("random")
            .then(literal("value").then(args("range")))
            .then(literal("roll").then(args("range"))),
    );
    // `/server`/`/hub` stay dispatch-only at level 0 — the advertised
    // player-level tree is pinned by `brigadier_play_tree_and_completion_
    // respect_permissions`, and the hub commands parse through the
    // dispatch fallthrough like `/megu claim` does.
    if level < 2 {
        return dispatcher;
    }
    // Vanilla `TimeCommand.register` gates the entire `/time` root on
    // `hasPermission(2)`.
    register(time);
    // `/?` is the help alias the issue tracker asks for. It keeps the default
    // level-2 gate (the pinned `help_reports_specific_usage_and_alias_is_read_only`
    // contract), so only operators see it advertised.
    register_at_level(
        "?",
        literal("?").executes(|_| Ok(0)).then(completion_argument("command", word(), None)),
    );
    for name in [
        "counts", "reload", "restart", "save", "save-all", "save-on", "save-off", "seed", "stop",
    ] {
        register_at_level(name, done(name));
    }
    register_at_level(
        "kick",
        literal("kick").then(player().then(message())),
    );
    register_at_level(
        "setidletimeout",
        literal("setidletimeout").then(PlayCommandBuilder::argument(
            "minutes",
            Box::new(brigadier::IntegerArgumentType::integer_at_least(0)),
        ).executes(|_| Ok(0))),
    );
    let gamemode_choices: Vec<String> = ["survival", "creative", "adventure", "spectator"]
        .into_iter()
        .map(String::from)
        .collect();
    register(literal("defaultgamemode").then(completion_argument(
        "gamemode",
        word(),
        completions.map(|_| gamemode_choices.as_slice()),
    )));
    register_at_level("op", literal("op").then(player()));
    register_at_level(
        "deop",
        literal("deop").then(completion_argument(
            "player",
            word(),
            completions.map(|c| c.operators.as_slice()),
        )),
    );
    // Vanilla level-3 moderation literals.
    for name in ["ban", "pardon"] {
        register_at_level(
            name,
            literal(name).then(player().then(message())),
        );
    }
    for name in ["ban-ip", "pardon-ip"] {
        register_at_level(
            name,
            literal(name).then(args("target").then(message())),
        );
    }
    register_at_level(
        "banlist",
        choices(done("banlist"), &["ips", "players"]),
    );
    register_at_level(
        "whitelist",
        choices(literal("whitelist"), &["on", "off", "list", "reload"])
            .then(literal("add").then(player()))
            .then(literal("remove").then(player())),
    );
    // Vanilla level-2 literals wired this lane. Their sub-trees come from
    // `COMMAND_SHAPES` below, which owns one row per command.
    register_at_level("aero", literal("aero").then(args("arguments")));
    register(
        literal("datapack")
            .then(choices(done("list"), &["enabled", "available"]))
            .then(literal("enable").then(completion_argument(
                "name",
                greedy(),
                completions.map(|c| c.disabled_packs.as_slice()),
            )))
            .then(literal("disable").then(completion_argument(
                "name",
                greedy(),
                completions.map(|c| c.enabled_packs.as_slice()),
            ))),
    );
    register(choices(
        done("difficulty"),
        &["peaceful", "easy", "normal", "hard"],
    ));
    register(
        done("weather")
            .then(done("clear"))
            .then(
                done("rain").then(
                    PlayCommandBuilder::argument(
                        "duration",
                        Box::new(brigadier::IntegerArgumentType::integer()),
                    )
                    .executes(|_| Ok(0)),
                ),
            )
            .then(
                done("thunder").then(
                    PlayCommandBuilder::argument(
                        "duration",
                        Box::new(brigadier::IntegerArgumentType::integer()),
                    )
                    .executes(|_| Ok(0)),
                ),
            ),
    );
    register(literal("gamemode").then(
        completion_argument("gamemode", word(), completions.map(|_| gamemode_choices.as_slice()))
            .then(player()),
    ));
    register(done("kill").then(completion_argument(
        "targets",
        greedy(),
        completions.map(|c| c.players.as_slice()),
    )));
    register(literal("give").then(player().then(args("item and count"))));
    register(literal("say").then(args("message")));
    // P0-5/P1-1 — every Vanilla 1.21.1 literal whose children `run_command_ctx`
    // already accepts, alphabetically. `COMMAND_SHAPES` owns each root's
    // sub-tree; an alias root advertises its target's sub-tree (`/xp` is
    // `/experience`, `/tp` is `/teleport` — Vanilla registers the alias on the
    // same node); `/execute`'s recursive clause grammar comes from
    // `execute_command_node`; a name the table does not describe (`reload`,
    // `save-all`) is a complete command on its own. A vanilla client therefore
    // gets subcommand completion and red-squiggle validation for every
    // implemented command instead of one greedy `arguments` blob per root. The
    // literals already registered above keep their bespoke completion lists and
    // merge into the same nodes here.
    //
    // This array is also the registered-root inventory
    // `tools/vanilla_parity_audit.py` reconciles against the `match cmd` arms of
    // `run_command_ctx_level`: a literal reaches the wire only from here, so a
    // command can never be advertised without a dispatch arm or dispatched
    // without being advertised.
    for name in [
        "advancement", "attribute", "bossbar", "clear", "clone", "damage", "data",
        "datapack", "effect", "enchant", "execute", "experience", "fill", "fillbiome",
        "forceload", "function", "gamerule", "item", "list", "locate", "loot",
        "particle", "place", "playsound", "random", "recipe", "reload", "return",
        "ride", "save-all", "schedule", "scoreboard", "setblock", "setworldspawn",
        "spawnpoint", "spectate", "spreadplayers", "stopsound", "summon", "tag",
        "team", "teleport", "tellraw", "tick", "title", "tp", "trigger",
        "worldborder", "xp",
    ] {
        let alias_target = COMMAND_SHAPE_ALIASES
            .iter()
            .find(|(alias, _)| *alias == name)
            .and_then(|(_, target)| dispatcher.root().child(target));
        let node = match alias_target {
            Some(target) => literal(name).redirect(target),
            None => advertised_command_node(name),
        };
        register_at_level(name, node);
    }
    // `/world` is a Megu extension (managed worlds), not a vanilla literal.
    register_at_level("world", done("world").then(args("arguments")));
    // `/player` is the Carpet-style actor driver; its verbs have no vanilla
    // shape to mirror.
    register_at_level("player", literal("player").then(args("arguments")));
    // Vanilla's `/transfer` literal sits at level 3; `/profile` is the owner
    // diagnostic PERF-1's profiler feeds at level 4. `register_at_level` keys
    // on `required_permission_level` — which this lane cannot narrow — so both
    // gates are explicit here and enforced again inside dispatch.
    if level >= 3 {
        register(literal("transfer").then(args("arguments")));
    }
    if level >= 4 {
        register(literal("profile").then(args("arguments")));
        // OPS-ADMIN-BUILTIN: the advertised `/megu` tree stays OP-4 only —
        // player-facing `claim` self-management parses through the dispatch
        // fallthrough, never through this tree, so levels 0..3 see no `megu`
        // node at all.
        register(done("megu").then(
            done("policy")
                .then(done("list"))
                .then(done("reset"))
                .then(literal("get").then(policy_command_argument("key").executes(|_| Ok(0))))
                .then(
                    literal("set").then(
                        policy_command_argument("key")
                            .then(policy_command_argument("value").executes(|_| Ok(0))),
                    ),
                ),
        ).then(done("audit").then(args("arguments")))
        .then(done("rollback").then(args("arguments")))
        .then(done("claim").then(args("arguments")))
        .then(done("backup").then(args("arguments")))
        .then(done("metrics"))
        .then(done("mod").then(args("arguments")))
        .then(done("status"))
        .then(done("snapshot"))
        .then(done("restart")));
    }
    // P8c cluster-C owner commands. `required_permission_level` maps `/debug`
    // to 3 (Vanilla `hasPermission(3)`) and the other three to 4, so
    // `register_at_level` advertises each at exactly the level that admits it.
    register_at_level(
        "debug",
        literal("debug")
            .then(done("start"))
            .then(done("stop"))
            .then(literal("function").then(completion_argument("name", word(), None).executes(|_| Ok(0)))),
    );
    for name in ["jfr", "perf"] {
        register_at_level(name, literal(name).then(done("start")).then(done("stop")));
    }
    register_at_level("publish", literal("publish").then(args("arguments")));
    dispatcher
}

fn send_commands_at_level(socket: &mut TcpStream, level: u8) -> std::io::Result<()> {
    let payload = brigadier_wire::commands_payload(&command_tree_at_level(level))
        .map_err(std::io::Error::other)?;
    send_packet(
        socket,
        i64::from(brigadier_wire::CLIENTBOUND_COMMANDS),
        payload,
    )
}

fn permission_event(eid: i32, level: u8) -> Vec<u8> {
    entity_event_pkt(eid, 24 + level.min(4) as i8)
}

fn update_client_commands(client: &Client) {
    let level = client_permission_level(client);
    let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
    let _ = send_packet(&mut socket, 0x1f, permission_event(client.eid, level));
    let _ = send_commands_at_level(&mut socket, level);
}

fn default_game_mode() -> u8 {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let mode = std::env::var("MEGU_DEFAULT_GAMEMODE").ok();
        if let Some(mode) = mode.as_deref().and_then(parse_game_mode) {
            DEFAULT_GAME_MODE.store(mode, Ordering::Relaxed);
        }
    });
    DEFAULT_GAME_MODE.load(Ordering::Relaxed)
}

fn parse_game_mode(mode: &str) -> Option<u8> {
    match mode {
        "survival" | "0" => Some(0),
        "creative" | "1" => Some(1),
        "adventure" | "2" => Some(2),
        "spectator" | "3" => Some(3),
        _ => None,
    }
}

fn command_suggestion_response(
    request: &brigadier_wire::CommandSuggestionsRequest,
    level: u8,
    completions: &CommandCompletions,
) -> brigadier_wire::CommandSuggestionsResponse {
    let dispatcher = command_dispatcher_at_level(level, Some(completions));
    let mut reader = brigadier::StringReader::new(&request.text);
    if request.text.starts_with('/') {
        reader.skip();
    }
    let parse = dispatcher.parse_reader(reader, ());
    let suggestions = dispatcher.get_completion_suggestions(&parse);
    let mut response = brigadier_wire::CommandSuggestionsResponse::from_suggestions(
        request.transaction_id,
        &suggestions,
    );
    // Brigadier uses UTF-8 byte offsets internally. The client replaces a
    // substring of a Java String using UTF-16 indices.
    let end = response.start + response.length;
    response.length = request.text[response.start..end].encode_utf16().count();
    response.start = request.text[..response.start].encode_utf16().count();
    response
}

fn reply_to_command_suggestion(client: &Client, body: &[u8]) {
    let Ok(request) = brigadier_wire::parse_command_suggestions_request(body) else {
        return;
    };
    let level = client_permission_level(client);
    let mut completions = CommandCompletions {
        players: client_snapshot().iter().map(|c| c.name.clone()).collect(),
        ..CommandCompletions::default()
    };
    if level >= 2 {
        completions.operators = ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .names()
            .iter()
            .map(|name| name.to_string())
            .collect();
        completions.enabled_packs = packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|p| p.name.clone())
            .collect();
        completions.disabled_packs = disabled_datapacks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
    }
    let response = command_suggestion_response(&request, level, &completions);
    if let Ok(payload) = brigadier_wire::command_suggestions_response_payload(&response) {
        let _ = send_packet(
            &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
            i64::from(brigadier_wire::CLIENTBOUND_COMMAND_SUGGESTIONS),
            payload,
        );
    }
}

// ---------- /spreadplayers ----------
// Vanilla 1.21.1 SpreadPlayersCommand: targets are grouped into piles (one
// per scoreboard team when respectTeams holds, otherwise one per entity),
// the piles relax under the world RNG until every pair sits at least
// spreadDistance apart inside the center +/- maxRange square, and each pile
// then snaps to the safe surface. Team lookup goes through `p3b_team_of` —
// players key by name and mobs by their string UUID, matching the member
// keys `/team join` stores.
const SPREAD_MAX_ITERATIONS: usize = 10_000;

fn spreadplayers_f64() -> f64 {
    // Top 53 bits of the world stream -> uniform [0, 1).
    (world_rng::next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
}

fn strict_coord(tok: &str, base: f64) -> Option<f64> {
    let v = if let Some(off) = tok.strip_prefix('~') {
        match off.parse::<f64>() {
            Ok(d) => base + d,
            Err(_) if off.is_empty() => base,
            Err(_) => return None,
        }
    } else if tok.starts_with('^') {
        return None;
    } else {
        tok.parse::<f64>().ok()?
    };
    v.is_finite().then_some(v)
}

/// Vanilla `Vec3Argument.vec3()` (`centerCorrect = true`): absolute X/Z
/// integer tokens without a decimal point center on the block (`v + 0.5`),
/// while Y, decimal tokens, and `~`-relative offsets keep their exact value.
fn strict_coord_centered(tok: &str, base: f64, center: bool) -> Option<f64> {
    let v = strict_coord(tok, base)?;
    if center && !tok.starts_with('~') && !tok.contains('.') {
        Some(v + 0.5)
    } else {
        Some(v)
    }
}

fn strict_num(tok: &str) -> Option<f64> {
    tok.parse::<f64>().ok().filter(|v| v.is_finite())
}

enum SpreadTarget {
    Player(Arc<Client>),
    Mob(Arc<Mob>),
}

fn spreadplayers_team(target: &SpreadTarget) -> Option<String> {
    // Vanilla Entity.getTeam: players look up their name, every other entity
    // its string UUID — the same keys TeamRegistry.member_team holds.
    let member = match target {
        SpreadTarget::Player(client) => client.name.clone(),
        SpreadTarget::Mob(mob) => uuid_text(&mob.uuid),
    };
    p3b_team_of(&member)
}

fn spreadplayers_hazardous(reg: &block_registry::BReg, st: u32) -> bool {
    reg.is_liquid(st)
        || matches!(
            reg.name_of(st),
            "minecraft:fire" | "minecraft:soul_fire" | "minecraft:bubble_column"
        )
}

// Feet Y for a pile at block column (x, z), or None when the column offers no
// safe surface. Normal mode takes the highest motion-blocking block; `under`
// additionally requires the block to sit below maxHeight with two air blocks
// above it. A liquid or fire cell at feet/head height invalidates the column.
fn spreadplayers_ground_y(dim: DimId, x: i32, z: i32, under: Option<i32>) -> Option<i32> {
    let reg = breg()?;
    let min_y = dim.min_y();
    let top = min_y + dim.height() - 1;
    let mut y = match under {
        Some(h) => h.saturating_sub(1).min(top),
        None => top,
    };
    if y < min_y {
        return None;
    }
    while y >= min_y {
        let st = block_at_dim(dim, x, y, z);
        if reg.is_solid(st) {
            let feet = block_at_dim(dim, x, y + 1, z);
            let head = block_at_dim(dim, x, y + 2, z);
            let clear = if under.is_some() {
                reg.is_air(feet) && reg.is_air(head)
            } else {
                !spreadplayers_hazardous(reg, feet) && !spreadplayers_hazardous(reg, head)
            };
            if clear {
                return Some(y + 1);
            }
        }
        y -= 1;
    }
    None
}

fn spreadplayers_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /spreadplayers <x> <z> <spreadDistance> <maxRange> [under <maxHeight>] <respectTeams> <targets...>";
    let (Some(cx), Some(cz)) = (
        args.first().and_then(|t| strict_coord(t, ctx.x)),
        args.get(1).and_then(|t| strict_coord(t, ctx.z)),
    ) else {
        return USAGE.into();
    };
    let (Some(spread), Some(max_range)) = (
        args.get(2).and_then(|t| strict_num(t)),
        args.get(3).and_then(|t| strict_num(t)),
    ) else {
        return USAGE.into();
    };
    if spread < 0.0 {
        return "Distance is too small.".into();
    }
    // Vanilla requires maxRange >= spreadDistance + 1 so at least one valid
    // position can exist inside the square.
    if max_range < spread + 1.0 {
        return "Max range is too small.".into();
    }
    let dim = cmd_dim(ctx);
    let mut idx = 4;
    let under = if args.get(idx) == Some(&"under") {
        idx += 1;
        let Some(h) = args.get(idx).and_then(|t| t.parse::<i64>().ok()) else {
            return USAGE.into();
        };
        if !(i64::from(dim.min_y())..=i64::from(dim.min_y() + dim.height())).contains(&h) {
            return "Invalid max height".into();
        }
        idx += 1;
        Some(h as i32)
    } else {
        None
    };
    let Some(&respect_teams) = args.get(idx) else {
        return USAGE.into();
    };
    let respect_teams = match respect_teams {
        "true" => true,
        "false" => false,
        other => return format!("'{other}' is not true or false"),
    };
    idx += 1;
    if idx >= args.len() {
        return USAGE.into();
    }
    let cls = client_snapshot();
    let mob_snap = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut targets: Vec<SpreadTarget> = Vec::new();
    for token in &args[idx..] {
        for eid in resolve_selector(token, me) {
            if let Ok(pid) = eid.parse::<i32>() {
                if let Some(c) = cls.iter().find(|c| c.eid == pid) {
                    if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) == dim {
                        targets.push(SpreadTarget::Player(c.clone()));
                    }
                }
            } else if let Some(mid) = eid
                .strip_prefix("m:")
                .and_then(|e| e.parse::<i32>().ok())
            {
                if let Some(m) = mob_snap.iter().find(|m| m.eid == mid) {
                    if m.dim == dim {
                        targets.push(SpreadTarget::Mob(m.clone()));
                    }
                }
            }
        }
    }
    if targets.is_empty() {
        return "No entity found".into();
    }

    // Piles: respectTeams collapses members sharing a team key into one pile;
    // members without a team stay alone in their own pile.
    struct Pile {
        x: f64,
        z: f64,
        members: Vec<usize>,
    }
    let min_x = cx - max_range;
    let max_x = cx + max_range;
    let min_z = cz - max_range;
    let max_z = cz + max_range;
    let mut piles: Vec<Pile> = Vec::new();
    let mut team_piles: HashMap<String, usize> = HashMap::new();
    for (index, target) in targets.iter().enumerate() {
        if respect_teams {
            if let Some(team) = spreadplayers_team(target) {
                if let Some(&slot) = team_piles.get(&team) {
                    piles[slot].members.push(index);
                    continue;
                }
                team_piles.insert(team, piles.len());
            }
        }
        piles.push(Pile {
            x: min_x + spreadplayers_f64() * (max_x - min_x),
            z: min_z + spreadplayers_f64() * (max_z - min_z),
            members: vec![index],
        });
    }

    // Relaxation pass (vanilla spreadPositions): repelled piles step one unit
    // away from their close neighbours' centroid and clamp into the square;
    // a fully settled pass still has to find a safe surface per pile.
    let mut iterations = 0usize;
    let mut settled = false;
    while iterations < SPREAD_MAX_ITERATIONS && !settled {
        iterations += 1;
        let mut moved = false;
        for i in 0..piles.len() {
            let (px, pz) = (piles[i].x, piles[i].z);
            let mut close = 0usize;
            let mut rx = 0.0f64;
            let mut rz = 0.0f64;
            for (j, pile) in piles.iter().enumerate() {
                if i == j {
                    continue;
                }
                let dx = pile.x - px;
                let dz = pile.z - pz;
                if dx * dx + dz * dz < spread * spread {
                    close += 1;
                    rx += dx;
                    rz += dz;
                }
            }
            if close > 0 {
                let len = (rx * rx + rz * rz).sqrt();
                let mut nx = px / close as f64;
                let mut nz = pz / close as f64;
                if len > 0.0 {
                    nx -= rx / len;
                    nz -= rz / len;
                } else {
                    nx = min_x + spreadplayers_f64() * (max_x - min_x);
                    nz = min_z + spreadplayers_f64() * (max_z - min_z);
                }
                let nx = nx.clamp(min_x, max_x);
                let nz = nz.clamp(min_z, max_z);
                if nx != piles[i].x || nz != piles[i].z {
                    piles[i].x = nx;
                    piles[i].z = nz;
                    moved = true;
                }
            }
        }
        if !moved {
            let mut rerolled = false;
            for pile in piles.iter_mut() {
                let gx = pile.x.floor() as i32;
                let gz = pile.z.floor() as i32;
                if spreadplayers_ground_y(dim, gx, gz, under).is_none() {
                    pile.x = min_x + spreadplayers_f64() * (max_x - min_x);
                    pile.z = min_z + spreadplayers_f64() * (max_z - min_z);
                    rerolled = true;
                }
            }
            if !rerolled {
                settled = true;
            }
        }
    }
    if !settled {
        let what = if respect_teams { "teams" } else { "entities" };
        return format!(
            "Could not spread {} {} around {}, {} (too many for the available space)",
            piles.len(),
            what,
            cx,
            cz
        );
    }

    // All piles converged on safe columns; only now move anything.
    let mut placements: Vec<(f64, f64, f64)> = Vec::with_capacity(piles.len());
    for pile in &piles {
        let gx = pile.x.floor() as i32;
        let gz = pile.z.floor() as i32;
        let Some(y) = spreadplayers_ground_y(dim, gx, gz, under) else {
            return "Could not spread entities around the center (no safe surface)".into();
        };
        placements.push((pile.x, y as f64, pile.z));
    }
    for (pi, pile) in piles.iter().enumerate() {
        let (x, y, z) = placements[pi];
        let px = x.floor() + 0.5;
        let pz = z.floor() + 0.5;
        for &mi in &pile.members {
            match &targets[mi] {
                SpreadTarget::Player(c) => {
                    if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                        continue;
                    }
                    let (yaw, pitch) = {
                        let p = c.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (p.3, p.4)
                    };
                    teleport_in_dimension(c, &mut c.sock.lock().unwrap_or_else(|e| e.into_inner()), (px, y, pz, yaw, pitch));
                }
                SpreadTarget::Mob(m) => {
                    {
                        let mut p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        p.0 = px;
                        p.1 = y;
                        p.2 = pz;
                    }
                    let (yaw, pitch) = {
                        let p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (p.3, p.4)
                    };
                    let tp = entity_teleport(m.eid, px, y, pz, yaw, pitch, true);
                    broadcast_seen(m.eid, |_c| (0x70, tp.clone()));
                }
            }
        }
    }
    let what = if respect_teams { "teams" } else { "entities" };
    let mut out = format!(
        "Spread {} {} around {}, {}",
        piles.len(),
        what,
        cx,
        cz
    );
    let avg_dist = if piles.len() > 1 {
        // Report the realised spacing like vanilla's average-distance line.
        let mut total = 0.0f64;
        for i in 0..placements.len() {
            let mut best = f64::MAX;
            for j in 0..placements.len() {
                if i != j {
                    let dx = placements[i].0 - placements[j].0;
                    let dz = placements[i].2 - placements[j].2;
                    best = best.min(dx * dx + dz * dz);
                }
            }
            total += best.sqrt();
        }
        let avg = total / piles.len() as f64;
        out += &format!(
            " (average distance between {} is {:.2} blocks apart after {} iterations)",
            what,
            avg,
            iterations
        );
        avg
    } else {
        0.0
    };
    record_command_result(piles.len() as i32);
    command_feedback_translate(
        if respect_teams {
            "commands.spreadplayers.success.teams"
        } else {
            "commands.spreadplayers.success.entities"
        },
        vec![
            literal_text_component(&piles.len().to_string()),
            literal_text_component(&format!("{cx}")),
            literal_text_component(&format!("{cz}")),
            literal_text_component(&format!("{avg_dist:.2}")),
        ],
    );
    out
}

// ---------- /particle ----------
// world_particles 0x29 (minecraft-data 1.21.1): longDistance, x/y/z f64,
// offsetX/Y/Z f32, velocityOffset f32, amount i32, then the particle id varint
// followed by that particle's own `ParticleOptions` body — the last field, and
// never optional for a particle whose codec carries data.
fn particle_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /particle <name> [<options>] [<pos>] | <name> [<options>] <pos> <delta> <speed> <count> [force|normal] [<viewers>]";
    let Some(name) = args.first() else {
        return USAGE.into();
    };
    let (raw_name, inline_snbt) = match name.split_once('{') {
        Some((n, body)) => (n, Some(format!("{{{body}"))),
        None => (*name, None),
    };
    let bare_name = raw_name.trim_start_matches("minecraft:");
    let Some(pid) = particle_id(bare_name) else {
        return format!("Unknown particle '{name}'");
    };
    let arity = particle_option_arity(bare_name);
    let mut rest = &args[1..];
    let options = if let Some(snbt) = inline_snbt {
        let mut reader = brigadier::StringReader::new(&snbt);
        let Some(ExecTag::Compound(fields)) = execute_read_snbt(&mut reader, 0) else {
            return format!("Invalid particle options for '{name}'");
        };
        let get = |k: &str| {
            fields
                .iter()
                .find(|(fk, _)| fk.to_utf8().ok().as_deref() == Some(k))
                .map(|(_, v)| v)
        };
        let as_f32 = |t: &ExecTag| -> Option<f32> {
            match *t {
                ExecTag::Float(b) => Some(f32::from_bits(b)),
                ExecTag::Double(b) => Some(f64::from_bits(b) as f32),
                ExecTag::Int(n) => Some(n as f32),
                ExecTag::Byte(n) => Some(f32::from(n)),
                ExecTag::Short(n) => Some(f32::from(n)),
                ExecTag::Long(n) => Some(n as f32),
                _ => None,
            }
        };
        let rgb_from = |t: &ExecTag| -> Option<[f32; 3]> {
            if let ExecTag::List(_, items) = t {
                if items.len() == 3 {
                    return Some([as_f32(&items[0])?, as_f32(&items[1])?, as_f32(&items[2])?]);
                }
            }
            if let ExecTag::Int(c) = *t {
                return Some([
                    (((c >> 16) & 0xFF) as f32) / 255.0,
                    (((c >> 8) & 0xFF) as f32) / 255.0,
                    ((c & 0xFF) as f32) / 255.0,
                ]);
            }
            None
        };
        let mut out = Vec::new();
        match bare_name {
            "dust" => {
                let Some(rgb) = get("color").and_then(rgb_from) else {
                    return format!("Invalid particle options for '{name}'");
                };
                let scale = get("scale").and_then(as_f32).unwrap_or(1.0);
                for v in [rgb[0], rgb[1], rgb[2], scale] {
                    out.extend_from_slice(&v.to_be_bytes());
                }
            }
            "dust_color_transition" => {
                let (Some(from), Some(to)) = (
                    get("from_color").and_then(rgb_from),
                    get("to_color").and_then(rgb_from),
                ) else {
                    return format!("Invalid particle options for '{name}'");
                };
                let scale = get("scale").and_then(as_f32).unwrap_or(1.0);
                for v in [from[0], from[1], from[2], to[0], to[1], to[2], scale] {
                    out.extend_from_slice(&v.to_be_bytes());
                }
            }
            "block" | "block_marker" | "falling_dust" | "dust_pillar" => {
                let bname = match get("block_state") {
                    Some(ExecTag::String(s)) => s.to_utf8().unwrap_or_default(),
                    Some(ExecTag::Compound(bf)) => bf
                        .iter()
                        .find(|(k, _)| k.to_utf8().ok().as_deref() == Some("Name"))
                        .and_then(|(_, v)| match v {
                            ExecTag::String(s) => s.to_utf8().ok(),
                            _ => None,
                        })
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                let Some(state) = name_to_state(&bname) else {
                    return format!("Invalid particle options for '{name}'");
                };
                write_varint(&mut out, i64::from(state));
            }
            "entity_effect" => {
                let argb = match get("color") {
                    Some(ExecTag::Int(c)) => *c,
                    Some(ExecTag::List(_, items)) if items.len() >= 3 => {
                        let r = (as_f32(&items[0]).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0) as i32;
                        let g = (as_f32(&items[1]).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0) as i32;
                        let b = (as_f32(&items[2]).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0) as i32;
                        let a = items
                            .get(3)
                            .and_then(as_f32)
                            .map_or(255, |v| (v.clamp(0.0, 1.0) * 255.0) as i32);
                        (a << 24) | (r << 16) | (g << 8) | b
                    }
                    _ => -1,
                };
                out.extend_from_slice(&argb.to_be_bytes());
            }
            "sculk_charge" => {
                let roll = get("roll").and_then(as_f32).unwrap_or(0.0);
                out.extend_from_slice(&roll.to_be_bytes());
            }
            "shriek" => {
                let delay = match get("delay") {
                    Some(ExecTag::Int(d)) if *d >= 0 => *d,
                    _ => 0,
                };
                write_varint(&mut out, i64::from(delay));
            }
            "item" => {
                let iname = match get("item") {
                    Some(ExecTag::String(s)) => s.to_utf8().unwrap_or_default(),
                    Some(ExecTag::Compound(itf)) => itf
                        .iter()
                        .find(|(k, _)| k.to_utf8().ok().as_deref() == Some("id"))
                        .and_then(|(_, v)| match v {
                            ExecTag::String(s) => s.to_utf8().ok(),
                            _ => None,
                        })
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                let Some(iid) = item_id_by_name(&iname) else {
                    return format!("Invalid particle options for '{name}'");
                };
                write_varint(&mut out, 1);
                write_varint(&mut out, iid);
                write_varint(&mut out, 0);
                write_varint(&mut out, 0);
            }
            _ => return format!("Invalid particle options for '{name}'"),
        }
        out
    } else if arity > 0 {
        if rest.len() < arity {
            return USAGE.into();
        }
        let Some(payload) = particle_options_wire(bare_name, &rest[..arity]) else {
            return format!("Invalid particle options for '{name}'");
        };
        rest = &rest[arity..];
        payload
    } else {
        Vec::new()
    };
    let (px, py, pz, dx, dy, dz, speed, count, force, viewer_sel) = if rest.len() <= 3 {
        // Simple form: /particle <name> [<pos>] — a single particle at pos.
        let (px, py, pz) = match rest.len() {
            0 => (ctx.x, ctx.y, ctx.z),
            3 => {
                let (Some(x), Some(y), Some(z)) = (
                    strict_coord_centered(rest[0], ctx.x, true),
                    strict_coord_centered(rest[1], ctx.y, false),
                    strict_coord_centered(rest[2], ctx.z, true),
                ) else {
                    return USAGE.into();
                };
                (x, y, z)
            }
            _ => return USAGE.into(),
        };
        (px, py, pz, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0i32, false, None)
    } else {
        // Full form: pos(3) delta(3) speed(1) count(1), then optional
        // force|normal and a single viewers selector.
        if rest.len() < 8 {
            return USAGE.into();
        }
        let (Some(px), Some(py), Some(pz)) = (
            strict_coord_centered(rest[0], ctx.x, true),
            strict_coord_centered(rest[1], ctx.y, false),
            strict_coord_centered(rest[2], ctx.z, true),
        ) else {
            return USAGE.into();
        };
        let (Some(dx), Some(dy), Some(dz)) = (
            strict_coord(rest[3], ctx.x),
            strict_coord(rest[4], ctx.y),
            strict_coord(rest[5], ctx.z),
        ) else {
            return USAGE.into();
        };
        let Some(speed) = strict_num(rest[6]).filter(|v| *v >= 0.0) else {
            return USAGE.into();
        };
        let Some(count) = rest[7].parse::<i32>().ok().filter(|c| *c >= 0) else {
            return "Count must be a non-negative integer".into();
        };
        let mut i = 8;
        let mut force = false;
        if let Some(mode) = rest.get(i) {
            match *mode {
                "force" => {
                    force = true;
                    i += 1;
                }
                "normal" => i += 1,
                _ => return USAGE.into(),
            }
        }
        let viewer_sel = if i < rest.len() {
            if rest.len() - i != 1 {
                return USAGE.into();
            }
            Some(rest[i])
        } else {
            None
        };
        (
            px,
            py,
            pz,
            dx as f32,
            dy as f32,
            dz as f32,
            speed as f32,
            count,
            force,
            viewer_sel,
        )
    };

    let dim = cmd_dim(ctx);
    let range = if force { 512.0 } else { 32.0 };
    let range2 = range * range;
    let cls = client_snapshot();
    let in_range = |c: &Arc<Client>| {
        if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            return false;
        }
        let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let ddx = p.0 - px;
        let ddy = p.1 - py;
        let ddz = p.2 - pz;
        ddx * ddx + ddy * ddy + ddz * ddz < range2
    };
    let recipients: Vec<Arc<Client>> = match viewer_sel {
        Some(sel) => {
            let mut out: Vec<Arc<Client>> = Vec::new();
            for eid in resolve_selector(sel, me) {
                if let Ok(pid) = eid.parse::<i32>() {
                    if let Some(c) = cls.iter().find(|c| c.eid == pid) {
                        if in_range(c) && !out.iter().any(|o| o.eid == pid) {
                            out.push(c.clone());
                        }
                    }
                }
            }
            out
        }
        None => cls.iter().filter(|c| in_range(c)).cloned().collect(),
    };
    if recipients.is_empty() {
        return "No players in range".into();
    }
    let mut packet = Vec::new();
    packet.push(force as u8);
    packet.extend_from_slice(&px.to_be_bytes());
    packet.extend_from_slice(&py.to_be_bytes());
    packet.extend_from_slice(&pz.to_be_bytes());
    packet.extend_from_slice(&dx.to_be_bytes());
    packet.extend_from_slice(&dy.to_be_bytes());
    packet.extend_from_slice(&dz.to_be_bytes());
    packet.extend_from_slice(&speed.to_be_bytes());
    packet.extend_from_slice(&count.to_be_bytes());
    write_varint(&mut packet, pid as i64);
    // The particle's own `ParticleOptions` body, which vanilla writes as part of
    // the same record; a client reads it before the next packet's bytes.
    packet.extend_from_slice(&options);
    for c in &recipients {
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x29, packet.clone());
        }
    }
    format!("Displaying particle {}", name)
}

// ---------- /playsound ----------
// sound_effect 0x68: `Holder<SoundEvent>` (registry `id + 1` varint for a
// `minecraft:` event, `0` + identifier + absent fixed range for a modded
// namespace), source varint, fixed-point x/y/z (x8 i32), volume f32, pitch f32,
// seed i64. The holder prefix comes from `write_sound_event_holder`, which is
// the only place the registry offset is applied.
const SOUNDSOURCE_IDS: [(&str, i64); 10] = [
    ("master", 0),
    ("music", 1),
    ("record", 2),
    ("weather", 3),
    ("block", 4),
    ("hostile", 5),
    ("neutral", 6),
    ("player", 7),
    ("ambient", 8),
    ("voice", 9),
];

fn playsound_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /playsound <sound> [<source>] [<targets>] [<pos>] [<volume>] [<pitch>] [<minVolume>]";
    let Some(name) = args.first() else {
        return USAGE.into();
    };
    // Vanilla `PlaySoundCommand.playSound` (`anr.a`) always constructs
    // `Holder.direct(SoundEvent.createVariableRangeEvent(sound))` — an inline
    // direct holder (`0`, canonical `namespace:path`, `0` absent fixed range).
    let (namespace, path) = match name.split_once(':') {
        Some((ns, p)) => (ns, p),
        None => ("minecraft", *name),
    };
    if namespace == "minecraft" && sound_id(path).is_none() {
        return format!("Unknown sound '{name}'");
    }
    let canonical_sound = format!("{namespace}:{path}");
    let mut holder = Vec::new();
    write_varint(&mut holder, 0);
    write_str(&mut holder, &canonical_sound);
    holder.push(0); // no fixed audible range
    let mut i = 1;
    let mut source = "master";
    if let Some(tok) = args.get(i) {
        if SOUNDSOURCE_IDS.iter().any(|(s, _)| s == tok) {
            source = *tok;
            i += 1;
        }
    }
    // Vanilla's argument chain is strictly ordered: a targets token must come
    // before any position, and each numeric argument requires the previous
    // ones. Anything left after the optional source is therefore the targets
    // selector; a bare number still parses as a (failing) player name there.
    let mut targets: Vec<Arc<Client>> = Vec::new();
    if let Some(tok) = args.get(i) {
        i += 1;
        let cls = client_snapshot();
        for eid in resolve_selector(tok, me) {
            if let Ok(pid) = eid.parse::<i32>() {
                if let Some(c) = cls.iter().find(|c| c.eid == pid) {
                    if !targets.iter().any(|o| o.eid == pid) {
                        targets.push(c.clone());
                    }
                }
            }
        }
        if targets.is_empty() {
            return "No players found".into();
        }
    } else if let Some(c) = me {
        targets.push(c.clone());
    }
    let rest = args.len() - i;
    if !matches!(rest, 0 | 3..=6) {
        return USAGE.into();
    }
    let (px, py, pz, volume, pitch, min_volume) = if rest == 0 {
        (ctx.x, ctx.y, ctx.z, 1.0f64, 1.0f64, 0.0f64)
    } else {
        let (Some(x), Some(y), Some(z)) = (
            strict_coord_centered(args[i], ctx.x, true),
            strict_coord_centered(args[i + 1], ctx.y, false),
            strict_coord_centered(args[i + 2], ctx.z, true),
        ) else {
            return USAGE.into();
        };
        // Absent arguments fall back to vanilla defaults; a present but
        // unparsable token is a syntax error, not a default.
        let num = |k: usize, default: f64| match args.get(i + k) {
            Some(t) => strict_num(t),
            None => Some(default),
        };
        let (Some(volume), Some(pitch), Some(min_volume)) = (
            num(3, 1.0),
            num(4, 1.0),
            num(5, 0.0),
        ) else {
            return USAGE.into();
        };
        if volume < 0.0 || volume.is_nan() {
            return "Volume must be at least 0.0".into();
        }
        if !(0.0..=2.0).contains(&pitch) {
            return "Pitch must be between 0.0 and 2.0".into();
        }
        if !(0.0..=1.0).contains(&min_volume) {
            return "minVolume must be between 0.0 and 1.0".into();
        }
        (x, y, z, volume, pitch, min_volume)
    };
    let source_id = SOUNDSOURCE_IDS
        .iter()
        .find(|(s, _)| *s == source)
        .map(|(_, id)| *id)
        .unwrap_or(0);
    // Vanilla minVolume: players outside the 16*volume audible sphere get the
    // packet re-centred two blocks from themselves toward the source at
    // minVolume; the 767 packet carries no minVolume field, so the split is
        // applied here per recipient.
    let audible = 16.0 * volume;
    let mut sent = 0usize;
    for c in &targets {
        let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (dx, dy, dz) = (p.0 - px, p.1 - py, p.2 - pz);
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        let (sx, sy, sz, vol) = if volume > 0.0 && dist <= audible {
            (px, py, pz, volume)
        } else if min_volume > 0.0 && dist > 0.0 {
            // Two blocks from the player toward the sound source.
            let k = 2.0 / dist;
            (
                p.0 + (px - p.0) * k,
                p.1 + (py - p.1) * k,
                p.2 + (pz - p.2) * k,
                min_volume,
            )
        } else {
            continue;
        };
        let mut packet = holder.clone();
        write_varint(&mut packet, source_id);
        packet.extend_from_slice(&((sx * 8.0).floor() as i32).to_be_bytes());
        packet.extend_from_slice(&((sy * 8.0).floor() as i32).to_be_bytes());
        packet.extend_from_slice(&((sz * 8.0).floor() as i32).to_be_bytes());
        packet.extend_from_slice(&(vol as f32).to_be_bytes());
        packet.extend_from_slice(&(pitch as f32).to_be_bytes());
        packet.extend_from_slice(&(world_rng::next_u64() as i64).to_be_bytes());
        if let Ok(mut w) = c.sock.lock() {
            if send_packet(&mut w, 0x68, packet).is_ok() {
                sent += 1;
            }
        }
    }
    format!("Played sound to {sent} player(s)")
}

/// #98 — the one command-argument tokenizer: whitespace splits at the top
/// level only, so `"quoted strings"` (with `\"` escapes), `[...]` selector
/// brackets and `{...}` SNBT compounds survive as single tokens.
fn split_command_args(input: &str) -> Result<Vec<String>, String> {
    crate::brigadier::split_command_args_preserving_quotes(input)
}

// ---------- /tp (#175) ----------
/// One shared mover for `/tp` subjects: players take the real teleport packet
/// path (0x40, plus a respawn when the dimension changes), mobs write their
/// live position and get the entity-teleport broadcast (0x70), and fake actors
/// keep their simple pos record.
enum TpMover {
    Player(Arc<Client>),
    Mob(Arc<Mob>),
    Actor(Arc<Actor>),
}

impl TpMover {
    fn position(&self) -> (f64, f64, f64, f32, f32) {
        match self {
            Self::Player(client) => {
                let p = client.pos.lock().unwrap_or_else(|e| e.into_inner());
                (p.0, p.1, p.2, p.3, p.4)
            }
            Self::Mob(mob) => *mob.pos.lock().unwrap_or_else(|e| e.into_inner()),
            Self::Actor(actor) => {
                let p = actor.pos.lock().unwrap_or_else(|e| e.into_inner());
                (p.0, p.1, p.2, 0.0, 0.0)
            }
        }
    }

    fn teleport(&self, dim: DimId, x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> bool {
        match self {
            Self::Player(client) => {
                if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                    // A cross-dimension /tp is a real respawn, not a coordinate
                    // patch: the client needs 0x47 and a whole new window.
                    let view = *client.view.lock().unwrap_or_else(|e| e.into_inner());
                    switch_client_dimension(client, dim, (x, y, z, yaw, pitch), view);
                } else {
                    teleport_in_dimension(
                        client,
                        &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        (x, y, z, yaw, pitch),
                    );
                }
                true
            }
            Self::Mob(mob) => {
                if mob.dim != dim {
                    return false;
                }
                *mob.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, yaw, pitch);
                let tp = entity_teleport(mob.eid, x, y, z, yaw, pitch, true);
                broadcast_seen(mob.eid, |_c| (0x70, tp.clone()));
                true
            }
            Self::Actor(actor) => {
                *actor.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z);
                true
            }
        }
    }
}

/// A rotation argument token: absolute degrees or a `~`-relative offset from
/// each subject's current angle, matching vanilla `RotationArgument`.
enum TpAngle {
    Abs(f32),
    Rel(f32),
}

impl TpAngle {
    fn parse(tok: &str) -> Option<TpAngle> {
        if let Some(off) = tok.strip_prefix('~') {
            if off.is_empty() {
                return Some(TpAngle::Rel(0.0));
            }
            let v = off.parse::<f32>().ok()?;
            v.is_finite().then_some(TpAngle::Rel(v))
        } else {
            let v = tok.parse::<f32>().ok()?;
            v.is_finite().then_some(TpAngle::Abs(v))
        }
    }

    fn resolve(&self, base: f32) -> f32 {
        match self {
            Self::Abs(v) => *v,
            Self::Rel(off) => base + *off,
        }
    }
}

/// How the destination fixes each subject's final rotation.
enum TpRot {
    Keep,
    Set(TpAngle, TpAngle),
    /// `facing <x> <y> <z>` — vanilla `TeleportCommand.LookAtPosition`: aim at
    /// a fixed world point.
    Facing([f64; 3]),
    /// `facing entity <target> [feet|eyes]` — vanilla `LookAtEntity`: aim at a
    /// live entity's anchor. The point is resolved when the look-at runs, and
    /// the packet names the entity so the client can re-resolve it itself.
    FacingEntity(ExecuteEntity, u8),
}

/// `EntityAnchorArgument.Anchor` wire ordinals — the enum's declaration order
/// `FEET`, `EYES` (`ff$a` constants `a`, `b`).
const TP_ANCHOR_FEET: u8 = 0;
const TP_ANCHOR_EYES: u8 = 1;

/// `EntityAnchorArgument.Anchor.apply(Entity)`: the feet anchor is the entity
/// position, the eyes anchor adds `Entity.getEyeHeight()` to y.
fn tp_anchor_point(entity: &ExecuteEntity, anchor: u8) -> [f64; 3] {
    let (mut point, _) = entity.location();
    if anchor == TP_ANCHOR_EYES {
        point[1] += entity.eye_height();
    }
    point
}

/// Vanilla `Entity.lookAt` math (`btm`): `yaw = atan2(-dx, dz)`,
/// `pitch = atan2(-dy, hypot(dx, dz))` in degrees, wrapped to [-180, 180).
fn tp_look_angles(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let dz = to[2] - from[2];
    (
        tp_wrap_degrees((-dx).atan2(dz).to_degrees() as f32),
        tp_wrap_degrees((-dy).atan2(dx.hypot(dz)).to_degrees() as f32),
    )
}

fn tp_wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// Resolve a single-entity argument (selector or player name) the way
/// `execute`'s entity args do. Vanilla requires destination entity args to
/// match exactly one entity.
fn tp_single_entity(
    ctx: &CmdCtx,
    token: &str,
) -> Result<ExecuteEntity, String> {
    let source = ExecuteSource::new(ctx);
    match source.select(token) {
        Err(e) => Err(e),
        Ok(mut entities) if entities.len() == 1 => Ok(entities.swap_remove(0)),
        Ok(entities) if entities.is_empty() => Err("No entity was found".into()),
        Ok(_) => Err("Only one entity is allowed".into()),
    }
}

/// A teleport destination for a single entity token that is neither a live
/// selector match nor a player — the fake actors used by parity fixtures.
fn tp_actor_destination(token: &str) -> Option<([f64; 3], DimId)> {
    actors().lock().unwrap_or_else(|e| e.into_inner()).get(token).map(|actor| {
        let p = *actor.pos.lock().unwrap_or_else(|e| e.into_inner());
        ([p.0, p.1, p.2], DimId::Overworld)
    })
}

/// One `/tp` axis. Vanilla parses the position with `Vec3Argument`
/// (`centerCorrect = true`): an absolute X/Z token written without a decimal
/// point centers on the block (`floor(v) + 0.5`), while Y, decimal tokens and
/// `~`-relative offsets keep their exact value.
fn tp_axis(tok: &str, base: f64, center: bool) -> f64 {
    let value = coord(tok, base);
    if center && !tok.starts_with('~') && !tok.contains('.') && tok.parse::<f64>().is_ok() {
        value.floor() + 0.5
    } else {
        value
    }
}

fn run_teleport_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /tp [<targets>] (<entity>|<x> <y> <z> [[<yaw> <pitch>]|facing (<fx> <fy> <fz>|entity <entity> [feet|eyes])])";
    let Some((&first, rest)) = args.split_first() else {
        return USAGE.into();
    };
    // The first token is the *targets* argument whenever it is not itself a
    // coordinate and at least one further argument follows. `/tp <entity>`
    // (single token) teleports the executor to that entity.
    let first_is_coord = first.parse::<f64>().is_ok() || first.starts_with('~');
    let (subject_tokens, dest): (&[&str], &[&str]) = if rest.is_empty() || first_is_coord {
        (&[][..], args)
    } else {
        (&args[..1], rest)
    };

    // ---- subjects -------------------------------------------------------
    let mut movers: Vec<TpMover> = Vec::new();
    if subject_tokens.is_empty() {
        if let Some(client) = me {
            movers.push(TpMover::Player(client.clone()));
        } else {
            return "No entity was found".into();
        }
    } else {
        let source = ExecuteSource::new(ctx);
        for token in subject_tokens {
            let selected = match source.select(token) {
                Ok(entities) => entities,
                Err(e) => return e,
            };
            if selected.is_empty() {
                if let Some(actor) = actors().lock().unwrap_or_else(|e| e.into_inner()).get(*token).cloned() {
                    movers.push(TpMover::Actor(actor));
                }
            }
            for entity in selected {
                match entity {
                    ExecuteEntity::Player(client) => movers.push(TpMover::Player(client)),
                    ExecuteEntity::Mob(mob) => movers.push(TpMover::Mob(mob)),
                    // Projectiles, items and other non-living entities have no
                    // live pos handle exposed to commands yet; vanilla moves
                    // them, we report them as unmatched.
                    ExecuteEntity::Other { .. } => {}
                }
            }
        }
    }
    if movers.is_empty() {
        return "No entity was found".into();
    }

    // ---- destination + rotation ------------------------------------------
    let (dest_pos, dest_dim, rot): ([f64; 3], DimId, TpRot) = if dest.len() == 1 {
        // `/tp <targets> <dest_entity>` — vanilla also adopts the
        // destination entity's own rotation.
        match tp_single_entity(ctx, dest[0]) {
            Ok(entity) => {
                let (pos, [yaw, pitch]) = entity.location();
                (pos, entity.dimension(), TpRot::Set(TpAngle::Abs(yaw as f32), TpAngle::Abs(pitch as f32)))
            }
            Err(e) => match tp_actor_destination(dest[0]) {
                Some((pos, dim)) => (pos, dim, TpRot::Keep),
                None => return e,
            },
        }
    } else if dest.len() >= 3 {
        let pos = [
            tp_axis(dest[0], ctx.x, true),
            tp_axis(dest[1], ctx.y, false),
            tp_axis(dest[2], ctx.z, true),
        ];
        if !pos.into_iter().all(f64::is_finite) {
            return "Invalid position".into();
        }
        let rot = match dest.get(3) {
            None => TpRot::Keep,
            Some(&"facing") => match dest.get(4) {
                Some(&"entity") => {
                    if dest.len() > 7 {
                        return USAGE.into();
                    }
                    let Some(&sel) = dest.get(5) else {
                        return USAGE.into();
                    };
                    let anchor = match dest.get(6).copied().unwrap_or("feet") {
                        "feet" => TP_ANCHOR_FEET,
                        "eyes" => TP_ANCHOR_EYES,
                        _ => return USAGE.into(),
                    };
                    let entity = match tp_single_entity(ctx, sel) {
                        Ok(entity) => entity,
                        Err(e) => return e,
                    };
                    TpRot::FacingEntity(entity, anchor)
                }
                _ => {
                    if dest.len() != 7 {
                        return USAGE.into();
                    }
                    let face = [
                        tp_axis(dest[4], ctx.x, true),
                        tp_axis(dest[5], ctx.y, false),
                        tp_axis(dest[6], ctx.z, true),
                    ];
                    if !face.into_iter().all(f64::is_finite) {
                        return "Invalid position".into();
                    }
                    TpRot::Facing(face)
                }
            },
            Some(&yaw_tok) => {
                if dest.len() != 5 {
                    return USAGE.into();
                }
                let (Some(yaw), Some(pitch)) =
                    (TpAngle::parse(yaw_tok), TpAngle::parse(dest[4]))
                else {
                    return USAGE.into();
                };
                TpRot::Set(yaw, pitch)
            }
        };
        (pos, cmd_dim(ctx), rot)
    } else {
        return USAGE.into();
    };

    // ---- apply ------------------------------------------------------------
    let mut n = 0usize;
    for mover in &movers {
        let (_, _, _, cur_yaw, cur_pitch) = mover.position();
        let [x, y, z] = dest_pos;
        // `LookAtEntity.perform` reads the target's anchor point when it runs,
        // so a target that is itself an earlier subject of this command has
        // already moved by the time it is applied.
        let aim = match &rot {
            TpRot::Facing(point) => Some(*point),
            TpRot::FacingEntity(target, anchor) => Some(tp_anchor_point(target, *anchor)),
            TpRot::Keep | TpRot::Set(..) => None,
        };
        let (yaw, pitch) = match (&rot, aim) {
            (TpRot::Set(y, p), _) => (
                tp_wrap_degrees(y.resolve(cur_yaw)),
                tp_wrap_degrees(p.resolve(cur_pitch)),
            ),
            // Vanilla aims from the subject's feet-anchor at the destination.
            (_, Some(point)) => tp_look_angles([x, y, z], point),
            _ => (cur_yaw, cur_pitch),
        };
        if mover.teleport(dest_dim, x, y, z, yaw, pitch) {
            n += 1;
            // `TeleportCommand.performTeleport` runs the look-at after
            // `teleportTo`, and `ServerPlayer.lookAt` is the only sender of
            // `player_look_at` (0x3f): uses `cmd_anchor()`, which carries
            // `/execute anchored eyes|feet` via `EXEC_ANCHOR` and defaults to
            // `TP_ANCHOR_FEET` outside `/execute`.
            if let (Some(point), TpMover::Player(client)) = (aim, mover) {
                let target_entity = match &rot {
                    TpRot::FacingEntity(target, anchor) => Some((target.id(), *anchor)),
                    _ => None,
                };
                let _ = send_play_player_look_at(
                    &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    cmd_anchor(),
                    (point[0], point[1], point[2]),
                    target_entity,
                );
            }
        }
    }
    // `/tp` reports the number of entities it moved.
    record_command_result(n.min(i32::MAX as usize) as i32);
    if n > 0 {
        let mover_label = match movers.first() {
            Some(TpMover::Player(c)) => c.name.as_str(),
            _ => "entity",
        };
        if dest.len() == 1 {
            if n == 1 {
                command_feedback_translate(
                    "commands.teleport.success.entity.single",
                    vec![
                        ExecTag::String(NbtString::text(mover_label)),
                        ExecTag::String(NbtString::text(dest[0])),
                    ],
                );
            } else {
                command_feedback_translate(
                    "commands.teleport.success.entity.multiple",
                    vec![
                        ExecTag::String(NbtString::text(&n.to_string())),
                        ExecTag::String(NbtString::text(dest[0])),
                    ],
                );
            }
        } else if n == 1 {
            command_feedback_translate(
                "commands.teleport.success.location.single",
                vec![
                    ExecTag::String(NbtString::text(mover_label)),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[0]))),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[1]))),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[2]))),
                ],
            );
        } else {
            command_feedback_translate(
                "commands.teleport.success.location.multiple",
                vec![
                    ExecTag::String(NbtString::text(&n.to_string())),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[0]))),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[1]))),
                    ExecTag::String(NbtString::text(&format!("{:.6}", dest_pos[2]))),
                ],
            );
        }
    }
    format!("Teleported {} target(s)", n)
}

// ---------- /loot (#176) ----------

/// The `TOOL` stack a `/loot` source clause names. `mainhand`/`offhand` read the
/// executing player's equipment — vanilla's `getHeldItem(source, slot)` — an
/// item id materializes a plain stack, and no token leaves `TOOL` absent.
fn loot_source_tool(tool: Option<&str>, me: Option<&Arc<Client>>) -> Option<Stack> {
    let tool = tool?;
    match tool {
        "mainhand" | "offhand" => {
            let client = me?;
            let slot = if tool == "offhand" {
                OFFHAND_MENU_SLOT
            } else {
                held_player_menu_slot(*client.held.lock().unwrap_or_else(|e| e.into_inner()))
            };
            let stack = client
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&slot)
                .cloned();
            // A bare hand is an empty stack, which is still an *absent* TOOL
            // for every condition that reads it.
            stack.filter(|stack| stack.0 != 0)
        }
        id => {
            let base = id.split('[').next().unwrap_or(id);
            name_to_item(base.trim_start_matches("minecraft:"))
                .filter(|&item| item != 0)
                .map(|item| (item, 1, parse_item_comps(id)))
        }
    }
}

/// Fill the tool half of a `LootContext`: `match_tool` reads the item id and
/// `EnchantedCountIncreaseFunction`/`RandomChanceWithEnchantedBonus` read the
/// max level of one enchantment across the stack.
fn loot_context_set_tool(context: &mut crate::chest_loot::LootContext, tool: &Stack) {
    context.tool_item = item_to_name(tool.0).map(|name| {
        if name.contains(':') {
            name.to_string()
        } else {
            format!("minecraft:{name}")
        }
    });
    for (id, level) in enchantments_get(&tool.2) {
        if let Some(name) = enchant_name(id) {
            context
                .enchantments
                .insert(name.to_string(), level.clamp(0, i64::from(i32::MAX)) as i32);
        }
    }
}

/// `LootContextParams.ORIGIN`-relative block data for `location_check`: the loot
/// position plus the six face neighbours, resolved by the caller that can see
/// the world. The block-break context uses the same shape, so a `/loot` source
/// answers the same location predicates a break would.
fn loot_context_set_origin_blocks(
    context: &mut crate::chest_loot::LootContext,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) {
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    for (dx, dy, dz) in [
        (0, 0, 0),
        (0, -1, 0),
        (0, 1, 0),
        (-1, 0, 0),
        (1, 0, 0),
        (0, 0, -1),
        (0, 0, 1),
    ] {
        let st = block_at_dim(dim, x + dx, y + dy, z + dz);
        if reg.is_air(st) && (dx, dy, dz) != (0, 0, 0) {
            continue;
        }
        let props = reg
            .properties_of(st)
            .map(|props| props.into_iter().collect())
            .unwrap_or_default();
        context
            .location_blocks
            .insert((dx, dy, dz), (reg.name_of(st).to_string(), props));
    }
}

/// `LootContextParams.THIS_ENTITY` type for a player command source. `/loot`
/// holds no client-registry lock while it rolls, so the type comes from the
/// entity registry rather than a live-client probe.
fn loot_source_entity_type() -> Option<String> {
    name_to_etype("player").and_then(loot_entity_type)
}

/// `/loot <slot>` spec shared by the `replace` targets — the same window-0
/// keys `/item` understands.
fn loot_slot_of(spec: &str, held: i16) -> Option<i16> {
    entity_window_slot(spec, held)
}

/// Lift a live `Stack` into the loot evaluator's item shape.
///
/// `/item modify` applies a real `data/<ns>/item_modifier/*.json` document, and
/// the one owner of `LootItemFunctions` is `chest_loot` — so the command has to
/// hand the evaluator the actual stack instead of re-deriving it. The live
/// component map is already wire-encoded, so each entry rides across through
/// [`crate::chest_loot::wire_component_value`] and the materializer splices it
/// back verbatim: no JSON round trip, and a function that replaces a component
/// rewrites the real value instead of a re-derived one.
///
/// Documented gap (owned by the component codec, not by this adapter): a loot
/// function that *reads* an existing component to rewrite it — `set_lore` with
/// `mode: "append"`, `set_attributes` with `replace: false`, `toggle_tooltips` —
/// goes through `chest_loot::component_json`, which answers `None` for a
/// wire-spelled value on purpose (see its doc: decoding a wire payload into JSON
/// here would be the second projection the marker exists to prevent). Such a
/// function therefore starts from "no existing component" for a live stack and
/// replaces instead of merging, exactly as it already does for
/// `copy_components` of a live block entity. Only a wire→JSON component decoder
/// in the codec owner closes that; inventing one in this shim would be the
/// forbidden compensation.
fn loot_item_of_stack(stack: &Stack) -> Option<crate::chest_loot::LootItem> {
    let name = item_to_name(stack.0)?;
    // The evaluator spells every item id namespaced (`loot_id` normalizes a bare
    // name to `minecraft:`); the live item table stores the bare name.
    let item = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    };
    let mut components = std::collections::BTreeMap::new();
    for (ty, payload) in &stack.2 {
        // The key only labels the entry; a wire-spelled value is spliced by
        // component id, so the registry name is cosmetic.
        let key = match comp_wire_name(*ty) {
            Some(name) => name.to_string(),
            None => ty.to_string(),
        };
        components.insert(key, crate::chest_loot::wire_component_value(*ty, payload));
    }
    Some(crate::chest_loot::LootItem {
        item,
        count: i32::from(stack.1),
        enchantment: None,
        damage: 0,
        potion: None,
        stew_effects: Vec::new(),
        exploration_map: None,
        components,
    })
}

/// `/item modify`'s loot context — vanilla `ItemCommands.modifyBlockItem` /
/// `modifyEntityItem` (`and.a(et, jm<etf>, cuq)` bytecode):
///
/// ```text
/// new LootParams.Builder(source.getLevel())
///     .withParameter(LootContextParams.ORIGIN, source.getPosition())
///     .withOptionalParameter(LootContextParams.THIS_ENTITY, source.getEntity())
///     .create(LootContextParamSets.COMMAND)
/// new LootContext.Builder(params).create(Optional.empty())
/// ```
///
/// The `COMMAND` set carries no `TOOL`, `BLOCK_STATE`, `EXPLOSION_RADIUS` or
/// damage-source param, so a condition that needs one fails closed here exactly
/// as it does in vanilla; everything the level supplies (`time_check`,
/// `weather_check`, `location_check`) is read from the live world.
fn item_modifier_loot_context(
    ctx: &CmdCtx,
    me: Option<&Arc<Client>>,
) -> crate::chest_loot::LootContext {
    let dim = cmd_dim(ctx);
    let (bx, by, bz) = (
        ctx.x.floor() as i32,
        ctx.y.floor() as i32,
        ctx.z.floor() as i32,
    );
    // `withOptionalParameter(THIS_ENTITY, source.getEntity())`: a console source
    // has no entity, so the param stays absent and type predicates fail closed.
    let this_entity_type = me.is_some().then(loot_source_entity_type).flatten();
    // `LootContext.getLevel()` facts, the same ones `/execute if predicate`
    // fills: vanilla's context reaches the level, so these are not params.
    let mut context = crate::chest_loot::LootContext {
        world_time: Some(WORLD_TIME.load(Ordering::Relaxed) as i64),
        raining: Some(RAINING.load(Ordering::Relaxed) > 0),
        thundering: Some(THUNDERING.load(Ordering::Relaxed) > 0),
        biome: effective_biome_name(dim, bx >> 2, by >> 2, bz >> 2),
        this_entity_type,
        ..crate::chest_loot::LootContext::default()
    };
    // `LootContextParams.ORIGIN`, resolved the same way `/loot` resolves it.
    loot_context_set_origin_blocks(&mut context, dim, bx, by, bz);
    context
}

/// Apply item modifier `mod_id` to one live stack through the one evaluator.
///
/// `Ok(Some(stack))` is the modified stack; `Ok(None)` is the empty
/// `ItemStack.EMPTY` a modifier can produce (`set_count` 0), which a slot
/// spells as removal. `Err` is what `/item modify` reports back: no enabled pack
/// defines the id, or the stored body is not a function document.
fn apply_item_modifier_to_stack(
    stack: &Stack,
    mod_id: &str,
    context: &crate::chest_loot::LootContext,
) -> Result<Option<Stack>, String> {
    let mut item = loot_item_of_stack(stack)
        .ok_or_else(|| format!("Unknown item: {}", item_to_name(stack.0).unwrap_or("")))?;
    let resolvers = crate::chest_loot::builtin_loot_resolvers();
    // `create(Optional.empty())` leaves the loot random source unseeded, so every
    // `/item modify` draws fresh instead of replaying one sequence.
    let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
    match crate::chest_loot::apply_item_modifier(mod_id, &mut item, context, &mut rng, &resolvers) {
        None => Err(format!("Unknown item modifier: {mod_id}")),
        Some(false) => Err(format!("Invalid item modifier: {mod_id}")),
        Some(true) => match loot_item_to_stack(&item, None) {
            Ok(stack) => Ok(Some(stack)),
            Err(LootMaterializeError::EmptyStack) => Ok(None),
            Err(err) => {
                log_loot_materialize_rejection(&item.item, &err);
                Err(format!("Could not apply item modifier: {mod_id}"))
            }
        },
    }
}

/// Roll one `/loot` source clause into item stacks.
///
/// Every source evaluates a real loot table through
/// `chest_loot::evaluate_loot_table_by_id` (or the block wrapper, which is the
/// same evaluator) under the vanilla parameter set the source uses, then hands
/// the rolled items to the shared component-aware materializer. Nothing here
/// re-derives loot from the bounded pool model.
fn loot_roll_source(
    ctx: &CmdCtx,
    source: &[&str],
    me: Option<&Arc<Client>>,
) -> Result<Vec<Stack>, String> {
    const USAGE: &str = "usage: /loot ... (loot <table>|kill <entity>|mine <x> <y> <z> [<tool>]|fish <table> <x> <y> <z> [<tool>])";
    let Some((&kind, rest)) = source.split_first() else {
        return Err(USAGE.into());
    };
    let dim = cmd_dim(ctx);
    match kind {
        // `LootTableSource`: `LootContextParamSets.CHEST` — ORIGIN is the
        // command source position and THIS_ENTITY the optional source entity.
        "loot" => {
            let [id] = rest else { return Err(USAGE.into()) };
            if !crate::chest_loot::loot_table_available(id) {
                return Err(format!("Unknown loot table '{id}'"));
            }
            let mut context = crate::chest_loot::LootContext::default();
            if me.is_some() {
                context.this_entity_type = loot_source_entity_type();
            }
            loot_context_set_origin_blocks(
                &mut context,
                dim,
                ctx.x.floor() as i32,
                ctx.y.floor() as i32,
                ctx.z.floor() as i32,
            );
            let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
            let items = crate::chest_loot::evaluate_loot_table_by_id(id, &context, &mut rng)
                .ok_or_else(|| format!("Unknown loot table '{id}'"))?;
            let stacks: Vec<Stack> = items
                .iter()
                .filter_map(|item| loot_item_to_stack_logged(item, None))
                .collect();
            Ok(apply_live_mod_loot_modifiers(
                id,
                dim,
                Some((ctx.x as i32, ctx.y as i32, ctx.z as i32)),
                false,
                None,
                stacks,
                TICK_IDX.load(Ordering::Relaxed),
            ))
        }
        "kill" => {
            let [entity] = rest else { return Err(USAGE.into()) };
            // A selector or entity name resolves through the same path as
            // execute's entity args; a bare type name falls back to the
            // registry like the old subset did.
            if entity.starts_with('@') {
                match tp_single_entity(ctx, entity) {
                    Ok(ExecuteEntity::Mob(mob)) => {
                        let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                        let burning =
                            *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) > 0;
                        Ok(mob_loot_from_command(
                            dim,
                            mob.etype,
                            [mx, my, mz],
                            mob_loot_facts(mob.eid, burning),
                            me.map(|client| client.eid),
                        ))
                    }
                    Ok(_) => Err("Entity has no loot table".into()),
                    Err(e) => Err(e),
                }
            } else {
                match name_to_etype(entity.trim_start_matches("minecraft:")) {
                    Some(etype) => Ok(mob_loot_from_command(
                        dim,
                        etype,
                        [ctx.x, ctx.y, ctx.z],
                        mob_loot_facts(-1, false),
                        me.map(|client| client.eid),
                    )),
                    None => Err(format!("Unknown entity '{entity}'")),
                }
            }
        }
        // `BlockPosArgument` + `ItemArgument`: vanilla rolls the block state's own
        // loot table (`state.getDrops`) with BLOCK_STATE/ORIGIN/BLOCK_ENTITY/
        // THIS_ENTITY/TOOL set, so Silk Touch and `block_state_property` see the
        // real state and the named tool.
        "mine" => {
            if !(3..=4).contains(&rest.len()) {
                return Err(USAGE.into());
            }
            let (x, y, z) = (
                coord(rest[0], ctx.x) as i32,
                coord(rest[1], ctx.y) as i32,
                coord(rest[2], ctx.z) as i32,
            );
            if let Some(&tool) = rest.get(3) {
                let base = tool.split('[').next().unwrap_or(tool);
                let known = matches!(tool, "mainhand" | "offhand")
                    || name_to_item(base.trim_start_matches("minecraft:")).is_some();
                if !known {
                    return Err(format!("Unknown item '{tool}'"));
                }
            }
            let st = block_at_dim(dim, x, y, z);
            let held = loot_source_tool(rest.get(3).copied(), me);
            // The shared block-drop path keeps the asset `block_drops` fallback
            // for a checkout that mounts no vanilla data, exactly as the break
            // path does; a mounted table always wins.
            Ok(
                block_loot_drop_stacks(st, held.as_ref(), Some((dim, x, y, z))).unwrap_or_else(
                    || {
                        block_drops(st)
                            .into_iter()
                            .map(|item| (item, 1u8, Vec::new()))
                            .collect()
                    },
                ),
            )
        }
        // `FishingLootSource`: `LootContextParamSets.FISHING` — ORIGIN at the
        // given position, TOOL the named tool, THIS_ENTITY the optional source
        // entity. Vanilla passes no luck here (the hook's own luck is not the
        // command source's), so the table rolls with `luck = 0`.
        "fish" => {
            if !(4..=5).contains(&rest.len()) {
                return Err(USAGE.into());
            }
            let id = rest[0];
            let (x, y, z) = (
                coord(rest[1], ctx.x) as i32,
                coord(rest[2], ctx.y) as i32,
                coord(rest[3], ctx.z) as i32,
            );
            if let Some(&tool) = rest.get(4) {
                let known = matches!(tool, "mainhand" | "offhand")
                    || name_to_item(tool.trim_start_matches("minecraft:")).is_some();
                if !known {
                    return Err(format!("Unknown item '{tool}'"));
                }
            }
            if !crate::chest_loot::loot_table_available(id) {
                return Err(format!("Unknown loot table '{id}'"));
            }
            let mut context = crate::chest_loot::LootContext::default();
            if let Some(tool) = loot_source_tool(rest.get(4).copied(), me) {
                loot_context_set_tool(&mut context, &tool);
            }
            if me.is_some() {
                context.this_entity_type = loot_source_entity_type();
            }
            loot_context_set_origin_blocks(&mut context, dim, x, y, z);
            let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
            let items = crate::chest_loot::evaluate_loot_table_by_id(id, &context, &mut rng)
                .ok_or_else(|| format!("Unknown loot table '{id}'"))?;
            let stacks: Vec<Stack> = items
                .iter()
                .filter_map(|item| loot_item_to_stack_logged(item, None))
                .collect();
            Ok(apply_live_mod_loot_modifiers(
                id,
                dim,
                Some((x, y, z)),
                false,
                None,
                stacks,
                TICK_IDX.load(Ordering::Relaxed),
            ))
        }
        _ => Err(USAGE.into()),
    }
}

/// Give a stack to a player exactly like `/give`: merge into a matching
/// partial stack first, then hotbar (36-44) before the main inventory (9-35).
fn loot_give_stack(client: &Arc<Client>, stack: &Stack) {
    let (item, cnt, comps) = stack;
    let mut inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
    let slot: i16 = (36..=44i16)
        .chain(9..=35)
        .find(|sl| {
            inv.get(sl).map(|(it, cn, cc)| {
                *it == *item && *cc == *comps
                    && (*cn as i64 + *cnt as i64) <= item_stack_max(*item, comps)
            }).unwrap_or(false)
        })
        .or_else(|| (36..=44).chain(9..=35).find(|sl| !inv.contains_key(sl)))
        .unwrap_or(36);
    let st = if let Some(existing) = inv.get_mut(&slot) {
        existing.1 = existing.1.saturating_add(*cnt);
        existing.clone()
    } else {
        inv.insert(slot, stack.clone());
        stack.clone()
    };
    drop(inv);
    let mut p = vec![0u8];
    write_varint(&mut p, i64::from(inv_state_next(client)));
    p.extend_from_slice(&slot.to_be_bytes());
    p.extend_from_slice(&slot_wire(&st));
    if let Ok(mut w) = client.sock.lock() {
        let _ = send_packet(&mut w, 0x15, p);
    }
}

/// The capacity `/loot insert` fills into for the block at `pos` — the same
/// sizes `RandomizableContainer` uses, or `None` when the block is no
/// container at all (vanilla fails closed there).
fn loot_container_capacity(dim: DimId, x: i32, y: i32, z: i32) -> Option<i16> {
    if dim == DimId::Overworld && is_furnace_at(x, y, z) {
        return Some(3);
    }
    // `container_kind` only names 27-slot generic containers today.
    container_kind(block_at_dim(dim, x, y, z)).map(|_| 27)
}

/// `replace` consumes an optional <count> between the slot spec and the
/// source: a bare integer token, which cannot itself start a source clause.
fn loot_take_count<'a>(rest: &'a [&'a str]) -> (Option<usize>, &'a [&'a str]) {
    match rest.first() {
        Some(tok) if tok.parse::<usize>().is_ok() && rest.len() > 1 => {
            (tok.parse::<usize>().ok(), &rest[1..])
        }
        _ => (None, rest),
    }
}

fn run_loot_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /loot (give <players>|insert <x> <y> <z>|replace block <x> <y> <z> <slot> [<count>]|replace entity <targets> <slot> [<count>]|spawn <x> <y> <z>) <source>";
    let Some(&target) = args.first() else {
        return USAGE.into();
    };
    match target {
        "give" => {
            let [selector, source @ ..] = &args[1..] else {
                return USAGE.into();
            };
            if source.is_empty() {
                return USAGE.into();
            }
            let mut players: Vec<Arc<Client>> = Vec::new();
            for eid in resolve_selector(selector, me) {
                if let Ok(id) = eid.parse::<i32>() {
                    if let Some(c) = client_snapshot()
                        .into_iter()
                        .find(|c| c.eid == id)
                    {
                        players.push(c);
                    }
                }
            }
            if players.is_empty() {
                return "No players found".into();
            }
            let items = match loot_roll_source(ctx, source, me) {
                Ok(items) => items,
                Err(e) => return e,
            };
            let mut total = 0usize;
            for c in &players {
                for st in &items {
                    loot_give_stack(c, st);
                    total += 1;
                }
            }
            format!("Gave {} item stack(s)", total)
        }
        "insert" => {
            let (Some(x), Some(y), Some(z)) =
                (args.get(1), args.get(2), args.get(3))
            else {
                return USAGE.into();
            };
            let (bx, by, bz) = (
                coord(x, ctx.x) as i32,
                coord(y, ctx.y) as i32,
                coord(z, ctx.z) as i32,
            );
            let source = &args[4..];
            if source.is_empty() {
                return USAGE.into();
            }
            let dim = cmd_dim(ctx);
            let Some(capacity) = loot_container_capacity(dim, bx, by, bz) else {
                return "The target block is not a container".into();
            };
            let items = match loot_roll_source(ctx, source, me) {
                Ok(items) => items,
                Err(e) => return e,
            };
            let key = ContainerKey::Block((dim, bx, by, bz));
            let mut chests = chests().lock().unwrap_or_else(|e| e.into_inner());
            let slots = chests.entry(key).or_default();
            let mut n = 0usize;
            for st in &items {
                // vanilla `insert` merges partials first, then the first free
                // slot — same fill order as hopper insertion.
                let merge = (0..capacity).find(|sl| {
                    slots.get(sl).map(|(it, cn, cc)| {
                        *it == st.0 && *cc == st.2
                            && (*cn as i64 + st.1 as i64)
                                <= item_stack_max(st.0, &st.2)
                    }).unwrap_or(false)
                });
                let slot = merge.or_else(|| (0..capacity).find(|sl| !slots.contains_key(sl)));
                let Some(slot) = slot else { continue };
                if let Some(existing) = slots.get_mut(&slot) {
                    existing.1 = existing.1.saturating_add(st.1);
                } else {
                    slots.insert(slot, st.clone());
                }
                n += 1;
            }
            format!("Inserted {} item stack(s)", n)
        }
        "replace" => {
            match args.get(1).copied() {
                Some("block") => {
                    let (Some(x), Some(y), Some(z), Some(&slot_spec)) =
                        (args.get(2), args.get(3), args.get(4), args.get(5))
                    else {
                        return USAGE.into();
                    };
                    let Some(slot) = slot_spec
                        .strip_prefix("container.")
                        .and_then(|v| v.parse::<i16>().ok())
                    else {
                        return USAGE.into();
                    };
                    let (count, source) = loot_take_count(&args[6..]);
                    if source.is_empty() {
                        return USAGE.into();
                    }
                    let (bx, by, bz) = (
                        coord(x, ctx.x) as i32,
                        coord(y, ctx.y) as i32,
                        coord(z, ctx.z) as i32,
                    );
                    let dim = cmd_dim(ctx);
                    let Some(capacity) = loot_container_capacity(dim, bx, by, bz) else {
                        return "The target block is not a container".into();
                    };
                    let items = match loot_roll_source(ctx, source, me) {
                        Ok(items) => items,
                        Err(e) => return e,
                    };
                    let limit = count.unwrap_or(1).min(items.len());
                    let mut n = 0usize;
                    let mut chests = chests().lock().unwrap_or_else(|e| e.into_inner());
                    let slots = chests.entry(ContainerKey::Block((dim, bx, by, bz))).or_default();
                    for (i, st) in items.iter().take(limit).enumerate() {
                        let s = slot + i as i16;
                        if s < 0 || s >= capacity {
                            break;
                        }
                        slots.insert(s, make_clamped_stack(st.0, u32::from(st.1), st.2.clone()));
                        n += 1;
                    }
                    format!("Replaced {} slot(s)", n)
                }
                Some("entity") => {
                    let (Some(&selector), Some(&slot_spec)) = (args.get(2), args.get(3))
                    else {
                        return USAGE.into();
                    };
                    let (count, source) = loot_take_count(&args[4..]);
                    if source.is_empty() {
                        return USAGE.into();
                    }
                    let items = match loot_roll_source(ctx, source, me) {
                        Ok(items) => items,
                        Err(e) => return e,
                    };
                    let limit = count.unwrap_or(1).min(items.len());
                    let mob_eq_slot = match slot_spec {
                        "weapon.mainhand" | "weapon" => Some(EquipmentSlot::MainHand),
                        "weapon.offhand" => Some(EquipmentSlot::OffHand),
                        "armor.feet" => Some(EquipmentSlot::Feet),
                        "armor.legs" => Some(EquipmentSlot::Legs),
                        "armor.chest" => Some(EquipmentSlot::Chest),
                        "armor.head" => Some(EquipmentSlot::Head),
                        _ => None,
                    };
                    let mut n = 0usize;
                    let cls = client_snapshot();
                    for eid in resolve_selector_in(ctx, selector) {
                        if let Some(mob_eid) =
                            eid.strip_prefix("m:").and_then(|s| s.parse::<i32>().ok())
                        {
                            let Some(eq_slot) = mob_eq_slot else { continue };
                            let Some(st) = items.first().filter(|_| limit > 0) else { continue };
                            let mob = mobs()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .iter()
                                .find(|m| m.eid == mob_eid)
                                .cloned();
                            let Some(mob) = mob else { continue };
                            let spec_name = entity_spec_by_id(mob.etype)
                                .map(|spec| spec.name)
                                .unwrap_or("");
                            let clamped = make_clamped_stack(st.0, u32::from(st.1), st.2.clone());
                            let (before, after) = {
                                let mut equipment = mob_equipment()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let entry = equipment.entry(mob.eid).or_insert_with(|| {
                                    default_mob_equipment(
                                        spec_name,
                                        DIFFICULTY.load(Ordering::Relaxed),
                                        world_rng::next_u64(),
                                    )
                                });
                                let before = entry.clone();
                                entry.set(eq_slot, clamped);
                                (before, entry.clone())
                            };
                            if let Some(pkt) =
                                encode_set_equipment_changes(mob.eid, &before, &after)
                            {
                                broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                            }
                            n += 1;
                            continue;
                        }
                        let Ok(id) = eid.parse::<i32>() else { continue };
                        let Some(c) = cls.iter().find(|c| c.eid == id) else { continue };
                        for (i, st) in items.iter().take(limit).enumerate() {
                            let spec = if i == 0 {
                                slot_spec.to_owned()
                            } else {
                                // `replace entity` counts consecutive
                                // container.N slots for the <count> form.
                                match slot_spec.strip_prefix("container.").and_then(|v| v.parse::<i16>().ok()) {
                                    Some(base) => format!("container.{}", base + i as i16),
                                    None => slot_spec.to_owned(),
                                }
                            };
                            let Some(slot) = loot_slot_of(&spec, *c.held.lock().unwrap_or_else(|e| e.into_inner())) else { continue };
                            let clamped = make_clamped_stack(st.0, u32::from(st.1), st.2.clone());
                            {
                                let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                                inv.insert(slot, clamped.clone());
                                *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
                            }
                            let mut p = vec![0u8];
                            write_varint(&mut p, i64::from(inv_state_next(c)));
                            p.extend_from_slice(&slot.to_be_bytes());
                            p.extend_from_slice(&slot_wire(&clamped));
                            if let Ok(mut w) = c.sock.lock() {
                                let _ = send_packet(&mut w, 0x15, p);
                            }
                            n += 1;
                        }
                    }
                    record_command_result(n as i32);
                    format!("Replaced {} slot(s)", n)
                }
                _ => USAGE.into(),
            }
        }
        "spawn" => {
            let (Some(x), Some(y), Some(z)) =
                (args.get(1), args.get(2), args.get(3))
            else {
                return USAGE.into();
            };
            let source = &args[4..];
            if source.is_empty() {
                return USAGE.into();
            }
            let (lx, ly, lz) = (coord(x, ctx.x), coord(y, ctx.y), coord(z, ctx.z));
            let items = match loot_roll_source(ctx, source, me) {
                Ok(items) => items,
                Err(e) => return e,
            };
            let n = items.len();
            for (item, cnt, ic) in items {
                drops().lock().unwrap_or_else(|e| e.into_inner()).push(
                    Drop {
                        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                        x: lx,
                        y: ly,
                        z: lz,
                        item,
                        cnt,
                        comps: ic,
                        age: 0,
                        target: None,
                        thrower: None,
                    }
                    .world_scatter(DimId::Overworld),
                );
            }
            format!("Dropped {} item stack(s)", n)
        }
        _ => USAGE.into(),
    }
}

thread_local! {
    /// Permission level `run_command_ctx_level` pins for the duration of one
    /// dispatch. A pinned source (command block/minecart at exactly OP level
    /// 2, or the entity an `/execute as` branch selected) propagates through
    /// nested `run_command_ctx` re-entries — `.mcfunction` frames and
    /// `execute ... run` tails — the way vanilla's `CommandSourceStack`
    /// carries its level down the whole chain.
    ///
    /// A pinned dispatch is also, by construction, not the console, which is
    /// what [`command_source`] reads it for: `ctx.me == None` on its own only
    /// says that no *player* is executing, and a command block or an
    /// `/execute as <armor stand>` branch has no player either.
    static PINNED_COMMAND_LEVEL: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

/// Vanilla's console `CommandSource` runs every command at permission level 4.
/// It is a source in its own right — the stdin console, an RCON line, or a
/// `#load`/`#tick` function the server itself ran — never a fallback for "no
/// player executor".
const CONSOLE_SOURCE_LEVEL: u8 = 4;

/// The identity half of a dispatch's `CommandSourceStack`: the half `CmdCtx`
/// cannot carry, because `me` records a *player* executor and nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandSource {
    /// The server console, at [`CONSOLE_SOURCE_LEVEL`].
    Console,
    /// A live player connection with no frame above it: the executor's ops.json
    /// level.
    Player,
    /// A frame an invocation opened — a command block, a `.mcfunction` call, or
    /// an `/execute` branch. It runs at the level that invocation pinned and is
    /// never the console, even when the branch selected a player as executor
    /// (`/execute as <player>` keeps the invoking level, not the target's).
    Pinned,
}

/// The source this dispatch runs under: a pinned frame wins, then a player
/// executor, and only a stack with neither is the console.
fn command_source(me: Option<&Arc<Client>>) -> CommandSource {
    if PINNED_COMMAND_LEVEL.with(std::cell::Cell::get).is_some() {
        return CommandSource::Pinned;
    }
    match me {
        Some(_) => CommandSource::Player,
        None => CommandSource::Console,
    }
}

/// `true` when the dispatch is the server console — the only source that may
/// reach a console-only handler. A command block, a `.mcfunction` frame opened
/// from one and an `/execute as <entity>` branch reach the dispatcher with
/// `ctx.me == None` too, but they are dispatched through
/// `run_command_ctx_level`, which pins their level, so they are never mistaken
/// for the console.
fn command_source_is_console(ctx: &CmdCtx) -> bool {
    command_source(ctx.me.as_ref()) == CommandSource::Console
}

/// The permission level a command source carries into dispatch.
fn command_permission_level(me: Option<&Arc<Client>>) -> u8 {
    match command_source(me) {
        CommandSource::Console => CONSOLE_SOURCE_LEVEL,
        CommandSource::Player => match me {
            Some(player) => client_permission_level(player),
            None => 0,
        },
        // The level of the invocation that opened this source, never the
        // console's. The `0` arm cannot be reached — a `Pinned` source is
        // exactly one with a pinned level — and fails closed if it ever is.
        CommandSource::Pinned => PINNED_COMMAND_LEVEL
            .with(std::cell::Cell::get)
            .map_or(0, |pinned| pinned.min(CONSOLE_SOURCE_LEVEL)),
    }
}

/// The executor label a source reports to the handlers that record or expose
/// who ran a command: the player's name, or `"Server"` — only for the console.
/// A non-player source reports the `"CommandBlock"` name vanilla's
/// `getTextName` gives such a stack rather than borrowing the console's
/// identity or a player's.
fn command_source_name(ctx: &CmdCtx) -> String {
    match ctx.me.as_ref() {
        Some(client) => client.name.clone(),
        None if command_source_is_console(ctx) => "Server".to_owned(),
        None => "CommandBlock".to_owned(),
    }
}

/// Vanilla `TimeCommand` routes through `ServerLevel.setDayTime`, and the
/// clients see the new clock right away (a `set_time` update, not only the
/// next periodic sync). Emitting `0x64` on the command path keeps clients
/// current even while a slow tick still carries the pre-change sample.
fn broadcast_world_time() {
    let age = TICK.load(Ordering::Relaxed);
    let day = WORLD_TIME.load(Ordering::Relaxed) % 24000;
    broadcast(0, |_c| {
        let mut p = Vec::new();
        p.extend_from_slice(&age.to_be_bytes());
        p.extend_from_slice(&(day as i64).to_be_bytes());
        (0x64, p.clone())
    });
}

#[cfg(all(feature = "create-offload", feature = "mod-suite"))]
fn resolve_schematic_path(raw: &str) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, Path};

    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return Err("invalid schematic path".into());
    }
    let rel = Path::new(raw);
    if rel.is_absolute() {
        return Err("schematic path must be relative to schematics/".into());
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("schematic path must not escape schematics/".into());
            }
        }
    }
    let base = std::fs::canonicalize(Path::new("schematics"))
        .map_err(|error| format!("schematics directory unavailable: {error}"))?;
    let canonical = std::fs::canonicalize(base.join(rel))
        .map_err(|error| format!("Could not resolve schematic path: {error}"))?;
    if !canonical.starts_with(&base) {
        return Err("schematic path must stay inside schematics/".into());
    }
    Ok(canonical)
}

#[cfg(feature = "create-offload")]
fn run_aero_command(ctx: &CmdCtx, args: &[&str]) -> String {
    use create_adapter::aeronautics::SubWorldHelmInput;

    let eid = ctx.me.as_ref().map_or(0, |client| client.eid as u32);
    match args {
        ["schematic", path, x, y, z] => {
            let level = ctx.me.as_ref().map_or(4, |c| client_permission_level(c));
            if level < 4 {
                return "You do not have permission to run /aero schematic".into();
            }
            let (Ok(x), Ok(y), Ok(z)) = (x.parse::<i32>(), y.parse::<i32>(), z.parse::<i32>()) else {
                return "usage: /aero schematic <path> <x> <y> <z>".into();
            };
            #[cfg(feature = "mod-suite")]
            {
                let safe_path = match resolve_schematic_path(path) {
                    Ok(p) => p,
                    Err(error) => return error,
                };
                let metadata = match std::fs::metadata(&safe_path) {
                    Ok(metadata) => metadata,
                    Err(error) => return format!("Could not read schematic metadata: {error}"),
                };
                if !metadata.is_file() {
                    return "schematic path must refer to a regular file".into();
                }
                if metadata.len() > create_adapter::schematic::SCHEMATIC_MAX_DECOMPRESSED_BYTES as u64 {
                    return "schematic file exceeds the 16 MiB input bound".into();
                }
                let bytes = match std::fs::read(&safe_path) {
                    Ok(bytes) => bytes,
                    Err(error) => return format!("Could not read schematic: {error}"),
                };
                let dim = ctx
                    .me
                    .as_ref()
                    .map(|client| *client.dim.lock().unwrap_or_else(|e| e.into_inner()))
                    .unwrap_or(DimId::Overworld);
                match live_place_nbt_schematic(dim.raw(), (x, y, z), &bytes) {
                    Ok(report) => format!(
                        "Placed {} schematic blocks; {} kinetic nodes armed, {} skipped, {} palette entries unresolved",
                        report.placed_blocks,
                        report.kinetic_nodes_armed,
                        report.skipped_blocks,
                        report.unresolved_palette_entries,
                    ),
                    Err(error) => format!("Could not place schematic: {error}"),
                }
            }
            #[cfg(not(feature = "mod-suite"))]
            {
                let _ = (path, x, y, z);
                "NBT schematic placement requires the mod-suite feature".into()
            }
        }
        ["list"] => {
            let ships = aeronautics_bridge_ship_summaries();
            if ships.is_empty() {
                return "No active airships".into();
            }
            ships
                .into_iter()
                .map(|(id, dim, pos, vel)| {
                    format!(
                        "#{id} {} pos=({:.1},{:.1},{:.1}) vel=({:.2},{:.2},{:.2})",
                        dim.dimension_id(), pos[0], pos[1], pos[2], vel[0], vel[1], vel[2]
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        }
        ["tick", dt] => {
            let Ok(dt) = dt.parse::<f32>() else {
                return "usage: /aero tick <dt-seconds>".into();
            };
            if !dt.is_finite() || !(0.001..=0.1).contains(&dt) {
                return "aero tick duration must be finite and within 0.001..=0.1 seconds".into();
            }
            let frames = aeronautics_bridge_step_and_drain_sync_frames(dt);
            let frame_count = frames.len();
            let byte_count = frames.iter().map(|(_, bytes)| bytes.len()).sum::<usize>();
            format!(
                "Advanced airships by {dt:.3}s; drained {frame_count} subworld sync frames ({byte_count} bytes). Network broadcast requires server tick integration."
            )
        }
        ["duct-insert", x, y, z, item] => {
            let (Ok(x), Ok(y), Ok(z), Ok(item)) = (
                x.parse::<i32>(),
                y.parse::<i32>(),
                z.parse::<i32>(),
                item.parse::<i64>(),
            ) else {
                return "usage: /aero duct-insert <x> <y> <z> <item-id>".into();
            };
            let dim = ctx
                .me
                .as_ref()
                .map(|client| *client.dim.lock().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or(DimId::Overworld);
            #[cfg(feature = "mod-suite")]
            {
                if live_create_duct_insert(dim, x, y, z, item) {
                    format!("Inserted item {item} into the Create duct at {x} {y} {z}")
                } else {
                    "Create duct rejected the item or the target is not an insertable duct".into()
                }
            }
            #[cfg(not(feature = "mod-suite"))]
            {
                let _ = (dim, x, y, z, item);
                "Create duct insertion requires the mod-suite feature".into()
            }
        }
        ["assemble", x, y, z, radius] => {
            let (Ok(x), Ok(y), Ok(z), Ok(radius)) = (
                x.parse::<i32>(),
                y.parse::<i32>(),
                z.parse::<i32>(),
                radius.parse::<i32>(),
            ) else {
                return "usage: /aero assemble <x> <y> <z> <radius>".into();
            };
            if !(1..=32).contains(&radius)
                || [x, y, z].iter().any(|coord| coord.abs() > 30_000_000)
            {
                return "aero coordinates must be within world bounds and radius 1..=32".into();
            }
            let dim = ctx
                .me
                .as_ref()
                .map(|client| *client.dim.lock().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or(DimId::Overworld);
            let mut blocks = Vec::new();
            for bx in (x - radius)..=(x + radius) {
                for by in (y - radius)..=(y + radius) {
                    for bz in (z - radius)..=(z + radius) {
                        let (dx, dy, dz) = (bx - x, by - y, bz - z);
                        if dx * dx + dy * dy + dz * dz > radius * radius {
                            continue;
                        }
                        let state = block_at_dim(dim, bx, by, bz);
                        #[cfg(feature = "mod-suite")]
                        let name = live_mod_state_canonical(state);
                        #[cfg(not(feature = "mod-suite"))]
                        let name = None;
                        let name = name.or_else(|| {
                            breg().map(|registry| registry.name_of(state).to_owned())
                        });
                        let Some(name) = name else { continue };
                        if name == "minecraft:air" {
                            continue;
                        }
                        blocks.push(([bx, by, bz], state, name));
                    }
                }
            }
            let refs = blocks
                .iter()
                .map(|(pos, state, name)| (*pos, *state, name.as_str()))
                .collect::<Vec<_>>();
            match aeronautics_bridge_assemble_ship(dim, [x, y, z], &refs) {
                Ok(id) => format!("Assembled airship #{id} from {} blocks", refs.len()),
                Err(error) => format!("Could not assemble airship: {error}"),
            }
        }
        ["throttle", id, value] => {
            let (Ok(id), Ok(throttle)) = (id.parse::<u64>(), value.parse::<f32>()) else {
                return "usage: /aero throttle <id> <-1..=1>".into();
            };
            let input = SubWorldHelmInput {
                subworld_id: id,
                throttle,
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                buoyancy_delta: 0.0,
                disassemble: false,
            };
            match aeronautics_bridge_apply_helm_input(eid, &input) {
                Ok(()) => format!("Airship #{id} throttle set to {throttle}"),
                Err(error) => error,
            }
        }
        ["steer", id, pitch, yaw, roll] => {
            let (Ok(id), Ok(pitch), Ok(yaw), Ok(roll)) = (
                id.parse::<u64>(),
                pitch.parse::<f32>(),
                yaw.parse::<f32>(),
                roll.parse::<f32>(),
            ) else {
                return "usage: /aero steer <id> <pitch> <yaw> <roll>".into();
            };
            let input = SubWorldHelmInput {
                subworld_id: id,
                throttle: 0.0,
                pitch,
                yaw,
                roll,
                buoyancy_delta: 0.0,
                disassemble: false,
            };
            match aeronautics_bridge_apply_helm_input(eid, &input) {
                Ok(()) => format!("Airship #{id} helm updated"),
                Err(error) => error,
            }
        }
        ["disassemble", id] => {
            let Ok(id) = id.parse::<u64>() else {
                return "usage: /aero disassemble <id>".into();
            };
            let input = SubWorldHelmInput {
                subworld_id: id,
                throttle: 0.0,
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                buoyancy_delta: 0.0,
                disassemble: true,
            };
            match aeronautics_bridge_apply_helm_input(eid, &input) {
                Ok(()) => format!("Airship #{id} disassembled"),
                Err(error) => error,
            }
        }
        _ => "usage: /aero list | tick <dt-seconds> | assemble <x> <y> <z> <radius> | throttle <id> <val> | steer <id> <pitch> <yaw> <roll> | disassemble <id> | duct-insert <x> <y> <z> <item-id>".into(),
    }
}

#[cfg(all(test, feature = "create-offload"))]
mod aero_command_tests {
    use super::*;

    fn context() -> CmdCtx {
        CmdCtx {
            me: None,
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }
    }

    #[test]
    fn aero_tick_and_duct_commands_reject_invalid_arguments() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let ctx = context();
        assert!(run_aero_command(&ctx, &["tick", "NaN"]).contains("must be finite"));
        assert!(run_aero_command(&ctx, &["tick", "0.5"]).contains("within 0.001..=0.1"));
        assert!(run_aero_command(&ctx, &["duct-insert", "1", "2", "3", "bad"])
            .contains("usage:"));
    }
}

// ------------------------------------------------------------ ADMIN-WIRE ----

/// `survival-mods.json` — the Survival Moderator roster `/megu mod` manages and
/// the command gate consults. Persisted next to `ops.json`, names lowercased
/// like `OPERATORS`.
const SURVIVAL_MODS_FILE: &str = "survival-mods.json";

/// Where the roster lives: `MEGU_SURVIVAL_MODS_FILE`, else `survival-mods.json`
/// in the working directory (where `ops.json` sits).
fn survival_mods_path() -> std::path::PathBuf {
    std::env::var_os("MEGU_SURVIVAL_MODS_FILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(SURVIVAL_MODS_FILE))
}

fn survival_mods() -> &'static Mutex<SurvivalModRegistry> {
    static MODS: OnceLock<Mutex<SurvivalModRegistry>> = OnceLock::new();
    MODS.get_or_init(|| {
        Mutex::new(
            SurvivalModRegistry::load_json(&survival_mods_path()).unwrap_or_else(|error| {
                eprintln!("[spine] could not load {SURVIVAL_MODS_FILE}: {error}");
                SurvivalModRegistry::new()
            }),
        )
    })
}

fn save_survival_mods() {
    let registry = survival_mods().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(error) = registry.save_json(&survival_mods_path()) {
        eprintln!("[spine] could not write {SURVIVAL_MODS_FILE}: {error}");
    }
}

/// `[servers]` hub directory — `/server`, `/hub` and the shutdown fallback all
/// resolve through it; `server_config_boot` fills it.
fn hub_directory() -> &'static Mutex<HubServerDirectory> {
    static DIRECTORY: OnceLock<Mutex<HubServerDirectory>> = OnceLock::new();
    DIRECTORY.get_or_init(|| Mutex::new(HubServerDirectory::new()))
}

/// `[[worlds]]` managed extra worlds — `/world` and the boot config apply.
fn managed_worlds() -> &'static Mutex<MultiWorldRegistry> {
    static WORLDS: OnceLock<Mutex<MultiWorldRegistry>> = OnceLock::new();
    WORLDS.get_or_init(|| Mutex::new(MultiWorldRegistry::new()))
}

/// Vanilla 1.20.5+ `ClientboundTransferPacket` (0x73): hand a connected client
/// a new `host:port` to reconnect to. The connection keeps running until the
/// client leaves — the same semantics the `/transfer` command already uses.
fn transfer_client_to(client: &Client, host: &str, port: u16) {
    let _ = send_packet(
        &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
        TRANSFER_PACKET_ID,
        transfer_packet(host, port),
    );
}

/// Move every online player to the `[servers] fallback` hub before a shutdown
/// or restart drops their sockets. A no-op without a configured fallback.
fn transfer_all_to_fallback() {
    let fallback = hub_directory()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fallback()
        .map(|(name, host, port)| (name.to_owned(), host.to_owned(), port));
    let Some((_name, host, port)) = fallback else { return };
    for client in client_snapshot() {
        transfer_client_to(&client, &host, port);
    }
}

/// `/megu status`: the one-screen operator summary — live TPS, MSPT p50/p95,
/// players, chunks, RSS, world/hub/survival-mod counts — plus the chunk
/// hotspot report `ChunkHotspotQuarantine` keeps.
fn megu_status_report() -> String {
    let perf = live_hotspot_profiler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .summary(0);
    let health = operator_health_snapshot();
    let hub_servers = hub_directory()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    let survival = survival_mods()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    let summary = OperatorStatusSummary {
        tps: perf.tps,
        mspt_p50: perf.mspt_p50,
        mspt_p95: perf.mspt_p95,
        players_online: health.players_online,
        players_max: health.players_max,
        loaded_chunks: health.loaded_chunks,
        rss_mb: memory_usage_mb(),
        active_worlds: DimId::all_registered().len(),
        hub_servers,
        survival_mods: survival,
    };
    format!(
        "{}\n{}\n{}",
        format_operator_status_summary(&summary),
        rollback_audit_totals_line(),
        chunk_hotspot_quarantine().format_hotspot_report()
    )
}

/// `/megu mod add|remove|list` — the Survival Moderator roster behind
/// `survival-mods.json`. Level 4 only; the role itself never reaches this.
fn run_megu_mod_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    match args {
        ["add", name] if valid_player_name(name) => {
            let key = name.to_ascii_lowercase();
            if !survival_mods()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .add(&key)
            {
                return format!("{key} is already a Survival Moderator");
            }
            save_survival_mods();
            format!("Added {key} as a Survival Moderator")
        }
        ["remove", name] if valid_player_name(name) => {
            let key = name.to_ascii_lowercase();
            if !survival_mods()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key)
            {
                return format!("{key} is not a Survival Moderator");
            }
            save_survival_mods();
            format!("Removed {key} from Survival Moderators")
        }
        ["list"] => {
            let registry = survival_mods().lock().unwrap_or_else(|e| e.into_inner());
            if registry.is_empty() {
                "No Survival Moderators".into()
            } else {
                let names = registry.names().collect::<Vec<_>>().join(", ");
                format!("Survival Moderators ({}): {names}", registry.len())
            }
        }
        _ => "usage: /megu mod add|remove <player> | /megu mod list".into(),
    }
}

/// `/megu shadowlight [on|off|status]` — the live operator toggle for the
/// directional shadow gameplay lane (mob spawning, undead sunlight burn,
/// crop growth, dynamic lights). It flips the `server_config` atomic the
/// probes read, so no reboot is needed; OFF restores strict Vanilla 1.21.1
/// light behavior. Bare `/megu shadowlight` reports the current state.
fn run_megu_shadowlight_command(args: &[&str]) -> String {
    match args.first().copied().unwrap_or("status") {
        "on" | "true" => {
            directional_shadow_light_set(true);
            "Directional shadow light gameplay ENABLED (mob spawning, undead sunlight burn, crop growth, dynamic lights)".into()
        }
        "off" | "false" => {
            directional_shadow_light_set(false);
            "Directional shadow light gameplay DISABLED (strict Vanilla 1.21.1 light behavior)".into()
        }
        "status" => format!(
            "Directional shadow light gameplay is {}",
            if directional_shadow_light_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        ),
        other => format!("unknown shadowlight argument '{other}'; usage: /megu shadowlight [on|off|status]"),
    }
}

/// `/megu lazycatchup [on|off|status]` — the live operator toggle for the
/// O(1) unloaded-chunk catch-up lane (furnaces, crops, headless factories
/// tick while their chunk stays unloaded). It flips the `server_config`
/// atomic the probes read, so no reboot is needed; OFF restores strict
/// Vanilla 1.21.1 unloaded-chunk behavior. Bare `/megu lazycatchup`
/// reports the current state.
fn run_megu_lazycatchup_command(args: &[&str]) -> String {
    match args.first().copied().unwrap_or("status") {
        "on" | "true" => {
            lazy_catchup_set(true);
            "Unloaded chunk catch-up (furnaces, crops, headless factories) ENABLED".into()
        }
        "off" | "false" => {
            lazy_catchup_set(false);
            "Unloaded chunk catch-up (furnaces, crops, headless factories) DISABLED (strict Vanilla)".into()
        }
        "status" => format!(
            "Unloaded chunk catch-up (furnaces, crops, headless factories) is {}",
            if lazy_catchup_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        ),
        other => format!("unknown lazycatchup argument '{other}'; usage: /megu lazycatchup [on|off|status]"),
    }
}

/// The OPS-ADMIN-BUILTIN `/megu` root with the ADMIN-WIRE subcommands wired in:
/// `mod`, `status`, `snapshot`, `restart`, `shadowlight`, `lazycatchup`. A Survival Moderator
/// (level < 4) reaches only the read-only `audit` and `status` its allowlist
/// granted.
fn run_megu_command_admin_wired(
    ctx: &CmdCtx,
    level: u8,
    args: &[&str],
    survival_mod: bool,
) -> String {
    if survival_mod && level < 4 {
        return match args.first().copied() {
            Some("audit") => run_megu_audit(ctx, 4, &args[1..]),
            Some("status") => megu_status_report(),
            _ => P8C_DENIED.into(),
        };
    }
    match args.first().copied() {
        Some("mod") => run_megu_mod_command(level, &args[1..]),
        Some("diff") => {
            if level < 4 {
                P8C_DENIED.into()
            } else {
                crate::live_provenance_diff_json()
            }
        }
        Some("shadowlight") => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            run_megu_shadowlight_command(&args[1..])
        }
        Some("lazycatchup") | Some("catchup") => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            run_megu_lazycatchup_command(&args[1..])
        }
        Some("status") => {
            if level < 4 {
                P8C_DENIED.into()
            } else {
                megu_status_report()
            }
        }
        Some("snapshot") => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            shutdown_world_save();
            "World snapshot saved".into()
        }
        Some("restart") => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            // Exit 42: the supervisor reads it as "restart", distinct from
            // /stop's 0.
            request_server_shutdown("Server restarting", MEGU_RESTART_EXIT_CODE);
            "Restarting the server".into()
        }
        _ => run_megu_command(ctx, level, args),
    }
}

/// `/server [<name>]` — list the hub directory or transfer the caller to a
/// named server. Player-facing (level 0), like BungeeCord's `/server`.
fn run_server_directory_command(me: Option<&Arc<Client>>, args: &[&str]) -> String {
    match args {
        [] => {
            let directory = hub_directory().lock().unwrap_or_else(|e| e.into_inner());
            if directory.servers.is_empty() {
                "No servers are configured".into()
            } else {
                let names = directory
                    .servers
                    .iter()
                    .map(|(name, entry)| format!("{name} ({}:{})", entry.host, entry.port))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Servers: {names}")
            }
        }
        [name] => {
            let resolved = hub_directory()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .resolve(name)
                .map(|(host, port)| (host.to_owned(), port));
            let Some((host, port)) = resolved else {
                return format!("Unknown server: {name}");
            };
            match me {
                Some(client) => {
                    transfer_client_to(client, &host, port);
                    format!("Transferring to {name} ({host}:{port})")
                }
                None => format!("{name} is at {host}:{port}"),
            }
        }
        _ => command_usage("server"),
    }
}

/// `/hub` — transfer the caller to the `[servers] fallback` server.
fn run_hub_command(me: Option<&Arc<Client>>) -> String {
    let fallback = hub_directory()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fallback()
        .map(|(name, host, port)| (name.to_owned(), host.to_owned(), port));
    let Some((name, host, port)) = fallback else {
        return "No hub server is configured".into();
    };
    match me {
        Some(client) => {
            transfer_client_to(client, &host, port);
            format!("Transferring to hub ({host}:{port})")
        }
        None => format!("Hub {name} is at {host}:{port}"),
    }
}

/// Apply one gamemode to a live player: the stored `Client.gm`, the 0x22
/// GameMode packet, the 0x38 abilities sync, the Spectator lifecycle
/// (`ServerPlayer.setGameMode`'s camera / sleep / shoulder / effect-visibility
/// tail) and the anti-xray lane that reads the new mode. `/gamemode` and
/// managed-world entry share this one path.
fn apply_player_gamemode(client: &Arc<Client>, mode: u8) {
    let previous = {
        let mut gm = client.gm.lock().unwrap_or_else(|e| e.into_inner());
        let previous = *gm;
        *gm = mode;
        previous
    };
    let mut packet = vec![3u8];
    packet.extend_from_slice(&f32::from(mode).to_be_bytes());
    let abilities = sync_player_flying(client.eid, mode, None);
    if let Ok(mut socket) = client.sock.lock() {
        let _ = send_packet(&mut socket, 0x22, packet);
        let _ = send_packet(&mut socket, 0x38, abilities);
    }
    // `ServerPlayerGameMode.changeGameModeForPlayer` refuses a no-op, so the
    // lifecycle below only runs on a real transition. `ServerPlayer.setGameMode`
    // then splits into two arms on the *new* type, and the leaving arm keys on
    // the mode being left.
    if previous != mode {
        if mode == GAMEMODE_SPECTATOR {
            enter_spectator_lifecycle(client);
        } else if previous == GAMEMODE_SPECTATOR {
            leave_spectator_lifecycle(client);
        }
        // `ServerPlayer.onUpdateAbilities` runs for every transition; the 0x38
        // above is its wire half. `updateEffectVisibility` follows it, before the
        // chunk lane reacts.
        resync_effect_visibility(client, mode == GAMEMODE_SPECTATOR);
    }
    // Gamemode feeds the anti-xray lane: switching to spectator reveals,
    // switching back re-arms the hysteresis.
    update_underground_lane(client);
}

/// `GameType.SPECTATOR`'s ordinal in the 1.21.1 enum (`survival`, `creative`,
/// `adventure`, `spectator`), the same numbering `/gamemode` accepts.
const GAMEMODE_SPECTATOR: u8 = 3;

/// `ServerPlayer.setGameMode`'s Spectator arm: `stopSleeping()` followed by
/// `removeEntitiesOnShoulder()`. The vanilla call is unconditional — it is not
/// the hazard-driven `removeEntitiesOnShoulder` the parrot tick models, so the
/// 20-tick perch guard does not gate it.
fn enter_spectator_lifecycle(client: &Client) {
    wake_if_sleeping(client);
    drop_shoulder_entities(client);
}

/// `Player.removeEntitiesOnShoulder` forced by a gamemode change: every parrot
/// perched on `client` leaves the shoulder slot and becomes a world entity
/// again, which is exactly the state `live_parrot_utility_step` reads back
/// (an `on_shoulder == false` parrot is no longer glued to its owner).
fn drop_shoulder_entities(client: &Client) {
    let owner = client.uuid;
    let mut states = live_native_utility_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for state in states.values_mut() {
        if let NativeUtilityState::Parrot(parrot) = state {
            if parrot.on_shoulder && parrot.owner == Some(owner) {
                parrot.on_shoulder = false;
                // `ShoulderRidingEntity.setEntityOnShoulder` restarts the
                // re-perch cooldown on every dismount.
                parrot.shoulder_ticks = 0;
                parrot.perched_ticks = 0;
            }
        }
    }
}

/// `ServerPlayer.setGameMode`'s non-Spectator arm: `setCamera(this)`. The
/// `ServerPlayer.camera` stand-in (`spectator_cameras()`) is pointed back at
/// the player and the clientbound `set_camera` (protocol 767 `0x52`, the id
/// bare `/spectate` also sends) is re-emitted, so a client that was rendering
/// through a mob or another player snaps back to itself instead of staying
/// glued to the spectated entity.
fn leave_spectator_lifecycle(client: &Client) {
    spectator_cameras()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(client.eid, client.eid);
    let mut body = Vec::new();
    write_varint(&mut body, i64::from(client.eid));
    let _ = send_packet(
        &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
        SET_CAMERA_PACKET_767,
        body,
    );
}

/// `LivingEntity.updateEffectVisibility` driven by a gamemode change: a
/// spectator's own active effects emit no particles, every other mode shows
/// them. `Client.effs` is the authoritative active list, so the resend is that
/// list with the particle flag the new mode implies.
fn resync_effect_visibility(client: &Client, spectating: bool) {
    let effects: Vec<(i32, i32, i32)> = client
        .effs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|effect| (effect.id, effect.amp, effect.left))
        .collect();
    if effects.is_empty() {
        return;
    }
    let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
    for (id, amp, left) in effects {
        let packet = entity_effect_pkt_flags(client.eid, id, amp, left, spectating);
        let _ = send_packet(&mut socket, 0x76, packet);
    }
}

/// The graceful stop every operator entry point funnels through: final save,
/// hub transfer, listener teardown, then `exit_code`. `/stop`, `/megu restart`,
/// the idle-shutdown lifecycle action and the remote-control buttons all land
/// here, so their teardown can never drift apart. A supervisor reads
/// `MEGU_RESTART_EXIT_CODE` as "relaunch" and 0 as "intended stop".
fn request_server_shutdown(reason: &str, exit_code: i32) {
    shutdown_world_save();
    let reason = reason.to_owned();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150)); // flush the reply
        transfer_all_to_fallback();
        stop_lan_announcer();
        disconnect_all_clients(&reason);
        std::thread::sleep(Duration::from_millis(100));
        #[cfg(feature = "neoforge-events")]
        if let Some(runtime) = java_compat::NEOFORGE.get() {
            runtime.cleanup_staged_mods();
        }
        std::process::exit(exit_code);
    });
}

/// Register `megu:<id>` as a live custom dimension, the datapack registrar
/// path an imported `dimensions/megu/<id>` tree takes — fed the synthetic
/// `dimension` JSON body the chosen generator needs.
///
/// The `dimension_type` is not synthesized: a managed world names the vanilla
/// type its generator preset belongs to (`minecraft:overworld`,
/// `minecraft:the_nether`, `minecraft:the_end`), so a Nether/End world gets
/// that dimension's real window (0..256, ceiling, no skylight) instead of an
/// Overworld-shaped copy. The fact comes from the dimension registry
/// (`DimId::dimension_file`), never from a local table.
fn register_managed_world_dimension(id: &str, generator: WorldGenerator) -> Result<(), String> {
    if !valid_directory_name(id) {
        return Err(format!("invalid world name {id:?}"));
    }
    let key = format!("megu:{id}");
    if DimId::parse_dimension_id(&key).is_some() {
        return Ok(());
    }
    let preset = generator.vanilla_preset();
    let Some(type_file) = preset.dim().dimension_file() else {
        return Err(format!(
            "generator {} has no vanilla dimension_type",
            generator.name()
        ));
    };
    let generator_json = match generator {
        WorldGenerator::Flat => "{\"type\":\"minecraft:flat\",\"settings\":{\"layers\":[{\"block\":\"minecraft:bedrock\",\"height\":1},{\"block\":\"minecraft:dirt\",\"height\":2},{\"block\":\"minecraft:grass_block\",\"height\":1}],\"biome\":\"minecraft:plains\"}}".to_string(),
        // `minecraft:debug` parses to the all-air Void generator.
        WorldGenerator::Void => "{\"type\":\"minecraft:debug\"}".to_string(),
        WorldGenerator::Overworld | WorldGenerator::Nether | WorldGenerator::End => format!(
            "{{\"type\":\"minecraft:noise\",\"settings\":\"minecraft:{}\"}}",
            preset.name()
        ),
    };
    let files = vec![(
        format!("data/megu/dimension/{id}.json"),
        format!("{{\"type\":\"minecraft:{type_file}\",\"generator\":{generator_json}}}"),
    )];
    let sources = [worldgen::DatapackDimensionSource::Entries(files)];
    worldgen::register_datapack_dimensions(&sources, name_to_state)
        .map_err(|e| format!("could not register dimension {key}: {e}"))?;
    // A syntactically valid scan can still skip one dimension (an unparsable
    // generator/type, printed by the loader); never report success for a
    // dimension that did not land.
    if DimId::parse_dimension_id(&key).is_none() {
        return Err(format!(
            "dimension {key} was not registered; see the dimension diagnostic above"
        ));
    }
    Ok(())
}

/// Ceiling on the per-world generator-seed memo. A managed world comes from the
/// save directory, so the real bound is the directory's world count; this is the
/// defensive backstop for a tree that streams more worlds than one session
/// installs. An evicted world re-installs its generator on its next entry, which
/// is the same idempotent path a first entry takes.
const MAX_MANAGED_WORLD_GENERATOR_SEEDS: usize = 4096;

/// Which seed each managed world's generator was last installed with; see
/// [`ensure_managed_world_generator`].
fn managed_world_generator_seeds() -> &'static Mutex<HashMap<String, u64>> {
    static SEEDS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    SEEDS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Enforce [`MAX_MANAGED_WORLD_GENERATOR_SEEDS`] after an install. HashMap
/// iteration order is arbitrary; an evicted world id simply installs again.
fn bound_managed_world_generator_seeds(seeds: &mut HashMap<String, u64>) {
    while seeds.len() > MAX_MANAGED_WORLD_GENERATOR_SEEDS {
        let Some(id) = seeds.keys().next().cloned() else {
            break;
        };
        seeds.remove(&id);
    }
}

/// `true` while every managed generator installed in this process used the
/// live world seed. `worldgen` builds a custom `Noise` dimension lazily from
/// its process-wide boot seed (`GEN_SEED`), so as long as no per-world seed has
/// moved that value, a world with no explicit `seed` is served correctly
/// without an eager install.
fn managed_generator_lazy_seed_is_live() -> bool {
    let live = managed_world_seed(None);
    managed_world_generator_seeds()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .all(|seed| *seed == live)
}

/// Install a managed world's noise generator with that world's own seed.
///
/// `worldgen` keeps one lazily-used boot seed for custom `Noise` dimensions
/// (`GEN_SEED`), so a per-world seed has to be installed explicitly at the
/// owning seam (`worldgen::init_dim`) before the dimension is streamed. Called
/// when a player enters the world; `Flat`/`Void` worlds carry no noise field
/// and skip it, and a world with no explicit seed skips it while the lazy seed
/// is still the live world seed. The install is memoized per world id, so
/// re-entering a world does not rebuild its generator.
fn ensure_managed_world_generator(
    id: &str,
    generator: WorldGenerator,
    configured_seed: Option<u64>,
) -> Result<(), String> {
    if !generator.has_noise_generator() {
        return Ok(());
    }
    let seed = managed_world_seed(configured_seed);
    {
        let installed = managed_world_generator_seeds()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if installed.get(id) == Some(&seed) {
            return Ok(());
        }
    }
    if configured_seed.is_none() && managed_generator_lazy_seed_is_live() {
        return Ok(());
    }
    let Some(dim) = DimId::parse_dimension_id(&format!("megu:{id}")) else {
        return Err(format!("Dimension megu:{id} is not registered"));
    };
    if !worldgen::init_dim(dim, seed, name_to_state) {
        return Err(format!(
            "could not install the {} generator for megu:{id} with seed {seed}",
            generator.name()
        ));
    }
    {
        let mut seeds = managed_world_generator_seeds()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        seeds.insert(id.to_owned(), seed);
        bound_managed_world_generator_seeds(&mut seeds);
    }
    eprintln!(
        "[world] installed {} generator for megu:{id} with seed {seed}",
        generator.name()
    );
    Ok(())
}

fn managed_world_spawn(ctx: &CmdCtx) -> [f64; 3] {
    [ctx.x, ctx.y, ctx.z]
}

/// One `/world list` row snapshotted out of the registry lock, because
/// `effective_pvp_enabled` takes the same lock and formatting under it would
/// deadlock: `(id, generator, seed, default gamemode, spawn)`.
type ManagedWorldRow = (String, WorldGenerator, Option<u64>, WorldGameMode, [f64; 3]);

/// `/world list|create <name> [overworld|flat|void|nether|end]|tp <name>|setspawn [<name>]`
/// — the `[[worlds]]` managed-world surface, level 2 (gamemaster) like every
/// other world-mutating cheat.
fn run_world_command(ctx: &CmdCtx, args: &[&str]) -> String {
    match args {
        ["list"] => {
            // Snapshot the rows first: `effective_pvp_enabled` takes the same
            // registry lock, so formatting under it would deadlock.
            let rows: Vec<ManagedWorldRow> = {
                let worlds = managed_worlds().lock().unwrap_or_else(|e| e.into_inner());
                worlds
                    .iter()
                    .map(|w| {
                        (w.id.clone(), w.generator, w.seed, w.default_gamemode, w.spawn)
                    })
                    .collect()
            };
            if rows.is_empty() {
                return "No managed worlds".into();
            }
            let list = rows
                .iter()
                .map(|(id, generator, seed, gamemode, spawn)| {
                    format!(
                        "{id} ({}, seed {}, {}, pvp {}, spawn {:.1} {:.1} {:.1})",
                        generator.name(),
                        seed.map_or_else(|| "world".to_owned(), |seed| seed.to_string()),
                        gamemode.name(),
                        if effective_pvp_enabled(&format!("megu:{id}")) {
                            "on"
                        } else {
                            "off"
                        },
                        spawn[0],
                        spawn[1],
                        spawn[2]
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("Managed worlds ({}): {list}", rows.len())
        }
        ["create", name] | ["create", name, _] => {
            if !valid_directory_name(name) {
                return format!("invalid world name {name:?}");
            }
            let requested = args.get(2).copied().unwrap_or("overworld");
            let Some(generator) = WorldGenerator::parse(requested) else {
                return format!(
                    "unknown generator {requested:?}; expected {WORLD_GENERATOR_USAGE}"
                );
            };
            if let Err(e) = register_managed_world_dimension(name, generator) {
                return e;
            }
            let world = ManagedWorld {
                id: name.to_string(),
                generator,
                // No explicit seed/pvp on `/world create`: both follow the live
                // global setting until the operator edits the config row.
                seed: None,
                pvp: None,
                default_gamemode: WorldGameMode::Survival,
                spawn: [0.5, 64.0, 0.5],
            };
            match managed_worlds()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .add(world)
            {
                Ok(()) => format!("Created world {name} ({})", generator.name()),
                Err(e) => e,
            }
        }
        ["tp", name] => {
            let world = {
                let worlds = managed_worlds().lock().unwrap_or_else(|e| e.into_inner());
                worlds.get(name).map(|w| {
                    (
                        w.id.clone(),
                        w.generator,
                        w.spawn,
                        w.seed,
                        w.default_gamemode,
                    )
                })
            };
            let Some((id, generator, spawn, configured_seed, gamemode)) = world else {
                return format!("Unknown world: {name}");
            };
            if let Err(e) = register_managed_world_dimension(&id, generator) {
                return e;
            }
            let Some(client) = ctx.me.as_ref() else {
                return "A player is required for /world tp".into();
            };
            let Some(dim) = DimId::parse_dimension_id(&format!("megu:{id}")) else {
                return format!("Dimension megu:{id} is not registered");
            };
            // The world's own seed (or the live world seed) is installed
            // before any chunk of the dimension is streamed.
            if let Err(e) = ensure_managed_world_generator(&id, generator, configured_seed) {
                return e;
            }
            // `GameType` is part of entering a managed world: the spawn packet
            // below carries it, so it must be set before the dimension switch.
            apply_player_gamemode(client, gamemode.vanilla_id());
            let view = (*client.view.lock().unwrap_or_else(|e| e.into_inner()))
                .clamp(2, live_view_distance());
            switch_client_dimension(client, dim, (spawn[0], spawn[1], spawn[2], 0.0, 0.0), view);
            format!(
                "Teleported to world {id} ({}, {})",
                generator.name(),
                gamemode.name()
            )
        }
        ["setspawn"] | ["setspawn", _] => {
            // Without a name the managed world the caller stands in wins;
            // console execution needs the explicit form.
            let id: Option<String> = match args.get(1) {
                Some(name) => Some(name.to_string()),
                None => ctx.me.as_ref().and_then(|client| {
                    let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
                    let managed = managed_worlds().lock().unwrap_or_else(|e| e.into_inner());
                    let found = managed
                        .iter()
                        .find(|w| DimId::parse_dimension_id(&format!("megu:{}", w.id)) == Some(dim))
                        .map(|w| w.id.clone());
                    found
                }),
            };
            let Some(id) = id else {
                return "usage: /world setspawn <name>".into();
            };
            let mut worlds = managed_worlds().lock().unwrap_or_else(|e| e.into_inner());
            let Some(world) = worlds.worlds.get_mut(&id) else {
                return format!("Unknown world: {id}");
            };
            world.spawn = managed_world_spawn(ctx);
            format!(
                "Set spawn of {id} to {:.1} {:.1} {:.1}",
                world.spawn[0], world.spawn[1], world.spawn[2]
            )
        }
        _ => format!(
            "usage: /world list | create <name> [{WORLD_GENERATOR_USAGE}] | tp <name> | setspawn [<name>]"
        ),
    }
}

fn run_command_ctx(ctx: &CmdCtx, msg: &str, s: &mut Option<&Client>) -> String {
    let me = ctx.me.as_ref();
    let Some(input) = msg.strip_prefix('/') else { return "Expected a command starting with /".into() };
    let first_word = input.split_whitespace().next().unwrap_or("");
    let tokens = if matches!(first_word, "say" | "execute") {
        // `say`/`execute` re-join their arguments anyway, and greedy vanilla
        // text may carry an unmatched quote the strict tokenizer would reject.
        input.split_whitespace().map(str::to_owned).collect()
    } else {
        match split_command_args(input) {
            Ok(tokens) => tokens,
            Err(error) => return format!("Invalid command: {error}"),
        }
    };
    let cmd = tokens.first().map(String::as_str).unwrap_or("");
    let args: Vec<&str> = tokens.iter().skip(1).map(String::as_str).collect();
    // Vanilla `CommandSourceStack.hasPermission`: the console runs at level 4,
    // players at their ops.json level. `command_allowed_for_player` keeps the
    // argument-aware level-0 exceptions (e.g. `/time query`) on top.
    let level = command_permission_level(me);
    // A Survival Moderator (the zero-cheat roster `/megu mod` manages) carries
    // the allowlist grant on top of their Vanilla level: `/kick`, `/ban`,
    // read-only `/megu audit|status` — while every admin and cheat command
    // stays refused.
    let survival_mod = me.is_some_and(|client| {
        survival_mods()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&client.name.to_ascii_lowercase())
    });
    let survival_mod_allowed = survival_mod
        && !command_allowed_for_source(cmd, level)
        && survival_mod_allows_command(input);
    let random_reset_denied =
        cmd == "random" && args.first().copied() == Some("reset") && level < 2;
    if random_reset_denied
        || (!command_allowed_for_source(cmd, level)
            && !command_allowed_for_player(cmd, &args)
            && !mod_command_permitted(cmd, level)
            && !survival_mod_allowed)
    {
        let reply = "You do not have permission to run that command";
        if let Some(client) = s {
            let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat(reply));
        }
        return reply.into();
    }
    // `logAdminCommands` echoes player-issued operator commands to the server
    // console. Public (level-0) commands and non-player sources — console,
    // command blocks — never log.
    if level >= 1 && !command_allowed_at_level(cmd, 0) && gr_log_admin_commands() {
        if let Some(player) = me {
            log_admin_command(&player.name, input);
        }
    }
    #[cfg(feature = "neoforge-events")]
    let mod_command = java_compat::NEOFORGE.get().filter(|runtime| {
        runtime.commands.binary_search_by(|name| name.as_str().cmp(cmd)).is_ok()
    });
    #[cfg(feature = "neoforge-events")]
    if let Some(runtime) = mod_command {
        let reply = if !args.is_empty() {
            format!("usage: /{cmd}")
        } else {
            run_neoforge_command(runtime, ctx, cmd).unwrap_or_else(|error| {
                eprintln!("[mod-compatibility] NeoForge command {cmd}: {error}");
                format!("NeoForge command failed: {cmd}")
            })
        };
        if !reply.is_empty() {
            if let Some(client) = s {
                let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat(&reply));
            }
        }
        return reply;
    }
    // Lane W-BRIG: live parse-and-validate through the registered Brigadier tree —
    // the same tree the client tab-completes against — using the caller's op level.
    // A parse failure still falls through to the handwritten dispatcher, which stays
    // authoritative for the argument grammar the advertised tree only approximates (and
    // for the console-only `status` literal). A genuinely unknown root additionally shows
    // the connected player the vanilla `<--[HERE]` context.
    let parsed_brigadier = live_brigadier_tree().parse_command_for_level(input, level);
    if let Err(error) = &parsed_brigadier {
        if error.kind() == brigadier::BrigadierErrorKind::UnknownRoot {
            if let (Some(client), Some(context)) = (*s, error.context()) {
                let _ = send_packet(
                    &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x6c,
                    system_chat(&context),
                );
            }
        }
    }
    let mod_outcome = parsed_brigadier
        .as_ref()
        .ok()
        .and_then(|parsed| run_custom_mod_command(ctx, parsed, level));
    let reply = match mod_outcome {
        Some(outcome) => {
            // The handler's own exit code is the result `/execute store result`
            // records — the mod bridge already carries it typed, so it never
            // has to be recovered from the reply text.
            record_command_result(outcome.result);
            outcome.message
        }
        // Console/RCON-only diagnostic (Vanilla has no `status` literal, so it
        // deliberately never enters `command_tree_at_level` — player tab
        // completion stays 100% Vanilla). Only the console source reaches this
        // arm: `me.is_none()` is not the test, because a command block and the
        // entity `/execute as` selected have no player executor either and must
        // not inherit the console's diagnostic. They get the same
        // unknown-command reply a player who types the word gets.
        None if cmd == "status" && command_source_is_console(ctx) => {
            // RCON carries the reply in its response frame; the stdin console
            // sees it via the shared `[cmd]` echo below.
            format_operator_status(&operator_health_snapshot())
        }
        None => match cmd {
        "execute" => run_execute(ctx, &args, s),
        "time" => {
            if args.first() == Some(&"add") {
                if let Some(ticks) = args.get(1).and_then(|n| time_argument_ticks(n)) {
                    let current = WORLD_TIME.load(Ordering::Relaxed);
                    let updated = add_world_time(current, ticks);
                    WORLD_TIME.store(updated, Ordering::Relaxed);
                    broadcast_world_time();
                    record_command_result(updated.min(i32::MAX as u64) as i32);
                    command_feedback_translate(
                        "commands.time.set",
                        vec![ExecTag::String(NbtString::text(&updated.to_string()))],
                    );
                    format!("Set the time to {}", updated)
                } else {
                    "usage: /time add <ticks>".into()
                }
            } else if args.first() == Some(&"set") {
                let raw = args.get(1).copied().unwrap_or("");
                let v = match raw {
                    "day" => 1000,
                    "night" => 13000,
                    "noon" => 6000,
                    "midnight" => 18000,
                    n => match time_argument_ticks(n) {
                        Some(ticks) if ticks >= 0 => ticks as u64,
                        _ => return format!("Invalid time '{n}'"),
                    },
                };
                WORLD_TIME.store(v, Ordering::Relaxed);
                broadcast_world_time();
                record_command_result(v.min(i32::MAX as u64) as i32);
                command_feedback_translate(
                    "commands.time.set",
                    vec![ExecTag::String(NbtString::text(&v.to_string()))],
                );
                format!("Set time to {}", v)
            } else if matches!(args.first().copied(), Some("query") | Some("get")) {
                // Vanilla reports the queried value as the command's result, so
                // `/execute store result` records it rather than a bare 1.
                let unit = args.get(1).copied().unwrap_or("daytime");
                let now = WORLD_TIME.load(Ordering::Relaxed);
                let value = match unit {
                    "daytime" => now % 24000,
                    "day" => now / 24000,
                    _ => now,
                };
                record_command_result(value.min(i32::MAX as u64) as i32);
                command_feedback_translate(
                    "commands.time.query",
                    vec![ExecTag::String(NbtString::text(&value.to_string()))],
                );
                match unit {
                    "daytime" => format!("The time is {}", value),
                    "day" => format!("The day is {}", value),
                    _ => format!("The gametime is {}", value),
                }
            } else { "usage: /time add <ticks> | set <n|day|night> | query daytime|gametime|day".into() }
        }
        "difficulty" => {
            match args.first().copied().unwrap_or("") {
                "peaceful" | "easy" | "normal" | "hard" => {
                    let (d, label) = match args[0] {
                        "peaceful" => (0u8, "Peaceful"),
                        "easy" => (1, "Easy"),
                        "hard" => (3, "Hard"),
                        _ => (2, "Normal"),
                    };
                    if DIFFICULTY.load(Ordering::Relaxed) == d {
                        command_feedback_translate(
                            "commands.difficulty.failure",
                            vec![ExecTag::String(NbtString::text(label))],
                        );
                        return format!("The difficulty did not change; it is already set to {label}");
                    }
                    set_difficulty(d);
                    record_command_result(i32::from(d));
                    command_feedback_translate(
                        "commands.difficulty.success",
                        vec![ExecTag::String(NbtString::text(label))],
                    );
                    format!("The difficulty has been set to {label}")
                }
                "" => {
                    let cur = DIFFICULTY.load(Ordering::Relaxed);
                    record_command_result(i32::from(cur));
                    let label = ["Peaceful", "Easy", "Normal", "Hard"]
                        .get(cur as usize)
                        .copied()
                        .unwrap_or("Peaceful");
                    command_feedback_translate(
                        "commands.difficulty.query",
                        vec![ExecTag::String(NbtString::text(label))],
                    );
                    format!("The difficulty is {label}")
                }
                _ => "usage: /difficulty [peaceful|easy|normal|hard]".into(),
            }
        }
        "save-off" => {
            let was_enabled = AUTOSAVE_ENABLED.swap(false, Ordering::Relaxed);
            if was_enabled { "Automatic saving is now disabled".into() }
            else { "Automatic saving is already disabled".into() }
        }
        "save-on" => {
            let was_enabled = AUTOSAVE_ENABLED.swap(true, Ordering::Relaxed);
            if was_enabled { "Automatic saving is already enabled".into() }
            else { "Automatic saving is now enabled".into() }
        }
        "defaultgamemode" => {
            let (mode, value) = match args.first().copied().unwrap_or("") {
                "survival" | "0" => ("survival", 0),
                "creative" | "1" => ("creative", 1),
                "adventure" | "2" => ("adventure", 2),
                "spectator" | "3" => ("spectator", 3),
                _ => return "usage: /defaultgamemode survival|creative|adventure|spectator".into(),
            };
            default_game_mode(); // Load the configured default before applying this live override.
            DEFAULT_GAME_MODE.store(value, Ordering::Relaxed);
            format!("The default game mode is now {mode}")
        }
        "help" | "?" if !args.is_empty() => {
            // /help <command>: exact usage for commands the caller may run,
            // Vanilla's "Unknown command or insufficient permissions" otherwise.
            let name = args[0]
                .trim_start_matches('/')
                .rsplit(':')
                .next()
                .unwrap_or("");
            if name.is_empty() || !command_allowed_for_source(name, level) {
                "Unknown command or insufficient permissions".into()
            } else {
                let usage = command_usage(name);
                if usage == "Unknown command or insufficient permissions" {
                    usage
                } else {
                    record_command_result(1);
                    format!(
                        "Help: {}",
                        usage
                            .trim_start_matches("usage: ")
                            .trim_start_matches("Usage: ")
                    )
                }
            }
        }
        "help" | "?" => {
            let names = command_tree_at_level(level).children().into_iter()
                .map(|node| node.name().to_owned()).collect::<Vec<_>>();
            record_command_result(names.len() as i32);
            format!("commands: {}", names.join(" "))
        }
        "spawnpoint" => {
            if !matches!(args.len(), 0 | 1 | 3..=5) {
                return command_usage(cmd);
            }
            let (nm, xyz): (String, &[&str]) = if args.len() >= 4 {
                (args[0].to_string(), &args[1..])
            } else if args.len() >= 3 { (ctx.me.as_ref().map(|c| c.name.clone()).unwrap_or_default(), &args[0..]) }
              else { (args.first().copied().unwrap_or("").to_string(), &args[0..0]) };
            let targets: Vec<Arc<Client>> = if nm.is_empty() {
                ctx.me.clone().into_iter().collect()
            } else if nm.starts_with('@') {
                let cls = client_snapshot();
                resolve_selector_in(ctx, &nm)
                    .into_iter()
                    .filter_map(|eid| eid.parse::<i32>().ok())
                    .filter_map(|id| cls.iter().find(|c| c.eid == id).cloned())
                    .collect()
            } else {
                clients()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|c| c.name == nm)
                    .cloned()
                    .into_iter()
                    .collect()
            };
            if targets.is_empty() {
                format!("unknown player '{nm}'")
            } else {
                let Some(yaw) = spawn_yaw(xyz.get(3).copied(), me) else {
                    return "Invalid spawn angle".into();
                };
                let dim = cmd_dim(ctx);
                let mut last_msg = String::new();
                for c in &targets {
                    let (x, y, z) = if xyz.len() >= 3 {
                        (
                            coord(xyz[0], ctx.x).floor(),
                            coord(xyz[1], ctx.y).floor(),
                            coord(xyz[2], ctx.z).floor(),
                        )
                    } else {
                        let p = c.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (p.0.floor(), p.1.floor(), p.2.floor())
                    };
                    *c.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some((x, y, z, yaw));
                    *c.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
                    {
                        let inventory = c.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let mut snapshot = PlayerSave::capture(c, client_dim_pos(c), &inventory);
                        snapshot.respawn = Some(SpawnTarget {
                            kind: SpawnTargetKind::Legacy,
                            dim,
                            position: (x, y, z),
                            angle: yaw,
                            forced: true,
                        });
                        saved_players()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(c.uuid, snapshot);
                    }
                    last_msg = format!("Set spawn point to {x}, {y}, {z} facing {yaw} for {}", c.name);
                    if targets.len() == 1 {
                        command_feedback_translate(
                            "commands.spawnpoint.success.single",
                            vec![
                                ExecTag::String(NbtString::text(&x.to_string())),
                                ExecTag::String(NbtString::text(&y.to_string())),
                                ExecTag::String(NbtString::text(&z.to_string())),
                                ExecTag::String(NbtString::text(&yaw.to_string())),
                                ExecTag::String(NbtString::text(dim.dimension_id())),
                                ExecTag::String(NbtString::text(&c.name)),
                            ],
                        );
                    }
                }
                if targets.len() > 1 {
                    let (x, y, z) = if xyz.len() >= 3 {
                        (
                            coord(xyz[0], ctx.x).floor(),
                            coord(xyz[1], ctx.y).floor(),
                            coord(xyz[2], ctx.z).floor(),
                        )
                    } else {
                        (ctx.x.floor(), ctx.y.floor(), ctx.z.floor())
                    };
                    command_feedback_translate(
                        "commands.spawnpoint.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(&x.to_string())),
                            ExecTag::String(NbtString::text(&y.to_string())),
                            ExecTag::String(NbtString::text(&z.to_string())),
                            ExecTag::String(NbtString::text(&yaw.to_string())),
                            ExecTag::String(NbtString::text(dim.dimension_id())),
                            ExecTag::String(NbtString::text(&targets.len().to_string())),
                        ],
                    );
                }
                record_command_result(targets.len() as i32);
                last_msg
            }
        }
        "setworldspawn" => {
            if cmd_dim(ctx) != DimId::Overworld {
                return "World spawn can only be set in the Overworld".into();
            }
            if !matches!(args.len(), 0 | 3 | 4) {
                return command_usage(cmd);
            }
            let (x, y, z) = if args.len() >= 3 {
                (coord(args[0], ctx.x), coord(args[1], ctx.y), coord(args[2], ctx.z))
            } else { (ctx.x, ctx.y, ctx.z) };
            let Some(yaw) = spawn_yaw(args.get(3).copied(), me) else {
                return "Invalid spawn angle".into();
            };
            let spawn = (x, y, z, yaw);
            *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()) = spawn;
            fanout_in(
                &client_snapshot(),
                |player| *player.dim.lock().unwrap_or_else(|e| e.into_inner()) == DimId::Overworld,
                |_| (0x56, spawn_position_packet(spawn)),
            );
            command_feedback_translate(
                "commands.setworldspawn.success",
                vec![
                    ExecTag::String(NbtString::text(&x.to_string())),
                    ExecTag::String(NbtString::text(&y.to_string())),
                    ExecTag::String(NbtString::text(&z.to_string())),
                    ExecTag::String(NbtString::text(&yaw.to_string())),
                ],
            );
            format!("Set the world spawn point to {x}, {y}, {z} facing {yaw}")
        }
        "op" | "deop" => match args.as_slice() {
            [name] if valid_player_name(name) => {
                match set_operator(std::path::Path::new(OPS_FILE), name, cmd == "op") {
                    Ok(true) => {
                        for client in client_snapshot().iter().filter(|c| c.name.eq_ignore_ascii_case(name)) {
                            update_client_commands(client);
                        }
                        if cmd == "op" { format!("Made {name} a server operator") }
                        else { format!("Made {name} no longer a server operator") }
                    }
                    Ok(false) if cmd == "op" => format!("{name} is already a server operator"),
                    Ok(false) => format!("{name} is not a server operator"),
                    Err(error) => format!("Could not save {OPS_FILE}: {error}"),
                }
            }
            _ => format!("usage: /{cmd} <player>"),
        },
        "reload" if args.is_empty() => {
            match reload_datapacks(std::path::Path::new(DATAPACK_DIRECTORY), None, true) {
                Ok(count) => {
                    // Naturally refresh [anticheat] from server.toml (if present) and
                    // auto-hidden #c:ores / #forge:ores / #c:chests tags on vanilla /reload.
                    ac_reload_quiet();
                    refresh_hidden_tags_from_datapacks(std::path::Path::new(DATAPACK_DIRECTORY));
                    let ops = load_operators(std::path::Path::new(OPS_FILE));
                    for client in client_snapshot() {
                        update_client_commands(&client);
                    }
                    match ops {
                        Ok(()) => format!("Reloading! ({count} pack(s))"),
                        Err(error) => format!("Reloading! ({count} pack(s)); could not load {OPS_FILE}: {error}"),
                    }
                }
                Err(error) => error,
            }
        }
        "reload" => "usage: /reload".into(),
        "tp" | "teleport" => run_teleport_command(ctx, &args, me),
        "say" => {
            let line = format!("[Server] {}", args.join(" "));
            let pl = system_chat(&line);
            broadcast_packet(-1, 0x6c, &pl);
            return String::new();
        }
        "me" => {
            if args.is_empty() {
                return "usage: /me <action>".into();
            }
            let sender = me.map(|client| client.name.as_str()).unwrap_or("Server");
            let payload = system_chat(&format!("* {sender} {}", args.join(" ")));
            broadcast_packet(-1, 0x6c, &payload);
            return String::new();
        }
        "msg" | "tell" | "w" => {
            let Some((target_name, words)) = args.split_first() else {
                return "usage: /msg <player> <message>".into();
            };
            if words.is_empty() {
                return "usage: /msg <player> <message>".into();
            }
            let target = client_snapshot()
                .into_iter()
                .find(|client| client.name.eq_ignore_ascii_case(target_name));
            let Some(target) = target else {
                return format!("That player does not exist: {target_name}");
            };
            let sender = me.map(|client| client.name.as_str()).unwrap_or("Server");
            let text = words.join(" ");
            let target_message = system_chat(&format!("{sender} whispers to you: {text}"));
            let _ = send_packet(&mut target.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, target_message);
            let reply = format!("You whisper to {}: {}", target.name, text);
            if let Some(client) = *s {
                let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat(&reply));
            }
            return String::new();
        }
        "kill" => {
            let mut killed = 0;
            let targets = match args.first() {
                Some(sel) if sel.starts_with('@') => resolve_selector_in(ctx, sel),
                Some(nm) => clients().lock().unwrap_or_else(|e| e.into_inner()).iter()
                    .find(|c| c.name == *nm).map(|c| vec![c.eid.to_string()])
                    .unwrap_or_default(),
                _ => me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(),
            };
            for t in targets {
                if let Some(eid) = t.strip_prefix("m:").and_then(|e| e.parse::<i32>().ok()) {
                    let info = mobs().lock().unwrap_or_else(|e| e.into_inner()).iter()
                        .find(|m| m.eid == eid)
                        .map(|m| (m.etype, *m.pos.lock().unwrap_or_else(|e| e.into_inner())));
                    if let Some((et, (mx, my, mz, ..))) = info { kill_mob_memory_credit(eid, et, mx, my, mz); }
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("d:").and_then(|e| e.parse::<i32>().ok()) {
                    drops().lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("t:").and_then(|e| e.parse::<i32>().ok()) {
                    primed().lock().unwrap_or_else(|e| e.into_inner()).retain(|t2| t2.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("a:").and_then(|e| e.parse::<i32>().ok()) {
                    arrows().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("p:").and_then(|e| e.parse::<i32>().ok()) {
                    pearls().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("b:").and_then(|e| e.parse::<i32>().ok()) {
                    bobbers().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("x:").and_then(|e| e.parse::<i32>().ok()) {
                    xps().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("f:").and_then(|e| e.parse::<i32>().ok()) {
                    fireworks().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    clear_entity_dim(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("s:").and_then(|e| e.parse::<i32>().ok()) {
                    snowballs().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    clear_entity_dim(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("y:").and_then(|e| e.parse::<i32>().ok()) {
                    eyes().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("c:").and_then(|e| e.parse::<i32>().ok()) {
                    live_potion_clouds().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    clear_entity_dim(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("o:").and_then(|e| e.parse::<i32>().ok()) {
                    live_potion_projectiles().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    clear_entity_dim(eid);
                    killed += 1;
                } else if let Some(eid) = t.strip_prefix("l:").and_then(|e| e.parse::<i32>().ok()) {
                    live_mob_projectiles().lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.eid != eid);
                    broadcast_seen_destroy(eid);
                    clear_entity_dim(eid);
                    killed += 1;
                } else if let Ok(eid) = t.parse::<i32>() {
                    let cls: Vec<Arc<Client>> = client_snapshot();
                    if let Some(c) = cls.iter().find(|c| c.eid == eid) {
                        c.generic_kill_pending.store(true, Ordering::SeqCst);
                        if live_typed_damage(c, f32::MAX, "generic_kill")
                            .is_some_and(|hp| hp <= 0.0)
                        {
                            drop_player_items_on_death(c);
                        }
                        killed += 1;
                    } else if remove_non_mob_entity_by_eid(eid) {
                        killed += 1;
                    }
                }
            }
            if args.first().copied() == Some("@e") {
                killed += sweep_remaining_non_mob_entities();
            }
            if killed == 0 {
                return "No entity was found".into();
            }
            record_command_result(killed);
            if killed == 1 {
                command_feedback_translate(
                    "commands.kill.success.single",
                    vec![ExecTag::String(NbtString::text(
                        args.first().copied().unwrap_or("entity"),
                    ))],
                );
            } else if killed > 1 {
                command_feedback_translate(
                    "commands.kill.success.multiple",
                    vec![ExecTag::String(NbtString::text(&killed.to_string()))],
                );
            }
            format!("Killed {}", killed)
        }
        "gamemode" => {
            let gm = args.first().copied().unwrap_or("");
            let Some(mode) = parse_game_mode(gm) else {
                return "usage: /gamemode survival|creative|adventure|spectator [player]".into();
            };
            // optional second arg: selector (`@a`, `@p`, `@s`, ...), player name, or actor
            if args.len() >= 2 && args[1].starts_with('@') {
                let target_ids = resolve_selector_in(ctx, args[1]);
                let cls = client_snapshot();
                let mut updated = 0i32;
                let mut last_name = String::new();
                for tid in &target_ids {
                    if let Some(c) = cls.iter().find(|c| c.eid.to_string() == *tid) {
                        if *c.gm.lock().unwrap_or_else(|e| e.into_inner()) != mode {
                            apply_player_gamemode(c, mode);
                            last_name = c.name.clone();
                            updated += 1;
                        }
                    }
                }
                record_command_result(updated);
                if updated == 1 {
                    if me.is_some_and(|m| m.name == last_name) {
                        command_feedback_translate(
                            "commands.gamemode.success.self",
                            vec![ExecTag::String(NbtString::text(gm))],
                        );
                    } else {
                        command_feedback_translate(
                            "commands.gamemode.success.other",
                            vec![
                                ExecTag::String(NbtString::text(&last_name)),
                                ExecTag::String(NbtString::text(gm)),
                            ],
                        );
                    }
                }
                if target_ids.is_empty() {
                    return "No player found".into();
                }
                return match updated {
                    0 => format!("Nothing changed. Game mode is already {gm}"),
                    1 => format!("Set {}'s gamemode to {}", last_name, gm),
                    n => format!("Set gamemode to {} for {} player(s)", gm, n),
                };
            }
            let target: Option<Arc<Client>> = if args.len() >= 2 {
                if actors().lock().unwrap_or_else(|e| e.into_inner()).contains_key(args[1]) {
                    record_command_result(1);
                    return format!("Set gamemode of {} to {}", args[1], args[0])
                }
                match clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.name == args[1]).cloned() {
                    Some(c) => Some(c),
                    None => return format!("unknown player '{}'", args[1]),
                }
            } else { me.cloned() };
            match target {
                Some(c) => {
                    if *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == mode {
                        record_command_result(0);
                        return format!("Game mode is already {gm}");
                    }
                    apply_player_gamemode(&c, mode);
                    record_command_result(1);
                    if me.is_some_and(|m| m.eid == c.eid) {
                        command_feedback_translate(
                            "commands.gamemode.success.self",
                            vec![ExecTag::String(NbtString::text(gm))],
                        );
                    } else {
                        command_feedback_translate(
                            "commands.gamemode.success.other",
                            vec![
                                ExecTag::String(NbtString::text(&c.name)),
                                ExecTag::String(NbtString::text(gm)),
                            ],
                        );
                    }
                    format!("Set {}'s gamemode to {}", c.name, gm)
                }
                None => "player only".into(),
            }
        }
        "save-all" | "save" => {
            // Flush any queued autosave first so an older pending snapshot
            // cannot be written over this one.
            shutdown_world_save();
            "Saved the world".into()
        }
        "kick" => {
            let Some(target_name) = args.first() else {
                return "usage: /kick <player> [reason]".into();
            };
            let target = client_snapshot()
                .into_iter()
                .find(|client| client.name.eq_ignore_ascii_case(target_name));
            let Some(target) = target else {
                return format!("That player does not exist: {target_name}");
            };
            let reason = if args.len() > 1 {
                args[1..].join(" ")
            } else {
                "Kicked by an operator.".to_owned()
            };
            let mut socket = target.sock.lock().unwrap_or_else(|e| e.into_inner());
            play_disconnect(&mut socket, &reason);
            let _ = socket.shutdown(std::net::Shutdown::Both);
            format!("Kicked {}: {}", target.name, reason)
        }
        "setidletimeout" => {
            let Some(minutes) = args.first().and_then(|value| value.parse::<u32>().ok()) else {
                return "usage: /setidletimeout <minutes>".into();
            };
            connection_limits::set_idle_timeout(Duration::from_secs(u64::from(minutes) * 60));
            format!("Set idle timeout to {minutes} minutes")
        }
        "stop" => {
            request_server_shutdown("Server closed", 0);
            "Stopping the server".into()
        }
        "restart" => run_restart_command(&args),
        "clear" => run_clear_command_v26(ctx, &args, me),
        "effect" => run_effect_command_parity(&args, me),
        "xp" | "experience" => run_experience_command_v26(&args, me),
        "setblock" => 'setblock: {
            if args.len() < 4 {
                break 'setblock "usage: /setblock x y z <block>[states][{nbt}] [destroy|keep|replace]".into();
            }
            let (x, y, z) = (coord(args[0], ctx.x) as i32, coord(args[1], ctx.y) as i32, coord(args[2], ctx.z) as i32);
            let dim = cmd_dim(ctx);
            if let Err(e) = check_modification_bounds(dim, (x, y, z)) {
                break 'setblock e;
            }
            // #97/#167 — the block arg may carry [states] plus a glued {snbt}
            // block-entity payload; a bare `{...}` token works the same way.
            let block_arg = args[3];
            let (block_name, mut nbt_text) = match block_arg.split_once('{') {
                Some((name, rest)) => (name, Some(format!("{{{rest}"))),
                None => (block_arg, None),
            };
            let mut mode_index = 4;
            if nbt_text.is_none() && args.get(4).is_some_and(|a| a.starts_with('{')) {
                nbt_text = Some(args[4].to_owned());
                mode_index = 5;
            }
            let mode = args.get(mode_index).copied().unwrap_or("replace");
            if args.len() > mode_index + 1 || !matches!(mode, "destroy" | "keep" | "replace") {
                return "usage: /setblock x y z <block>[states][{nbt}] [destroy|keep|replace]".into();
            }
            let nbt = match &nbt_text {
                Some(text) => {
                    let mut reader = brigadier::StringReader::new(text);
                    match execute_read_snbt(&mut reader, 0) {
                        Some(tag @ ExecTag::Compound(_)) if !reader.can_read() => Some(tag),
                        _ => return format!("Invalid block entity data '{text}'"),
                    }
                }
                None => None,
            };
            // Fail closed: an unresolved block id is an error, never silent air.
            let Some(st) = state_from_arg(block_name) else {
                return format!("Unknown block '{}'", block_name);
            };
            let old = block_at_dim(dim, x, y, z);
            let old_is_air = breg().map_or(old == COMMAND_AIR_STATE, |reg| reg.is_air(old));
            if mode == "keep" && !old_is_air {
                return "Could not set the block".into();
            }
            if mode == "replace" && old == st && nbt.is_none() {
                return "Could not set the block".into();
            }
            if mode == "destroy" && !old_is_air {
                set_block_dim(dim, x, y, z, COMMAND_AIR_STATE);
                // vanilla `destroyBlock`: `levelEvent(null, 2001, pos,
                // Block.getRawIdFromState(old))` — a local level event, so
                // `globalEvent=false` on the 64-block ring whatever
                // `globalSoundEvents` says — then the block's item drop under
                // doTileDrops.
                sync_local_world_event(dim, x, y, z, 2001, old as i32, -1);
                if GR_DO_TILE_DROPS.load(Ordering::Relaxed) != 0 {
                    let remaining = {
                        let ds = drops().lock().unwrap_or_else(|e| e.into_inner());
                        DROP_CAP.saturating_sub(ds.len())
                    };
                    let spawned: Vec<Drop> = block_destroy_drops(old)
                        .into_iter()
                        .take(remaining)
                        .map(|item| {
                            Drop {
                                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                                x: f64::from(x) + 0.5,
                                y: f64::from(y) + 0.5,
                                z: f64::from(z) + 0.5,
                                item,
                                cnt: 1,
                                comps: Vec::new(),
                                age: 0,
                                target: None,
                                thrower: None,
                            }
                            .world_scatter(dim)
                        })
                        .collect();
                    for drop in &spawned {
                        note_drop_dim(drop.eid, dim);
                    }
                    if !spawned.is_empty() {
                        drops()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend(spawned);
                    }
                }
            }
            let st = setblock_update_from_neighbour_shapes(dim, x, y, z, st);
            // Vanilla `SetBlockCommand` uses `setBlock(pos, state, 2)` (no
            // self-`neighborChanged`), so explicit `power`, `powered`, `triggered`,
            // and `ominous` state properties on these blocks are preserved rather
            // than immediately overwritten by a redstone or column pass.
            let preserve_self_redstone_state = crate::block_registry::breg().is_some_and(|reg| {
                let name = reg.name_of(st);
                reg.has_prop(name, "triggered")
                    || reg.has_prop(name, "ominous")
                    || matches!(
                        name,
                        "minecraft:daylight_detector"
                            | "minecraft:bubble_column"
                            | "minecraft:bell"
                            | "minecraft:lectern"
                    )
                    || reg.in_tag(st, "minecraft:doors")
                    || reg.in_tag(st, "minecraft:trapdoors")
            });
            let write_setblock = || {
                if preserve_self_redstone_state {
                    set_block_flight_dim(dim, x, y, z, st, None, false);
                    note_block_update_dim(dim, x, y, z, st);
                    if st != old {
                        notify_adjacent_observers_dim(dim, RsPos(x, y, z));
                    }
                    if crate::block_registry::breg()
                        .is_some_and(|reg| reg.name_of(st) == "minecraft:daylight_detector")
                    {
                        schedule_daylight_detector_tick(dim, RsPos(x, y, z), st);
                    }
                } else {
                    place_block_dim(dim, x, y, z, st);
                }
            };
            if mode != "destroy" {
                suppress_block_entity_spill_scope(write_setblock);
            } else {
                write_setblock();
            }
            // `BaseFireBlock.onPlace`: a fire write inside a complete obsidian
            // frame ignites the portal (spread/flint&steel take the same hook).
            if let Some(reg) = crate::block_registry::breg() {
                if reg.name_of(st) == "minecraft:fire" {
                    try_ignite_nether_portal(reg, dim, x, y, z);
                }
                if reg.behaviour_of(st) == crate::block_registry::B_FALLING {
                    schedule_block_tick_gt(dim, x, y, z, st, 2);
                }
                if let Some(lb) = leaf_block(reg, st) {
                    schedule_block_tick_gt(dim, x, y, z, lb, 1);
                } else if is_growing_plant_block_name(reg.name_of(st))
                    && !growing_plant_can_survive_dim(reg, dim, x, y, z, st)
                {
                    schedule_block_tick_gt(dim, x, y, z, st, 1);
                }
            }
            if old != st {
                clear_detached_nether_portal(dim, x, y, z);
            }
            // `place_block_dim` already queues the dirty cell via
            // `note_block_update_dim`; `apply_queued_block_updates` publishes a
            // single `block_update` (0x09) for a lone dirty cell in the column
            // to every chunk tracker, exactly like vanilla's
            // `PlayerChunk.broadcastChanges`. A direct broadcast here would
            // duplicate that packet on every client in range (measured: the
            // same update arrived twice per /setblock).
            // OPS-ADMIN-BUILTIN: every live block write lands in the bounded
            // audit ring so `/megu audit`/`/megu rollback` can answer who
            // changed what and when. Net transition old -> new; the destroy
            // mode's intermediate air write is part of the same edit.
            record_live_block_audit(
                dim,
                (x, y, z),
                &command_source_name(ctx),
                old,
                st,
                TICK.load(Ordering::Relaxed),
            );
            data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(dim, x, y, z));
            if let Some(tag) = nbt {
                setblock_attach_nbt(dim, x, y, z, tag);
            } else if let Some(reg) = breg() {
                if matches!(reg.name_of(st), "minecraft:beehive" | "minecraft:bee_nest") {
                    let honey_level = reg
                        .get_prop(st, "honey_level")
                        .and_then(|v| v.parse::<u8>().ok())
                        .unwrap_or(0)
                        .min(5);
                    lock_world_block_entities().insert(
                        (dim, x, y, z),
                        VanillaBlockEntity::Beehive(BeehiveState {
                            occupants: Vec::new(),
                            honey_level,
                        }),
                    );
                }
            }
            command_feedback_translate(
                "commands.setblock.success",
                vec![
                    ExecTag::String(NbtString::text(&x.to_string())),
                    ExecTag::String(NbtString::text(&y.to_string())),
                    ExecTag::String(NbtString::text(&z.to_string())),
                ],
            );
            format!("Set block at {} {} {} in {}", x, y, z, dim.dimension_id())
        }
        "summon" => {
            // /summon <entity> [<x> <y> <z>] [<nbt>] — coordinates default to
            // the executor position and a trailing {snbt} merges into the
            // fresh entity the way Vanilla's Entity#load does.
            let Some(raw_name) = args.first() else {
                return "usage: /summon <entity> [<x> <y> <z>] [<nbt>]".into();
            };
            let Some(etype) = name_to_etype(raw_name) else {
                return format!("Unknown entity {}", raw_name);
            };
            let rest = &args[1..];
            let (x, y, z, nbt_text) = match rest {
                [] => (ctx.x, ctx.y, ctx.z, None),
                [tag] if tag.starts_with('{') => (ctx.x, ctx.y, ctx.z, Some(*tag)),
                [a, b, c] => (
                    tp_axis(a, ctx.x, true),
                    tp_axis(b, ctx.y, false),
                    tp_axis(c, ctx.z, true),
                    None,
                ),
                [a, b, c, tag] if tag.starts_with('{') => (
                    tp_axis(a, ctx.x, true),
                    tp_axis(b, ctx.y, false),
                    tp_axis(c, ctx.z, true),
                    Some(*tag),
                ),
                _ => {
                    return "usage: /summon <entity> [<x> <y> <z>] [<nbt>]".into()
                }
            };
            if ![x, y, z].into_iter().all(f64::is_finite)
                || x.abs() >= 30_000_000.0 || z.abs() >= 30_000_000.0 || y.abs() > 30_000_000.0
            {
                return "Invalid summon position".into();
            }
            let nbt = match nbt_text {
                Some(text) => {
                    let mut reader = brigadier::StringReader::new(text);
                    match execute_read_snbt(&mut reader, 0) {
                        Some(tag @ ExecTag::Compound(_)) if !reader.can_read() => {
                            Some(tag)
                        }
                        _ => return format!("Invalid entity data '{text}'"),
                    }
                }
                None => None,
            };
            let dim = cmd_dim(ctx);
            if etype == 106 {
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                set_entity_dim(eid, dim);
                let fuse = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("fuse").or_else(|| tag.get("Fuse")))
                    .and_then(data_nbt_f64)
                    .map_or(TNT_FUSE_GT, |v| v.max(0.0) as u64);
                primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed { eid, x, y, z, left: server_ticks(fuse) as i32 });
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: "minecraft:tnt",
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            data_apply_entity_field(&entity, &name, value);
                        }
                    }
                }
            } else if entity_spec_by_id(etype)
                .is_some_and(|spec| spec.name == "minecraft:falling_block")
            {
                let block_name = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("BlockState"))
                    .and_then(|bs| bs.get("Name"))
                    .and_then(crate::nbt::Tag::string)
                    .and_then(|s| s.to_utf8().ok())
                    .unwrap_or_else(|| "minecraft:sand".to_owned());
                let st = breg()
                    .map(|reg| reg.state_of(&block_name, None))
                    .filter(|&s| s != 0)
                    .or_else(|| breg().map(|reg| reg.state_of("minecraft:sand", None)))
                    .unwrap_or(1);
                let time = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Time"))
                    .and_then(data_nbt_f64)
                    .map_or(0i32, |v| v as i32);
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                set_entity_dim(eid, dim);
                note_fall_start_y(eid, y);
                falling()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Fall {
                        eid,
                        x,
                        y,
                        z,
                        dy: 0.0,
                        state: st,
                        time,
                    });
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: "minecraft:falling_block",
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            data_apply_entity_field(&entity, &name, value);
                        }
                    }
                }
            } else if entity_spec_by_id(etype).is_some_and(|spec| spec.name == "minecraft:item") {
                let item_tag = nbt.as_ref().and_then(|tag| tag.get("Item"));
                let item_id = item_tag
                    .and_then(|it| it.get("id"))
                    .and_then(crate::nbt::Tag::string)
                    .and_then(|s| s.to_utf8().ok())
                    .and_then(|s| name_to_item(&s))
                    .or_else(|| name_to_item("minecraft:stone"))
                    .unwrap_or(1);
                let raw_cnt = item_tag
                    .and_then(|it| it.get("count").or_else(|| it.get("Count")))
                    .and_then(data_nbt_f64)
                    .map_or(1u32, |v| v.clamp(1.0, 99.0) as u32);
                let cnt = make_clamped_stack(item_id, raw_cnt, Vec::new()).1;
                let mut age = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Age"))
                    .and_then(data_nbt_f64)
                    .map_or(0i32, |v| v as i32);
                if nbt
                    .as_ref()
                    .and_then(|tag| tag.get("PickupDelay"))
                    .and_then(data_nbt_f64)
                    .is_some_and(|delay| delay <= 0.0)
                {
                    age = age.max(server_ticks(PICKUP_DELAY_GT) as i32);
                }
                let eid = drop_spawn_in_dim(
                    dim,
                    DropSpawn {
                        x,
                        y,
                        z,
                        item: item_id,
                        cnt,
                        comps: Vec::new(),
                        age,
                        target: None,
                        thrower: None,
                    },
                );
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: "minecraft:item",
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            if name == "Tags" {
                                data_apply_entity_field(&entity, &name, value);
                            }
                        }
                    }
                }
            } else if entity_spec_by_id(etype)
                .is_some_and(|spec| spec.name == "minecraft:experience_orb")
            {
                let value = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Value"))
                    .and_then(data_nbt_f64)
                    .map_or(1i32, |v| (v as i32).max(1));
                let count = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Count"))
                    .and_then(data_nbt_f64)
                    .map_or(1i32, |v| (v as i32).max(1));
                let age = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Age"))
                    .and_then(data_nbt_f64)
                    .map_or(0i32, |v| v as i32);
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                let total_val = value.saturating_mul(count).clamp(1, i16::MAX as i32) as i16;
                xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
                    eid,
                    x,
                    y,
                    z,
                    val: total_val,
                    age,
                });
                xp_orb_model().lock().unwrap_or_else(|e| e.into_inner()).insert(
                    eid,
                    xp_orbs::XpOrb::from_saved(
                        eid,
                        [x, y, z],
                        value,
                        count,
                        age,
                        xp_orbs::SPAWN_HEALTH,
                    ),
                );
                set_entity_dim(eid, dim);
                broadcast_xp_orb_spawns_to_dim(
                    dim,
                    &[(eid, x, y, z, value.clamp(1, i16::MAX as i32) as i16)],
                );
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: "minecraft:experience_orb",
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            if name == "Tags" {
                                data_apply_entity_field(&entity, &name, value);
                            }
                        }
                    }
                }
            } else if let Some(arrow_kind) =
                entity_spec_by_id(etype).and_then(|spec| match spec.name {
                    "minecraft:arrow" => Some(0u8),
                    "minecraft:trident" => Some(1u8),
                    "minecraft:spectral_arrow" => Some(2u8),
                    _ => None,
                })
            {
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                let [dx, dy, dz] = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Motion"))
                    .and_then(data_nbt_vec3)
                    .unwrap_or([0.0, 0.0, 0.0]);
                let default_dmg = if arrow_kind == 1 { 8.0f32 } else { 2.0f32 };
                let dmg_base = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("damage"))
                    .and_then(data_nbt_f64)
                    .map_or(default_dmg, |v| v.clamp(0.0, 1000.0) as f32);
                let fire_ticks = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Fire"))
                    .and_then(data_nbt_f64)
                    .map_or(0i32, |v| (v as i32).max(0));
                let kind_name = match arrow_kind {
                    1 => "minecraft:trident",
                    2 => "minecraft:spectral_arrow",
                    _ => "minecraft:arrow",
                };
                let ret_item = name_to_item(kind_name).unwrap_or(0);
                arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
                    eid,
                    owner: -1,
                    x,
                    y,
                    z,
                    dx,
                    dy,
                    dz,
                    ttl: server_ticks(ARROW_TTL_GT) as i32,
                    dmg: dmg_base,
                    dmg_base,
                    fire: fire_ticks,
                    punch: 0,
                    kind: arrow_kind,
                    loy: 0,
                    ret_item,
                    ret_comps: Vec::new(),
                    pierce: 0,
                    last_hit: -1,
                    stuck: false,
                    crit: false,
                    shake: 0,
                    pickup: 1,
                });
                set_entity_dim(eid, dim);
                let sp = spawn_entity_pkt(eid, etype as u32, x, y, z, 0.0, 0.0, 0);
                broadcast_near(dim, x, y, z, -1, |_c| (0x01, sp.clone()));
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: kind_name,
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            data_apply_entity_field(&entity, &name, value);
                        }
                    }
                }
            } else if entity_spec_by_id(etype)
                .is_some_and(|spec| spec.name == "minecraft:potion")
            {
                let mut vel = [0.0f64; 3];
                if let Some(motion) = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Motion"))
                    .and_then(data_nbt_vec3)
                {
                    vel = motion;
                }
                let stack = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Item"))
                    .and_then(data_item_stack)
                    .unwrap_or_else(|| {
                        let id = name_to_item("minecraft:splash_potion").unwrap_or(0);
                        (id, 1, Vec::new())
                    });
                let contents = live_potion_contents(&stack).unwrap_or(LivePotionContents {
                    form: PotionForm::Splash,
                    kind: Some(PotionKind::Water),
                    custom_color: None,
                    custom_effects: Vec::new(),
                });
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                let projectile = LivePotionProjectile {
                    eid,
                    owner: -1,
                    dim,
                    lingering: contents.form == PotionForm::Lingering,
                    contents,
                    x,
                    y,
                    z,
                    dx: vel[0],
                    dy: vel[1],
                    dz: vel[2],
                    age: 0,
                };
                live_potion_projectiles()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(projectile);
                set_entity_dim(eid, dim);
                broadcast_simple_entity_spawn(dim, eid, "potion", [x, y, z], vel, 0);
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: "minecraft:potion",
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            data_apply_entity_field(&entity, &name, value);
                        }
                    }
                }
            } else if let Some((proj_kind, is_snowball)) = entity_spec_by_id(etype).and_then(|spec| match spec.name {
                "minecraft:fireball" => Some((MobProjectileKind::GhastFireball, false)),
                "minecraft:small_fireball" => Some((MobProjectileKind::SmallFireball, false)),
                "minecraft:snowball" => Some((MobProjectileKind::SmallFireball, true)),
                "minecraft:dragon_fireball" => Some((MobProjectileKind::DragonFireball, false)),
                "minecraft:wither_skull" => Some((MobProjectileKind::WitherSkull {
                    blue: nbt
                        .as_ref()
                        .and_then(|tag| tag.get("dangerous"))
                        .and_then(data_nbt_f64)
                        .is_some_and(|v| v != 0.0),
                }, false)),
                _ => None,
            }) {
                let mut vel = [0.0f64; 3];
                if let Some(motion) = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("Motion"))
                    .and_then(ExecTag::list)
                {
                    for (slot, item) in vel.iter_mut().zip(motion.iter()) {
                        if let Some(v) = data_nbt_f64(item) {
                            *slot = v;
                        }
                    }
                }
                if vel == [0.0; 3] {
                    if let Some(accel) = nbt
                        .as_ref()
                        .and_then(|tag| tag.get("acceleration_power"))
                        .and_then(ExecTag::list)
                    {
                        for (slot, item) in vel.iter_mut().zip(accel.iter()) {
                            if let Some(v) = data_nbt_f64(item) {
                                *slot = v;
                            }
                        }
                    }
                }
                let power = nbt
                    .as_ref()
                    .and_then(|tag| tag.get("ExplosionPower"))
                    .and_then(data_nbt_f64)
                    .map(|v| (v as f32).clamp(0.0, 127.0))
                    .unwrap_or(1.0);
                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                set_entity_dim(eid, dim);
                let projectile = LiveMobProjectile {
                    eid,
                    owner: -1,
                    dim,
                    snowball: is_snowball,
                    kind: proj_kind,
                    pos: [x, y, z],
                    velocity: vel,
                    power,
                    age: 0,
                };
                live_mob_projectiles()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(projectile);
                for (pid, packet) in live_mob_projectile_packets(projectile) {
                    if pid == 0x01 {
                        broadcast_entity_spawn_to_dim(dim, eid, &packet);
                    } else {
                        broadcast_seen_packet(eid, pid, &packet);
                    }
                }
                if let Some(ExecTag::Compound(fields)) = &nbt {
                    let entity = ExecuteEntity::Other {
                        id: eid,
                        kind: entity_spec_by_id(etype).map_or("minecraft:unknown", |spec| spec.name),
                        pos: [x, y, z],
                        owner: None,
                        dimension: dim,
                    };
                    for (key, value) in fields {
                        if let Ok(name) = key.to_utf8() {
                            data_apply_entity_field(&entity, &name, value);
                        }
                    }
                }
            } else {
                let Some(mob) = spawn_live_mob_canonical(CanonicalMobSpawn {
                    etype,
                    dim,
                    pos: (x, y, z, 0.0, 0.0),
                    hp: None,
                    slime_size: None,
                    nbt: nbt.as_ref(),
                    broadcast: true,
                    register_despawn: false,
                }) else {
                    return "mob cap reached".into();
                };
                if entity_spec_by_id(etype)
                    .is_some_and(|spec| spec.name == "minecraft:lightning_bolt")
                {
                    apply_lightning_bolt_strike(dim, x, y, z);
                }
                if let Some(ExecTag::List(_, passengers)) =
                    nbt.as_ref().and_then(|tag| tag.get("Passengers"))
                {
                    summon_spawn_passengers(mob.eid, etype, dim, (x, y, z), passengers);
                }
            }
            command_feedback_translate(
                "commands.summon.success",
                vec![ExecTag::String(NbtString::text(raw_name))],
            );
            format!("Summoned {}", raw_name)
        }
        "give" => {
            // /give <target> <item>[comps] [count] — the item arg may carry a
            // [k=v,...] component suffix (supported subset in parse_item_comps)
            let (targets, item_arg) = if args.first().map(|a| a.starts_with('@')).unwrap_or(false) {
                (resolve_selector_in(ctx, args[0]), args.get(1).copied().unwrap_or(""))
            } else if args.first().map(|a| name_to_item(a.split('[').next().unwrap_or(a)).is_some()).unwrap_or(false) {
                (me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(), args.first().copied().unwrap_or(""))
            } else {
                let name = args.first().copied().unwrap_or("");
                let t = { clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.name == name).map(|c| c.eid.to_string()) };
                (t.into_iter().collect(), args.get(1).copied().unwrap_or(""))
            };
            {
            let item_name = item_arg.split('[').next().unwrap_or(item_arg);
            if let Err(e) = validate_item_comp_spec(item_arg) {
                return e;
            }
            let comps = parse_item_comps(item_arg);
            let mut gave_names: Vec<String> = Vec::new();
            {
            let cls: Vec<Arc<Client>> = client_snapshot();
            let mut gave = 0;
            for t in &targets {
                if let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) {
                if let Some(item) = name_to_item(item_name) {
                    let cnt = args.iter().rev().find_map(|a| a.parse::<u32>().ok()).unwrap_or(1);
                    gave_names.push(c.name.clone());
                    let max_stack = item_stack_max(item, &comps).clamp(1, i64::from(u8::MAX)) as u8;
                    let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
                    let selected = held_player_menu_slot(*c.held.lock().unwrap_or_else(|e| e.into_inner()));
                    let before = c.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let mut remaining = cnt;
                    let mut overflow: Vec<Stack> = Vec::new();
                    {
                        let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                        while remaining > 0 {
                            let piece = remaining.min(u32::from(max_stack)) as u8;
                            remaining -= u32::from(piece);
                            let mut st: Stack = (item, piece, comps.clone());
                            pickup_into_inventory(&mut inv, selected, false, &mut st);
                            if st.1 > 0 {
                                overflow.push(st);
                            }
                        }
                    }
                    let after = c.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    sync_inventory_changes(c, &before, &after);
                    if !overflow.is_empty() {
                        let (px, py, pz, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
                        for st in overflow {
                            drop_spawn_in_dim(
                                dim,
                                DropSpawn {
                                    x: px,
                                    y: py + 0.5,
                                    z: pz,
                                    item: st.0,
                                    cnt: st.1,
                                    comps: st.2,
                                    age: 0,
                                    target: Some(c.uuid),
                                    thrower: None,
                                },
                            );
                        }
                    }
                    gave += 1;
                }
                }
            }
            drop(cls);
            for n in &gave_names { adv_event(n, "inventory_changed", None); }
            record_command_result(gave);
            if gave == 0 {
                return "No player was found".into();
            }
            let qty = args.iter().rev().find_map(|a| a.parse::<u32>().ok()).unwrap_or(1);
            if gave == 1 {
                command_feedback_translate(
                    "commands.give.success.single",
                    vec![
                        ExecTag::String(NbtString::text(&qty.to_string())),
                        ExecTag::String(NbtString::text(item_name)),
                        ExecTag::String(NbtString::text(
                            gave_names.first().map(String::as_str).unwrap_or(""),
                        )),
                    ],
                );
            } else if gave > 1 {
                command_feedback_translate(
                    "commands.give.success.multiple",
                    vec![
                        ExecTag::String(NbtString::text(&qty.to_string())),
                        ExecTag::String(NbtString::text(item_name)),
                        ExecTag::String(NbtString::text(&gave.to_string())),
                    ],
                );
            }
            format!("Gave {} x{} to {} target(s)", item_name, qty, gave)
            }
            }
        }
        "enchant" => {
            // /enchant <target> <enchantment> [level] — enchants the held item
            let (targets, en_name) = if args.first().map(|a| a.starts_with('@')).unwrap_or(false) {
                (resolve_selector_in(ctx, args[0]), args.get(1).copied().unwrap_or(""))
            } else {
                let name = args.first().copied().unwrap_or("");
                let t = { clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.name == name).map(|c| c.eid.to_string()) };
                (t.into_iter().collect(), args.get(1).copied().unwrap_or(""))
            };
            let Some(eid) = enchant_id(en_name) else {
                return format!("Unknown enchantment: {}", en_name)
            };
            let lvl = match args.as_slice() {
                [_, _] => 1,
                [_, _, level] => match level.parse::<i64>() {
                    Ok(level) => level,
                    Err(_) => return "Invalid enchantment level".into(),
                },
                _ => return "Usage: /enchant <target> <enchantment> [level]".into(),
            };
            if lvl < 0 || lvl > enchant_max_level(eid) {
                return format!("Level {} not supported for {} (max {})", lvl, en_name, enchant_max_level(eid))
            }
            let mut resync: Vec<Arc<Client>> = Vec::new();
            let mut done = 0;
            {
                let cls: Vec<Arc<Client>> = client_snapshot();
                for t in &targets {
                    let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else { continue };
                    let slot = 36 + *c.held.lock().unwrap_or_else(|e| e.into_inner());
                    let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(st) = inv.get_mut(&slot) else { continue };
                    if !enchant_applicable(st.0, eid) { continue }
                    let cur = enchantments_get(&st.2);
                    if cur.iter().any(|(o, _)| *o == eid || enchant_conflicts(eid, *o)) { continue }
                    let mut list = cur; list.retain(|(x, _)| *x != eid); list.push((eid, lvl));
                    comp_set(&mut st.2, COMP_ENCHANTMENTS, enchantments_data(&list, true));
                    drop(inv);
                    resync.push(c.clone()); done += 1;
                }
            }
            for c in &resync { held_slot_resync(c); }
            record_command_result(done);
            if done == 1 {
                command_feedback_translate(
                    "commands.enchant.success.single",
                    vec![
                        ExecTag::String(NbtString::text(en_name)),
                        ExecTag::String(NbtString::text(&resync[0].name)),
                    ],
                );
            } else if done > 1 {
                command_feedback_translate(
                    "commands.enchant.success.multiple",
                    vec![
                        ExecTag::String(NbtString::text(en_name)),
                        ExecTag::String(NbtString::text(&done.to_string())),
                    ],
                );
            }
            match done {
                0 => "Nothing changed. The target doesn't hold an item or the enchantment could not be applied".into(),
                1 => format!("Applied enchantment {en_name} to {}'s item", resync[0].name),
                n => format!("Applied enchantment {en_name} to {n} entities"),
            }
        }
        "item" => {
            // /item modify|replace entity <sel> <slot> <modifier|with item>
            //            block <x> <y> <z> <slot> ...
            // slots (window-0 keys): weapon.mainhand, weapon.offhand,
            // armor.head|chest|legs|feet, hotbar.N, inventory.N, container.N —
            // `entity_window_slot` keeps the hotbar (36..44) and inventory
            // (9..35) bands disjoint.
            let slot_of = |sp: &str, held: i16| -> Option<i16> {
                entity_window_slot(sp, held)
            };
            let Some(action) = args.first().copied() else { return "usage: /item modify|replace ...".into() };
            match action {
                "replace" => {
                    // carpet-actor held-item fast path: replace entity
                    // <actor> weapon.mainhand with <item> [count]
                    let actor_named = args.get(1) == Some(&"entity") && args.len() >= 6;
                    // The registry probe and the actor lookup are separate
                    // statements so the client registry guard is released
                    // before the actor store is locked.
                    let actor_live = actor_named
                        && !clients()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .any(|c| c.name == args[2]);
                    let actor = if actor_live {
                        actors().lock().unwrap_or_else(|e| e.into_inner()).get(args[2]).cloned()
                    } else {
                        None
                    };
                    if let Some(a) = actor {
                        let it = name_to_item(args.get(5).copied().unwrap_or("")
                            .split('[').next().unwrap_or("")).unwrap_or(0);
                        let cnt = args.get(6).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1);
                        *a.held.lock().unwrap_or_else(|e| e.into_inner()) =
                            make_clamped_stack(it, cnt, parse_item_comps(args[5]));
                        return "ok".into();
                    }
                    if args.get(1) == Some(&"entity") && args.get(4) == Some(&"from") && args.len() >= 8 {
                        let tgts = resolve_selector_in(ctx, args[2]);
                        let dst_slot_sp = args[3];
                        let dim = cmd_dim(ctx);
                        let src_stack: Option<Stack> = if args.get(5) == Some(&"block") && args.len() >= 10 {
                            let (bx, by, bz) = (
                                coord(args[6], ctx.x) as i32,
                                coord(args[7], ctx.y) as i32,
                                coord(args[8], ctx.z) as i32,
                            );
                            let s_slot: i16 = args[9]
                                .strip_prefix("container.")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0);
                            if is_furnace_at_dim(dim, bx, by, bz) && s_slot <= 2 {
                                furnaces()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&(dim, bx, by, bz))
                                    .map(|f| match s_slot {
                                        0 => f.input.clone(),
                                        1 => f.fuel.clone(),
                                        _ => f.output.clone(),
                                    })
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:crafter"
                            }) && (0..9).contains(&s_slot)
                            {
                                breg().and_then(|reg| {
                                    let st = block_at_dim(dim, bx, by, bz);
                                    let mut store = live_block_entities()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if let Some(LiveBlockEntity::Crafter(crafter, _)) =
                                        store.at(reg, (dim, bx, by, bz), st)
                                    {
                                        crafter.slots[s_slot as usize]
                                            .as_ref()
                                            .and_then(|it| it.to_stack())
                                    } else {
                                        None
                                    }
                                })
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:brewing_stand"
                            }) && (0..5).contains(&s_slot)
                            {
                                live_brewing_stands()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&(dim, bx, by, bz))
                                    .map(|entry| entry.menu.slots[s_slot as usize].clone())
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:decorated_pot"
                            }) && s_slot == 0
                            {
                                breg().and_then(|reg| {
                                    let st = block_at_dim(dim, bx, by, bz);
                                    let mut store = live_block_entities()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if let Some(LiveBlockEntity::DecoratedPot(pot)) =
                                        store.at(reg, (dim, bx, by, bz), st)
                                    {
                                        pot.item.as_ref().and_then(|it| it.to_stack())
                                    } else {
                                        None
                                    }
                                })
                            } else {
                                let src_bname = breg()
                                    .map(|reg| reg.name_of(block_at_dim(dim, bx, by, bz)))
                                    .unwrap_or("");
                                let src_cap: Option<i16> = match src_bname {
                                    "minecraft:chest"
                                    | "minecraft:trapped_chest"
                                    | "minecraft:barrel" => Some(27),
                                    "minecraft:hopper" => Some(5),
                                    "minecraft:dispenser" | "minecraft:dropper" => Some(9),
                                    "minecraft:chiseled_bookshelf" => Some(6),
                                    "minecraft:jukebox"
                                    | "minecraft:lectern"
                                    | "minecraft:suspicious_sand"
                                    | "minecraft:suspicious_gravel" => Some(1),
                                    n if n.ends_with("shulker_box") => Some(27),
                                    _ => None,
                                };
                                let Some(cap) = src_cap else {
                                    return format!("Target block at {}, {}, {} is not a container", bx, by, bz);
                                };
                                if s_slot < 0 || s_slot >= cap {
                                    return format!("Target block has no slot container.{s_slot}");
                                }
                                unpack_block_loot_if_needed((dim, bx, by, bz));
                                chests()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&ContainerKey::at(dim, (bx, by, bz)))
                                    .and_then(|m| m.get(&s_slot).cloned())
                            }
                        } else if args.get(5) == Some(&"entity") && args.len() >= 8 {
                            let src_tgts = resolve_selector_in(ctx, args[6]);
                            let s_slot_sp = args[7];
                            src_tgts.first().and_then(|st| {
                                if let Some(mob_eid) =
                                    st.strip_prefix("m:").and_then(|s| s.parse::<i32>().ok())
                                {
                                    let eq_slot = match s_slot_sp {
                                        "weapon.mainhand" | "weapon" => Some(EquipmentSlot::MainHand),
                                        "weapon.offhand" => Some(EquipmentSlot::OffHand),
                                        "armor.feet" => Some(EquipmentSlot::Feet),
                                        "armor.legs" => Some(EquipmentSlot::Legs),
                                        "armor.chest" => Some(EquipmentSlot::Chest),
                                        "armor.head" => Some(EquipmentSlot::Head),
                                        _ => None,
                                    }?;
                                    return mob_equipment()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .get(&mob_eid)
                                        .map(|eq| eq.get(eq_slot).clone());
                                }
                                let cls = client_snapshot();
                                cls.iter()
                                    .find(|c| c.eid.to_string() == *st)
                                    .and_then(|c| {
                                        let sl = slot_of(
                                            s_slot_sp,
                                            *c.held.lock().unwrap_or_else(|e| e.into_inner()),
                                        )?;
                                        c.inv
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .get(&sl)
                                            .cloned()
                                    })
                            })
                        } else {
                            None
                        };
                        let (item, cnt, comps) = src_stack.unwrap_or((0, 0, Vec::new()));
                        let mob_eq_slot = match dst_slot_sp {
                            "weapon.mainhand" | "weapon" => Some(EquipmentSlot::MainHand),
                            "weapon.offhand" => Some(EquipmentSlot::OffHand),
                            "armor.feet" => Some(EquipmentSlot::Feet),
                            "armor.legs" => Some(EquipmentSlot::Legs),
                            "armor.chest" => Some(EquipmentSlot::Chest),
                            "armor.head" => Some(EquipmentSlot::Head),
                            _ => None,
                        };
                        let mut done = 0;
                        let cls = client_snapshot();
                        for t in &tgts {
                            if let Some(mob_eid) =
                                t.strip_prefix("m:").and_then(|s| s.parse::<i32>().ok())
                            {
                                let Some(eq_slot) = mob_eq_slot else { continue };
                                let mob = mobs()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .iter()
                                    .find(|m| m.eid == mob_eid)
                                    .cloned();
                                let Some(mob) = mob else { continue };
                                let spec_name = entity_spec_by_id(mob.etype)
                                    .map(|spec| spec.name)
                                    .unwrap_or("");
                                let new_stack = if item == 0 || cnt == 0 {
                                    (0, 0, Vec::new())
                                } else {
                                    (item, cnt, comps.clone())
                                };
                                let (before, after) = {
                                    let mut equipment = mob_equipment()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    let entry = equipment.entry(mob.eid).or_insert_with(|| {
                                        default_mob_equipment(
                                            spec_name,
                                            DIFFICULTY.load(Ordering::Relaxed),
                                            world_rng::next_u64(),
                                        )
                                    });
                                    let before = entry.clone();
                                    entry.set(eq_slot, new_stack);
                                    (before, entry.clone())
                                };
                                if let Some(pkt) =
                                    encode_set_equipment_changes(mob.eid, &before, &after)
                                {
                                    broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                                }
                                done += 1;
                                continue;
                            }
                            let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else {
                                continue;
                            };
                            let Some(slot) = slot_of(
                                dst_slot_sp,
                                *c.held.lock().unwrap_or_else(|e| e.into_inner()),
                            ) else {
                                continue;
                            };
                            if matches!(slot, 6..=8)
                                && item != 0
                                && cnt != 0
                                && armor_slot_for(item) != slot
                            {
                                continue;
                            }
                            {
                                let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                                if item == 0 || cnt == 0 {
                                    inv.remove(&slot);
                                } else {
                                    inv.insert(slot, (item, cnt, comps.clone()));
                                }
                                *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) =
                                    armor_pts_of(&inv);
                            }
                            let mut p = vec![0u8];
                            write_varint(&mut p, i64::from(inv_state_next(c)));
                            p.extend_from_slice(&slot.to_be_bytes());
                            p.extend_from_slice(&slot_wire(&(item, cnt, comps.clone())));
                            if let Ok(mut w) = c.sock.lock() {
                                let _ = send_packet(&mut w, 0x15, p);
                            }
                            done += 1;
                        }
                        record_command_result(done);
                        return format!("Replaced item on {} target(s)", done);
                    }
                    if args.get(1) == Some(&"entity") && args.len() >= 6 {
                        let tgts = resolve_selector_in(ctx, args[2]);
                        let (slot_sp, item_arg) = (args[3], args[5]);
                        let item_name = item_arg.split('[').next().unwrap_or(item_arg);
                        if let Err(e) = validate_item_comp_spec(item_arg) {
                return e;
            }
            let comps = parse_item_comps(item_arg);
                        let Some(item) = name_to_item(item_name) else {
                            return format!("Unknown item: {}", item_name)
                        };
                        let raw_cnt = match args.get(6) {
                            Some(raw) => match raw.parse::<u32>() {
                                Ok(v) => v,
                                Err(_) => return format!("Invalid item count: {}", raw),
                            },
                            None => 1,
                        };
                        let max_stack = item_stack_max(item, &comps).clamp(1, 99) as u32;
                        if item != 0 && (raw_cnt == 0 || raw_cnt > max_stack) {
                            return format!(
                                "Item count {} exceeds maximum stack size {} for {}",
                                raw_cnt, max_stack, item_name
                            );
                        }
                        let cnt = raw_cnt.min(u32::from(u8::MAX)) as u8;
                        let mut done = 0;
                        let mob_eq_slot = match slot_sp {
                            "weapon.mainhand" | "weapon" => Some(EquipmentSlot::MainHand),
                            "weapon.offhand" => Some(EquipmentSlot::OffHand),
                            "armor.feet" => Some(EquipmentSlot::Feet),
                            "armor.legs" => Some(EquipmentSlot::Legs),
                            "armor.chest" => Some(EquipmentSlot::Chest),
                            "armor.head" => Some(EquipmentSlot::Head),
                            "armor.body" | "horse.armor" => Some(EquipmentSlot::Body),
                            _ => None,
                        };
                        {
                            let cls: Vec<Arc<Client>> = client_snapshot();
                            for t in &tgts {
                                if let Some(mob_eid) =
                                    t.strip_prefix("m:").and_then(|s| s.parse::<i32>().ok())
                                {
                                    let mob = mobs()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .iter()
                                        .find(|m| m.eid == mob_eid)
                                        .cloned();
                                    let Some(mob) = mob else { continue };
                                    let spec_name = entity_spec_by_id(mob.etype)
                                        .map(|spec| spec.name)
                                        .unwrap_or("");
                                    let new_stack = if item == 0 || cnt == 0 {
                                        (0, 0, Vec::new())
                                    } else {
                                        (item, cnt, comps.clone())
                                    };
                                    if slot_sp == "horse.saddle"
                                        && matches!(
                                            spec_name,
                                            "minecraft:horse"
                                                | "minecraft:donkey"
                                                | "minecraft:mule"
                                                | "minecraft:camel"
                                                | "minecraft:skeleton_horse"
                                                | "minecraft:zombie_horse"
                                        )
                                    {
                                        let mut map =
                                            chests().lock().unwrap_or_else(|e| e.into_inner());
                                        let entry =
                                            map.entry(ContainerKey::Cart(mob.uuid)).or_default();
                                        if item == 0 || cnt == 0 {
                                            entry.remove(&400);
                                        } else {
                                            entry.insert(400, new_stack);
                                        }
                                        done += 1;
                                        continue;
                                    }
                                    if slot_sp == "contents"
                                        && matches!(
                                            spec_name,
                                            "minecraft:item_frame" | "minecraft:glow_item_frame"
                                        )
                                    {
                                        let mut map =
                                            chests().lock().unwrap_or_else(|e| e.into_inner());
                                        let entry =
                                            map.entry(ContainerKey::Cart(mob.uuid)).or_default();
                                        if item == 0 || cnt == 0 {
                                            entry.remove(&499);
                                        } else {
                                            entry.insert(499, new_stack);
                                        }
                                        done += 1;
                                        continue;
                                    }
                                    if let Some(v_slot) = slot_sp
                                        .strip_prefix("villager.")
                                        .and_then(|s| s.parse::<i16>().ok())
                                    {
                                        if spec_name == "minecraft:villager" && (0..8).contains(&v_slot) {
                                            let mut map =
                                                chests().lock().unwrap_or_else(|e| e.into_inner());
                                            let entry = map
                                                .entry(ContainerKey::Cart(mob.uuid))
                                                .or_default();
                                            if item == 0 || cnt == 0 {
                                                entry.remove(&(300 + v_slot));
                                            } else {
                                                entry.insert(300 + v_slot, new_stack);
                                            }
                                            done += 1;
                                            continue;
                                        }
                                    }
                                    if let Some(h_slot) = slot_sp
                                        .strip_prefix("horse.")
                                        .and_then(|s| s.parse::<i16>().ok())
                                    {
                                        if matches!(
                                            spec_name,
                                            "minecraft:donkey"
                                                | "minecraft:mule"
                                                | "minecraft:llama"
                                                | "minecraft:trader_llama"
                                        ) && (0..15).contains(&h_slot)
                                        {
                                            let mut map =
                                                chests().lock().unwrap_or_else(|e| e.into_inner());
                                            let entry = map
                                                .entry(ContainerKey::Cart(mob.uuid))
                                                .or_default();
                                            if item == 0 || cnt == 0 {
                                                entry.remove(&(500 + h_slot));
                                            } else {
                                                entry.insert(500 + h_slot, new_stack);
                                            }
                                            done += 1;
                                            continue;
                                        }
                                    }
                                    if let Some(c_slot) = slot_sp
                                        .strip_prefix("container.")
                                        .and_then(|s| s.parse::<i16>().ok())
                                    {
                                        let max_c = match spec_name {
                                            "minecraft:hopper_minecart" => 5,
                                            "minecraft:chest_minecart" | "minecraft:chest_boat" => 27,
                                            _ => 0,
                                        };
                                        if c_slot >= 0 && c_slot < max_c {
                                            let mut map =
                                                chests().lock().unwrap_or_else(|e| e.into_inner());
                                            let entry = map
                                                .entry(ContainerKey::Cart(mob.uuid))
                                                .or_default();
                                            if item == 0 || cnt == 0 {
                                                entry.remove(&c_slot);
                                            } else {
                                                entry.insert(c_slot, new_stack);
                                            }
                                            done += 1;
                                            continue;
                                        }
                                    }
                                    let Some(eq_slot) = mob_eq_slot else { continue };
                                    let (before, after) = {
                                        let mut equipment = mob_equipment()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let entry = equipment.entry(mob.eid).or_insert_with(|| {
                                            default_mob_equipment(
                                                spec_name,
                                                DIFFICULTY.load(Ordering::Relaxed),
                                                world_rng::next_u64(),
                                            )
                                        });
                                        let before = entry.clone();
                                        entry.set(eq_slot, new_stack);
                                        (before, entry.clone())
                                    };
                                    if let Some(pkt) =
                                        encode_set_equipment_changes(mob.eid, &before, &after)
                                    {
                                        broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                                    }
                                    done += 1;
                                    continue;
                                }
                                let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else { continue };
                                if let Some(ec_slot) = slot_sp
                                    .strip_prefix("enderchest.")
                                    .and_then(|s| s.parse::<i16>().ok())
                                    .filter(|s| (0..27).contains(s))
                                {
                                    let mut map = chests().lock().unwrap_or_else(|e| e.into_inner());
                                    let entry = map.entry(ender_container_key(&c.uuid)).or_default();
                                    if item == 0 || cnt == 0 {
                                        entry.remove(&ec_slot);
                                    } else {
                                        entry.insert(ec_slot, (item, cnt, comps.clone()));
                                    }
                                    done += 1;
                                    continue;
                                }
                                let Some(slot) = slot_of(slot_sp, *c.held.lock().unwrap_or_else(|e| e.into_inner())) else { continue };
                                if matches!(slot, 6..=8)
                                    && item != 0
                                    && cnt != 0
                                    && armor_slot_for(item) != slot
                                {
                                    continue;
                                }
                                {
                                    let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                                    if item == 0 || cnt == 0 {
                                        inv.remove(&slot);
                                    } else {
                                        inv.insert(slot, (item, cnt, comps.clone()));
                                    }
                                    *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
                                }
                                {   // resync the touched slot (held fast path + generic)
                                    let mut p = vec![0u8]; write_varint(&mut p, i64::from(inv_state_next(c)));
                                    p.extend_from_slice(&slot.to_be_bytes());
                                    p.extend_from_slice(&slot_wire(&(item, cnt, comps.clone())));
                                    if let Ok(mut w) = c.sock.lock() { let _ = send_packet(&mut w, 0x15, p); }
                                }
                                done += 1;
                            }
                        }
                        if done == 0 {
                            return format!("Target doesn't have slot {slot_sp}");
                        }
                        record_command_result(done);
                        format!("Replaced item on {} target(s)", done)
                    } else if args.get(1) == Some(&"block") && args.get(6) == Some(&"from") && args.len() >= 10 {
                        let dim = cmd_dim(ctx);
                        let (bx, by, bz) = (coord(args[2], ctx.x) as i32, coord(args[3], ctx.y) as i32, coord(args[4], ctx.z) as i32);
                        let dst_slot: i16 = args[5].strip_prefix("container.").and_then(|v| v.parse().ok()).unwrap_or(0);
                        let src_stack: Option<Stack> = if args.get(7) == Some(&"block") && args.len() >= 12 {
                            let (sx, sy, sz) = (coord(args[8], ctx.x) as i32, coord(args[9], ctx.y) as i32, coord(args[10], ctx.z) as i32);
                            let s_slot: i16 = args[11].strip_prefix("container.").and_then(|v| v.parse().ok()).unwrap_or(0);
                            if is_furnace_at_dim(dim, sx, sy, sz) && s_slot <= 2 {
                                furnaces().lock().unwrap_or_else(|e| e.into_inner()).get(&(dim, sx, sy, sz)).map(|f| match s_slot {
                                    0 => f.input.clone(),
                                    1 => f.fuel.clone(),
                                    _ => f.output.clone(),
                                })
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, sx, sy, sz)) == "minecraft:crafter"
                            }) && (0..9).contains(&s_slot)
                            {
                                breg().and_then(|reg| {
                                    let st = block_at_dim(dim, sx, sy, sz);
                                    let mut store = live_block_entities()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if let Some(LiveBlockEntity::Crafter(crafter, _)) =
                                        store.at(reg, (dim, sx, sy, sz), st)
                                    {
                                        crafter.slots[s_slot as usize]
                                            .as_ref()
                                            .and_then(|it| it.to_stack())
                                    } else {
                                        None
                                    }
                                })
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, sx, sy, sz)) == "minecraft:brewing_stand"
                            }) && (0..5).contains(&s_slot)
                            {
                                live_brewing_stands()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&(dim, sx, sy, sz))
                                    .map(|entry| entry.menu.slots[s_slot as usize].clone())
                            } else if breg().is_some_and(|reg| {
                                reg.name_of(block_at_dim(dim, sx, sy, sz)) == "minecraft:decorated_pot"
                            }) && s_slot == 0
                            {
                                breg().and_then(|reg| {
                                    let st = block_at_dim(dim, sx, sy, sz);
                                    let mut store = live_block_entities()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if let Some(LiveBlockEntity::DecoratedPot(pot)) =
                                        store.at(reg, (dim, sx, sy, sz), st)
                                    {
                                        pot.item.as_ref().and_then(|it| it.to_stack())
                                    } else {
                                        None
                                    }
                                })
                            } else {
                                chests().lock().unwrap_or_else(|e| e.into_inner()).get(&ContainerKey::at(dim, (sx, sy, sz))).and_then(|m| m.get(&s_slot)).cloned()
                            }
                        } else if args.get(7) == Some(&"entity") && args.len() >= 10 {
                            let s_tgts = resolve_selector_in(ctx, args[8]);
                            let s_slot_sp = args[9];
                            s_tgts.first().and_then(|t| {
                                if let Some(mob_eid) =
                                    t.strip_prefix("m:").and_then(|s| s.parse::<i32>().ok())
                                {
                                    let eq_slot = match s_slot_sp {
                                        "weapon.mainhand" | "weapon" => Some(EquipmentSlot::MainHand),
                                        "weapon.offhand" => Some(EquipmentSlot::OffHand),
                                        "armor.feet" => Some(EquipmentSlot::Feet),
                                        "armor.legs" => Some(EquipmentSlot::Legs),
                                        "armor.chest" => Some(EquipmentSlot::Chest),
                                        "armor.head" => Some(EquipmentSlot::Head),
                                        _ => None,
                                    }?;
                                    return mob_equipment()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .get(&mob_eid)
                                        .map(|eq| eq.get(eq_slot).clone());
                                }
                                client_snapshot().into_iter().find(|c| c.eid.to_string() == *t).and_then(|c| {
                                    let slot = slot_of(s_slot_sp, *c.held.lock().unwrap_or_else(|e| e.into_inner()))?;
                                    c.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&slot).cloned()
                                })
                            })
                        } else {
                            None
                        };
                        let stack = src_stack.unwrap_or((0, 0, Vec::new()));
                        if is_furnace_at_dim(dim, bx, by, bz) && dst_slot <= 2 {
                            let mut fm = furnaces().lock().unwrap_or_else(|e| e.into_inner());
                            let f = fm.entry((dim, bx, by, bz)).or_default();
                            match dst_slot {
                                0 => f.input = stack,
                                1 => f.fuel = stack,
                                _ => f.output = stack,
                            }
                            f.dirty = true;
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:crafter"
                        }) && (0..9).contains(&dst_slot)
                        {
                            if let Some(reg) = breg() {
                                let st = block_at_dim(dim, bx, by, bz);
                                let mut store = live_block_entities()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if let Some(LiveBlockEntity::Crafter(crafter, _)) =
                                    store.at(reg, (dim, bx, by, bz), st)
                                {
                                    crafter.slots[dst_slot as usize] = if stack.0 == 0 || stack.1 == 0 {
                                        None
                                    } else {
                                        BlockEntityItem::from_stack(&stack)
                                    };
                                }
                            }
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:brewing_stand"
                        }) && (0..5).contains(&dst_slot)
                        {
                            {
                                let mut stands = live_brewing_stands()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let entry = stands.entry((dim, bx, by, bz)).or_default();
                                entry.menu.slots[dst_slot as usize] = if stack.0 == 0 || stack.1 == 0 {
                                    (0, 0, Vec::new())
                                } else {
                                    stack
                                };
                            }
                            brewing_sleep()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&(dim, bx, by, bz));
                            update_brewing_bottles((dim, bx, by, bz));
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:decorated_pot"
                        }) && dst_slot == 0
                        {
                            if let Some(reg) = breg() {
                                let st = block_at_dim(dim, bx, by, bz);
                                let mut store = live_block_entities()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if let Some(LiveBlockEntity::DecoratedPot(pot)) =
                                    store.at(reg, (dim, bx, by, bz), st)
                                {
                                    pot.item = if stack.0 == 0 || stack.1 == 0 {
                                        None
                                    } else {
                                        BlockEntityItem::from_stack(&stack)
                                    };
                                }
                            }
                        } else {
                            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
                            let map = ch.entry(ContainerKey::at(dim, (bx, by, bz))).or_default();
                            if stack.0 == 0 || stack.1 == 0 {
                                map.remove(&dst_slot);
                            } else {
                                map.insert(dst_slot, stack);
                            }
                        }
                        wake_comparator_output_signal(dim, (bx, by, bz));
                        return format!("Replaced a slot at {}, {}, {}", bx, by, bz);
                    } else if args.get(1) == Some(&"block") && args.len() >= 8 {
                        // item replace block x y z container.N with <item>[comps] [count]
                        // The container registry is keyed by dimension, so the
                        // block is addressed in the source's dimension: a chest
                        // in the Nether or the End is a different entry from the
                        // Overworld block at the same coordinates.
                        let dim = cmd_dim(ctx);
                        let (bx, by, bz) = (coord(args[2], ctx.x) as i32, coord(args[3], ctx.y) as i32, coord(args[4], ctx.z) as i32);
                        let slot: i16 = args[5].strip_prefix("container.").and_then(|v| v.parse().ok()).unwrap_or(0);
                        let item_arg = args.get(7).copied().unwrap_or("");
                        let item_name = item_arg.split('[').next().unwrap_or(item_arg);
                        if let Err(e) = validate_item_comp_spec(item_arg) {
                return e;
            }
            let comps = parse_item_comps(item_arg);
                        let item = name_to_item(item_name).unwrap_or(0);
                        let raw_cnt = match args.get(8) {
                            Some(raw) => match raw.parse::<u32>() {
                                Ok(v) => v,
                                Err(_) => return format!("Invalid item count: {}", raw),
                            },
                            None => 1,
                        };
                        if item != 0 {
                            let max_stack = item_stack_max(item, &comps).clamp(1, 99) as u32;
                            if raw_cnt == 0 || raw_cnt > max_stack {
                                return format!(
                                    "Item count {} exceeds maximum stack size {} for {}",
                                    raw_cnt, max_stack, item_name
                                );
                            }
                        }
                        let cnt = raw_cnt.min(u32::from(u8::MAX)) as u8;
                        let key = (bx, by, bz);
                        if is_furnace_at_dim(dim, bx, by, bz) && slot <= 2 {
                            let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
                            let f = fs.entry((dim, bx, by, bz)).or_insert(Furnace { input: (0,0,Vec::new()), fuel: (0,0,Vec::new()), output: (0,0,Vec::new()), burn_left: 0, lit_duration: 0, cook_total: 0, progress: 0, dirty: false, xp: 0.0, recipe_cache: CachedLookup::default(), fuel_cache: CachedLookup::default() });
                            let old_input = f.input.clone();
                            let cell = match slot { 0 => &mut f.input, 1 => &mut f.fuel, _ => &mut f.output };
                            *cell = (item, cnt, comps); f.dirty = true;
                            if slot == 0 {
                                furnace_input_settled(f, (dim, bx, by, bz), &old_input);
                            }
                            drop(fs);
                            wake_furnace_at(dim, bx, by, bz);
                            wake_comparator_output_signal(dim, (bx, by, bz));
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:crafter"
                        }) && (0..9).contains(&slot)
                        {
                            if let Some(reg) = breg() {
                                let st = block_at_dim(dim, bx, by, bz);
                                let mut store = live_block_entities()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if let Some(LiveBlockEntity::Crafter(crafter, _)) =
                                    store.at(reg, (dim, bx, by, bz), st)
                                {
                                    crafter.slots[slot as usize] = if item == 0 || cnt == 0 {
                                        None
                                    } else {
                                        BlockEntityItem::from_stack(&(item, cnt, comps))
                                    };
                                }
                            }
                            wake_comparator_output_signal(dim, (bx, by, bz));
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:brewing_stand"
                        }) && (0..5).contains(&slot)
                        {
                            {
                                let mut stands = live_brewing_stands()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let entry = stands.entry((dim, bx, by, bz)).or_default();
                                entry.menu.slots[slot as usize] = if item == 0 || cnt == 0 {
                                    (0, 0, Vec::new())
                                } else {
                                    (item, cnt, comps)
                                };
                            }
                            brewing_sleep()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&(dim, bx, by, bz));
                            update_brewing_bottles((dim, bx, by, bz));
                            wake_comparator_output_signal(dim, (bx, by, bz));
                        } else if breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(dim, bx, by, bz)) == "minecraft:decorated_pot"
                        }) {
                            if slot != 0 {
                                return format!("Target block has no slot container.{slot}");
                            }
                            if let Some(reg) = breg() {
                                let st = block_at_dim(dim, bx, by, bz);
                                let mut store = live_block_entities()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if let Some(LiveBlockEntity::DecoratedPot(pot)) =
                                    store.at(reg, (dim, bx, by, bz), st)
                                {
                                    pot.item = if item == 0 || cnt == 0 {
                                        None
                                    } else {
                                        BlockEntityItem::from_stack(&(item, cnt, comps))
                                    };
                                }
                            }
                            wake_comparator_output_signal(dim, (bx, by, bz));
                        } else {
                            let block_name = breg()
                                .map(|reg| reg.name_of(block_at_dim(dim, bx, by, bz)))
                                .unwrap_or("");
                            let capacity: Option<i16> = match block_name {
                                "minecraft:chest"
                                | "minecraft:trapped_chest"
                                | "minecraft:barrel" => Some(27),
                                "minecraft:hopper" => Some(5),
                                "minecraft:dispenser" | "minecraft:dropper" => Some(9),
                                "minecraft:chiseled_bookshelf" => Some(6),
                                "minecraft:jukebox"
                                | "minecraft:lectern"
                                | "minecraft:suspicious_sand"
                                | "minecraft:suspicious_gravel" => Some(1),
                                "minecraft:campfire" | "minecraft:soul_campfire" => Some(4),
                                n if n.ends_with("shulker_box") => Some(27),
                                _ => None,
                            };
                            let Some(cap) = capacity else {
                                return format!(
                                    "The target block at {}, {}, {} is not a container",
                                    bx, by, bz
                                );
                            };
                            if slot < 0 || slot >= cap {
                                return format!("Target block has no slot container.{slot}");
                            }
                            unpack_block_loot_if_needed((dim, bx, by, bz));
                            {
                                let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
                                let m = ch.entry(ContainerKey::at(dim, key)).or_default();
                                if item == 0 { m.remove(&slot); } else { m.insert(slot, (item, cnt, comps)); }
                            }
                            wake_comparator_output_signal(dim, (bx, by, bz));
                        }
                        format!("Replaced slot {} in block", slot)
                    } else { "usage: /item replace entity|block ... with <item>[comps] [count]".into() }
                }
                "modify" => {
                    // Both targets apply a real `item_modifier` document through
                    // `apply_item_modifier_to_stack`, i.e. `chest_loot`'s whole
                    // `LootItemFunctions` set (40/40, `sequence`/`reference`/
                    // `filtered` included) — the command no longer has a
                    // 4-function parser of its own.
                    if args.get(1) == Some(&"entity") && args.len() >= 5 {
                        let tgts = resolve_selector_in(ctx, args[2]);
                        let (slot_sp, mod_id) = (args[3], args[4]);
                        let context = item_modifier_loot_context(ctx, me);
                        let mut done = 0;
                        {
                            let cls: Vec<Arc<Client>> = client_snapshot();
                            for t in &tgts {
                                let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else { continue };
                                let Some(slot) = slot_of(slot_sp, *c.held.lock().unwrap_or_else(|e| e.into_inner())) else { continue };
                                let current = c
                                    .inv
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&slot)
                                    .cloned();
                                let Some(current) = current else { continue };
                                // `Ok(None)` is vanilla's empty stack: the slot
                                // holds nothing afterwards.
                                let next = match apply_item_modifier_to_stack(&current, mod_id, &context) {
                                    Ok(Some(stack)) => stack,
                                    Ok(None) => (0, 0, Vec::new()),
                                    Err(message) => return message,
                                };
                                {
                                    let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                                    if next.0 == 0 {
                                        inv.remove(&slot);
                                    } else {
                                        inv.insert(slot, next.clone());
                                    }
                                    *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
                                }
                                {   // resync the touched slot
                                    let mut p = vec![0u8]; write_varint(&mut p, i64::from(inv_state_next(c)));
                                    p.extend_from_slice(&slot.to_be_bytes());
                                    p.extend_from_slice(&slot_wire(&next));
                                    if let Ok(mut w) = c.sock.lock() { let _ = send_packet(&mut w, 0x15, p); }
                                }
                                done += 1;
                            }
                        }
                        format!("Modified item on {} target(s)", done)
                    } else if args.get(1) == Some(&"block") && args.len() >= 7 {
                        // Same dimension-keyed container store as
                        // `/item replace block`: the block entity lives in the
                        // source's dimension, not in the Overworld.
                        let dim = cmd_dim(ctx);
                        let (bx, by, bz) = (coord(args[2], ctx.x) as i32, coord(args[3], ctx.y) as i32, coord(args[4], ctx.z) as i32);
                        let mod_id = args[6];
                        let cslot: i16 = args[5].trim_start_matches("container.").parse().unwrap_or(-1);
                        let context = item_modifier_loot_context(ctx, me);
                        unpack_block_loot_if_needed((dim, bx, by, bz));
                        let key = ContainerKey::at(dim, (bx, by, bz));
                        let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
                        let current = ch.get(&key).and_then(|slots| slots.get(&cslot)).cloned();
                        let Some(current) = current else { return "No item in slot".to_string() };
                        let next = match apply_item_modifier_to_stack(&current, mod_id, &context) {
                            Ok(Some(stack)) => stack,
                            Ok(None) => (0, 0, Vec::new()),
                            Err(message) => return message,
                        };
                        if let Some(slots) = ch.get_mut(&key) {
                            if next.0 == 0 { slots.remove(&cslot); } else { slots.insert(cslot, next); }
                        }
                        "Modified item".to_string()
                    } else { "usage: /item modify entity|block ... <modifier>".into() }
                }
                _ => "usage: /item modify|replace ...".into(),
            }
        }
        "weather" => {
            // #96/#173 — vanilla `/weather clear|rain|thunder [<duration>]`. An
            // omitted duration is a seeded roll in vanilla's per-mode range,
            // and a malformed one fails closed instead of clearing silently.
            let w = args.first().copied().unwrap_or("");
            if !matches!(w, "clear" | "rain" | "thunder") || args.len() > 2 {
                return "usage: /weather clear|rain|thunder [<duration>]".into();
            }
            let ticks: i64 = match args.get(1) {
                Some(raw) => match weather_time_argument(raw) {
                    Some(t) => t,
                    None => return "usage: /weather clear|rain|thunder [<duration>]".into(),
                },
                None => weather_default_ticks(w),
            };
            let dur = ticks.min(i64::from(i32::MAX)) as i32;
            // `setWeatherParameters` on the shared weather state machine: it owns
            // the flags/timers, mirrors the persisted RAINING/THUNDERING timers
            // and sends the level + transition game events.
            weather_command_apply(w, dur);
            let weather_key = match w {
                "clear" => "commands.weather.set.clear",
                "rain" => "commands.weather.set.rain",
                _ => "commands.weather.set.thunder",
            };
            command_feedback_translate(weather_key, Vec::new());
            format!("Weather: {}", w)
        }
        "function" => {
            if let Some(name) = args.first() {
                match function_macro_arguments(ctx, &args[1..]) {
                    Ok(macro_args) => format!(
                        "ran {} commands",
                        run_function_depth(name, me.cloned(), s, 0, macro_args.as_ref())
                    ),
                    Err(error) => error,
                }
            } else { "usage: /function <ns:name> [with <compound>|with block <x> <y> <z> [<path>]|with entity <target> [<path>]|with storage <id> [<path>]]".into() }
        }
        "loot" => run_loot_command(ctx, &args, me),
        "playsound" => playsound_command(ctx, &args, me),
        "title" => {
            // /title <targets> title|subtitle|actionbar <json>
            //        | times <fadeIn> <stay> <fadeOut> | clear | reset
            let (Some(&sel), Some(&mode)) = (args.first(), args.get(1)) else {
                return "usage: /title <targets> title|subtitle|actionbar|times|clear|reset ...".into();
            };
            let targets = resolve_selector_in(ctx, sel);
            if targets.is_empty() {
                return "No player was found".into();
            }
            let send_to = |packet: i64, payload: &[u8]| -> usize {
                let mut n = 0;
                let mut shared = None;
                for e in &targets {
                    let found = clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c2| c2.eid.to_string() == *e).cloned();
                    if let Some(c2) = found {
                        if let Ok(mut w) = c2.sock.lock() { let _ = send_broadcast_frame(&mut w, &mut shared, packet, payload); n += 1; }
                    }
                }
                n
            };
            match mode {
                "clear" | "reset" => {
                    if args.len() > 2 {
                        return "usage: /title <targets> clear|reset".into();
                    }
                    // 0x0f clear_titles carries a single `reset` flag.
                    let n = send_to(0x0f, &[u8::from(mode == "reset")]);
                    let base = if mode == "reset" { "reset" } else { "cleared" };
                    if n == 1 {
                        command_feedback_translate(
                            &format!("commands.title.{base}.single"),
                            vec![ExecTag::String(NbtString::text(sel))],
                        );
                    } else if n > 1 {
                        command_feedback_translate(
                            &format!("commands.title.{base}.multiple"),
                            vec![ExecTag::String(NbtString::text(&n.to_string()))],
                        );
                    }
                    format!("{} title for {} player(s)",
                        if mode == "reset" { "Reset" } else { "Cleared" }, n)
                }
                "times" => {
                    if args.len() < 5 {
                        return "usage: /title <targets> times <fadeIn> <stay> <fadeOut>".into();
                    }
                    let (a, b, c): (i32, i32, i32) = (args.get(2).and_then(|v| v.parse().ok()).unwrap_or(10),
                                     args.get(3).and_then(|v| v.parse().ok()).unwrap_or(70),
                                     args.get(4).and_then(|v| v.parse().ok()).unwrap_or(20));
                    let mut p = Vec::new();
                    p.extend_from_slice(&a.to_be_bytes()); p.extend_from_slice(&b.to_be_bytes()); p.extend_from_slice(&c.to_be_bytes());
                    let n = send_to(0x66, &p);
                    format!("Changed title display times for {} player(s)", n)
                }
                "title" | "subtitle" | "actionbar" => {
                    if args.len() < 3 {
                        return "usage: /title <targets> title|subtitle|actionbar <json>".into();
                    }
                    // A structured JSON component serializes verbatim; plain
                    // text still decodes to the same `{"text":...}` form.
                    let text = args.get(2..).unwrap_or_default().join(" ");
                    let resolved = resolve_dynamic_text_component(ctx, &text, me);
                    let payload = text_component_nbt(&resolved);
                    let pkt_id: i64 = match mode { "title" => 0x65, "subtitle" => 0x63, _ => 0x4c };
                    let n = send_to(pkt_id, &payload);
                    record_command_result(n as i32);
                    let label = match mode {
                        "subtitle" => "subtitle",
                        "actionbar" => "actionbar title",
                        _ => "title",
                    };
                    if n == 1 {
                        command_feedback_translate(
                            &format!("commands.title.show.{mode}.single"),
                            vec![ExecTag::String(NbtString::text(sel))],
                        );
                    } else if n > 1 {
                        command_feedback_translate(
                            &format!("commands.title.show.{mode}.multiple"),
                            vec![ExecTag::String(NbtString::text(&n.to_string()))],
                        );
                    }
                    format!("Showing new {label} for {n} player(s)")
                }
                _ => "usage: /title <targets> title|subtitle|actionbar|times|clear|reset ...".into(),
            }
        }
        "particle" => particle_command(ctx, &args, me),
        "spreadplayers" => spreadplayers_command(ctx, &args, me),
        "trigger" => run_trigger_command(&args, me),
        "attribute" => run_attribute_command_parity(&args, me),
        "tellraw" => {
            // /tellraw <targets> <json-component> — resolves dynamic
            // selector/score/nbt nodes, then serializes JSON components to NBT.
            let targets = resolve_selector_in(ctx, args.first().copied().unwrap_or(""));
            let raw = args.get(1..).unwrap_or_default().join(" ");
            let resolved = resolve_dynamic_text_component(ctx, &raw, me);
            let payload = text_component_nbt(&resolved);
            let mut n = 0;
            for e in &targets {
                let found = clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.eid.to_string() == *e).cloned();
                if let Some(c) = found {
                    let mut p = payload.clone(); p.push(0);
                    if let Ok(mut w) = c.sock.lock() { let _ = send_packet(&mut w, 0x6c, p); n += 1; }
                }
            }
            record_command_result(n);
            if n == 0 {
                "No player was found".into()
            } else {
                format!("Sent to {} player(s)", n)
            }
        }
        "stopsound" => {
            // /stopsound <targets> [*|<source>] [<sound>] — flags byte:
            // 0x01 source present (varint id), 0x02 sound present (name).
            if args.is_empty() || args.len() > 3 {
                return "usage: /stopsound <targets> [*|<source>] [<sound>]".into();
            }
            let src = args.get(1).copied().unwrap_or("");
            let snd = args.get(2).copied().unwrap_or("");
            let source_id = if src.is_empty() || src == "*" {
                None
            } else {
                match SOUNDSOURCE_IDS.iter().find(|(name, _)| *name == src) {
                    Some((_, id)) => Some(*id),
                    None => return format!("Unknown sound source '{src}'"),
                }
            };
            let targets = resolve_selector_in(ctx, args[0]);
            let mut p = Vec::new();
            p.push(u8::from(source_id.is_some()) | (u8::from(!snd.is_empty()) << 1));
            if let Some(id) = source_id {
                write_varint(&mut p, id);
            }
            if !snd.is_empty() {
                let sn = if snd.contains(':') { snd.to_string() } else { format!("minecraft:{}", snd) };
                write_str(&mut p, &sn);
            }
            let mut n = 0;
            for e in &targets {
                let found = clients().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.eid.to_string() == *e).cloned();
                if let Some(c) = found {
                    if let Ok(mut w) = c.sock.lock() { let _ = send_packet(&mut w, 0x6a, p.clone()); n += 1; }
                }
            }
            record_command_result(n);
            match (source_id.is_some(), !snd.is_empty()) {
                (false, false) => command_feedback_translate(
                    "commands.stopsound.success.sourceless.any",
                    Vec::new(),
                ),
                (false, true) => command_feedback_translate(
                    "commands.stopsound.success.sourceless.sound",
                    vec![ExecTag::String(NbtString::text(snd))],
                ),
                (true, false) => command_feedback_translate(
                    "commands.stopsound.success.source.any",
                    vec![ExecTag::String(NbtString::text(src))],
                ),
                (true, true) => command_feedback_translate(
                    "commands.stopsound.success.source.sound",
                    vec![
                        ExecTag::String(NbtString::text(snd)),
                        ExecTag::String(NbtString::text(src)),
                    ],
                ),
            }
            format!("Stopped sound for {} player(s)", n)
        }
        "bossbar" => run_bossbar_command(&args, me),
        "advancement" => run_advancement_command(&args, me),
        "datapack" => run_datapack_command(&args),
        "worldborder" => run_world_border_command(ctx, &args),
        "scoreboard" => run_scoreboard_command(&args, me),
        "fill" | "clone" => run_block_modification(ctx, cmd, &args).unwrap_or_else(|error| error),
        "forceload" => {
            // forceload add|remove <x1> <z1> [x2 z2] | query — keeps chunks ticking with no players online
            match args.first().copied().unwrap_or("") {
                "remove" if args.get(1) == Some(&"all") => {
                    let mut forced = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
                    let removed = forced.len();
                    forced.clear();
                    let dim_id = cmd_dim(ctx).dimension_id();
                    record_command_result(removed as i32);
                    command_feedback_translate(
                        "commands.forceload.removed.all",
                        vec![ExecTag::String(NbtString::text(dim_id))],
                    );
                    format!("Removed {} forceloaded chunk(s)", removed)
                }
                "add" | "remove" if args.len() >= 3 => {
                    let add = args[0] == "add";
                    let (x1, z1) = (coord(args[1], ctx.x) as i32, coord(args[2], ctx.z) as i32);
                    let (x2, z2) = if args.len() >= 5 { (coord(args[3], ctx.x) as i32, coord(args[4], ctx.z) as i32) } else { (x1, z1) };
                    let (cx1, cx2) = (x1.div_euclid(16).min(x2.div_euclid(16)), x1.div_euclid(16).max(x2.div_euclid(16)));
                    let (cz1, cz2) = (z1.div_euclid(16).min(z2.div_euclid(16)), z1.div_euclid(16).max(z2.div_euclid(16)));
                    let mut f = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
                    let mut n = 0;
                    for cx in cx1..=cx2 { for cz in cz1..=cz2 {
                        if add { n += f.insert((cx, cz)) as usize } else { n += f.remove(&(cx, cz)) as usize }
                    }}
                    let dim_id = cmd_dim(ctx).dimension_id();
                    if n == 0 {
                        return if add {
                            "Nothing changed. Chunks are already force loaded".into()
                        } else {
                            "Nothing changed. Chunks are not marked for force loading".into()
                        };
                    }
                    record_command_result(n as i32);
                    if n == 1 {
                        let key = if add {
                            "commands.forceload.added.single"
                        } else {
                            "commands.forceload.removed.single"
                        };
                        command_feedback_translate(
                            key,
                            vec![
                                ExecTag::String(NbtString::text(&format!("[{cx1}, {cz1}]"))),
                                ExecTag::String(NbtString::text(dim_id)),
                            ],
                        );
                    } else if n > 1 {
                        let key = if add {
                            "commands.forceload.added.multiple"
                        } else {
                            "commands.forceload.removed.multiple"
                        };
                        command_feedback_translate(
                            key,
                            vec![
                                ExecTag::String(NbtString::text(&n.to_string())),
                                ExecTag::String(NbtString::text(dim_id)),
                                ExecTag::String(NbtString::text(&format!("[{cx1}, {cz1}]"))),
                                ExecTag::String(NbtString::text(&format!("[{cx2}, {cz2}]"))),
                            ],
                        );
                    }
                    format!("Marked chunk for forceload ({} chunks)", n)
                }
                "query" if args.len() >= 3 => {
                    let (x, z) = (coord(args[1], ctx.x) as i32, coord(args[2], ctx.z) as i32);
                    let chunk = (x.div_euclid(16), z.div_euclid(16));
                    let dim_id = cmd_dim(ctx).dimension_id();
                    let pos_text = format!("[{}, {}]", chunk.0, chunk.1);
                    if forceloaded().lock().unwrap_or_else(|e| e.into_inner()).contains(&chunk) {
                        record_command_result(1);
                        command_feedback_translate(
                            "commands.forceload.query.success",
                            vec![
                                ExecTag::String(NbtString::text(&pos_text)),
                                ExecTag::String(NbtString::text(dim_id)),
                            ],
                        );
                        format!("Chunk [{}, {}] in {dim_id} is marked for force loading", chunk.0, chunk.1)
                    } else {
                        command_feedback_translate(
                            "commands.forceload.query.failure",
                            vec![
                                ExecTag::String(NbtString::text(&pos_text)),
                                ExecTag::String(NbtString::text(dim_id)),
                            ],
                        );
                        format!("Chunk [{}, {}] in {dim_id} is not marked for force loading", chunk.0, chunk.1)
                    }
                }
                "query" => {
                    let loaded = forceloaded().lock().unwrap_or_else(|e| e.into_inner()).len();
                    record_command_result(loaded as i32);
                    format!("{} forceloaded chunk(s)", loaded)
                }
                _ => "usage: /forceload add|remove x z [x2 z2] | query".into(),
            }
        }
        "gamerule" => {
            // The shared `megu_core::gamerules` registry is the authoritative
            // validation/type/default layer: `GameruleId::ALL` is all 51 rules in
            // vanilla's TreeMap (name) order, `parse_name` is the case-sensitive
            // `GameRules.getRule` lookup, and `kind`/`default_value` drive the
            // value parsing and formatting below.
            let Some(name) = args.first() else {
                let rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
                return megu_core::gamerules::GameruleId::ALL.iter().map(|&id| {
                    let value = gamerule_atomic_value(id.name())
                        .unwrap_or_else(|| rules.get(id.name()).copied()
                            .unwrap_or_else(|| gamerule_default_value(id.name()).unwrap_or(0)));
                    let value = match id.kind() {
                        megu_core::gamerules::GameruleKind::Bool => (value != 0).to_string(),
                        megu_core::gamerules::GameruleKind::Int => value.to_string(),
                    };
                    format!("{}={value}", id.name())
                }).collect::<Vec<_>>().join(", ");
            };
            let Some(id) = megu_core::gamerules::GameruleId::parse_name(name) else {
                return format!("unknown gamerule '{name}'");
            };
            let canonical = id.name();
            if args.len() > 2 { return format!("usage: /gamerule {canonical} [value]"); }
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            let value = if let Some(raw) = args.get(1) {
                let value = match id.kind() {
                    megu_core::gamerules::GameruleKind::Bool => {
                        match *raw { "true" => 1, "false" => 0,
                            _ => return format!("usage: /gamerule {canonical} true|false") }
                    }
                    megu_core::gamerules::GameruleKind::Int => {
                        match raw.parse::<i32>() { Ok(value) => value,
                            Err(_) => return format!("usage: /gamerule {canonical} <int>") }
                    }
                };
                // `spawnChunkRadius` is registered in Vanilla 1.21.1 with
                // `IntegerArgumentType.integer(0, 32)`, which rejects values
                // outside `0..=32` instead of silently clamping.
                if id == megu_core::gamerules::GameruleId::SpawnChunkRadius
                    && !(0..=32).contains(&value)
                {
                    return format!(
                        "Invalid spawnChunkRadius: must be between 0 and 32, found {value}"
                    );
                }
                gamerule_atomic_store(canonical, value);
                rules.insert(canonical, value);
                note_world_persist_dirty();
                if canonical == "doImmediateRespawn" || canonical == "doLimitedCrafting" {
                    let event = if canonical == "doImmediateRespawn" { 11u8 } else { 12u8 };
                    let mut gp = vec![event];
                    gp.extend_from_slice(&(if value != 0 { 1.0f32 } else { 0.0f32 }).to_be_bytes());
                    broadcast_packet(-1, 0x22, &gp);
                } else if canonical == "reducedDebugInfo" {
                    broadcast_reduced_debug_info(value != 0);
                }
                value
            } else {
                gamerule_atomic_value(canonical)
                    .unwrap_or_else(|| rules.get(canonical).copied()
                        .unwrap_or_else(|| gamerule_default_value(canonical).unwrap_or(0)))
            };
            record_command_result(value);
            let value = match id.kind() {
                megu_core::gamerules::GameruleKind::Bool => (value != 0).to_string(),
                megu_core::gamerules::GameruleKind::Int => value.to_string(),
            };
            // Vanilla `GameRuleCommand` reports `commands.gamerule.set` /
            // `commands.gamerule.query` — translatable components whose `with`
            // args are the canonical rule name and the value as literal text.
            command_feedback_translate(
                if args.len() == 2 {
                    "commands.gamerule.set"
                } else {
                    "commands.gamerule.query"
                },
                vec![
                    literal_text_component(canonical),
                    literal_text_component(&value),
                ],
            );
            if args.len() == 2 { format!("Gamerule {canonical} is now set to: {value}") }
            else { format!("Gamerule {canonical} is currently set to: {value}") }
        }
        "tag" => run_tag_command(&args, me),
        "damage" => run_damage_command_v26(ctx, &args, me),
        "schedule" => {
            // schedule function <fn> <time>[t|s|d] — t=game ticks(20/s), s=seconds
            if args.first().copied() == Some("clear") {
                if args.len() == 1 {
                    let mut scheduled = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
                    let removed = clear_scheduled_functions(&mut scheduled, None);
                    format!("Removed {} scheduled function(s)", removed)
                } else if args.len() == 2 {
                    let mut scheduled = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
                    let removed = clear_scheduled_functions(&mut scheduled, Some(args[1]));
                    if removed == 0 {
                        return format!("Nothing changed. No scheduled function '{}' found", args[1]);
                    }
                    record_command_result(removed as i32);
                    format!("Removed {} scheduled function(s)", removed)
                } else {
                    "usage: /schedule clear [<function>]".into()
                }
            } else if args.first().copied() == Some("function") && (args.len() == 3 || args.len() == 4) {
                let f = args[1];
                if time_argument_ticks(args[2]).is_none() {
                    return "usage: /schedule function <fn> <time>[t|s|d] [append|replace]".into();
                }
                let off = schedule_delay_ticks(args[2]);
                let t2 = TICK.load(Ordering::Relaxed);
                let replace = match args.get(3).copied().unwrap_or("replace") {
                    "append" => false,
                    "replace" => true,
                    _ => return "usage: /schedule function <fn> <time>[t|s|d] [append|replace]".into(),
                };
                let mut scheduled = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
                schedule_function(&mut scheduled, f, t2 + off.max(1), !replace);
                format!("Scheduled function '{}' in {} ticks", f, { off.max(1) })
            } else { "usage: /schedule clear [<function>] | function <fn> <time>[t|s|d] [append|replace]".into() }
        }
        "counts" => {
            // debug: live entity/store census (non-vanilla, fixture aid).
            // One store per statement: a single `format!` argument list held
            // every store at once.
            let mob_n = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
            let drop_n = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
            let xp_n = xps().lock().unwrap_or_else(|e| e.into_inner()).len();
            let arrow_n = arrows().lock().unwrap_or_else(|e| e.into_inner()).len();
            let bobber_n = bobbers().lock().unwrap_or_else(|e| e.into_inner()).len();
            let pearl_n = pearls().lock().unwrap_or_else(|e| e.into_inner()).len();
            let primed_n = primed().lock().unwrap_or_else(|e| e.into_inner()).len();
            let chest_n = chests().lock().unwrap_or_else(|e| e.into_inner()).len();
            let furnace_n = furnaces().lock().unwrap_or_else(|e| e.into_inner()).len();
            let sign_n = signs().lock().unwrap_or_else(|e| e.into_inner()).len();
            let recipe_n = json_recipes().lock().unwrap_or_else(|e| e.into_inner()).len();
            let tag_n = block_tags().lock().unwrap_or_else(|e| e.into_inner()).len();
            format!("mobs={mob_n} drops={drop_n} xps={xp_n} arrows={arrow_n} bobbers={bobber_n} pearls={pearl_n} primed={primed_n} chests={chest_n} furnaces={furnace_n} signs={sign_n}")
                + &format!(" recipes={recipe_n} tags={tag_n}")
        }
                "player" => {
            // carpet-actor subset: spawn / look at / attack|use continuous / stop / kill
            let name = args.first().copied().unwrap_or("").to_string();
            let sub = args.get(1).copied().unwrap_or("");
            match sub {
                "spawn" => {
                    let mut acts = actors().lock().unwrap_or_else(|e| e.into_inner());
                    if acts.len() < 64 && !acts.contains_key(&name) {
                        acts.insert(name.clone(), Arc::new(Actor {
                            name: name.clone(), eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                            pos: Mutex::new((ctx.x, ctx.y, ctx.z)), look: Mutex::new(None),
                            action: Mutex::new(""), held: Mutex::new((0, 0, Vec::new())), inv: Mutex::new(HashMap::new()),
                        }));
                        format!("Spawned {}", name)
                    } else { format!("{} already spawned", name) }
                }
                "look" => {
                    if let Some(a) = actors().lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
                        *a.look.lock().unwrap_or_else(|e| e.into_inner()) = Some((coord(args.get(3).copied().unwrap_or("~"), ctx.x) as i32,
                            coord(args.get(4).copied().unwrap_or("~"), ctx.y) as i32,
                            coord(args.get(5).copied().unwrap_or("~"), ctx.z) as i32));
                        format!("{} looking", name)
                    } else { format!("no actor {}", name) }
                }
                "attack" | "use" => {
                    if let Some(a) = actors().lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
                        *a.action.lock().unwrap_or_else(|e| e.into_inner()) = if sub == "attack" { "attack" } else { "use" };
                        format!("{} -> {}", name, sub)
                    } else { format!("no actor {}", name) }
                }
                "stop" => { if let Some(a) = actors().lock().unwrap_or_else(|e| e.into_inner()).get(&name) { *a.action.lock().unwrap_or_else(|e| e.into_inner()) = ""; } format!("{} stopped", name) }
                "kill" => { actors().lock().unwrap_or_else(|e| e.into_inner()).remove(&name); format!("Killed {}", name) }
                _ => format!("player: unknown subcommand {}", sub),
            }
        }
        "data" => run_data_command(ctx, &args),
        // `/profile` is owner-level (4) and `/transfer` moderator-level (3);
        // both handlers re-check `level` because `required_permission_level`
        // defaults unmapped names to 2 and a level-2 `.mcfunction` frame must
        // never reach either command.
        "profile" => run_profile_command(level, &args),
        // OPS-ADMIN-BUILTIN: `/megu` fans out to policy/audit/rollback/claim/
        // backup/metrics; the handler re-checks `level` per subcommand.
        "megu" => run_megu_command_admin_wired(ctx, level, &args, survival_mod),
        "server" => run_server_directory_command(me, &args),
        "hub" => run_hub_command(me),
        "world" => run_world_command(ctx, &args),
        "aero" => {
            #[cfg(feature = "create-offload")]
            { run_aero_command(ctx, &args) }
            #[cfg(not(feature = "create-offload"))]
            { "Create Aeronautics requires the create-offload feature".into() }
        }
        "transfer" => run_transfer_command(ctx, level, &args),
        // P8c cluster-C diagnostics are owner-level (4) too; each handler
        // re-checks `level` like `run_profile_command` does.
        "debug" => run_debug_command(ctx, level, &args, s),
        "jfr" => run_jfr_command(level, &args),
        "perf" => run_perf_command(level, &args),
        "publish" => run_publish_command(level, &args),
        "list" => {
            // Vanilla `ListPlayersCommand`: `list [uuids]`, where the `uuids`
            // variant prints `name (uuid)` per player instead of the bare name.
            let uuids = match args.as_slice() {
                [] => false,
                ["uuids"] => true,
                _ => return "usage: /list [uuids]".into(),
            };
            let c = clients().lock().unwrap_or_else(|e| e.into_inner());
            let names: Vec<String> = c
                .iter()
                .map(|x| {
                    if uuids {
                        format!("{} ({})", x.name, uuid_text(&x.uuid))
                    } else {
                        x.name.clone()
                    }
                })
                .collect();
            let max_players = live_max_players();
            let joined = names.join(", ");
            record_command_result(names.len() as i32);
            command_feedback_translate(
                "commands.list.players",
                vec![
                    ExecTag::String(NbtString::text(&names.len().to_string())),
                    ExecTag::String(NbtString::text(&max_players.to_string())),
                    ExecTag::String(NbtString::text(&joined)),
                ],
            );
            format!("{} players: {}", names.len(), joined)
        }
        "ban" | "ban-ip" | "banlist" | "pardon" | "pardon-ip" | "whitelist" => {
            run_server_ops_command(ctx, cmd, &args)
        }
        "team" | "teammsg" | "tm" | "tick" | "locate" | "random" | "return" | "ride"
        | "spectate" | "fillbiome" | "place" => {
            exec_p3b_command(ctx, cmd, &args, s)
        }
        "recipe" => run_recipe_command(ctx, &args),
        "seed" => {
            // Vanilla `SeedCommand` answers `commands.seed.success` with
            // `ComponentUtils.copyOnClickText(String.valueOf(seed))` — a
            // translatable 0x6c, not the flat {"text": ...} `system_chat` would
            // build. The seed is a Java `long`, so it prints signed.
            let seed = (WORLD_SEED.load(Ordering::Relaxed) as i64).to_string();
            command_feedback_translate(
                "commands.seed.success",
                vec![copy_on_click_text_component(&seed)],
            );
            format!("Seed: [{seed}]")
        }
        "" => "".into(),
        _ => format!("Unknown command: {}", cmd),
        }
    };
    // A command arm can pin the exact Vanilla feedback component for the wire
    // (`commands.seed.success`, `commands.gamerule.*`); the String reply stays
    // the console and `/execute store` view either way.
    let wire_component = COMMAND_CHAT_COMPONENT.with(|cell| cell.take());
    // Vanilla `/execute ... run <subcmd>` emits only the subcommand's own
    // feedback on the wire, never a synthetic "executed N command(s)" wrapper.
    let suppress_execute_summary =
        cmd == "execute" && wire_component.is_none() && reply.starts_with("executed ");
    if !reply.is_empty() && !suppress_execute_summary {
        if let Some(client) = s {
            // sendCommandFeedback suppresses success output to the executor —
            // errors still surface so a mistyped command is never silently eaten.
            if GR_SEND_COMMAND_FEEDBACK.load(Ordering::Relaxed) != 0
                || command_reply_is_error(&reply)
            {
                let payload = match wire_component {
                    Some(mut nbt) => {
                        nbt.push(0);
                        nbt
                    }
                    None => system_chat(&reply),
                };
                let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, payload);
            }
        } else {
            eprintln!("[cmd] {}", reply);
        }
    }
    reply
}

fn remove_non_mob_entity_by_eid(eid: i32) -> bool {
    let mut hit = false;
    {
        let mut fw = fireworks().lock().unwrap_or_else(|e| e.into_inner());
        let before = fw.len();
        fw.retain(|x| x.eid != eid);
        hit |= fw.len() != before;
    }
    if !hit {
        let mut d = drops().lock().unwrap_or_else(|e| e.into_inner());
        let before = d.len();
        d.retain(|x| x.eid != eid);
        hit |= d.len() != before;
    }
    if !hit {
        let mut t = primed().lock().unwrap_or_else(|e| e.into_inner());
        let before = t.len();
        t.retain(|x| x.eid != eid);
        hit |= t.len() != before;
    }
    if !hit {
        let mut a = arrows().lock().unwrap_or_else(|e| e.into_inner());
        let before = a.len();
        a.retain(|x| x.eid != eid);
        hit |= a.len() != before;
    }
    if !hit {
        let mut p = pearls().lock().unwrap_or_else(|e| e.into_inner());
        let before = p.len();
        p.retain(|x| x.eid != eid);
        hit |= p.len() != before;
    }
    if !hit {
        let mut b = bobbers().lock().unwrap_or_else(|e| e.into_inner());
        let before = b.len();
        b.retain(|x| x.eid != eid);
        hit |= b.len() != before;
    }
    if !hit {
        let mut x = xps().lock().unwrap_or_else(|e| e.into_inner());
        let before = x.len();
        x.retain(|o| o.eid != eid);
        hit |= x.len() != before;
    }
    if hit {
        broadcast_seen_destroy(eid);
    }
    hit
}

fn sweep_remaining_non_mob_entities() -> i32 {
    let gone: Vec<i32> = {
        let mut fw = fireworks().lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<i32> = fw.iter().map(|x| x.eid).collect();
        fw.clear();
        ids
    };
    let count = gone.len() as i32;
    for eid in gone {
        broadcast_seen_destroy(eid);
    }
    count
}

fn parse_clear_predicate_tests(predicate: Option<&str>) -> Result<Vec<ClearCompTest>, String> {
    let mut tests = Vec::new();
    let Some(body) = predicate else {
        return Ok(tests);
    };
    for part in body.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(key) = part.strip_prefix('!') {
            tests.push(ClearCompTest::Lacks(clear_component_key(key)?));
        } else if let Some((key, value)) = part.split_once('=') {
            tests.push(ClearCompTest::Equals(
                clear_component_key(key)?,
                value.trim().trim_matches(['\'', '"']).to_owned(),
            ));
        } else {
            tests.push(ClearCompTest::Has(clear_component_key(part)?));
        }
    }
    Ok(tests)
}

/// `/clear` wrapper adding 1.21.1 `#item_tag` (+ optional `[component=...]`)
/// predicate matching and `max_count = 0` dry-run counting without touching
/// `run_clear_command_parity`.
fn run_clear_command_v26(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    let has_tag = args.iter().any(|a| a.starts_with('#'));
    if !has_tag {
        return run_clear_command_parity(args, me);
    }
    if args.len() > 3 {
        return "usage: /clear [target] [item|#tag] [maxCount]".into();
    }
    let (targets, item_arg, count_arg): (Vec<String>, &str, Option<&str>) = match args {
        [first, rest @ ..] if first.starts_with('#') => (
            me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(),
            *first,
            rest.first().copied(),
        ),
        [first, second, rest @ ..] if first.starts_with('@') => (
            resolve_selector_in(ctx, first),
            *second,
            rest.first().copied(),
        ),
        [first, second, rest @ ..] => {
            let found = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.name == *first)
                .map(|c| vec![c.eid.to_string()])
                .unwrap_or_default();
            (found, *second, rest.first().copied())
        }
        _ => return "usage: /clear [target] [item|#tag] [maxCount]".into(),
    };
    let (tag_token, predicate) = match item_arg.split_once('[') {
        Some((tag, rest)) => match rest.strip_suffix(']') {
            Some(body) => (tag, Some(body)),
            None => return format!("Invalid item predicate '{item_arg}'"),
        },
        None => (item_arg, None),
    };
    let tests = match parse_clear_predicate_tests(predicate) {
        Ok(t) => t,
        Err(err) => return err,
    };
    let members = datapack_item_tag_members(tag_token.trim_start_matches('#'));
    let matching_items: HashSet<i64> = members
        .iter()
        .filter_map(|m| name_to_item(m))
        .collect();
    let max = match count_arg {
        Some(count) => match count.parse::<u32>() {
            Ok(value) => Some(value),
            Err(_) => return "Invalid maximum count".into(),
        },
        None => None,
    };
    let mut removed = 0i64;
    let mut matched_players: Vec<String> = Vec::new();
    let cls = client_snapshot();
    for t in &targets {
        let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) else {
            continue;
        };
        matched_players.push(c.name.clone());
        let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<i16> = inv
            .iter()
            .filter(|(_, stack)| {
                matching_items.contains(&stack.0) && clear_stack_matches(stack, &tests)
            })
            .map(|(&k, _)| k)
            .collect();
        let mut player_removed = 0u32;
        for k in keys {
            let Some((it, cnt, comps)) = inv.get(&k).cloned() else {
                continue;
            };
            let take = if max == Some(0) {
                u32::from(cnt)
            } else {
                max.map(|m| u32::from(cnt).min(m.saturating_sub(player_removed)))
                    .unwrap_or(u32::from(cnt))
            };
            if take == 0 {
                break;
            }
            player_removed += take;
            removed += i64::from(take);
            if max != Some(0) {
                if take == u32::from(cnt) {
                    inv.remove(&k);
                } else {
                    inv.insert(k, (it, cnt - take as u8, comps));
                }
            }
        }
        if max != Some(0) && player_removed > 0 {
            *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
            let mut q = vec![0u8];
            write_varint(&mut q, i64::from(inv_state_next(c)));
            write_varint(&mut q, 46);
            for i in 0..46i16 {
                let (it2, c2, cc2) = inv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
                q.extend_from_slice(&slot_wire(&(it2, c2, cc2)));
            }
            q.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
            if let Ok(mut w) = c.sock.lock() {
                let _ = send_packet(&mut w, 0x13, q);
            }
            drop(inv);
            refresh_equip_attrs(c);
        }
    }
    record_command_result(removed.min(i64::from(i32::MAX)) as i32);
    if matched_players.len() == 1 {
        command_feedback_translate(
            "commands.clear.success.single",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players[0])),
            ],
        );
    } else if matched_players.len() > 1 {
        command_feedback_translate(
            "commands.clear.success.multiple",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players.len().to_string())),
            ],
        );
    }
    format!("Cleared {} item(s)", removed)
}

/// `/xp` / `/experience` wrapper ensuring multi-selector `add`/`set` populates
/// `record_command_result` alongside `run_experience_command`.
fn run_experience_command_v26(args: &[&str], source: Option<&Arc<Client>>) -> String {
    let reply = run_experience_command(args, source);
    if matches!(args.first().copied(), Some("add" | "set")) {
        if let Some(target) = args.get(1) {
            let count = player_command_targets(target, source).len() as i32;
            if !command_reply_is_error(&reply) && count > 0 {
                record_command_result(count);
            }
        }
    }
    reply
}

/// `/damage` wrapper applying position-derived horizontal knockback away from
/// `at <x> <y> <z>` on successful hits.
fn run_damage_command_v26(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    let reply = run_damage_command_parity(ctx, args, me);
    if command_reply_is_error(&reply) {
        return reply;
    }
    if let (Some(&target_tok), Some(["at", sx, sy, sz])) =
        (args.first(), args.get(3..))
    {
        let origin_x = coord(sx, ctx.x);
        let _origin_y = coord(sy, ctx.y);
        let origin_z = coord(sz, ctx.z);
        let targets = if target_tok.starts_with('@') {
            resolve_selector_in(ctx, target_tok)
        } else {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.name == target_tok)
                .map(|c| vec![c.eid.to_string()])
                .unwrap_or_default()
        };
        let cls = client_snapshot();
        for t in &targets {
            if let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) {
                let (px, _, pz, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
                let dx = px - origin_x;
                let dz = pz - origin_z;
                let dist = (dx * dx + dz * dz).sqrt().max(1e-4);
                let vx = ((dx / dist) * 0.4 * 8000.0).clamp(-32000.0, 32000.0) as i16;
                let vy = (0.36 * 8000.0) as i16;
                let vz = ((dz / dist) * 0.4 * 8000.0).clamp(-32000.0, 32000.0) as i16;
                let mut pkt = Vec::with_capacity(11);
                write_varint(&mut pkt, i64::from(c.eid));
                pkt.extend_from_slice(&vx.to_be_bytes());
                pkt.extend_from_slice(&vy.to_be_bytes());
                pkt.extend_from_slice(&vz.to_be_bytes());
                if let Ok(mut w) = c.sock.lock() {
                    let _ = send_packet(&mut w, 0x5a, pkt);
                }
            }
        }
    }
    reply
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_exec_tag_plain(tag: &ExecTag) -> String {
    match tag {
        ExecTag::Byte(v) => v.to_string(),
        ExecTag::Short(v) => v.to_string(),
        ExecTag::Int(v) => v.to_string(),
        ExecTag::Long(v) => v.to_string(),
        ExecTag::Float(v) => v.to_string(),
        ExecTag::Double(v) => v.to_string(),
        ExecTag::String(s) => s.to_utf8().unwrap_or_default(),
        _ => String::new(),
    }
}

fn resolve_nbt_node_value(ctx: &CmdCtx, obj: &J, path: &str) -> String {
    let read_path = |root: &ExecTag| -> String {
        let mut cur = root;
        for seg in path.split('.') {
            if seg.is_empty() {
                continue;
            }
            let Some(next) = cur.get(seg) else {
                return String::new();
            };
            cur = next;
        }
        format_exec_tag_plain(cur)
    };
    if let Some(J::Str(storage_id)) = obj.get("storage") {
        let key = dp_norm_id(storage_id);
        let guard = execute_storage().lock().unwrap_or_else(|e| e.into_inner());
        return guard.get(&key).map(read_path).unwrap_or_default();
    }
    if let Some(J::Str(block_pos)) = obj.get("block") {
        let parts: Vec<&str> = block_pos.split_whitespace().collect();
        if parts.len() == 3 {
            let pos = (
                coord(parts[0], ctx.x) as i32,
                coord(parts[1], ctx.y) as i32,
                coord(parts[2], ctx.z) as i32,
            );
            let guard = data_block_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            return guard
                .get(&(cmd_dim(ctx), pos.0, pos.1, pos.2))
                .map(read_path)
                .unwrap_or_default();
        }
    }
    if let Some(J::Str(entity_sel)) = obj.get("entity") {
        let ids = resolve_selector_in(ctx, entity_sel);
        if let Some(first) = ids.first() {
            let key = if let Some(eid) = first.strip_prefix("m:") {
                format!("e:{eid}")
            } else {
                format!("e:{first}")
            };
            let guard = data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            return guard.get(&key).map(read_path).unwrap_or_default();
        }
    }
    String::new()
}

fn render_resolved_json_node(ctx: &CmdCtx, node: &J, me: Option<&Arc<Client>>) -> String {
    match node {
        J::Null => "null".to_owned(),
        J::Num(n) => {
            if n.fract() == 0.0 && n.abs() < (i64::MAX as f64) {
                (*n as i64).to_string()
            } else {
                n.to_string()
            }
        }
        J::Str(s) => json_escape_str(s),
        J::Arr(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|it| render_resolved_json_node(ctx, it, me))
                .collect();
            format!("[{}]", parts.join(","))
        }
        J::Obj(entries) => {
            let mut out_fields: Vec<String> = Vec::with_capacity(entries.len());
            let mut dynamic_text: Option<String> = None;
            if let Some(J::Str(sel)) = node.get("selector") {
                let ids = resolve_selector_in(ctx, sel);
                let cls = client_snapshot();
                let sep = match node.get("separator") {
                    Some(J::Str(s)) => s.as_str(),
                    _ => ", ",
                };
                let names: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        cls.iter()
                            .find(|c| c.eid.to_string() == *id)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| id.clone())
                    })
                    .collect();
                dynamic_text = Some(names.join(sep));
            } else if let Some(score_obj @ J::Obj(_)) = node.get("score") {
                let raw_name = match score_obj.get("name") {
                    Some(J::Str(s)) => s.as_str(),
                    _ => "",
                };
                let objective = match score_obj.get("objective") {
                    Some(J::Str(s)) => s.as_str(),
                    _ => "",
                };
                let holder = if raw_name == "*" {
                    me.map(|c| c.name.as_str()).unwrap_or("")
                } else {
                    raw_name
                };
                let val = scoreboard()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(holder, objective)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                dynamic_text = Some(val);
            } else if let Some(J::Str(nbt_path)) = node.get("nbt") {
                dynamic_text = Some(resolve_nbt_node_value(ctx, node, nbt_path));
            }

            if let Some(text) = dynamic_text {
                out_fields.push(format!("\"text\":{}", json_escape_str(&text)));
            }
            for (k, v) in entries {
                if matches!(
                    k.as_str(),
                    "selector" | "separator" | "score" | "nbt" | "storage" | "block" | "entity"
                ) {
                    continue;
                }
                if k == "text" && node.get("selector").is_some()
                    || k == "text" && node.get("score").is_some()
                    || k == "text" && node.get("nbt").is_some()
                {
                    continue;
                }
                out_fields.push(format!(
                    "{}:{}",
                    json_escape_str(k),
                    render_resolved_json_node(ctx, v, me)
                ));
            }
            format!("{{{}}}", out_fields.join(","))
        }
    }
}

/// Resolve dynamic `selector`, `score`, and `nbt` nodes in `/tellraw` & `/title`
/// JSON text components. Fast-path returns `raw` verbatim when none are present.
fn resolve_dynamic_text_component(ctx: &CmdCtx, raw: &str, me: Option<&Arc<Client>>) -> String {
    if !raw.contains("\"selector\"") && !raw.contains("\"score\"") && !raw.contains("\"nbt\"") {
        return raw.to_owned();
    }
    let Some(parsed) = jparse(raw.as_bytes()) else {
        return raw.to_owned();
    };
    render_resolved_json_node(ctx, &parsed, me)
}

/// `run_command_ctx` with the source pinned instead of derived from `ctx.me`.
///
/// `Some(level)` declares "this dispatch is a non-console source carrying
/// `level`": command blocks pass `Some(2)` because vanilla runs them through a
/// `CommandSourceStack` at exactly permission level 2, and the `/execute` lane
/// passes the level of the invocation that opened its branches, so neither can
/// regain the console's 4. `None` keeps the frame the caller already runs in —
/// a nested re-entry must never clear a pinned level and fall back to the
/// console — so a top-level call with no frame is the one that derives the
/// level from the executor (console 4, players their ops.json level).
fn run_command_ctx_level(
    ctx: &CmdCtx,
    msg: &str,
    s: &mut Option<&Client>,
    source_level: Option<u8>,
) -> String {
    struct RestoreLevel(Option<u8>);
    impl std::ops::Drop for RestoreLevel {
        fn drop(&mut self) {
            PINNED_COMMAND_LEVEL.with(|cell| cell.set(self.0));
        }
    }
    let previous = PINNED_COMMAND_LEVEL.with(|cell| match source_level {
        Some(level) => cell.replace(Some(level.min(CONSOLE_SOURCE_LEVEL))),
        None => cell.get(),
    });
    let _restore = RestoreLevel(previous);
    run_command_ctx(ctx, msg, s)
}

/// One dispatched line's Vanilla `CommandResult`.
///
/// `/execute store result` records the integer a command reports and
/// `/execute store success` records whether it completed, so the two facts are
/// carried separately: a command that ends with a result of `0` (`/clear` on an
/// empty inventory) succeeded, and reporting it as a failure would be wrong.
/// `message` is the feedback the executor already received.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CommandOutcome {
    success: bool,
    result: i32,
    message: String,
}

impl CommandOutcome {
    fn ok(result: i32, message: impl Into<String>) -> Self {
        Self {
            success: true,
            result,
            message: message.into(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self {
            success: false,
            result: 0,
            message: message.into(),
        }
    }

    /// The `Result` the `/execute` evaluator threads through its branches:
    /// `Err` is a command that did not complete, `Ok` one that did — whatever
    /// integer it reported.
    fn into_result(self) -> Result<i32, String> {
        if self.success {
            Ok(self.result)
        } else {
            Err(self.message)
        }
    }
}

thread_local! {
    /// The integer result the dispatcher arm executing the current line handed
    /// over through `record_command_result`. The arm that computed a count is
    /// the only place that count exists, so it reports it here instead of
    /// leaving `/execute store result` to re-derive it from feedback text.
    static COMMAND_RESULT: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// Report the integer result of the arm currently executing. Commands that
/// report no count of their own keep Vanilla's default result of `1`.
fn record_command_result(result: i32) {
    COMMAND_RESULT.with(|cell| cell.set(Some(result)));
}

thread_local! {
    /// The anonymous-NBT text component a command arm pinned for the 0x6c
    /// feedback packet about to be sent. Vanilla `sendSuccess` carries
    /// `{"translate": ...}` compounds for `/seed` and `/gamerule`; the flat
    /// `{"text": ...}` `system_chat` builds stays the fallback for every
    /// other command and the console view.
    static COMMAND_CHAT_COMPONENT: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
}

/// A `{"text": "<literal>"}` component — the shape a translatable `with`
/// argument takes on the wire when the command passes a plain string.
fn literal_text_component(text: &str) -> ExecTag {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        NbtString::text("text"),
        ExecTag::String(NbtString::text(text)),
    );
    ExecTag::Compound(fields)
}

/// `ComponentUtils.copyOnClickText`: the literal styled green with a
/// `copy_to_clipboard` click, a `chat.copy.click` hover and the text as its
/// insertion, then `wrapInSquareBrackets` (`chat.square_brackets`).
fn copy_on_click_text_component(text: &str) -> ExecTag {
    fn compound(pairs: Vec<(&str, ExecTag)>) -> ExecTag {
        ExecTag::Compound(
            pairs
                .into_iter()
                .map(|(k, v)| (NbtString::text(k), v))
                .collect(),
        )
    }
    let string = |v: &str| ExecTag::String(NbtString::text(v));
    let literal = compound(vec![
        ("text", string(text)),
        ("color", string("green")),
        (
            "clickEvent",
            compound(vec![
                ("action", string("copy_to_clipboard")),
                ("value", string(text)),
            ]),
        ),
        (
            "hoverEvent",
            compound(vec![
                ("action", string("show_text")),
                ("contents", compound(vec![("translate", string("chat.copy.click"))])),
            ]),
        ),
        ("insertion", string(text)),
    ]);
    compound(vec![
        ("translate", string("chat.square_brackets")),
        ("with", exec_tag_homogeneous_list(vec![literal])),
    ])
}

/// Pin the Vanilla translatable feedback component for the command currently
/// dispatching: `{"translate": "<key>", "with": [<args>]}` serialized as the
/// anonymous NBT protocol 767's 0x6c `system_chat` carries.
fn command_feedback_translate(key: &str, args: Vec<ExecTag>) {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        NbtString::text("translate"),
        ExecTag::String(NbtString::text(key)),
    );
    if !args.is_empty() {
        fields.insert(NbtString::text("with"), exec_tag_homogeneous_list(args));
    }
    if let Ok(nbt) = nbt::write_network_nbt(&ExecTag::Compound(fields)) {
        COMMAND_CHAT_COMPONENT.with(|cell| *cell.borrow_mut() = Some(nbt));
    }
}

/// `run_command_ctx_level` with Vanilla's typed result attached — the channel
/// `/execute store result|success` consumes. A command that did not complete is
/// reported through the shared `command_reply_is_error` classification (the
/// dispatcher's failure contract is the text it returns); a completed one
/// carries either the integer its arm recorded or Vanilla's default of `1`.
fn run_command_outcome_level(
    ctx: &CmdCtx,
    msg: &str,
    s: &mut Option<&Client>,
    source_level: Option<u8>,
) -> CommandOutcome {
    COMMAND_RESULT.with(|cell| cell.set(None));
    let message = run_command_ctx_level(ctx, msg, s, source_level);
    let recorded = COMMAND_RESULT.with(|cell| cell.replace(None));
    // The dispatcher's failure contract is its reply text, so that answer wins
    // over a recorded count: a command that failed must not report the count it
    // would have produced.
    if command_reply_is_error(&message) {
        return CommandOutcome::failed(message);
    }
    // A command that reports no count of its own completes with Vanilla's
    // default result of 1.
    CommandOutcome::ok(recorded.unwrap_or(1), message)
}

/// Disconnect one online player the way `/kick` does.
fn kick_client(client: &Arc<Client>, text: &str) {
    let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
    play_disconnect(&mut socket, text);
    let _ = socket.shutdown(std::net::Shutdown::Both);
}

/// `/ban`, `/ban-ip`, `/banlist`, `/pardon`, `/pardon-ip`, `/whitelist` against
/// the live registries in the server working directory (where the Vanilla-named
/// files live). After a mutation, online players who no longer pass Vanilla's
/// `canPlayerLogin` order are dropped: a fresh player/IP ban disconnects the
/// matching clients, and an enforced whitelist disconnects everyone who is not
/// whitelisted or an operator.
fn run_server_ops_command(ctx: &CmdCtx, cmd: &str, args: &[&str]) -> String {
    let input = std::iter::once(cmd)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ");
    let source = command_source_name(ctx);
    // `created` wants a real timestamp (entries persist across restarts):
    // reuse the advancement lane's epoch read rather than add a clock site.
    let now = advancement_time_ms().to_string();
    let dir = std::path::Path::new(".");
    // First ops command loads the persisted files once, so a `/whitelist add`
    // or `/ban` cannot overwrite entries the files already held.
    static OPS_FILES_LOADED: AtomicBool = AtomicBool::new(false);
    if !OPS_FILES_LOADED.swap(true, Ordering::Relaxed) {
        match BanRegistry::load(dir) {
            Ok(bans) => *ban_registry().lock().unwrap_or_else(|e| e.into_inner()) = bans,
            Err(error) => eprintln!("[spine] could not load ban lists: {error}"),
        }
        match WhitelistRegistry::load(&dir.join(WHITELIST_FILE)) {
            Ok(list) => *whitelist_registry().lock().unwrap_or_else(|e| e.into_inner()) = list,
            Err(error) => eprintln!("[spine] could not load {WHITELIST_FILE}: {error}"),
        }
    }
    let (reply, kicks) = {
        let mut bans = ban_registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut whitelist = whitelist_registry().lock().unwrap_or_else(|e| e.into_inner());
        exec_server_ops_command(&input, &mut bans, &mut whitelist, dir, &source, &now)
    };
    let ip_ban_reason = |client: &Arc<Client>| -> Option<String> {
        let ip = client.sock.lock().unwrap_or_else(|e| e.into_inner()).peer_addr().ok()?.ip().to_string();
        ban_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ip_ban(&ip)
            .map(|ban| {
                format!(
                    "Your IP address is banned from this server.\nReason: {}",
                    ban.reason
                )
            })
    };
    for client in client_snapshot() {
        if kicks
            .iter()
            .any(|name| client.name.eq_ignore_ascii_case(name))
        {
            let text = ban_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .player_ban(&client.name)
                .map(|ban| {
                    format!("You are banned from this server.\nReason: {}", ban.reason)
                })
                .unwrap_or_else(|| "You are banned from this server.".to_owned());
            kick_client(&client, &text);
        } else if cmd == "ban-ip" {
            if let Some(text) = ip_ban_reason(&client) {
                kick_client(&client, &text);
            }
        }
    }
    if whitelist_registry().lock().unwrap_or_else(|e| e.into_inner()).enabled {
        for client in client_snapshot() {
            let admitted = whitelist_registry().lock().unwrap_or_else(|e| e.into_inner()).contains(&client.name)
                || ops_registry().lock().unwrap_or_else(|e| e.into_inner()).is_op(&client.name);
            if !admitted {
                kick_client(&client, "You are not white-listed on this server!");
            }
        }
    }
    reply
}

/// `/recipe give|take <targets> <recipe|*>` — applies the delta to each target's
/// `PlayerRecipeBook` and pushes the S2C `0x41` updates the outcome carries.
fn run_recipe_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let &[verb, targets, recipe] = args else {
        return "usage: /recipe <give|take> <targets> <recipe|*>".into();
    };
    let verb = match verb {
        "give" => RecipeCommandVerb::Give,
        "take" => RecipeCommandVerb::Take,
        _ => return "usage: /recipe <give|take> <targets> <recipe|*>".into(),
    };
    let universe: Vec<String> = recipe_ids().lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    if recipe != "*" && !universe.iter().any(|id| id == recipe) {
        return format!("Unknown recipe '{recipe}'");
    }
    let targets = player_command_targets(targets, ctx.me.as_ref());
    if targets.is_empty() {
        return "No player found".into();
    }
    let mut books = recipe_books().lock().unwrap_or_else(|e| e.into_inner());
    let mut total_changed = 0usize;
    let mut players_changed = 0usize;
    for client in &targets {
        let book = books
            .entry(client.uuid)
            .or_default();
        let Some(outcome) = exec_recipe_command(book, verb, &universe, recipe) else {
            return format!("Unknown recipe '{recipe}'");
        };
        if !outcome.changed.is_empty() {
            players_changed += 1;
            total_changed += outcome.changed.len();
            for payload in outcome.packets {
                let _ = send_packet(&mut client.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x41, payload);
            }
        }
    }
    let single = targets.len() == 1;
    let name = targets[0].name.as_str();
    if total_changed > 0 {
        record_command_result(total_changed as i32);
    }
    match (verb, total_changed, single) {
        (RecipeCommandVerb::Give, 0, _) => "No new recipes could be given".into(),
        (RecipeCommandVerb::Give, n, true) => {
            command_feedback_translate(
                "commands.recipe.give.success.single",
                vec![
                    ExecTag::String(NbtString::text(&n.to_string())),
                    ExecTag::String(NbtString::text(name)),
                ],
            );
            format!("Unlocked {n} recipes for {name}")
        }
        (RecipeCommandVerb::Give, n, false) => {
            command_feedback_translate(
                "commands.recipe.give.success.multiple",
                vec![
                    ExecTag::String(NbtString::text(&n.to_string())),
                    ExecTag::String(NbtString::text(&players_changed.to_string())),
                ],
            );
            format!("Unlocked {n} recipes for {players_changed} players")
        }
        (RecipeCommandVerb::Take, 0, _) => "No recipes could be taken".into(),
        (RecipeCommandVerb::Take, n, true) => {
            command_feedback_translate(
                "commands.recipe.take.success.single",
                vec![
                    ExecTag::String(NbtString::text(&n.to_string())),
                    ExecTag::String(NbtString::text(name)),
                ],
            );
            format!("Took {n} recipes from {name}")
        }
        (RecipeCommandVerb::Take, n, false) => {
            command_feedback_translate(
                "commands.recipe.take.success.multiple",
                vec![
                    ExecTag::String(NbtString::text(&n.to_string())),
                    ExecTag::String(NbtString::text(&players_changed.to_string())),
                ],
            );
            format!("Took {n} recipes from {players_changed} players")
        }
    }
}

/// Whether a command reply is a failure the player should see even when
/// `sendCommandFeedback` is off. The replies are plain strings, so the check
/// names the failure phrasings the handlers actually produce — including the
/// two `/summon` and datapack refusals that carry no command-shaped prefix.
fn command_reply_is_error(reply: &str) -> bool {
    let lower = reply.to_ascii_lowercase();
    [
        "usage:",
        "unknown command",
        "unknown gamerule",
        "unknown ",
        "invalid ",
        "expected ",
        "cannot ",
        "can't ",
        "could not",
        "no player",
        "no entity",
        "only players ",
        "only one ",
        "found no elements",
        "no item",
        "no block",
        "no team",
        "no advancement",
        "no new recipes",
        "no recipes",
        "not riding",
        "not found",
        "not a container",
        "not a block entity",
        "unable to apply",
        "unable to modify",
        "has no slot ",
        "outside the world",
        "too many ",
        "mob cap ",
        "unsupported ",
        "not supported",
        "already exists",
        "is locked",
        "is not a trigger",
        "is read-only",
        "is too long",
        "is too large",
        "is too small",
        "nothing changed",
        "already set to ",
        "already empty",
        "cleared 0 ",
        "is already present",
        "is not present",
        "has no modifier ",
        "does not have attribute",
        "experience points must be below",
        "clone regions overlap",
        "no blocks were ",
        "target doesn't have",
        "must be an integer",
        "exceeds maximum stack size",
        "reversed",
        "failed",
        "error",
        "permission",
        "is not marked for force loading",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod security_command_tests {
    use super::command_allowed_for_player;
    #[test]
    fn clients_can_run_social_and_read_only_commands() {
        for cmd in ["help", "list"] {
            assert!(command_allowed_for_player(cmd, &[]), "{cmd}");
        }
        for cmd in ["me", "msg", "tell", "w"] {
            assert!(command_allowed_for_player(cmd, &[]), "{cmd}");
        }
        assert!(command_allowed_for_player("time", &["query", "daytime"]));
        for (cmd, args) in [
            ("stop", vec![]),
            ("give", vec!["Steve", "diamond"]),
            ("gamemode", vec!["creative"]),
            ("setblock", vec!["0", "64", "0", "stone"]),
            ("execute", vec!["run", "stop"]),
            ("function", vec!["spine:hello"]),
            ("time", vec!["set", "night"]),
            ("scoreboard", vec!["players", "set"]),
            ("seed", vec![]),
            ("", vec![]),
        ] {
            assert!(!command_allowed_for_player(cmd, &args), "{cmd}");
        }
    }

    #[test]
    fn privileged_commands_are_advertised_only_to_operators() {
        let regular = super::command_tree(false);
        let operator = super::command_tree(true);
        for name in ["me", "msg", "tell", "w"] {
            assert!(regular.child(name).is_some(), "{name}");
        }
        for name in ["kick", "setidletimeout"] {
            assert!(regular.child(name).is_none(), "{name}");
            assert!(operator.child(name).is_some(), "{name}");
        }
    }
}

#[cfg(test)]
mod command_source_permission_tests {
    // Lane A9 — a command source carries its permission level *and* its
    // identity through dispatch. `CmdCtx::me` records only a *player* executor,
    // so reading `None` as "the console" is what hands a command block, a
    // `.mcfunction` frame opened from one, or the entity `/execute as` selected
    // the console's level-4 rights.
    use super::*;

    fn console() -> CmdCtx {
        CmdCtx {
            me: None,
            x: 0.5,
            y: 64.0,
            z: 0.5,
        }
    }

    fn pin(level: Option<u8>) {
        PINNED_COMMAND_LEVEL.with(|cell| cell.set(level));
    }

    /// A throwaway datapack under a name only these tests use. It is dropped
    /// with the guard, so a red assertion cannot leave it installed for a
    /// sibling test's `/datapack list`.
    struct SourcePack(&'static str);

    impl std::ops::Drop for SourcePack {
        fn drop(&mut self) {
            packs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|installed| installed.name != self.0);
        }
    }

    fn source_pack(pack: &'static str, function: &str, lines: &[&str]) -> SourcePack {
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Datapack {
                name: pack.to_owned(),
                functions: [(
                    format!("a9src:{function}"),
                    lines.iter().map(|line| (*line).to_owned()).collect(),
                )]
                .into_iter()
                .collect(),
                load: Vec::new(),
                tick: Vec::new(),
            });
        SourcePack(pack)
    }

    /// Restore the autosave toggle when the test ends, however it ends.
    struct Autosave(bool);

    impl std::ops::Drop for Autosave {
        fn drop(&mut self) {
            AUTOSAVE_ENABLED.store(self.0, Ordering::Relaxed);
        }
    }

    fn autosave_on() -> Autosave {
        let previous = AUTOSAVE_ENABLED.load(Ordering::Relaxed);
        AUTOSAVE_ENABLED.store(true, Ordering::Relaxed);
        Autosave(previous)
    }

    /// Only a dispatch with no pinned frame is the console. A non-player source
    /// has no player executor either, so the pin is what keeps the two apart.
    #[test]
    fn a_missing_player_executor_is_not_the_console() {
        let ctx = console();
        assert_eq!(command_source(None), CommandSource::Console);
        assert!(command_source_is_console(&ctx));
        assert_eq!(command_permission_level(None), CONSOLE_SOURCE_LEVEL);
        pin(Some(2));
        assert_eq!(command_source(None), CommandSource::Pinned);
        assert!(!command_source_is_console(&ctx));
        assert_eq!(
            command_permission_level(None),
            2,
            "the pinned level is the source's"
        );
        assert_eq!(command_source_name(&ctx), "CommandBlock");
        pin(Some(4));
        assert_eq!(command_permission_level(None), 4);
        assert!(
            !command_source_is_console(&ctx),
            "a level-4 frame is still not the console"
        );
        pin(None);
        assert_eq!(command_source_name(&ctx), "Server");
    }

    /// `/execute as <entity>` replaces the executor with a non-player entity:
    /// the invocation's level travels with it, and the console's identity does
    /// not.
    #[test]
    fn execute_as_carries_the_invoking_level_not_the_console_identity() {
        let _world = world_guard();
        let _autosave = autosave_on();
        let ctx = console();
        // A level-2 source running `/execute as @e[type=armor_stand] run …`
        // keeps 2: the level-4 command stays refused even though `ctx.me` is
        // None for the whole branch.
        let denied = run_command_outcome_level(&ctx, "/save-off", &mut None, Some(2));
        assert!(!denied.success, "{denied:?}");
        assert_eq!(
            denied.message,
            "You do not have permission to run that command"
        );
        assert!(AUTOSAVE_ENABLED.load(Ordering::Relaxed));
        // The same branch at level 4 keeps level-4 rights…
        let allowed = run_command_outcome_level(&ctx, "/save-off", &mut None, Some(4));
        assert!(allowed.success, "{allowed:?}");
        assert_eq!(allowed.message, "Automatic saving is now disabled");
        assert!(!AUTOSAVE_ENABLED.load(Ordering::Relaxed));
        // …but never the console's identity, at any level: the console-only
        // diagnostic stays unreachable while the console itself still gets it.
        for level in [2, 4] {
            assert_eq!(
                run_command_ctx_level(&ctx, "/status", &mut None, Some(level)),
                "Unknown command: status",
                "a non-player source at level {level} must not read the console diagnostic"
            );
        }
        assert!(run_command_ctx(&ctx, "/status", &mut None).starts_with("Status: "));
    }

    /// A nested re-entry without an explicit level inherits the pinned frame.
    /// Clearing it would drop a command block or a `.mcfunction` frame back to
    /// the console's level 4 mid-dispatch.
    #[test]
    fn a_nested_dispatch_inherits_the_pinned_source() {
        let _world = world_guard();
        let _autosave = autosave_on();
        let ctx = console();
        pin(Some(2));
        assert_eq!(
            run_command_ctx_level(&ctx, "/save-off", &mut None, None),
            "You do not have permission to run that command"
        );
        assert_eq!(
            PINNED_COMMAND_LEVEL.with(std::cell::Cell::get),
            Some(2),
            "a nested `None` dispatch must keep the pinned level"
        );
        pin(None);
        // With no frame at all the same call is the console's, and the frame is
        // restored — not left installed — once the dispatch ends.
        assert!(run_command_ctx_level(&ctx, "/status", &mut None, None).starts_with("Status: "));
        assert_eq!(PINNED_COMMAND_LEVEL.with(std::cell::Cell::get), None);
    }

    /// `.mcfunction` frames opened by a non-player source keep its level and
    /// its identity: each line re-enters the dispatcher through the legacy
    /// entry point, which carries no level of its own.
    #[test]
    fn function_frames_keep_the_opening_source_level() {
        let _world = world_guard();
        let _autosave = autosave_on();
        let _pack = source_pack("a9src-frame", "frame", &["save-off"]);
        let ctx = console();
        assert_eq!(
            run_command_ctx_level(&ctx, "/function a9src:frame", &mut None, Some(2)),
            "ran 1 commands"
        );
        assert!(
            AUTOSAVE_ENABLED.load(Ordering::Relaxed),
            "a level-2 function frame must not run a level-4 line"
        );
        assert_eq!(
            run_command_ctx_level(&ctx, "/function a9src:frame", &mut None, Some(4)),
            "ran 1 commands"
        );
        assert!(
            !AUTOSAVE_ENABLED.load(Ordering::Relaxed),
            "the level travels into the frame; only the console identity does not"
        );
    }

    /// The macro rule the `/execute` lane relies on is untouched by the source
    /// frame: a `$` function called without `with` instantiates nothing, so no
    /// line runs — not even one the pinned level would allow.
    #[test]
    fn an_uninstantiated_macro_function_runs_no_line_inside_a_pinned_frame() {
        let _world = world_guard();
        let _autosave = autosave_on();
        let _pack = source_pack("a9src-macro", "macro", &["$save-off"]);
        let ctx = console();
        assert_eq!(
            run_command_ctx_level(&ctx, "/function a9src:macro", &mut None, Some(4)),
            "ran 0 commands"
        );
        assert!(AUTOSAVE_ENABLED.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod p5f_parity_tests {
    // Lane P5f — issues #96, #97, #98, #165, #167, #173, #175, #176, plus the
    // /forceload query result fix for `execute store result`.
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    /// Parks the live mob list for the duration of a fixture and puts it back on
    /// drop. `@e[type=zombie]` is a global scan, so a mob a previous fixture left
    /// behind would be selected as one of this fixture's targets — and without the
    /// vanilla data every entity is registered `MISC` (persistent), so the
    /// despawn sweep never clears such a leftover.
    struct LiveMobs(Vec<Arc<Mob>>);

    impl LiveMobs {
        fn take() -> Self {
            Self(std::mem::take(
                &mut *mobs().lock().unwrap_or_else(|e| e.into_inner()),
            ))
        }
    }

    impl std::ops::Drop for LiveMobs {
        fn drop(&mut self) {
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.0);
            bump_mob_death_epoch();
        }
    }

    fn p5f_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn p5f_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn p5f_client(eid: i32, name: &str, x: f64, y: f64, z: f64) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0, 0.0, true);
        (Arc::new(client), receiver)
    }

    #[cfg(megu_vanilla_data)]
    fn p5f_loot_table(item: i64) -> Vec<LootPool> {
        vec![LootPool {
            rolls: 1,
            chance: 1.0,
            funcs: Vec::new(),
            entries: vec![LootEntry {
                item,
                min: 1,
                max: 1,
                funcs: Vec::new(),
            }],
        }]
    }

    /// Install `body` as the raw datapack document for `id` — the channel
    /// `/reload` publishes — and return an undo closure. The content revision is
    /// bumped on both edges so the parsed-table cache re-reads.
    #[cfg(megu_vanilla_data)]
    fn p5f_install_loot_json(id: &str, body: &str) -> impl FnOnce() {
        let key = id.to_string();
        let previous = raw_loot_tables()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), body.to_string());
        CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        move || {
            CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
            let mut tables = raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
            match previous {
                Some(body) => {
                    tables.insert(key, body);
                }
                None => {
                    tables.remove(&key);
                }
            }
            CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        }
    }

    // #96/#173 — vanilla `/weather` reads a TimeArgument whose bare number is
    // SECONDS (*20 ticks), and an omitted duration is a seeded roll in the
    // per-mode vanilla range.
    #[test]
    fn p5f_parity_weather_time_argument_and_default_ranges() {
        assert_eq!(weather_time_argument("60"), Some(1200));
        assert_eq!(weather_time_argument("20t"), Some(20));
        assert_eq!(weather_time_argument("60s"), Some(1200));
        assert_eq!(weather_time_argument("2d"), Some(48_000));
        assert_eq!(weather_time_argument("0.5s"), Some(10));
        assert_eq!(weather_time_argument("bogus"), None);
        assert_eq!(weather_time_argument("-1"), None);
        assert_eq!(weather_time_argument("NaN"), None);
        assert_eq!(weather_time_argument(""), None);
        for (mode, lo, hi) in [
            ("clear", 12_000i64, 180_000i64),
            ("rain", 12_000, 24_000),
            ("thunder", 3_600, 15_600),
        ] {
            let rolled = weather_default_ticks(mode);
            assert!(
                (lo..=hi).contains(&rolled),
                "{mode} default {rolled} outside {lo}..={hi}"
            );
        }
    }

    #[test]
    fn p5f_parity_weather_command_durations_state_and_fail_closed() {
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        assert_eq!(p5f_run(&ctx, "/weather rain 30"), "Weather: rain");
        assert_eq!(RAINING.load(Ordering::Relaxed), 600);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 0);
        assert_eq!(p5f_run(&ctx, "/weather thunder 10s"), "Weather: thunder");
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 200);
        assert_eq!(RAINING.load(Ordering::Relaxed), 200);
        assert_eq!(p5f_run(&ctx, "/weather rain 20t"), "Weather: rain");
        assert_eq!(RAINING.load(Ordering::Relaxed), 20);
        // An omitted duration is a seeded roll inside the vanilla range.
        assert_eq!(p5f_run(&ctx, "/weather rain"), "Weather: rain");
        let rolled = RAINING.load(Ordering::Relaxed);
        assert!((12_000..=24_000).contains(&rolled), "rain default {rolled}");
        assert_eq!(p5f_run(&ctx, "/weather clear"), "Weather: clear");
        assert_eq!(RAINING.load(Ordering::Relaxed), 0);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 0);
        // Bad mode, bad duration, and extra args all fail closed.
        assert!(p5f_run(&ctx, "/weather bogus").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/weather rain -5").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/weather rain bogus").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/weather rain 5 extra").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/weather").starts_with("usage:"));
    }

    // #97/#167 — unknown blocks fail closed; keep/destroy/replace and the
    // {snbt} block-entity payload all behave like vanilla.
    #[test]
    fn p5f_parity_setblock_fails_closed_on_unknown_and_bad_args() {
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        assert_eq!(
            p5f_run(&ctx, "/setblock 0 60 0 minecraft:not_a_real_block"),
            "Unknown block 'minecraft:not_a_real_block'"
        );
        assert!(p5f_run(&ctx, "/setblock 0 60 0").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/setblock 0 60 0 stone sideways").starts_with("usage:"));
        // Unbalanced glue never reaches the parser: the tokenizer rejects it.
        assert!(p5f_run(&ctx, "/setblock 0 60 0 stone{oops").starts_with("Invalid command:"));
        // Balanced but malformed SNBT reaches the parser and fails closed.
        assert!(p5f_run(&ctx, "/setblock 0 60 0 stone{oops}").starts_with("Invalid block entity data"));
        assert_eq!(
            p5f_run(&ctx, "/setblock 0 400 0 stone"),
            "Block position is outside the world"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5f_parity_setblock_keep_destroy_replace_and_snbt() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let ctx = p5f_ctx(None);
        let stone = name_to_state("minecraft:stone").unwrap();
        let gold = name_to_state("minecraft:gold_block").unwrap();
        let pos = (30, 80, 30);
        assert!(p5f_run(&ctx, "/setblock 30 80 30 minecraft:stone").starts_with("Set block"));
        // keep refuses to overwrite a non-air block, works on air.
        assert_eq!(
            p5f_run(&ctx, "/setblock 30 80 30 minecraft:gold_block keep"),
            "Could not set the block"
        );
        assert_eq!(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2), stone);
        assert!(p5f_run(&ctx, "/setblock 31 80 30 minecraft:gold_block keep").starts_with("Set block"));
        assert_eq!(block_at_dim(DimId::Overworld, 31, 80, 30), gold);
        // destroy drops the old block then replaces it.
        let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert!(p5f_run(&ctx, "/setblock 30 80 30 minecraft:gold_block destroy").starts_with("Set block"));
        assert_eq!(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2), gold);
        let gained = drops().lock().unwrap_or_else(|e| e.into_inner()).len() - drops_before;
        assert!(gained >= 1, "destroy should have dropped the old block");
        // replace is the default.
        assert!(p5f_run(&ctx, "/setblock 31 80 30 minecraft:stone").starts_with("Set block"));
        assert_eq!(block_at_dim(DimId::Overworld, 31, 80, 30), stone);
        // A glued {snbt} payload files Items into the container store.
        let reply = p5f_run(
            &ctx,
            r#"/setblock 32 80 30 minecraft:chest{Items:[{id:"minecraft:stone",Count:3b,Slot:2b}]}"#,
        );
        assert!(reply.starts_with("Set block"), "{reply}");
        let slots = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block((DimId::Overworld, 32, 80, 30)))
            .cloned()
            .unwrap_or_default();
        let stone_item = name_to_item("stone").unwrap();
        assert_eq!(slots.get(&2).map(|s| (s.0, s.1)), Some((stone_item, 3)));
        // A bare {snbt} token works the same way.
        let reply = p5f_run(
            &ctx,
            r#"/setblock 33 80 30 minecraft:chest {Items:[{id:"minecraft:diamond",Count:1b,Slot:0b}]} keep"#,
        );
        assert!(reply.starts_with("Set block"), "{reply}");
        let slots = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block((DimId::Overworld, 33, 80, 30)))
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            slots.get(&0).map(|s| (s.0, s.1)),
            Some((name_to_item("diamond").unwrap(), 1))
        );
    }

    // #98 — one quote/bracket/brace-aware tokenizer for every command path.
    #[test]
    fn p5f_parity_split_command_args_quotes_brackets_and_braces() {
        let args = split_command_args(
            r#"setblock 0 64 0 chest{Items:[{id:"minecraft:stone"}]} keep"#,
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "setblock",
                "0",
                "64",
                "0",
                r#"chest{Items:[{id:"minecraft:stone"}]}"#,
                "keep"
            ]
        );
        let args = split_command_args(r#"tp @e[name="My Mob",limit=1] 0 64 0"#).unwrap();
        assert_eq!(args[1], r#"@e[name="My Mob",limit=1]"#);
        let args = split_command_args("give @s \"quoted item\"").unwrap();
        assert_eq!(args[2], "\"quoted item\"");
        let args = split_command_args("give @s \"say \\\"hi\\\"\"").unwrap();
        assert_eq!(args[2], "\"say \\\"hi\\\"\"");
        assert!(split_command_args("setblock 0 0 0 stone{").is_err());
        assert!(split_command_args("tp @e[name=a 0 0 0").is_err());
        // The dispatcher uses it too: an unbalanced quote errors instead of
        // silently splitting mid-token.
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        assert!(p5f_run(&ctx, "/setblock 0 60 0 \"stone").starts_with("Invalid command:"));
        // ...and execute tails resolve the same way: the SNBT token survives.
        let err = p5f_run(&ctx, "/execute run setblock 0 60 0 chest{Items:[");
        assert!(err.starts_with("Invalid command:"), "{err}");
    }

    // #165 — `/datapack enable` files the pack at the requested position and
    // `/datapack list enabled` reports the explicit order.
    #[test]
    fn p5f_parity_datapack_enable_ordering() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let work = std::env::temp_dir().join(format!("spine-p5f-dp-{}", std::process::id()));
        let root = work.join("datapacks");
        for pack in ["alpha", "beta", "gamma"] {
            std::fs::create_dir_all(root.join(format!("{pack}/data/p5f/function"))).unwrap();
        }
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&work).unwrap();
        let ctx = p5f_ctx(None);
        assert_eq!(p5f_run(&ctx, "/reload"), "Reloading! (3 pack(s))");
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: alpha, beta, gamma");

        // first|last file at the ends.
        assert_eq!(
            p5f_run(&ctx, "/datapack disable beta"),
            "Disabled datapack 'beta'. Reloading! (2 pack(s))"
        );
        assert!(p5f_run(&ctx, "/datapack enable beta first").starts_with("Enabled datapack 'beta'"));
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: beta, alpha, gamma");
        assert!(p5f_run(&ctx, "/datapack disable beta").starts_with("Disabled datapack"));
        assert!(p5f_run(&ctx, "/datapack enable beta last").starts_with("Enabled datapack 'beta'"));
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: alpha, gamma, beta");

        // before|after anchor inside the enabled set.
        assert!(p5f_run(&ctx, "/datapack disable beta").starts_with("Disabled datapack"));
        assert!(p5f_run(&ctx, "/datapack enable beta before gamma").starts_with("Enabled datapack 'beta'"));
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: alpha, beta, gamma");
        assert!(p5f_run(&ctx, "/datapack disable gamma").starts_with("Disabled datapack"));
        assert!(p5f_run(&ctx, "/datapack enable gamma after beta").starts_with("Enabled datapack 'gamma'"));
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: alpha, beta, gamma");

        // A non-enabled anchor fails closed — nothing is enabled or reordered.
        assert!(p5f_run(&ctx, "/datapack disable beta").starts_with("Disabled datapack"));
        assert_eq!(
            p5f_run(&ctx, "/datapack enable beta before delta"),
            "Pack 'delta' is not enabled"
        );
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "2 packs: alpha, gamma");
        assert_eq!(p5f_run(&ctx, "/datapack list available"), "1 packs: beta");
        assert_eq!(
            p5f_run(&ctx, "/datapack enable beta before beta"),
            "Pack 'beta' is not enabled"
        );
        assert_eq!(
            p5f_run(&ctx, "/datapack enable beta sideways"),
            "usage: /datapack enable <name> [first|last|before <existing>|after <existing>]"
        );
        assert!(p5f_run(&ctx, "/datapack enable beta").starts_with("Enabled datapack 'beta'"));
        assert_eq!(p5f_run(&ctx, "/datapack list enabled"), "3 packs: alpha, gamma, beta");

        std::env::set_current_dir(&previous).unwrap();
        std::fs::remove_dir_all(&work).unwrap();
    }

    // #175 — entity destination, explicit rotation, and `facing` all compute
    // the exact vanilla angles and move every supported subject kind.
    #[test]
    fn p5f_parity_tp_look_angles_match_vanilla() {
        // yaw = atan2(-dx, dz); pitch = atan2(-dy, hypot(dx, dz)) in degrees.
        let (yaw, pitch) = tp_look_angles([0.0, 64.0, 0.0], [0.0, 64.0, 10.0]);
        assert_eq!((yaw, pitch), (0.0, 0.0));
        let (yaw, pitch) = tp_look_angles([0.0, 64.0, 0.0], [10.0, 64.0, 0.0]);
        assert_eq!((yaw, pitch), (-90.0, 0.0));
        let (yaw, pitch) = tp_look_angles([0.0, 64.0, 0.0], [0.0, 60.0, 0.0]);
        assert_eq!((yaw, pitch), (0.0, 90.0));
        let (yaw, pitch) = tp_look_angles([0.0, 64.0, 0.0], [0.0, 68.0, 0.0]);
        assert_eq!((yaw, pitch), (0.0, -90.0));
        let (yaw, _) = tp_look_angles([0.0, 0.0, 0.0], [-1.0, 0.0, -1.0]);
        assert_eq!(yaw, 135.0);
        assert_eq!(TpAngle::parse("~").map(|a| a.resolve(30.0)), Some(30.0));
        assert_eq!(TpAngle::parse("~15").map(|a| a.resolve(30.0)), Some(45.0));
        assert_eq!(TpAngle::parse("45").map(|a| a.resolve(30.0)), Some(45.0));
        assert!(TpAngle::parse("bogus").is_none());
        assert!(TpAngle::parse("NaN").is_none());
    }

    #[test]
    fn p5f_parity_tp_coordinates_rotation_facing_and_entity_dest() {
        let _world = world_guard();
        let _mobs = LiveMobs::take();
        let (a, _ra) = p5f_client(9101, "p5f-a", 0.5, 16.0, 0.5);
        let (b, _rb) = p5f_client(9102, "p5f-b", 100.5, 70.0, -50.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).extend([a.clone(), b.clone()]);
        let ctx = p5f_ctx(None);

        // coords + explicit rotation — vanilla `Vec3Argument` centers integer
        // X/Z tokens on the block (+0.5); Y keeps its exact value.
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 10 64 -20 90 -45"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.0, p.1, p.2), (10.5, 64.0, -19.5));
        assert_eq!((p.3, p.4), (90.0, -45.0));
        // no rotation keeps the current one
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 1 65 2"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.0, p.1, p.2), (1.5, 65.0, 2.5));
        assert_eq!((p.3, p.4), (90.0, -45.0));
        // relative rotation ~ wraps like vanilla
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 1 65 2 ~90 ~"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (-180.0, -45.0));

        // facing a point: aimed from the subject's feet at the new position
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing 0 64 10"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (0.0, 0.0));
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing 10 64 0"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (-90.0, 0.0));
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing 0 60 0"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (0.0, 90.0));

        // facing entity feet vs eyes: the eyes anchor adds the eye height.
        // The subject landed on the centered integer coords (0.5, 64, 0.5).
        let (bx, by, bz) = (100.5, 70.0, -50.5);
        let (expect_yaw, expect_pitch) =
            tp_look_angles([0.5, 64.0, 0.5], [bx, by, bz]);
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing entity p5f-b feet"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (expect_yaw, expect_pitch));
        let (expect_yaw, expect_pitch) =
            tp_look_angles([0.5, 64.0, 0.5], [bx, by + 1.62, bz]);
        assert_eq!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing entity p5f-b eyes"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.3, p.4), (expect_yaw, expect_pitch));

        // entity destination adopts the destination's position AND rotation
        *b.pos.lock().unwrap_or_else(|e| e.into_inner()) = (5.0, 65.0, 7.0, 45.0, -30.0, true);
        assert_eq!(p5f_run(&ctx, "/tp p5f-a p5f-b"), "Teleported 1 target(s)");
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.0, p.1, p.2, p.3, p.4), (5.0, 65.0, 7.0, 45.0, -30.0));
        // selector subjects and selector destination
        assert_eq!(
            p5f_run(&ctx, "/tp @a[name=p5f-a] @a[name=p5f-b]"),
            "Teleported 1 target(s)"
        );
        let p = *a.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((p.0, p.1, p.2), (5.0, 65.0, 7.0));

        // mobs move and broadcast the entity-teleport packet path
        assert!(insert_live_mob(
            name_to_etype("zombie").unwrap(),
            DimId::Overworld,
            (1.0, 16.0, 1.0, 0.0, 0.0),
            20.0,
            None,
        ));
        let zeid = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        assert_eq!(p5f_run(&ctx, "/tp @e[type=zombie] p5f-b"), "Teleported 1 target(s)");
        let zombie = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == zeid)
            .cloned()
            .unwrap();
        let zp = *zombie.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((zp.0, zp.1, zp.2), (5.0, 65.0, 7.0));
        assert_eq!((zp.3, zp.4), (45.0, -30.0));

        // fake actors keep working as subjects
        {
            let mut actors = actors().lock().unwrap_or_else(|e| e.into_inner());
            actors.insert(
                "p5f-actor".to_owned(),
                Arc::new(Actor {
                    name: "p5f-actor".into(),
                    eid: 9901,
                    pos: Mutex::new((0.0, 0.0, 0.0)),
                    look: Mutex::new(None),
                    action: Mutex::new(""),
                    held: Mutex::new((0, 0, Vec::new())),
                    inv: Mutex::new(HashMap::new()),
                }),
            );
        }
        assert_eq!(p5f_run(&ctx, "/tp p5f-actor 8 70 9"), "Teleported 1 target(s)");
        assert_eq!(
            *actors().lock().unwrap_or_else(|e| e.into_inner()).get("p5f-actor").unwrap().pos.lock().unwrap_or_else(|e| e.into_inner()),
            (8.5, 70.0, 9.5)
        );
        actors().lock().unwrap_or_else(|e| e.into_inner()).remove("p5f-actor");

        // failure modes
        assert!(insert_live_mob(
            name_to_etype("zombie").unwrap(),
            DimId::Overworld,
            (2.0, 16.0, 2.0, 0.0, 0.0),
            20.0,
            None,
        ));
        let zeid2 = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        assert_eq!(
            p5f_run(&ctx, "/tp @e[type=zombie] @e[type=zombie]"),
            "Only one entity is allowed"
        );
        assert_eq!(p5f_run(&ctx, "/tp p5f-missing 0 0 0"), "No entity was found");
        assert!(p5f_run(&ctx, "/tp").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing entity p5f-b eyes junk").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/tp p5f-a 0 64 0 facing 0 0").starts_with("usage:"));

        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != zeid && m.eid != zeid2);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != a.eid && c.eid != b.eid);
    }

    /// Every frame the server wrote to this socket, as `(packet id, payload)`.
    /// A 50 ms quiet window collects a command's whole burst — `/tp` writes the
    /// position packet first and the look-at after it.
    fn p5f_frames(rx: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        rx.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut pending = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(read) = rx.read(&mut buf) {
            if read == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..read]);
        }
        let mut frames = Vec::new();
        let mut rest = pending.as_slice();
        while let Some(len) = read_varint(&mut rest) {
            let Ok(len) = usize::try_from(len) else { break };
            if rest.len() < len {
                break;
            }
            let mut body = &rest[..len];
            rest = &rest[len..];
            if let Some(id) = read_varint(&mut body) {
                frames.push((id, body.to_vec()));
            }
        }
        frames
    }

    /// The `player_look_at` (0x3f) body this socket received, if any.
    fn p5f_look_at(rx: &mut TcpStream) -> Option<Vec<u8>> {
        let mut looks: Vec<Vec<u8>> = p5f_frames(rx)
            .into_iter()
            .filter(|(id, _)| *id == 0x3f)
            .map(|(_, body)| body)
            .collect();
        assert!(looks.len() <= 1, "one look-at per teleported player");
        looks.pop()
    }

    // #175 — `facing` is also the vanilla `ServerPlayer.lookAt` producer: the
    // teleported player's own client gets `player_look_at` (0x3f) after the
    // position packet. `ClientboundPlayerLookAtPacket.write` orders the body
    // fromAnchor, x/y/z, atEntity, then the entity id + toAnchor when it is set.
    #[test]
    fn p5f_parity_tp_facing_emits_player_look_at() {
        let _world = world_guard();
        let (a, mut ra) = p5f_client(9201, "p5f-face-a", 0.5, 16.0, 0.5);
        let (b, _rb) = p5f_client(9202, "p5f-face-b", 100.5, 70.0, -50.5);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([a.clone(), b.clone()]);
        let ctx = p5f_ctx(None);
        let point = |values: [f64; 3]| -> Vec<u8> {
            values.into_iter().flat_map(|v| v.to_be_bytes()).collect()
        };

        // `facing <x> <y> <z>` — `TeleportCommand.LookAtPosition`: the packet
        // carries the point and clears atEntity. The aim point centres integer
        // X/Z tokens like every other `/tp` coordinate.
        assert_eq!(
            p5f_run(&ctx, "/tp p5f-face-a 8 64 8 facing 8 64 16"),
            "Teleported 1 target(s)"
        );
        let look = p5f_look_at(&mut ra).expect("/tp facing emits 0x3f");
        let mut want = vec![TP_ANCHOR_FEET];
        want.extend_from_slice(&point([8.5, 64.0, 16.5]));
        want.push(0);
        assert_eq!(look, want);

        // `facing entity <target> feet` — `LookAtEntity`: atEntity stays set,
        // the body names the target id and the target's own anchor, and the
        // position is the anchor point baked from that entity.
        assert_eq!(
            p5f_run(&ctx, "/tp p5f-face-a 8 64 8 facing entity p5f-face-b feet"),
            "Teleported 1 target(s)"
        );
        let look = p5f_look_at(&mut ra).expect("/tp facing entity emits 0x3f");
        let mut want = vec![TP_ANCHOR_FEET];
        want.extend_from_slice(&point([100.5, 70.0, -50.5]));
        want.push(1);
        want.extend_from_slice(&[0xf2, 0x47]); // varint 9202 = p5f-face-b
        want.push(TP_ANCHOR_FEET);
        assert_eq!(look, want);

        // The `eyes` anchor moves the aim point to the target's eye height. The
        // pose table carries `1.62` as f32, so the widened f64 is what the
        // anchor adds — a `1.62` f64 literal would not be byte-identical.
        assert_eq!(
            p5f_run(&ctx, "/tp p5f-face-a 8 64 8 facing entity p5f-face-b eyes"),
            "Teleported 1 target(s)"
        );
        let look = p5f_look_at(&mut ra).expect("/tp facing entity eyes emits 0x3f");
        let mut want = vec![TP_ANCHOR_FEET];
        want.extend_from_slice(&point([100.5, 70.0 + f64::from(1.62f32), -50.5]));
        want.push(1);
        want.extend_from_slice(&[0xf2, 0x47]);
        want.push(TP_ANCHOR_EYES);
        assert_eq!(look, want);

        // A teleport with no `facing` clause rotates nobody: no look-at.
        assert_eq!(
            p5f_run(&ctx, "/tp p5f-face-a 1 65 1"),
            "Teleported 1 target(s)"
        );
        assert_eq!(p5f_look_at(&mut ra), None);

        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != a.eid && c.eid != b.eid);
    }

    // #176 — every target mode x every source mode parses and dispatches.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5f_parity_loot_spawn_give_replace_entity_sources() {
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        let diamond = name_to_item("diamond").unwrap();
        let emerald = name_to_item("emerald").unwrap();
        let undo_fixed = p5f_install_loot_json(
            "p5f:fixed",
            r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
        );

        // spawn + loot table source
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 5 64 5 loot p5f:fixed"),
            "Dropped 1 item stack(s)"
        );
        let drop = drops().lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap();
        assert_eq!((drop.item, drop.cnt), (diamond, 1));
        assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), before);

        // spawn + fish source (table + position + tool)
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 5 64 5 fish p5f:fixed 0 64 0 minecraft:fishing_rod"),
            "Dropped 1 item stack(s)"
        );
        let drop = drops().lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap();
        assert_eq!((drop.item, drop.cnt), (diamond, 1));
        assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), before);

        // spawn + kill by entity type name: the cow fallback drops its pair.
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        let reply = p5f_run(&ctx, "/loot spawn 5 64 5 kill minecraft:cow");
        assert!(reply.starts_with("Dropped"), "{reply}");
        let gained = drops().lock().unwrap_or_else(|e| e.into_inner()).len() - before;
        assert!(gained >= 1, "cow kill source should drop something");
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);

        // kill via a live entity selector
        assert!(insert_live_mob(
            name_to_etype("pig").unwrap(),
            DimId::Overworld,
            (3.0, 16.0, 3.0, 0.0, 0.0),
            10.0,
            None,
        ));
        let peid = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        let reply = p5f_run(&ctx, "/loot spawn 5 64 5 kill @e[type=pig]");
        assert!(reply.starts_with("Dropped"), "{reply}");
        assert!(drops().lock().unwrap_or_else(|e| e.into_inner()).len() > before);
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 5 64 5 kill @e[type=zombie]"),
            "No entity was found"
        );

        // give source into a player inventory
        let (c, _rc) = p5f_client(9201, "p5f-loot", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(c.clone());
        assert_eq!(
            p5f_run(&ctx, "/loot give p5f-loot loot p5f:fixed"),
            "Gave 1 item stack(s)"
        );
        assert!(c
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|(it, cnt, _)| *it == diamond && *cnt == 1));

        // replace entity <slot> writes the first rolled stack
        let undo_emerald = p5f_install_loot_json(
            "p5f:emerald",
            r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#,
        );
        assert_eq!(
            p5f_run(&ctx, "/loot replace entity p5f-loot weapon.mainhand loot p5f:emerald"),
            "Replaced 1 slot(s)"
        );
        let held = 36 + *c.held.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            c.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&held).map(|s| (s.0, s.1)),
            Some((emerald, 1))
        );
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|cl| cl.eid != c.eid);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != peid);
        undo_emerald();
        undo_fixed();

        // unknown table / entity fail closed
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 0 64 0 loot p5f:missing"),
            "Unknown loot table 'p5f:missing'"
        );
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 0 64 0 kill minecraft:not_an_entity"),
            "Unknown entity 'minecraft:not_an_entity'"
        );
        assert!(p5f_run(&ctx, "/loot").starts_with("usage:"));
        assert!(p5f_run(&ctx, "/loot spawn 0 64 0").starts_with("usage:"));
    }

    /// `/loot ... loot <table>` must evaluate the datapack document, not the
    /// bounded legacy pool model, and materialize every rolled component.
    ///
    /// The legacy `loot_tables()` entry for the same id names a diamond; the raw
    /// document (the channel `/reload` publishes) names two emeralds carrying a
    /// potion patch. A producer still reading the pool model drops the diamond;
    /// one that converts entries by hand drops the potion.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5f_parity_loot_source_uses_the_datapack_document_and_materializer() {
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        let diamond = name_to_item("diamond").unwrap();
        let emerald = name_to_item("emerald").unwrap();
        loot_tables()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("p5f:probe".to_owned(), p5f_loot_table(diamond));
        let undo = p5f_install_loot_json(
            "p5f:probe",
            r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:emerald","functions":[{"function":"minecraft:set_count","count":2.0},{"function":"minecraft:set_potion","id":"minecraft:water"}]}]}]}"#,
        );
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 5 64 5 loot p5f:probe"),
            "Dropped 1 item stack(s)"
        );
        let dropped: Vec<Drop> =
            drops().lock().unwrap_or_else(|e| e.into_inner()).split_off(before);
        assert_eq!(dropped.len(), 1, "one pool roll: {dropped:?}");
        assert_eq!(
            (dropped[0].item, dropped[0].cnt),
            (emerald, 2),
            "the raw document's item and set_count are what rolled"
        );
        assert!(
            comp_get(&dropped[0].comps, COMP_POTION_CONTENTS).is_some(),
            "set_potion must reach the dropped stack through the shared materializer"
        );
        undo();
        loot_tables()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("p5f:probe");
    }

    /// `/loot ... mine <pos> [<tool>]` rolls the block state's own loot table
    /// with the named tool in `TOOL`: a tool-gated entry fires only when that
    /// tool is the source's, and the fallback asset table never sees the roll.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5f_parity_loot_mine_rolls_the_block_table_with_the_named_tool() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let ctx = p5f_ctx(None);
        let diamond = name_to_item("diamond").unwrap();
        let emerald = name_to_item("emerald").unwrap();
        assert!(p5f_run(&ctx, "/setblock 44 80 44 minecraft:granite").starts_with("Set block"));
        let undo = p5f_install_loot_json(
            "minecraft:blocks/granite",
            r#"{"pools":[
                {"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]},
                {"rolls":1.0,"conditions":[{"condition":"minecraft:match_tool","predicate":{"items":"minecraft:diamond_pickaxe"}}],"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}
            ]}"#,
        );
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert!(p5f_run(&ctx, "/loot spawn 45 80 44 mine 44 80 44").starts_with("Dropped"));
        let bare: Vec<Drop> =
            drops().lock().unwrap_or_else(|e| e.into_inner()).split_off(before);
        assert!(!bare.iter().any(|d| d.item == diamond), "no tool, no tool-gated drop: {bare:?}");
        assert!(bare.iter().any(|d| d.item == emerald), "the plain pool still rolls: {bare:?}");
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
        assert!(p5f_run(
            &ctx,
            "/loot spawn 45 80 44 mine 44 80 44 minecraft:diamond_pickaxe"
        )
        .starts_with("Dropped"));
        let tooled: Vec<Drop> =
            drops().lock().unwrap_or_else(|e| e.into_inner()).split_off(before);
        assert!(
            tooled.iter().any(|d| d.item == diamond),
            "the named tool is TOOL, so the tool-gated entry fires: {tooled:?}"
        );
        assert!(
            tooled.iter().any(|d| d.item == emerald),
            "the unconditional pool fires either way: {tooled:?}"
        );
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
        undo();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5f_parity_loot_insert_replace_block_and_mine() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let ctx = p5f_ctx(None);
        let diamond = name_to_item("diamond").unwrap();
        let undo_chest = p5f_install_loot_json(
            "p5f:chest",
            r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
        );

        // insert requires a real container block
        assert_eq!(
            p5f_run(&ctx, "/loot insert 40 80 40 loot p5f:chest"),
            "The target block is not a container"
        );
        assert!(p5f_run(&ctx, "/setblock 40 80 40 minecraft:chest").starts_with("Set block"));
        assert_eq!(
            p5f_run(&ctx, "/loot insert 40 80 40 loot p5f:chest"),
            "Inserted 1 item stack(s)"
        );
        let slots = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block((DimId::Overworld, 40, 80, 40)))
            .cloned()
            .unwrap_or_default();
        assert_eq!(slots.get(&0).map(|s| (s.0, s.1)), Some((diamond, 1)));

        // replace block <slot> writes exactly that slot
        assert_eq!(
            p5f_run(&ctx, "/loot replace block 40 80 40 container.5 loot p5f:chest"),
            "Replaced 1 slot(s)"
        );
        let slots = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block((DimId::Overworld, 40, 80, 40)))
            .cloned()
            .unwrap_or_default();
        assert_eq!(slots.get(&5).map(|s| (s.0, s.1)), Some((diamond, 1)));

        // mine rolls the block's drop table
        assert!(p5f_run(&ctx, "/setblock 41 80 40 minecraft:diamond_ore").starts_with("Set block"));
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        let reply = p5f_run(&ctx, "/loot spawn 42 80 40 mine 41 80 40");
        assert!(reply.starts_with("Dropped"), "{reply}");
        let gained: Vec<Drop> = drops().lock().unwrap_or_else(|e| e.into_inner()).split_off(before);
        assert!(!gained.is_empty(), "mining diamond_ore should drop");

        // spawn + mine with an explicit tool token parses too
        let reply = p5f_run(&ctx, "/loot spawn 42 80 40 mine 41 80 40 minecraft:diamond_pickaxe");
        assert!(reply.starts_with("Dropped"), "{reply}");
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
        assert_eq!(
            p5f_run(&ctx, "/loot spawn 42 80 40 mine 41 80 40 minecraft:not_a_tool"),
            "Unknown item 'minecraft:not_a_tool'"
        );

        undo_chest();
    }

    // Bonus — `execute store result` now sees 1 vs 0 for /forceload query.
    #[test]
    fn p5f_parity_forceload_query_execute_store_result() {
        let _world = world_guard();
        let ctx = p5f_ctx(None);
        let previous = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        assert_eq!(
            p5f_run(&ctx, "/scoreboard objectives add p5f dummy"),
            "Added objective p5f"
        );
        // not force-loaded -> Vanilla ERROR_NOT_TICKING failure, and `execute store result` records 0
        assert_eq!(
            p5f_run(&ctx, "/execute store result score holder p5f run forceload query 7 9"),
            "Chunk [0, 0] in minecraft:overworld is not marked for force loading"
        );
        assert_eq!(scoreboard().lock().unwrap_or_else(|e| e.into_inner()).get("holder", "p5f"), Some(0));
        // force-loaded -> 1
        assert!(p5f_run(&ctx, "/forceload add 7 9").contains("force"));
        assert_eq!(
            p5f_run(&ctx, "/execute store result score holder p5f run forceload query 7 9"),
            "Stored 1 in p5f for holder"
        );
        assert_eq!(scoreboard().lock().unwrap_or_else(|e| e.into_inner()).get("holder", "p5f"), Some(1));
        // The typed result the query reports is what the store records, without
        // any re-reading of the reply text.
        assert_eq!(
            run_command_outcome_level(&ctx, "/forceload query 7 9", &mut None, None),
            CommandOutcome::ok(1, "Chunk [0, 0] in minecraft:overworld is marked for force loading")
        );
        assert_eq!(
            run_command_outcome_level(&ctx, "/forceload query 40 9", &mut None, None),
            CommandOutcome::failed("Chunk [2, 0] in minecraft:overworld is not marked for force loading")
        );
        assert!(p5f_run(&ctx, "/forceload add 20 9").contains("force"));
        assert_eq!(
            run_command_outcome_level(&ctx, "/forceload query", &mut None, None),
            CommandOutcome::ok(2, "2 forceloaded chunk(s)")
        );
        p5f_run(&ctx, "/forceload remove all");
        scoreboard().lock().unwrap_or_else(|e| e.into_inner()).remove_objective("p5f");
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = previous;
    }
}

#[cfg(test)]
mod w_brig_tests {
    // Lane W-BRIG — live command parsing/validation through `src/brigadier.rs`
    // (`BrigadierTree::parse_command_for_level`) plus issue #125: custom
    // NeoForge/mod commands bridging the advertised tree and live dispatch.
    use super::*;
    use std::net::TcpStream;

    fn w_brig_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn w_brig_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn w_brig_player(eid: i32, name: &str, level: u8) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        if level > 0 {
            ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(name, level, false);
        }
        (Arc::new(client), receiver)
    }

    fn w_brig_drop_player(name: &str) {
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .retain(|e| e.name != name);
    }

    #[test]
    fn w_brig_parse_accepts_vanilla_commands_and_resolves_aliases() {
        let tree = live_brigadier_tree();

        let parsed = tree
            .parse_command_for_level("/time set 1000", 4)
            .expect("/time set 1000 parses for the console");
        assert_eq!(parsed.root_literal(), "time");
        assert_eq!(parsed.input(), "time set 1000");
        assert_eq!(parsed.path(), ["time", "set", "ticks"]);
        assert_eq!(
            *parsed.argument::<i64>("ticks").expect("ticks arg"),
            1000
        );

        // The `/` prefix is optional input sugar; the parse is identical.
        let bare = tree
            .parse_command_for_level("time set 1000", 4)
            .expect("bare input parses the same");
        assert_eq!(bare.root_literal(), "time");

        // Alias literals resolve to themselves — the tree does not canonicalize.
        for alias in ["tp", "teleport"] {
            let parsed = tree
                .parse_command_for_level(&format!("/{alias} Steve Alex"), 4)
                .unwrap_or_else(|error| panic!("/{alias}: {error}"));
            assert_eq!(parsed.root_literal(), alias);
        }
        for alias in ["xp", "experience"] {
            let parsed = tree
                .parse_command_for_level(&format!("/{alias} add Steve 10 points"), 4)
                .unwrap_or_else(|error| panic!("/{alias}: {error}"));
            assert_eq!(parsed.root_literal(), alias);
        }
        for alias in ["tell", "w", "msg"] {
            let parsed = tree
                .parse_command_for_level(&format!("/{alias} Steve hi"), 4)
                .unwrap_or_else(|error| panic!("/{alias}: {error}"));
            assert_eq!(parsed.root_literal(), alias);
        }

        for valid in ["/help", "/list", "/seed", "/gamemode creative", "/weather clear"] {
            tree.parse_command_for_level(valid, 4)
                .unwrap_or_else(|error| panic!("{valid}: {error}"));
        }
    }

    #[test]
    fn w_brig_parse_denies_above_level_and_reports_here_context() {
        let tree = live_brigadier_tree();

        // `required_permission_level` gates the root BEFORE the tree walk.
        let denied = tree
            .parse_command_for_level("/time set 1000", 0)
            .expect_err("level 0 must not reach the level-2 literal");
        assert_eq!(denied.kind(), brigadier::BrigadierErrorKind::PermissionDenied);
        assert_eq!(denied.required_level(), Some(2));
        assert_eq!(denied.root_literal(), "time");
        assert_eq!(denied.raw_message(), "Unknown command");

        // Unknown root: vanilla dispatcherUnknownCommand at cursor 0.
        let unknown = tree
            .parse_command_for_level("/w_brig_nosuchcmd", 4)
            .expect_err("unknown root fails");
        assert_eq!(unknown.kind(), brigadier::BrigadierErrorKind::UnknownRoot);
        assert_eq!(
            unknown.exception().kind(),
            brigadier::CommandExceptionType::DispatcherUnknownCommand
        );
        assert_eq!(unknown.context().as_deref(), Some("<--[HERE]"));

        // Invalid literal branch: the input tail fails at the cursor with the
        // vanilla `<--[HERE]` window (the marker sits where the walk stopped,
        // so the unparseable tail itself is not part of the window).
        let branch = tree
            .parse_command_for_level("/time frobnicate", 4)
            .expect_err("bad literal branch fails");
        assert_eq!(branch.kind(), brigadier::BrigadierErrorKind::InvalidBranch);
        assert_eq!(branch.context().as_deref(), Some("time <--[HERE]"));

        // The 10-character context window truncates with `...` like vanilla.
        let long = tree
            .parse_command_for_level("/worldborder bogus", 4)
            .expect_err("bad worldborder branch fails");
        assert_eq!(long.kind(), brigadier::BrigadierErrorKind::InvalidBranch);
        assert_eq!(
            long.context().as_deref(),
            Some("...rldborder <--[HERE]")
        );
    }

    #[test]
    fn w_brig_run_command_executes_through_brigadier_parse() {
        let _world = world_guard();
        let console = w_brig_ctx(None);

        // A live run goes through the same tree the client is sent: `/time set`
        // parses in the tree and dispatches to the live handler.
        let previous_time = WORLD_TIME.load(Ordering::Relaxed);
        assert_eq!(w_brig_run(&console, "/time set 42"), "Set time to 42");
        assert!(w_brig_run(&console, "/time query daytime").starts_with("The time is "));
        let seed_reply = w_brig_run(&console, "/seed");
        assert!(
            seed_reply.starts_with("Seed: [") && seed_reply.ends_with(']'),
            "{seed_reply}"
        );
        WORLD_TIME.store(previous_time, Ordering::Relaxed);

        // A genuinely unknown root keeps the legacy reply while the parse
        // reports the vanilla unknown-command shape.
        assert_eq!(
            w_brig_run(&console, "/w_brig_definitely_not_a_command"),
            "Unknown command: w_brig_definitely_not_a_command"
        );

        // A level-0 player is denied a level-2 command at the permission gate.
        let (player, _hold) = w_brig_player(8851, "w_brig_plain", 0);
        let pctx = w_brig_ctx(Some(player));
        assert!(w_brig_run(&pctx, "/time set 42").contains("permission"));
        w_brig_drop_player("w_brig_plain");
    }

    /// Every Vanilla 1.21.1 operator literal `run_command_ctx` dispatches, one
    /// root per line. This is the set `native_command_dispatcher` advertises and
    /// `tools/vanilla_parity_audit.py` reconciles against the `match cmd` arms:
    /// zero `registered_not_dispatched` and zero vanilla
    /// `dispatched_not_registered`.
    const VANILLA_OPERATOR_ROOTS: &[&str] = &[
        "advancement",
        "attribute",
        "bossbar",
        "clear",
        "clone",
        "damage",
        "data",
        "effect",
        "enchant",
        "execute",
        "experience",
        "fill",
        "fillbiome",
        "forceload",
        "function",
        "gamerule",
        "item",
        "locate",
        "loot",
        "particle",
        "place",
        "playsound",
        "recipe",
        "return",
        "ride",
        "schedule",
        "scoreboard",
        "setblock",
        "setworldspawn",
        "spawnpoint",
        "spectate",
        "spreadplayers",
        "stopsound",
        "summon",
        "tag",
        "team",
        "teleport",
        "tellraw",
        "tick",
        "time",
        "title",
        "tp",
        "worldborder",
        "xp",
    ];

    #[test]
    fn native_tree_advertises_every_vanilla_operator_literal_at_its_level() {
        assert_eq!(VANILLA_OPERATOR_ROOTS.len(), 44);

        // The level-0 tree stays the pinned Vanilla player tree (`help`, `list`,
        // `time`, `me`, `msg`/`tell`/`w`, `teammsg`/`tm`, `trigger`). None of
        // the 44 reaches it: 43 are `hasPermission(2)` or higher in
        // `Commands.<init>`, and `/return` — gate 0 there — is a function-frame
        // control-flow literal the level-0 player tree keeps out on purpose.
        let none = command_tree_at_level(0);
        for &name in VANILLA_OPERATOR_ROOTS {
            assert!(
                none.child(name).is_none(),
                "level 0 must not advertise the operator literal /{name}"
            );
        }

        // `/tick` is `TickCommand`'s `hasPermission(3)`; the rest are the
        // level-2 game-master gate.
        let two = command_tree_at_level(2);
        for &name in VANILLA_OPERATOR_ROOTS {
            if name == "tick" {
                assert!(
                    two.child(name).is_none(),
                    "/tick is `hasPermission(3)` in Vanilla 1.21.1"
                );
            } else {
                assert!(two.child(name).is_some(), "level 2 must advertise /{name}");
            }
        }

        // A moderator and the console see the whole set.
        for level in [3u8, 4] {
            let tree = command_tree_at_level(level);
            for &name in VANILLA_OPERATOR_ROOTS {
                assert!(tree.child(name).is_some(), "level {level} must advertise /{name}");
            }
        }
    }

    #[test]
    fn vanilla_operator_roots_parse_their_advertised_grammar() {
        let tree = live_brigadier_tree();
        // One line per root, walking the advertisement `COMMAND_SHAPES` builds.
        // That table gives every coordinate, selector and NBT position one word
        // (see its block comment), so each line takes the deepest literal branch
        // the row declares rather than the three-word vanilla coordinate form.
        let invocations: &[(&str, &str)] = &[
            ("advancement", "/advancement grant Steve everything"),
            ("attribute", "/attribute Steve max_health get scale"),
            ("bossbar", "/bossbar add myid My Bar"),
            ("clear", "/clear Steve stone"),
            ("clone", "/clone from overworld 0 0 to overworld 0"),
            ("damage", "/damage Steve 1 at 0"),
            ("data", "/data get entity Steve Health 1"),
            ("effect", "/effect give Steve speed infinite 1 true"),
            ("enchant", "/enchant Steve sharpness 5"),
            ("execute", "/execute as Steve run say hi"),
            ("experience", "/experience add Steve 10 points"),
            ("fill", "/fill 0 0 0 replace dirt"),
            ("fillbiome", "/fillbiome 0 0 0 replace desert"),
            ("forceload", "/forceload add 0 0"),
            ("function", "/function main with block 0 path"),
            ("gamerule", "/gamerule doFireTick true"),
            ("item", "/item replace block 0 0 with stone 1"),
            ("locate", "/locate structure village"),
            ("loot", "/loot give Steve chest"),
            ("particle", "/particle flame 0 0 0 0 force Steve"),
            ("place", "/place feature thing 0"),
            ("playsound", "/playsound ping master Steve 0 1 1 1"),
            ("random", "/random value 10"),
            ("recipe", "/recipe give Steve bread"),
            ("return", "/return 5"),
            ("ride", "/ride Steve mount boat"),
            ("schedule", "/schedule function main 100t append"),
            ("scoreboard", "/scoreboard objectives add obj dummy Name"),
            ("setblock", "/setblock 0 0 replace"),
            ("setworldspawn", "/setworldspawn 0 90"),
            ("spawnpoint", "/spawnpoint Steve 0 90"),
            ("spectate", "/spectate Alex Steve"),
            ("spreadplayers", "/spreadplayers 0 0 1 Steve under 10"),
            ("stopsound", "/stopsound Steve master ping"),
            ("summon", "/summon zombie 0 nbt"),
            ("tag", "/tag Steve add foo"),
            ("team", "/team add red Red Team"),
            ("teleport", "/teleport Steve 0 90"),
            ("tellraw", "/tellraw Steve hello there"),
            ("tick", "/tick query"),
            ("title", "/title Steve title Hello World"),
            ("tp", "/tp Steve 0 90"),
            ("worldborder", "/worldborder set 10 5"),
            ("xp", "/xp add Steve 10 points"),
        ];
        assert_eq!(invocations.len(), VANILLA_OPERATOR_ROOTS.len());
        for &(name, line) in invocations {
            let parsed = tree
                .parse_command_for_level(line, 4)
                .unwrap_or_else(|error| panic!("/{name} must parse: {line}: {error}"));
            assert_eq!(parsed.root_literal(), name);
        }

        // The same lines are refused below the literal's gate, before the walk.
        for (line, required) in [("/gamerule doFireTick true", 2u8), ("/tick query", 3)] {
            let denied = tree
                .parse_command_for_level(line, required - 1)
                .expect_err("a source below the literal's gate must be refused");
            assert_eq!(denied.kind(), brigadier::BrigadierErrorKind::PermissionDenied);
            assert_eq!(denied.required_level(), Some(required));
        }
    }

    #[test]
    fn w_brig_mod_command_registers_in_tree_and_executes_live() {
        let _world = world_guard();
        let console = w_brig_ctx(None);
        let calls: Arc<Mutex<Vec<ModCommandCall>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        register_mod_command(
            "wbrigmymod",
            2,
            Arc::new(move |call| {
                seen.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(call.clone());
                Ok(ModCommandOutcome {
                    message: format!("mymod says: {}", call.arguments),
                    result: 7,
                })
            }),
        )
        .expect("register wbrigmymod");

        // The literal advertises in the level-2+ trees but not the level-0 one.
        assert!(command_tree_at_level(0).child("wbrigmymod").is_none());
        for level in [2u8, 3, 4] {
            assert!(
                command_tree_at_level(level).child("wbrigmymod").is_some(),
                "level {level} tree exposes wbrigmymod"
            );
        }

        // The parse stage enforces the registered level before dispatch.
        assert_eq!(
            live_brigadier_tree()
                .parse_command_for_level("/wbrigmymod", 0)
                .expect_err("level 0 denied")
                .kind(),
            brigadier::BrigadierErrorKind::PermissionDenied
        );
        live_brigadier_tree()
            .parse_command_for_level("/wbrigmymod alpha beta", 2)
            .expect("level 2 parses");

        // A level-0 player never reaches the handler.
        let (plain, _h1) = w_brig_player(8852, "w_brig_mod_plain", 0);
        let pctx = w_brig_ctx(Some(plain));
        assert!(w_brig_run(&pctx, "/wbrigmymod").contains("permission"));
        assert!(calls.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

        // The console executes the handler through the Brigadier front-end and
        // gets the exact reply string plus the recorded exit code.
        assert_eq!(w_brig_run(&console, "/wbrigmymod alpha beta"), "mymod says: alpha beta");
        assert_eq!(mod_command_last_result(), 7);
        {
            let calls = calls.lock().unwrap_or_else(|e| e.into_inner());
            let call = calls.last().expect("handler ran");
            assert_eq!(call.literal, "wbrigmymod");
            assert_eq!(call.input, "wbrigmymod alpha beta");
            assert_eq!(call.arguments, "alpha beta");
            assert_eq!(call.executor_name, "Server");
            assert_eq!(call.op_level, 4);
            assert_eq!(call.parsed_nodes, ["wbrigmymod", "arguments"]);
        }

        // The argument tail is optional: the bare literal is executable too.
        assert_eq!(w_brig_run(&console, "/wbrigmymod"), "mymod says: ");

        assert!(unregister_mod_command("wbrigmymod"));
        assert!(command_tree_at_level(4).child("wbrigmymod").is_none());
        w_brig_drop_player("w_brig_mod_plain");
    }

    #[test]
    fn w_brig_mod_command_registry_is_a_release_surface() {
        // The loaders that call `register_mod_command` live outside this crate, so the
        // registry must be reachable — and enumerable — in a release build: `mod_command_names`
        // is what the tree merge and any loader introspection read.
        let _world = world_guard();
        let console = w_brig_ctx(None);
        assert!(!mod_command_names().contains(&"wbrigrelease".to_string()));

        register_mod_command(
            "wbrigrelease",
            2,
            Arc::new(|call| {
                Ok(ModCommandOutcome {
                    message: format!("release:{}", call.arguments),
                    result: 3,
                })
            }),
        )
        .expect("register wbrigrelease");
        assert!(mod_command_names().contains(&"wbrigrelease".to_string()));
        assert!(command_tree_at_level(2).child("wbrigrelease").is_some());
        assert_eq!(w_brig_run(&console, "/wbrigrelease live"), "release:live");
        assert_eq!(mod_command_last_result(), 3);

        // Unregistering withdraws the literal from the table and the advertised tree.
        assert!(unregister_mod_command("wbrigrelease"));
        assert!(!mod_command_names().contains(&"wbrigrelease".to_string()));
        assert!(command_tree_at_level(4).child("wbrigrelease").is_none());
        assert!(!unregister_mod_command("wbrigrelease"));
    }

    #[test]
    fn w_brig_mod_command_level0_registration_reaches_players() {
        let _world = world_guard();
        register_mod_command(
            "wbrigfree",
            0,
            Arc::new(|_| {
                Ok(ModCommandOutcome {
                    message: "free for all".into(),
                    result: 1,
                })
            }),
        )
        .expect("register wbrigfree");

        // Required level 0 advertises in the default tree — an explicit
        // registration is the only thing that touches it.
        assert!(command_tree_at_level(0).child("wbrigfree").is_some());

        let (player, _hold) = w_brig_player(8853, "w_brig_free_player", 0);
        let pctx = w_brig_ctx(Some(player));
        assert_eq!(w_brig_run(&pctx, "/wbrigfree"), "free for all");
        assert_eq!(mod_command_last_result(), 1);

        assert!(unregister_mod_command("wbrigfree"));
        assert!(command_tree_at_level(0).child("wbrigfree").is_none());
        w_brig_drop_player("w_brig_free_player");
    }

    #[test]
    fn w_brig_mod_command_feeds_execute_store_result() {
        let _world = world_guard();
        let console = w_brig_ctx(None);
        register_mod_command(
            "wbrigstore",
            2,
            Arc::new(|_call| {
                Ok(ModCommandOutcome {
                    message: "mod ok".into(),
                    result: 7,
                })
            }),
        )
        .expect("register wbrigstore");

        assert_eq!(
            w_brig_run(&console, "/scoreboard objectives add wbrigo dummy"),
            "Added objective wbrigo"
        );
        // The handler's own exit code is the typed result `/execute store
        // result` records, so the bridge never re-derives it from the reply.
        assert_eq!(
            w_brig_run(&console, "/execute store result score holder wbrigo run wbrigstore"),
            "Stored 7 in wbrigo for holder"
        );
        assert_eq!(
            scoreboard()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("holder", "wbrigo"),
            Some(7)
        );
        // The handler's exact exit code is reported on the bridge channel.
        assert_eq!(mod_command_last_result(), 7);

        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_objective("wbrigo");
        assert!(unregister_mod_command("wbrigstore"));
    }

    #[test]
    fn w_brig_mod_command_handler_failure_reports_zero_result() {
        let _world = world_guard();
        let console = w_brig_ctx(None);
        register_mod_command(
            "wbrigfail",
            2,
            Arc::new(|_| Err("mymod exploded".into())),
        )
        .expect("register wbrigfail");

        assert_eq!(w_brig_run(&console, "/wbrigfail"), "mymod exploded");
        assert_eq!(mod_command_last_result(), 0);

        assert!(unregister_mod_command("wbrigfail"));
    }

    #[test]
    fn w_brig_mod_command_rejects_invalid_literals() {
        assert!(register_mod_command("", 2, Arc::new(|_| unreachable!())).is_err());
        assert!(register_mod_command("bad literal", 2, Arc::new(|_| unreachable!())).is_err());
        assert!(register_mod_command("bad{brace}", 2, Arc::new(|_| unreachable!())).is_err());
        // `modid:name` is the namespaced form mods actually register.
        assert!(register_mod_command("wbrig:namespaced", 4, Arc::new(|_| {
            Ok(ModCommandOutcome { message: "ns ok".into(), result: 1 })
        }))
        .is_ok());
        let console = w_brig_ctx(None);
        assert_eq!(w_brig_run(&console, "/wbrig:namespaced"), "ns ok");
        assert!(unregister_mod_command("wbrig:namespaced"));
    }

    #[test]
    fn w_brig_level0_tree_untouched_by_unregistered_mods() {
        // The default tree gains nothing from the bridge itself: only an
        // explicit `register_mod_command` adds literals.
        assert!(command_tree_at_level(0).child("wbrigabsent").is_none());
        assert!(command_tree_at_level(4).child("wbrigabsent").is_none());
        assert_eq!(
            live_brigadier_tree()
                .parse_command_for_level("/wbrigabsent", 4)
                .expect_err("unregistered literal is unknown")
                .kind(),
            brigadier::BrigadierErrorKind::UnknownRoot
        );
    }
}

#[cfg(test)]
mod issue225_parity_tests {
    // Lane C225 — issue #225 player/entity command parity.
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn c225_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn c225_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn c225_client(eid: i32, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        (Arc::new(client), receiver)
    }

    /// One uncompressed frame: varint length, varint packet id, payload.
    fn c225_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let varint = |r: &mut TcpStream| -> Option<(i64, usize)> {
            let mut buf = Vec::with_capacity(5);
            for _ in 0..5 {
                let mut b = [0u8; 1];
                r.read_exact(&mut b).ok()?;
                buf.push(b[0]);
                if b[0] & 0x80 == 0 {
                    break;
                }
            }
            megu_core::varint::read_varint_i32(&buf)
                .ok()
                .map(|(v, n)| (i64::from(v as u32), n))
        };
        let (len, _) = varint(r)?;
        let (id, used) = varint(r)?;
        let mut payload = vec![0u8; (len as usize).checked_sub(used)?];
        r.read_exact(&mut payload).ok()?;
        Some((id, payload))
    }

    fn c225_remove_client(client: &Client) {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != client.eid);
    }

    // #225.1 — `hotbar.N` maps to the window-0 hotbar band 36..44 and
    // `inventory.N` to the main band 9..35; the two can never collide and
    // `container.N` walks the raw vanilla index (0..8 hotbar, 9..35 main,
    // 36..39 armor feet→head, 40 offhand).
    #[test]
    fn item_slot_mapping_keeps_hotbar_and_inventory_disjoint() {
        assert_eq!(entity_window_slot("hotbar.0", 3), Some(36));
        assert_eq!(entity_window_slot("hotbar.8", 0), Some(44));
        assert_eq!(entity_window_slot("inventory.0", 0), Some(9));
        assert_eq!(entity_window_slot("inventory.26", 0), Some(35));
        assert_eq!(entity_window_slot("container.0", 0), Some(36));
        assert_eq!(entity_window_slot("container.8", 0), Some(44));
        assert_eq!(entity_window_slot("container.9", 0), Some(9));
        assert_eq!(entity_window_slot("container.35", 0), Some(35));
        // Vanilla's armor index order is feet, legs, chest, head — reversed
        // onto window slots 8..5.
        assert_eq!(entity_window_slot("container.36", 0), Some(8));
        assert_eq!(entity_window_slot("container.39", 0), Some(5));
        assert_eq!(entity_window_slot("container.40", 0), Some(45));
        assert_eq!(entity_window_slot("weapon.offhand", 0), Some(45));
        assert_eq!(entity_window_slot("weapon.mainhand", 4), Some(40));
        for bad in [
            "hotbar.9",
            "hotbar.-1",
            "inventory.27",
            "container.41",
            "container.-1",
            "hotbar.x",
            "weapon",
            "enderchest.0",
        ] {
            assert_eq!(entity_window_slot(bad, 0), None, "{bad}");
        }
        // `container.N` is Vanilla's raw inventory index and *aliases* the
        // named ranges by design: 0..8 ↔ hotbar, 9..35 ↔ inventory,
        // 36..39 ↔ armor feet→head, 40 ↔ offhand.
        for n in 0..=8 {
            assert_eq!(
                entity_window_slot(&format!("container.{n}"), 0),
                entity_window_slot(&format!("hotbar.{n}"), 0)
            );
        }
        for n in 0..=26 {
            assert_eq!(
                entity_window_slot(&format!("container.{}", n + 9), 0),
                entity_window_slot(&format!("inventory.{n}"), 0)
            );
        }
        assert_eq!(
            entity_window_slot("container.36", 0),
            entity_window_slot("armor.feet", 0)
        );
        assert_eq!(
            entity_window_slot("container.39", 0),
            entity_window_slot("armor.head", 0)
        );
        assert_eq!(
            entity_window_slot("container.40", 0),
            entity_window_slot("weapon.offhand", 0)
        );
        // Every named slot across the *distinct* families lands on its own
        // window-0 key — hotbar and inventory can never collide.
        // (`weapon.mainhand` aliases hotbar.<held> — that is the point of the
        // slot — and `container.*` aliases everything, so both are excluded
        // from the uniqueness sweep.)
        let mut seen = std::collections::HashMap::new();
        for spec in (0..=8)
            .map(|n| format!("hotbar.{n}"))
            .chain((0..=26).map(|n| format!("inventory.{n}")))
            .chain(
                [
                    "weapon.offhand",
                    "armor.head",
                    "armor.chest",
                    "armor.legs",
                    "armor.feet",
                ]
                .map(str::to_owned),
            )
        {
            let slot = entity_window_slot(&spec, 0).expect(&spec);
            let prev = seen.insert(slot, spec.clone());
            assert!(
                prev.is_none(),
                "{spec} collides with {}",
                prev.unwrap_or_default()
            );
        }
    }

    // #225.1 end-to-end — `/item replace` writes hotbar and inventory specs
    // into their own bands, not the same slot.
    #[test]
    fn item_replace_writes_hotbar_and_inventory_to_different_slots() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7201, "c225-item");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let stone = name_to_item("stone").unwrap();
        let dirt = name_to_item("dirt").unwrap();

        assert_eq!(
            c225_run(&ctx, "/item replace entity @a[name=c225-item] hotbar.0 with stone"),
            "Replaced item on 1 target(s)"
        );
        assert_eq!(
            c225_run(&ctx, "/item replace entity @a[name=c225-item] inventory.0 with dirt"),
            "Replaced item on 1 target(s)"
        );
        assert_eq!(
            c225_run(&ctx, "/item replace entity @a[name=c225-item] container.10 with stone 2"),
            "Replaced item on 1 target(s)"
        );
        {
            let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&36).map(|s| (s.0, s.1)), Some((stone, 1)));
            assert_eq!(inv.get(&9).map(|s| (s.0, s.1)), Some((dirt, 1)));
            assert_eq!(inv.get(&10).map(|s| (s.0, s.1)), Some((stone, 2)));
        }
        // An out-of-range spec is rejected rather than wrapped.
        assert_eq!(
            c225_run(&ctx, "/item replace entity @a[name=c225-item] inventory.27 with stone"),
            "Target doesn't have slot inventory.27"
        );
        c225_remove_client(&client);
    }

    // #225.4 — `/summon` without coordinates spawns at the executor position,
    // and a trailing SNBT merges onto the live mob.
    #[test]
    fn summon_defaults_to_executor_position_and_applies_nbt() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let before = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:zombie"),
            "Summoned minecraft:zombie"
        );
        let mob = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
            .expect("summoned mob");
        {
            let pos = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!((pos.0, pos.1, pos.2), (ctx.x, ctx.y, ctx.z));
        }

        assert_eq!(
            c225_run(
                &ctx,
                "/summon minecraft:cow 5 64 5 {CustomName:\"Bessie\",Health:12,NoAI:1b,Invulnerable:1b,Silent:1b,PersistenceRequired:1b}"
            ),
            "Summoned minecraft:cow"
        );
        let cow = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
            .expect("named cow");
        assert_eq!(
            *cow.hp.lock().unwrap_or_else(|e| e.into_inner()),
            12.0,
            "Health tag overrides the type default"
        );
        assert_eq!(
            mob_custom_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&cow.eid)
                .cloned(),
            Some("Bessie".to_owned())
        );
        let extras = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&format!("e:{}", cow.eid))
            .cloned()
            .expect("summon extras");
        for key in ["NoAI", "Invulnerable", "Silent", "PersistenceRequired"] {
            let value = extras
                .get(key)
                .and_then(data_nbt_f64)
                .unwrap_or_default();
            assert_eq!(value, 1.0, "{key}");
        }

        // A JSON CustomName reduces to its literal text.
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:cow 6 64 6 {CustomName:'{\"text\":\"Json\"}'}"),
            "Summoned minecraft:cow"
        );
        // An unbalanced compound is rejected by the tokenizer itself; a
        // balanced-but-invalid one fails the SNBT parser.
        assert!(c225_run(&ctx, "/summon minecraft:cow 6 64 6 {NoAI:").starts_with("Invalid command:"));
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:cow 6 64 6 {Bogus}"),
            "Invalid entity data '{Bogus}'"
        );
        // A bare tag-only form still defaults to the executor position.
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:cow {NoAI:1b}"),
            "Summoned minecraft:cow"
        );

        let spawned: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .skip(before)
            .map(|m| m.eid)
            .collect();
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| !spawned.contains(&m.eid));
        for eid in &spawned {
            data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&format!("e:{eid}"));
            mob_custom_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(eid);
        }
    }

    // #225.5 — `/title` clear and reset emit the protocol clear_titles packet
    // with the reset flag, and the text subcommands carry the JSON component
    // on the wire.
    #[test]
    fn title_clear_reset_and_json_component() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7203, "c225-title");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        assert_eq!(
            c225_run(&ctx, "/title @a[name=c225-title] clear"),
            "Cleared title for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("clear packet");
        assert_eq!(id, 0x0f);
        assert_eq!(payload, vec![0]);

        assert_eq!(
            c225_run(&ctx, "/title @a[name=c225-title] reset"),
            "Reset title for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("reset packet");
        assert_eq!(id, 0x0f);
        assert_eq!(payload, vec![1]);

        // A structured component serializes as an NBT compound carrying the
        // style fields — not a bare {"text":...} literal.
        assert_eq!(
            c225_run(
                &ctx,
                "/title @a[name=c225-title] title {\"text\":\"Hi\",\"color\":\"red\",\"bold\":true}"
            ),
            "Showing new title for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("title packet");
        assert_eq!(id, 0x65);
        let tag = nbt::read_network_nbt(&mut payload.as_slice()).expect("compound payload");
        assert_eq!(
            tag.get("text")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("Hi".to_owned())
        );
        assert_eq!(
            tag.get("color")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("red".to_owned())
        );
        assert_eq!(tag.get("bold"), Some(&ExecTag::Byte(1)));

        // Plain text still arrives as a literal component.
        assert_eq!(
            c225_run(&ctx, "/title @a[name=c225-title] subtitle plain words"),
            "Showing new subtitle for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("subtitle packet");
        assert_eq!(id, 0x63);
        let tag = nbt::read_network_nbt(&mut payload.as_slice()).expect("subtitle payload");
        assert_eq!(
            tag.get("text")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("plain words".to_owned())
        );
        c225_remove_client(&client);
    }

    // #225.3 — `/effect give` accepts `infinite` + a hide-particles boolean for
    // players, and applies sustained effects to non-player mob targets.
    #[test]
    fn effect_infinite_hidden_player_and_mob_targets() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7204, "c225-eff");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        assert_eq!(
            c225_run(&ctx, "/effect give c225-eff speed infinite 1 true"),
            "Applied effect to 1 target(s)"
        );
        {
            let effs = client.effs.lock().unwrap_or_else(|e| e.into_inner());
            let speed = effs.iter().find(|e| e.id == 0).expect("speed effect");
            assert_eq!(speed.amp, 1);
            assert_eq!(speed.left, i32::MAX, "infinite never expires");
        }
        let (id, payload) = c225_frame(&mut rx).expect("entity effect packet");
        assert_eq!(id, 0x76);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(7204));
        assert_eq!(read_varint(&mut body), Some(0)); // speed wire id
        assert_eq!(read_varint(&mut body), Some(1)); // amplifier
        // -1 is the vanilla wire encoding for `infinite`.
        assert_eq!(read_varint(&mut body).map(|v| v as u32 as i32), Some(-1));
        assert_eq!(body, &[0x04], "hideParticles clears the 0x02 bit");

        // Mob targets: summon a pig, then give it a sustained effect.
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:pig 1 64 1"),
            "Summoned minecraft:pig"
        );
        let mob = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
            .unwrap();
        client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid);
        assert_eq!(
            c225_run(&ctx, "/effect give @e[type=pig] slowness 60 2 false"),
            "Applied effect to 1 target(s)"
        );
        {
            let store = mob_effects()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let list = store.get(&mob.eid).expect("mob effect entry");
            let eff = list.iter().find(|e| e.id == 1).expect("slowness");
            assert_eq!(eff.amp, 2);
            assert_eq!(eff.left, 1200);
        }
        let (id, payload) = c225_frame(&mut rx).expect("mob effect packet");
        assert_eq!(id, 0x76);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(i64::from(mob.eid)));
        assert_eq!(read_varint(&mut body), Some(1));
        assert_eq!(read_varint(&mut body), Some(2));
        assert_eq!(read_varint(&mut body), Some(1200));

        // `effect clear` removes it and emits the remove packet.
        assert_eq!(
            c225_run(&ctx, "/effect clear @e[type=pig] slowness"),
            "Cleared effects from 1 target(s)"
        );
        assert!(mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&mob.eid)
            .map(|l| l.is_empty())
            .unwrap_or(true));
        let (id, payload) = c225_frame(&mut rx).expect("remove packet");
        assert_eq!(id, 0x43);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(i64::from(mob.eid)));
        assert_eq!(read_varint(&mut body), Some(1));

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != mob.eid);
        mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&mob.eid);
        c225_remove_client(&client);
    }

    // #225.3b — mob instant health/damage is `HealOrHarmMobEffect`: the
    // `4 << amp` / `6 << amp` amounts from `effects::instant_effect_health_delta`
    // with the `#minecraft:undead` swap, and the damage half runs the mob hurt
    // window plus Resistance/EPF — not the old linear `4*(amp+1)`/`6*(amp+1)`
    // raw hp write.
    #[test]
    fn effect_instant_health_and_damage_on_mobs_use_vanilla_amounts() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7206, "c225-mobfx");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let summon = |ty: &str| -> Arc<Mob> {
            assert_eq!(
                c225_run(&ctx, &format!("/summon minecraft:{ty} 1 64 1")),
                format!("Summoned minecraft:{ty}")
            );
            let etype = name_to_etype(ty).expect("entity type");
            let mob = mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .rev()
                .find(|m| m.etype == etype)
                .cloned()
                .expect("summoned mob");
            client
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mob.eid);
            mob
        };
        let hp_of = |mob: &Mob| *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
        let give = |sel: &str, eff: &str, amp: i32| {
            c225_run(&ctx, &format!("/effect give @e[type={sel}] {eff} 1 {amp}"))
        };

        // Instant Health III on a 100 hp iron golem: `4 << 2` = 16, where the
        // old linear arm paid `4 * (2 + 1)` = 12.
        let golem = summon("iron_golem");
        *golem.hp.lock().unwrap_or_else(|e| e.into_inner()) = 50.0;
        assert_eq!(
            give("iron_golem", "instant_health", 2),
            "Applied effect to 1 target(s)"
        );
        assert_eq!(hp_of(&golem), 66.0, "4 << 2 heals 16, not 12");
        // Instant Damage II: `6 << 2` = 24 `magic` damage (bypasses the golem's
        // armor), leaving 42 where the old arm took `6 * 3` = 18.
        assert_eq!(
            give("iron_golem", "instant_damage", 2),
            "Applied effect to 1 target(s)"
        );
        assert_eq!(hp_of(&golem), 42.0, "6 << 2 hurts 24, not 18");

        // `#minecraft:undead` swaps the pair: instant health *damages* a
        // zombie for `6 << amp` and instant damage *heals* `4 << amp`.
        let zombie = summon("zombie");
        *zombie.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        assert_eq!(
            give("zombie", "instant_health", 0),
            "Applied effect to 1 target(s)"
        );
        assert_eq!(
            hp_of(&zombie),
            4.0,
            "undead inverts: instant health is 6 magic damage"
        );
        *zombie.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        assert_eq!(
            give("zombie", "instant_damage", 0),
            "Applied effect to 1 target(s)"
        );
        assert_eq!(
            hp_of(&zombie),
            14.0,
            "undead inverts: instant damage heals 4"
        );

        for mob in [golem, zombie] {
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|m| m.eid != mob.eid);
            clear_entity_dim(mob.eid);
            lk(mob_last_hurt_amount()).remove(&mob.eid);
        }
        c225_remove_client(&client);
    }

    // #225.2 — the 1.21.1 operation spellings `add_value`,
    // `add_multiplied_base`, `add_multiplied_total` drive the shared modifier
    // store alongside remove and `modifier value get`.
    #[test]
    fn attribute_modifier_accepts_1211_operation_names() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7205, "c225-attr");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let key = format!("p:{}", client.name);

        assert_eq!(
            c225_run(&ctx, "/attribute @a[name=c225-attr] generic.movement_speed base set 0.25"),
            "Set base value of attribute generic.movement_speed for entity c225-attr to 0.25"
        );
        // legacy spellings still work
        assert!(c225_run(
            &ctx,
            "/attribute @a[name=c225-attr] generic.movement_speed modifier add megu:legacy 0.25 add"
        )
        .starts_with("Added modifier"));
        // vanilla 1.21.1 spellings
        assert!(c225_run(
            &ctx,
            "/attribute @a[name=c225-attr] generic.movement_speed modifier add megu:mb 1.0 add_multiplied_base"
        )
        .starts_with("Added modifier"));
        assert!(c225_run(
            &ctx,
            "/attribute @a[name=c225-attr] generic.movement_speed modifier add megu:mt 1.0 add_multiplied_total"
        )
        .starts_with("Added modifier"));
        // (base + add) * (1 + multiply_base) * (1 + multiply_total)
        // = (0.25 + 0.25) * 2 * 2 = 2 — powers of two keep the f64 exact.
        assert_eq!(
            c225_run(&ctx, "/attribute @a[name=c225-attr] generic.movement_speed get"),
            "Value of attribute generic.movement_speed for entity c225-attr is 2"
        );
        assert_eq!(
            c225_run(
                &ctx,
                "/attribute @a[name=c225-attr] generic.movement_speed modifier value get megu:mb"
            ),
            "Value of modifier megu:mb on attribute generic.movement_speed for entity c225-attr is 1"
        );
        assert!(c225_run(
            &ctx,
            "/attribute @a[name=c225-attr] generic.movement_speed modifier remove megu:mb"
        )
        .starts_with("Removed modifier"));
        assert_eq!(
            c225_run(&ctx, "/attribute @a[name=c225-attr] generic.movement_speed get"),
            "Value of attribute generic.movement_speed for entity c225-attr is 1"
        );

        attr_modifiers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        attrs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        c225_remove_client(&client);
    }

    // #225.7 — `/experience query` reports the level and the rounded progress
    // points, and the level↔total formulas match the vanilla ranges.
    #[test]
    fn experience_query_reports_level_and_rounded_progress() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7206, "c225-xp");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        player_mechanism_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                client.eid,
                PlayerMechanismSession {
                    xp_bar: (10, 0.5),
                    food_timer: 0,
                    menus: Arc::new(LiveMenuConnection {
                        active: Mutex::new(None),
                        next_id: std::sync::atomic::AtomicU8::new(4),
                        enchantment_seed: Mutex::new(0),
                    }),
                },
            );

        assert_eq!(
            c225_run(&ctx, "/experience query c225-xp levels"),
            "c225-xp has 10 experience levels"
        );
        // Level 10 needs 27 points to the next level; 0.5 progress floors to
        // 13 like Vanilla's ExperienceCommand.Type.POINTS (`Mth.floor`).
        assert_eq!(
            c225_run(&ctx, "/experience query c225-xp points"),
            "c225-xp has 13 experience points"
        );

        // The exact vanilla total-XP formulas across the three ranges.
        assert_eq!(xp_points_for_level(16), 352); // l*l + 6l
        assert_eq!(xp_points_for_level(17), 394); // 2.5l² - 40.5l + 360
        assert_eq!(xp_points_for_level(31), 1507);
        assert_eq!(xp_points_for_level(32), 1628); // 4.5l² - 162.5l + 2220
        assert_eq!(xp_needed_for_next_level(0), 7);
        assert_eq!(xp_needed_for_next_level(15), 37);
        assert_eq!(xp_needed_for_next_level(30), 112);

        player_mechanism_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&client.eid);
        c225_remove_client(&client);
    }

    // #225.6 — `/tellraw` carries a structured component: styles become byte
    // flags, `extra`/`with` become component lists, `translate` stays a string.
    #[test]
    fn tellraw_serializes_structured_json_components() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7207, "c225-tell");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        assert_eq!(
            c225_run(
                &ctx,
                "/tellraw @a[name=c225-tell] {\"text\":\"outer\",\"italic\":true,\"extra\":[{\"text\":\"inner\",\"color\":\"gold\"}]}"
            ),
            "Sent to 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("tellraw packet");
        assert_eq!(id, 0x6c);
        // Trailing byte: overlay flag appended by the command.
        assert_eq!(payload.last(), Some(&0));
        let tag = nbt::read_network_nbt(&mut payload[..payload.len() - 1].as_ref())
            .expect("component compound");
        assert_eq!(
            tag.get("text")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("outer".to_owned())
        );
        assert_eq!(tag.get("italic"), Some(&ExecTag::Byte(1)));
        let extra = tag.get("extra").and_then(ExecTag::list).expect("extra list");
        let [sibling] = extra else {
            panic!("one extra sibling, got {extra:?}")
        };
        assert_eq!(
            sibling
                .get("text")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("inner".to_owned())
        );
        assert_eq!(
            sibling
                .get("color")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("gold".to_owned())
        );

        // translate components keep their key and `with` arguments.
        assert_eq!(
            c225_run(
                &ctx,
                "/tellraw @a[name=c225-tell] {\"translate\":\"chat.type.text\",\"with\":[{\"text\":\"sender\"},{\"text\":\"hi\"}]}"
            ),
            "Sent to 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("translate packet");
        assert_eq!(id, 0x6c);
        let tag = nbt::read_network_nbt(&mut payload[..payload.len() - 1].as_ref())
            .expect("translate compound");
        assert_eq!(
            tag.get("translate")
                .and_then(ExecTag::string)
                .and_then(|s| s.to_utf8().ok()),
            Some("chat.type.text".to_owned())
        );
        assert_eq!(
            tag.get("with").and_then(ExecTag::list).map(|l| l.len()),
            Some(2)
        );
        c225_remove_client(&client);
    }

    // #225.9 — `/clear` item predicates match component data, and a `maxCount`
    // of 0 counts without removing.
    #[test]
    fn clear_matches_component_predicates_and_dry_counts() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7208, "c225-clear");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let stone = name_to_item("stone").unwrap();
        {
            let mut inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.insert(
                10,
                (
                    stone,
                    4,
                    vec![(
                        COMP_CUSTOM_NAME,
                        nbt_string("{\"text\":\"Named\"}"),
                    )],
                ),
            );
            inv.insert(11, (stone, 2, Vec::new()));
        }

        // Predicate only matches the named stack: dry count reports 4.
        assert_eq!(
            c225_run(&ctx, "/clear @a[name=c225-clear] stone[custom_name=\"Named\"] 0"),
            "Cleared 4 item(s)"
        );
        {
            let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&10).map(|s| s.1), Some(4), "dry count kept the stack");
            assert_eq!(inv.get(&11).map(|s| s.1), Some(2));
        }
        // The component form of the name compares as a component.
        assert_eq!(
            c225_run(&ctx, "/clear @a[name=c225-clear] stone[custom_name='{\"text\":\"Named\"}'] 0"),
            "Cleared 4 item(s)"
        );
        // A name that does not match removes nothing.
        assert_eq!(
            c225_run(&ctx, "/clear @a[name=c225-clear] stone[custom_name=\"Other\"] 0"),
            "Cleared 0 item(s)"
        );
        // A real clear removes only the predicate-matching stack.
        assert_eq!(
            c225_run(&ctx, "/clear @a[name=c225-clear] stone[custom_name=\"Named\"]"),
            "Cleared 4 item(s)"
        );
        {
            let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert!(!inv.contains_key(&10));
            assert_eq!(inv.get(&11).map(|s| s.1), Some(2));
        }
        // Unknown component keys fail closed instead of over-matching.
        assert_eq!(
            c225_run(&ctx, "/clear @a[name=c225-clear] stone[bogus_component=1]"),
            "Unknown component 'bogus_component'"
        );
        c225_remove_client(&client);
    }

    // #225.8 — `/damage` accepts `at <pos>` and `by <entity> [from <cause>]`,
    // fails closed on malformed positions, and requires single-entity sources.
    #[test]
    fn damage_accepts_at_and_by_source_clauses() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, _rx) = c225_client(7209, "c225-dmg");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;

        assert_eq!(
            c225_run(&ctx, "/damage c225-dmg 5 generic at 0 64 0"),
            "Applied 5 damage to 1 target(s)"
        );
        assert!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()) < 20.0);
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        assert_eq!(
            c225_run(&ctx, "/damage c225-dmg 5 generic by c225-dmg"),
            "Applied 5 damage to 1 target(s)"
        );
        assert_eq!(
            c225_run(&ctx, "/damage c225-dmg 5 generic by c225-dmg from c225-dmg"),
            "Applied 5 damage to 1 target(s)"
        );
        assert_eq!(
            c225_run(&ctx, "/damage c225-dmg 5 generic at bogus 64 0"),
            "Invalid damage source position"
        );
        assert_eq!(
            c225_run(&ctx, "/damage c225-dmg 5 generic by @a[name=nobody-here]"),
            "Expected a single entity"
        );
        c225_remove_client(&client);
    }

    // #225.10 — `/stopsound` encodes the source filter and the sound name in
    // the flags byte; `*` leaves the source open.
    #[test]
    fn stopsound_encodes_source_and_sound_filters() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7210, "c225-stop");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        // Sound only: flag 0x02 + the namespaced sound name.
        assert_eq!(
            c225_run(&ctx, "/stopsound @a[name=c225-stop] * minecraft:entity.pig.ambient"),
            "Stopped sound for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("stopsound packet");
        assert_eq!(id, 0x6a);
        assert_eq!(payload[0], 0x02);

        // Source only: flag 0x01 + the source varint (hostile = 5).
        assert_eq!(
            c225_run(&ctx, "/stopsound @a[name=c225-stop] hostile"),
            "Stopped sound for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("source packet");
        assert_eq!(id, 0x6a);
        assert_eq!(payload, vec![0x01, 0x05]);

        // Both filters set: 0x03, source id, then the sound name.
        assert_eq!(
            c225_run(&ctx, "/stopsound @a[name=c225-stop] ambient minecraft:ambient.cave"),
            "Stopped sound for 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("source+sound packet");
        assert_eq!(id, 0x6a);
        assert_eq!(payload[0], 0x03);
        assert_eq!(payload[1], 0x08); // ambient = 8

        // An unknown source fails closed.
        assert_eq!(
            c225_run(&ctx, "/stopsound @a[name=c225-stop] bogus"),
            "Unknown sound source 'bogus'"
        );
        c225_remove_client(&client);
    }

    // #225.10 — `/particle` full form `dx dy dz speed count force` reaches
    // force-range viewers while `normal` stays inside the 32-block bubble.
    #[test]
    fn particle_full_form_reaches_force_viewers() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (viewer, mut rx) = c225_client(7211, "c225-pv");
        *viewer.pos.lock().unwrap_or_else(|e| e.into_inner()) = (40.5, 16.0, 0.5, 0.0, 0.0, true);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(viewer.clone());

        assert_eq!(
            c225_run(&ctx, "/particle minecraft:flame 0.5 16 0.5 0 0 0 0 5 force @a[name=c225-pv]"),
            "Displaying particle minecraft:flame"
        );
        let (id, _payload) = c225_frame(&mut rx).expect("particle packet");
        assert_eq!(id, 0x29);

        // normal mode has a 32-block bubble: a viewer 40 blocks out resolves
        // to nobody and gets nothing.
        assert_eq!(
            c225_run(&ctx, "/particle minecraft:flame 0.5 16 0.5 0 0 0 0 5 normal @a[name=c225-pv]"),
            "No players in range"
        );
        assert!(c225_frame(&mut rx).is_none(), "normal-range viewer gets nothing");
        c225_remove_client(&viewer);
    }

    // #225.10 — `/playsound` explicit volume/pitch/minVolume land on the wire.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn playsound_writes_volume_pitch_min_volume() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7212, "c225-snd");
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 16.0, 0.5, 0.0, 0.0, true);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        assert_eq!(
            c225_run(
                &ctx,
                "/playsound ambient.cave master @a[name=c225-snd] 0.5 16 0.5 2 0.5 0.1"
            ),
            "Played sound to 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("playsound packet");
        assert_eq!(id, 0x68);
        // [direct holder: 0, "minecraft:ambient.cave", 0][source varint]
        // [x,y,z i32*3][volume f32][pitch f32][seed i64]
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(0));
        let len = usize::try_from(read_varint(&mut body).expect("identifier length")).unwrap();
        assert_eq!(std::str::from_utf8(&body[..len]).unwrap(), "minecraft:ambient.cave");
        assert_eq!(body[len], 0, "absent fixed range");
        body = &body[len + 1..];
        assert_eq!(read_varint(&mut body), Some(0)); // master source
        body = &body[12..]; // x,y,z fixed-point
        let (volume, rest) = body.split_at(4);
        assert_eq!(f32::from_be_bytes(volume.try_into().unwrap()), 2.0);
        let (pitch, _) = rest.split_at(4);
        assert_eq!(f32::from_be_bytes(pitch.try_into().unwrap()), 0.5);
        c225_remove_client(&client);
    }

    // Vanilla `PlaySoundCommand.playSound` always writes the inline direct
    // holder (`0`, canonical `namespace:path`, `0`), and `/particle` writes
    // the particle's own options body instead of ending the record at the id.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn playsound_and_particle_write_vanilla_holder_and_options_payloads() {
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        let (client, mut rx) = c225_client(7213, "c225-nc2");
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 16.0, 0.5, 0.0, 0.0, true);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());

        // Vanilla `/playsound` writes `Holder.direct(SoundEvent.createVariableRangeEvent)`
        // for `minecraft:` events too: `0`, canonical identifier, `0` fixed-range flag.
        assert_eq!(
            c225_run(&ctx, "/playsound minecraft:block.stone.break @a[name=c225-nc2]"),
            "Played sound to 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("playsound packet");
        assert_eq!(id, 0x68);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(0));
        let len = usize::try_from(read_varint(&mut body).expect("identifier length")).unwrap();
        assert_eq!(std::str::from_utf8(&body[..len]).unwrap(), "minecraft:block.stone.break");
        assert_eq!(body[len], 0, "absent fixed range closes the holder");

        // A modded namespace has no ordinal here: `0`, the identifier, then the
        // absent fixed range.
        assert_eq!(
            c225_run(&ctx, "/playsound mymod:zap @a[name=c225-nc2]"),
            "Played sound to 1 player(s)"
        );
        let (id, payload) = c225_frame(&mut rx).expect("modded playsound packet");
        assert_eq!(id, 0x68);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(0));
        let len = usize::try_from(read_varint(&mut body).expect("identifier length")).unwrap();
        assert_eq!(std::str::from_utf8(&body[..len]).unwrap(), "mymod:zap");
        assert_eq!(body[len], 0, "absent fixed range closes the holder");

        // `dust` carries its colour and scale after the type id: without the
        // options body the client read the next packet's bytes as this record.
        assert_eq!(
            c225_run(
                &ctx,
                "/particle minecraft:dust 1 0 0 1 0.5 16 0.5 0 0 0 0 3 force @a[name=c225-nc2]"
            ),
            "Displaying particle minecraft:dust"
        );
        let (id, payload) = c225_frame(&mut rx).expect("dust packet");
        assert_eq!(id, 0x29);
        // force(1) + x/y/z f64 (24) + delta f32×3 (12) + speed (4) + count (4).
        let mut tail = &payload[45..];
        assert_eq!(read_varint(&mut tail), Some(13), "dust");
        assert_eq!(tail.len(), 16, "4 f32: red, green, blue, scale");
        assert_eq!(f32::from_be_bytes(tail[12..16].try_into().unwrap()), 1.0);

        // `block` carries the `ByteBufCodecs.registry` block-state id — a plain
        // VarInt, with no `+1`.
        assert_eq!(
            c225_run(
                &ctx,
                "/particle minecraft:block minecraft:stone 0.5 16 0.5 0 0 0 0 1 force @a[name=c225-nc2]"
            ),
            "Displaying particle minecraft:block"
        );
        let (id, payload) = c225_frame(&mut rx).expect("block particle packet");
        assert_eq!(id, 0x29);
        let mut tail = &payload[45..];
        assert_eq!(read_varint(&mut tail), Some(1), "block");
        assert_eq!(
            read_varint(&mut tail),
            name_to_state("minecraft:stone").map(i64::from),
            "the block-state id is the registry id"
        );
        assert!(tail.is_empty(), "the block-state varint closes the record");
        c225_remove_client(&client);
    }

    // #225.11 — peaceful despawns hostile mobs but keeps `PersistenceRequired`
    // and boss entities.
    #[test]
    fn difficulty_peaceful_keeps_persistent_and_boss_mobs() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        let _guard = crate::world_guard();
        let ctx = c225_ctx(None);
        // Two hostiles: one persistent, one not; plus the Wither boss.
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:zombie 0 64 0 {PersistenceRequired:1b}"),
            "Summoned minecraft:zombie"
        );
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:zombie 0 64 0"),
            "Summoned minecraft:zombie"
        );
        assert_eq!(
            c225_run(&ctx, "/summon minecraft:wither 0 64 0"),
            "Summoned minecraft:wither"
        );
        let (persistent, ordinary, wither) = {
            let live = mobs().lock().unwrap_or_else(|e| e.into_inner());
            let mut it = live.iter().rev();
            let wither = it.next().unwrap().eid;
            let ordinary = it.next().unwrap().eid;
            let persistent = it.next().unwrap().eid;
            (persistent, ordinary, wither)
        };
        let prev_difficulty = DIFFICULTY.load(Ordering::Relaxed);
        assert_eq!(
            c225_run(&ctx, "/difficulty peaceful"),
            "The difficulty has been set to Peaceful"
        );
        {
            let live = mobs().lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                live.iter().any(|m| m.eid == persistent),
                "PersistenceRequired mob survives peaceful"
            );
            assert!(
                !live.iter().any(|m| m.eid == ordinary),
                "plain hostile mob despawns on peaceful"
            );
            assert!(
                live.iter().any(|m| m.eid == wither),
                "Wither persists in peaceful"
            );
        }
        // Restore and clean up.
        DIFFICULTY.store(prev_difficulty, Ordering::Relaxed);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != persistent && m.eid != wither);
        data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&format!("e:{persistent}"));
    }
}

#[cfg(test)]
mod admin_wire_tests {
    use super::*;

    fn aw_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    /// The Survival-Moderator allowlist itself: moderation commands pass,
    /// cheats and `/megu` writes never do.
    #[test]
    fn survival_mod_allowlist_boundary() {
        for input in [
            "/kick Steve",
            "ban Steve",
            "pardon Steve",
            "ban-ip 1.2.3.4",
            "pardon-ip 1.2.3.4",
            "banlist",
            "whitelist list",
            "say hello",
            "list",
            "megu audit",
            "megu status",
            "/megu audit Steve 64",
        ] {
            assert!(survival_mod_allows_command(input), "{input}");
        }
        for input in [
            "megu",
            "megu rollback Steve 10",
            "megu claim here",
            "megu snapshot",
            "megu restart",
            "megu policy list",
            "give Steve diamond",
            "gamemode creative",
            "tp 0 64 0",
            "teleport 0 64 0",
            "fill 0 0 0 1 1 1 stone",
            "setblock 0 64 0 stone",
            "op Steve",
            "deop Steve",
            "stop",
            "world create x",
        ] {
            assert!(!survival_mod_allows_command(input), "{input}");
        }
    }

    /// The gate in `run_command_ctx`: a Survival Moderator at Vanilla level 0
    /// reaches the allowlist and nothing else.
    #[test]
    fn survival_mod_gate_allows_moderation_and_refuses_cheats() {
        let _guard = world_guard();
        let (mut client, _socket) = effect_tests::client_pair();
        client.name = "aw_mod".to_string();
        let me = Arc::new(client);
        let ctx = aw_ctx(Some(me.clone()));
        let mut s = Some(me.as_ref() as &Client);
        let run = |ctx: &CmdCtx, msg: &str, s: &mut Option<&Client>| {
            run_command_ctx(ctx, msg, s)
        };

        // The roster name decides the grant — without it the same commands
        // stay refused.
        let denied = run(&ctx, "/kick aw_target", &mut s);
        assert!(denied.contains("permission"), "{denied}");
        survival_mods()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add("aw_mod");

        for msg in [
            "/kick aw_target",
            "/ban aw_target",
            "/pardon aw_target",
            "/banlist",
            "/whitelist list",
            "/say hello",
            "/list",
            "/megu audit",
            "/megu status",
        ] {
            let reply = run(&ctx, msg, &mut s);
            assert!(!reply.contains("permission"), "{msg} -> {reply}");
        }
        assert!(
            run(&ctx, "/megu status", &mut s).contains("TPS:"),
            "status carries the operator summary"
        );

        for msg in [
            "/megu rollback aw_target 10",
            "/megu claim here",
            "/megu snapshot",
            "/megu restart",
            "/give aw_mod diamond",
            "/gamemode creative",
            "/tp 0 64 0",
            "/fill 0 0 0 1 1 1 stone",
            "/setblock 0 64 0 stone",
            "/op aw_mod",
            "/world create noway",
            "/stop",
        ] {
            let reply = run(&ctx, msg, &mut s);
            assert!(reply.contains("permission"), "{msg} -> {reply}");
        }

        survival_mods()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("aw_mod");
        let denied = run(&ctx, "/kick aw_target", &mut s);
        assert!(denied.contains("permission"), "{denied}");
    }

    /// `/megu mod` roster management persists to the configured file and the
    /// grant disappears with `remove`.
    #[test]
    fn megu_mod_roster_persists_and_gates() {
        let _guard = world_guard();
        let dir = std::env::temp_dir().join(format!("megu-mods-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("survival-mods.json");
        let previous_env = std::env::var_os("MEGU_SURVIVAL_MODS_FILE");
        std::env::set_var("MEGU_SURVIVAL_MODS_FILE", &file);
        survival_mods()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("aw_modx");

        let ctx = aw_ctx(None);
        let reply = run_command_ctx(&ctx, "/megu mod add Aw_ModX", &mut None);
        assert_eq!(reply, "Added aw_modx as a Survival Moderator");
        assert!(file.exists(), "the roster file was written");
        let loaded = SurvivalModRegistry::load_json(&file).unwrap();
        assert!(loaded.contains("aw_modx"));

        let reply = run_command_ctx(&ctx, "/megu mod add aw_modx", &mut None);
        assert!(reply.contains("already a Survival Moderator"), "{reply}");
        let reply = run_command_ctx(&ctx, "/megu mod list", &mut None);
        assert!(reply.contains("aw_modx"), "{reply}");
        let reply = run_command_ctx(&ctx, "/megu mod remove aw_modx", &mut None);
        assert!(reply.contains("Removed aw_modx"), "{reply}");
        let reply = run_command_ctx(&ctx, "/megu mod remove aw_modx", &mut None);
        assert!(reply.contains("not a Survival Moderator"), "{reply}");

        match previous_env {
            Some(v) => std::env::set_var("MEGU_SURVIVAL_MODS_FILE", v),
            None => std::env::remove_var("MEGU_SURVIVAL_MODS_FILE"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/server`, `/hub` and `/world` on the console path: directory resolve,
    /// fallback transfer target and managed-world create/list/tp/setspawn.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn hub_directory_and_world_commands() {
        let _guard = world_guard();
        let ctx = aw_ctx(None);
        {
            let mut directory = hub_directory().lock().unwrap_or_else(|e| e.into_inner());
            directory.add_server("aw_hub", "127.0.0.1", 25566).unwrap();
            directory.set_fallback("aw_hub").unwrap();
        }
        let reply = run_command_ctx(&ctx, "/server", &mut None);
        assert!(reply.contains("aw_hub"), "{reply}");
        let reply = run_command_ctx(&ctx, "/server aw_hub", &mut None);
        assert!(reply.contains("127.0.0.1:25566"), "{reply}");
        let reply = run_command_ctx(&ctx, "/server ghost", &mut None);
        assert!(reply.contains("Unknown server"), "{reply}");
        let reply = run_command_ctx(&ctx, "/hub", &mut None);
        assert!(reply.contains("aw_hub"), "{reply}");

        let reply = run_command_ctx(&ctx, "/world create aw_world flat", &mut None);
        assert_eq!(reply, "Created world aw_world (flat)");
        assert!(DimId::parse_dimension_id("megu:aw_world").is_some());
        let reply = run_command_ctx(&ctx, "/world list", &mut None);
        assert!(reply.contains("aw_world"), "{reply}");
        let reply = run_command_ctx(&ctx, "/world tp aw_world", &mut None);
        assert!(reply.contains("player"), "{reply}");
        let reply = run_command_ctx(&ctx, "/world setspawn aw_world", &mut None);
        assert!(reply.contains("Set spawn of aw_world"), "{reply}");
        let reply = run_command_ctx(&ctx, "/world create aw_world", &mut None);
        assert!(reply.contains("already registered"), "{reply}");

        managed_worlds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("aw_world");
        let mut directory = hub_directory().lock().unwrap_or_else(|e| e.into_inner());
        directory.remove_server("aw_hub");
    }

    /// `generator=nether|end` is a first-class managed preset: it registers the
    /// dimension under the vanilla Nether/End `dimension_type`, so the world
    /// window/ceiling/skylight facts are the real ones instead of an
    /// Overworld-shaped copy.
    #[test]
    fn managed_world_nether_and_end_generators_register_vanilla_dimension_types() {
        let _guard = world_guard();
        let ctx = aw_ctx(None);
        for (name, generator) in [("aw_nether_world", "nether"), ("aw_end_world", "end")] {
            let reply = run_command_ctx(
                &ctx,
                &format!("/world create {name} {generator}"),
                &mut None,
            );
            assert_eq!(reply, format!("Created world {name} ({generator})"));
            let dim = DimId::parse_dimension_id(&format!("megu:{name}"))
                .unwrap_or_else(|| panic!("{name} dimension registered"));
            assert_eq!(dim.min_y(), 0, "{name} uses the {generator} window");
            assert_eq!(dim.height(), 256, "{name} uses the {generator} window");
            assert!(!dim.has_skylight(), "{name} has no sky light");
            let facts = worldgen::dimension_facts(dim);
            assert_eq!(
                facts.has_ceiling,
                generator == "nether",
                "{name} ceiling follows the {generator} type"
            );
        }
        // An unknown preset is refused with the full accepted vocabulary.
        let reply = run_command_ctx(&ctx, "/world create aw_bad_world lava", &mut None);
        assert!(reply.contains("unknown generator"), "{reply}");
        assert!(
            reply.contains("overworld|flat|void|nether|end"),
            "{reply}"
        );
        let list = run_command_ctx(&ctx, "/world list", &mut None);
        assert!(list.contains("aw_nether_world (nether"), "{list}");

        let mut worlds = managed_worlds()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        worlds.remove("aw_nether_world");
        worlds.remove("aw_end_world");
    }

    /// A configured `seed` is kept on the world row and resolved at use time
    /// (explicit value, else the live world seed); entering a managed world
    /// applies that world's `default_gamemode` before the dimension switch.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn managed_world_seed_and_default_gamemode_propagate() {
        let _guard = world_guard();
        let (doc, warnings) = server_config_parse(
            "[[worlds]]\nid = \"aw_seeded\"\ngenerator = \"nether\"\nseed = 4242\n\
             gamemode = \"creative\"\npvp = true\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let notes = apply_operator_tables(&doc);
        assert!(notes.is_empty(), "{notes:?}");
        let (configured_seed, gamemode) = {
            let worlds = managed_worlds()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let world = worlds.get("aw_seeded").expect("configured world applied");
            (world.seed, world.default_gamemode)
        };
        assert_eq!(configured_seed, Some(4242));
        assert_eq!(managed_world_seed(configured_seed), 4242);
        assert_eq!(gamemode, WorldGameMode::Creative);
        // A row with no `seed` follows the live world seed, read at use time.
        assert_eq!(
            managed_world_seed(None),
            WORLD_SEED.load(Ordering::Relaxed)
        );

        // Entering a managed world applies its landing gamemode. A flat world
        // keeps the 2 tests above independent of the vanilla noise data.
        let ctx = aw_ctx(None);
        let reply = run_command_ctx(&ctx, "/world create aw_gm_world flat", &mut None);
        assert_eq!(reply, "Created world aw_gm_world (flat)");
        {
            let mut worlds = managed_worlds()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            worlds
                .worlds
                .get_mut("aw_gm_world")
                .expect("created world")
                .default_gamemode = WorldGameMode::Creative;
        }
        let (mut client, _receiver) = effect_tests::client_pair();
        client.name = "aw_world_visitor".to_owned();
        let me = Arc::new(client);
        // `/world` is a level-2 (gamemaster) surface.
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("aw_world_visitor", 2, false);
        let client_ctx = aw_ctx(Some(me.clone()));
        let reply = run_command_ctx(&client_ctx, "/world tp aw_gm_world", &mut None);
        assert!(reply.contains("Teleported to world aw_gm_world"), "{reply}");
        assert!(reply.contains("creative"), "{reply}");
        // Vanilla `GameType.CREATIVE.getId()`.
        assert_eq!(*me.gm.lock().unwrap_or_else(|e| e.into_inner()), 1);
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::parse_dimension_id("megu:aw_gm_world").expect("registered")
        );

        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("aw_world_visitor");
        let mut worlds = managed_worlds()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        worlds.remove("aw_seeded");
        worlds.remove("aw_gm_world");
    }

    /// A world with no explicit seed is served by worldgen's lazy install
    /// while that install's seed is still the live world seed; a per-world
    /// install that moved it makes later entries install explicitly.
    #[test]
    fn managed_generator_lazy_seed_tracks_installed_seeds() {
        let _guard = world_guard();
        // Start from an empty memo so the assertion does not depend on test
        // order, then restore whatever other tests had recorded.
        let saved = {
            let mut seeds = managed_world_generator_seeds()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *seeds)
        };
        assert!(managed_generator_lazy_seed_is_live());
        managed_world_generator_seeds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("aw_seed_probe".to_owned(), 7);
        assert_eq!(managed_world_seed(Some(7)), 7);
        assert!(
            !managed_generator_lazy_seed_is_live(),
            "a different per-world seed moved the lazy install seed"
        );
        managed_world_generator_seeds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("aw_seed_probe");
        assert!(managed_generator_lazy_seed_is_live());
        *managed_world_generator_seeds()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = saved;
    }

    /// `/megu status` carries the live operator summary and the hotspot
    /// report; `/megu snapshot` saves through the same path `/stop` uses.
    #[test]
    fn megu_status_carries_summary_and_hotspots() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let ctx = aw_ctx(None);
        let reply = run_command_ctx(&ctx, "/megu status", &mut None);
        assert!(reply.contains("TPS:"), "{reply}");
        assert!(reply.contains("MSPT"), "{reply}");
        assert!(reply.contains("Survival mods:"), "{reply}");
    }

    /// `/megu shadowlight` flips the live directional-shadow atomic and
    /// restores the boot value afterwards.
    #[test]
    fn megu_shadowlight_toggles_and_reports() {
        let _guard = world_guard();
        let prior = directional_shadow_light_enabled();
        let ctx = aw_ctx(None);

        let reply = run_command_ctx(&ctx, "/megu shadowlight on", &mut None);
        assert!(reply.contains("ENABLED"), "{reply}");
        assert!(directional_shadow_light_enabled());

        let reply = run_command_ctx(&ctx, "/megu shadowlight true", &mut None);
        assert!(reply.contains("ENABLED"), "{reply}");
        assert!(directional_shadow_light_enabled());

        let reply = run_command_ctx(&ctx, "/megu shadowlight status", &mut None);
        assert!(reply.contains("is enabled"), "{reply}");

        let reply = run_command_ctx(&ctx, "/megu shadowlight off", &mut None);
        assert!(reply.contains("DISABLED"), "{reply}");
        assert!(!directional_shadow_light_enabled());

        let reply = run_command_ctx(&ctx, "/megu shadowlight false", &mut None);
        assert!(reply.contains("DISABLED"), "{reply}");

        let reply = run_command_ctx(&ctx, "/megu shadowlight", &mut None);
        assert!(reply.contains("is disabled"), "{reply}");

        directional_shadow_light_set(prior);
    }

    /// `/megu lazycatchup` (and its `catchup` alias) flips the live
    /// unloaded-chunk catch-up atomic and restores the boot value
    /// afterwards.
    #[test]
    fn megu_lazycatchup_toggles_and_reports() {
        let _guard = world_guard();
        let prior = lazy_catchup_enabled();
        let ctx = aw_ctx(None);

        let reply = run_command_ctx(&ctx, "/megu lazycatchup on", &mut None);
        assert!(reply.contains("ENABLED"), "{reply}");
        assert!(lazy_catchup_enabled());

        let reply = run_command_ctx(&ctx, "/megu lazycatchup true", &mut None);
        assert!(reply.contains("ENABLED"), "{reply}");
        assert!(lazy_catchup_enabled());

        let reply = run_command_ctx(&ctx, "/megu catchup status", &mut None);
        assert!(reply.contains("is enabled"), "{reply}");

        let reply = run_command_ctx(&ctx, "/megu lazycatchup off", &mut None);
        assert!(reply.contains("DISABLED"), "{reply}");
        assert!(!lazy_catchup_enabled());

        let reply = run_command_ctx(&ctx, "/megu lazycatchup false", &mut None);
        assert!(reply.contains("DISABLED"), "{reply}");

        let reply = run_command_ctx(&ctx, "/megu lazycatchup", &mut None);
        assert!(reply.contains("is disabled"), "{reply}");

        lazy_catchup_set(prior);
    }

    /// `/op` writes Vanilla `ops.json` object entries honoring
    /// `op-permission-level` instead of the legacy flat name array at 4.
    #[test]
    fn op_writes_vanilla_object_entries_with_permission_level() {
        let _guard = world_guard();
        let dir = std::env::temp_dir().join(format!("megu-ops-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ops.json");
        let previous_level = std::env::var_os("MEGU_OP_PERMISSION_LEVEL");
        let previous_ops = OPERATORS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let previous_registry = ops_registry().lock().unwrap_or_else(|e| e.into_inner()).clone();
        std::env::set_var("MEGU_OP_PERMISSION_LEVEL", "3");

        set_operator(&path, "Aw_Op", true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"name\": \"aw_op\""), "{text}");
        assert!(text.contains("\"level\": 3"), "{text}");
        assert!(text.contains("\"bypassesPlayerLimit\": false"), "{text}");

        let registry = OpsRegistry::load(&path).unwrap();
        let entry = registry.entries.iter().find(|e| e.name == "aw_op").unwrap();
        assert_eq!(entry.level, 3);

        set_operator(&path, "aw_op", false).unwrap();
        assert!(OpsRegistry::load(&path).unwrap().entries.is_empty());

        match previous_level {
            Some(v) => std::env::set_var("MEGU_OP_PERMISSION_LEVEL", v),
            None => std::env::remove_var("MEGU_OP_PERMISSION_LEVEL"),
        }
        *OPERATORS.lock().unwrap_or_else(|e| e.into_inner()) = previous_ops;
        *ops_registry().lock().unwrap_or_else(|e| e.into_inner()) = previous_registry;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEC-FIX-P0-1: a verified UUID that collides with a stored one never
    /// inherits the name's operator level through the legacy name-only
    /// `OPERATORS` fallback — the recycled-name bypass the audit found —
    /// while a console-seeded offline-UUID `/op` repins to the real Mojang
    /// UUID at the first verified login.
    #[test]
    fn op_uuid_verified_permission_never_falls_back_across_conflict() {
        let _guard = world_guard();
        let uuid_a = "3f06bb63-1939-4bc3-b8a1-9d0d1e2c3a4b";
        let uuid_b = "bbbbbbbb-0000-4000-8000-000000000000";
        let uuid_c = "cccccccc-0000-4000-8000-000000000000";
        let previous_ops = OPERATORS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let previous_registry = ops_registry().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let previous_admin = std::env::var_os("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS");
        std::env::remove_var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS");

        // A Mojang-UUID-pinned entry grants level 4 to (name, uuid_A, true)
        // even with the name still in the legacy set.
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .push(OpEntry {
                uuid: uuid_a.into(),
                name: "aw_op_pinned".into(),
                level: 4,
                bypasses_player_limit: false,
            });
        OPERATORS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("aw_op_pinned".into());
        assert_eq!(verified_permission_level(uuid_a, "aw_op_pinned", true), 4);
        // The recycled name with a different verified UUID gets 0 — the
        // name-only OPERATORS fallback must not rescue a rejected identity.
        assert_eq!(
            verified_permission_level(uuid_b, "aw_op_pinned", true),
            0,
            "verified UUID mismatch must not inherit OP through the name set"
        );
        // Unauthenticated lookups keep the legacy name semantics.
        assert_eq!(verified_permission_level("", "aw_op_pinned", false), 4);

        // `/op` on a player who never logged in stores the offline-derived
        // seed UUID; the first verified online login repins it and grants.
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("aw_op_seeded", 4, false);
        OPERATORS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("aw_op_seeded".into());
        assert_eq!(
            verified_permission_level(uuid_b, "aw_op_seeded", true),
            4,
            "offline-seeded entry repins to the verified online UUID"
        );
        // The pin is real now: a third non-operator identity claiming the
        // name is a conflict, not a repin — and the owner still passes
        // because the uuid is the identity, wherever it is stored.
        assert_eq!(
            verified_permission_level(uuid_c, "aw_op_seeded", true),
            0,
            "a repinned entry must refuse yet another verified UUID"
        );
        assert_eq!(verified_permission_level(uuid_a, "anything", true), 4);

        *OPERATORS.lock().unwrap_or_else(|e| e.into_inner()) = previous_ops;
        *ops_registry().lock().unwrap_or_else(|e| e.into_inner()) = previous_registry;
        match previous_admin {
            Some(v) => std::env::set_var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS", v),
            None => std::env::remove_var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS"),
        }
    }
}

#[cfg(test)]
mod audit1_advancement_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    fn cleanup(id: &str, pname: &str) {
        advancements().lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        advancement_extras().lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        adv_prog().lock().unwrap_or_else(|e| e.into_inner()).remove(pname);
        adv_done().lock().unwrap_or_else(|e| e.into_inner()).remove(pname);
    }

    fn read_one(key: &str, body: &str) -> (Advancement, AdvancementExtras) {
        let mut content = DatapackContent::default();
        content.read_advancement(key.to_string(), key.rsplit(':').next().unwrap_or(key), body);
        let advancement = content.advancements.remove(key).expect("advancement parses");
        let extras = content.advancement_extras.remove(key).unwrap_or_default();
        (advancement, extras)
    }

    #[test]
    fn audit_advancement_parser_retains_requirement_groups_and_predicates() {
        let body = r#"{
            "criteria": {
                "has_the_recipe": {"trigger": "minecraft:inventory_changed", "conditions": {"items": [{"items": "minecraft:cobblestone"}]}},
                "has_cobblestone": {"trigger": "minecraft:inventory_changed", "conditions": {"items": [{"items": "minecraft:cobblestone"}]}}
            },
            "requirements": [["has_the_recipe", "has_cobblestone"]],
            "display": {"title": {"text": "Stone Age"}}
        }"#;
        let (advancement, extras) = read_one("test:stone_age", body);
        assert_eq!(advancement.title, "Stone Age");
        assert_eq!(advancement.criteria.len(), 2);
        assert_eq!(extras.requirements, vec![vec!["has_the_recipe".to_string(), "has_cobblestone".to_string()]]);
        assert!(extras.predicates.contains_key("has_the_recipe"));
        assert!(extras.predicates.contains_key("has_cobblestone"));
    }

    #[test]
    fn audit_advancement_or_requirement_group_grants_from_one_alternative() {
        let _guard = crate::world_guard();
        let id = "test:audit_or_group";
        let pname = "AuditOrTester";
        cleanup(id, pname);
        advancements().lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_string(),
            Advancement {
                title: id.to_string(),
                criteria: vec![
                    ("recipe".to_string(), "tick".to_string(), None),
                    ("cobblestone".to_string(), "inventory_changed".to_string(), None),
                ],
            },
        );
        advancement_extras().lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_string(),
            AdvancementExtras {
                requirements: vec![vec!["recipe".to_string(), "cobblestone".to_string()]],
                predicates: HashMap::new(),
                announce_to_chat: None,
                rewards: AdvancementRewards::default(),
            },
        );
        adv_event(pname, "tick", None);
        assert!(
            adv_done().lock().unwrap_or_else(|e| e.into_inner())[pname].contains(id),
            "one completed alternative satisfies the OR requirement group"
        );
        cleanup(id, pname);
    }

    #[test]
    fn audit_advancement_omitted_requirements_still_means_all_criteria() {
        let _guard = crate::world_guard();
        let id = "test:audit_default_and";
        let pname = "AuditAndTester";
        cleanup(id, pname);
        advancements().lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_string(),
            Advancement {
                title: id.to_string(),
                criteria: vec![
                    ("seen".to_string(), "tick".to_string(), None),
                    ("placed".to_string(), "inventory_changed".to_string(), None),
                ],
            },
        );
        adv_event(pname, "tick", None);
        assert!(
            !adv_done()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(pname)
                .is_some_and(|done| done.contains(id))
        );
        adv_event(pname, "inventory_changed", None);
        assert!(adv_done().lock().unwrap_or_else(|e| e.into_inner())[pname].contains(id));
        cleanup(id, pname);
    }

    #[test]
    fn audit_inventory_trigger_item_predicate_must_match_inventory() {
        let _guard = crate::world_guard();
        let conditions = crate::json::jparse(
            br#"{"items":[{"items":"minecraft:stone"}]}"#,
        ).expect("item predicate parses");
        let offline = AdvPlayerFacts::capture("NoSuchPlayer");
        assert!(
            !advancement_criterion_matches(
                &offline,
                "inventory_changed",
                None,
                None,
                None,
                Some(&conditions),
            ),
            "an item predicate cannot be satisfied without the item in inventory"
        );
        let (client, _rx) = client_pair();
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            36,
            (name_to_item("stone").unwrap(), 1, Vec::new()),
        );
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(client));
        let facts = AdvPlayerFacts::capture("totem-test");
        assert!(advancement_criterion_matches(
            &facts,
            "inventory_changed",
            None,
            None,
            None,
            Some(&conditions),
        ));
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|client| client.eid != 4242);
    }

    /// The vanilla advancement a criterion belongs to, read from the data pack
    /// this checkout carries. `None` in a checkout with no vanilla data tree, so
    /// the guards below skip instead of pinning a copy of the JSON.
    fn install_vanilla(rel: &str, id: &str) -> bool {
        let Some(dir) = crate::vanilla_advancement_dir() else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join(rel)) else {
            return false;
        };
        let Ok(body) = String::from_utf8(bytes) else {
            return false;
        };
        let (advancement, extras) = read_one(id, &body);
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), advancement);
        advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), extras);
        true
    }

    /// Clear one player's progress for an advancement without uninstalling the
    /// definition, so a test can watch the same criterion fire twice.
    fn reset_progress(id: &str, pname: &str) {
        if let Some(rows) = adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(pname)
        {
            rows.remove(id);
        }
        if let Some(done) = adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(pname)
        {
            done.remove(id);
        }
    }

    fn granted(id: &str, pname: &str) -> bool {
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pname)
            .is_some_and(|done| done.contains(id))
    }

    fn marked(id: &str, pname: &str, criterion: &str) -> bool {
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pname)
            .and_then(|rows| rows.get(id))
            .is_some_and(|criteria| criteria.contains(criterion))
    }

    /// One online client, installed once, removed at the end.
    fn with_client(eid: i32, body: impl FnOnce(&str)) {
        let (client, _rx) = crate::effect_tests::client_pair_with_eid(eid);
        let pname = client.name.clone();
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(client));
        body(&pname);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != eid);
    }

    #[test]
    fn inventory_changed_grants_story_root_only_with_the_crafting_table() {
        let _guard = crate::world_guard();
        let id = "minecraft:story/root";
        if !install_vanilla("story/root.json", id) {
            eprintln!("skipping story/root: no vanilla advancement data pack here");
            return;
        }
        with_client(4310, |pname| {
            reset_progress(id, pname);
            let dirt = name_to_item("dirt").unwrap_or(0);
            let table = name_to_item("crafting_table").unwrap_or(0);
            let client = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|client| client.name == pname)
                .cloned();
            let Some(client) = client else { return };
            client
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(36, (dirt, 64, Vec::new()));
            adv_event(pname, "inventory_changed", None);
            assert!(
                !granted(id, pname),
                "the criterion names the crafting table, not any item"
            );
            client
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(37, (table, 1, Vec::new()));
            adv_event(pname, "inventory_changed", None);
            assert!(
                granted(id, pname),
                "the crafting table in the live inventory grants story/root"
            );
            cleanup(id, pname);
        });
    }

    #[test]
    fn changed_dimension_grants_the_nether_and_end_roots() {
        let _guard = crate::world_guard();
        let nether = "minecraft:nether/root";
        let end = "minecraft:end/root";
        if !install_vanilla("nether/root.json", nether) || !install_vanilla("end/root.json", end) {
            eprintln!("skipping changed_dimension: no vanilla advancement data pack here");
            return;
        }
        with_client(4311, |pname| {
            reset_progress(nether, pname);
            reset_progress(end, pname);
            let client = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|client| client.name == pname)
                .cloned();
            let Some(client) = client else { return };
            *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
            adv_event(pname, "changed_dimension", None);
            assert!(granted(nether, pname), "to: the_nether grants nether/root");
            assert!(
                !granted(end, pname),
                "the end root requires `to: the_end`, not any dimension change"
            );
            *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            adv_event(pname, "changed_dimension", None);
            assert!(granted(end, pname), "to: the_end grants end/root");
            cleanup(nether, pname);
            cleanup(end, pname);
        });
    }

    #[test]
    fn tame_animal_fires_for_every_species_and_reads_the_type_predicate() {
        let _guard = crate::world_guard();
        let any_species = "minecraft:husbandry/tame_an_animal";
        let wolves = "minecraft:husbandry/whole_pack";
        let kills = "minecraft:adventure/kill_all_mobs";
        if !install_vanilla("husbandry/tame_an_animal.json", any_species)
            || !install_vanilla("husbandry/whole_pack.json", wolves)
            || !install_vanilla("adventure/kill_all_mobs.json", kills)
        {
            eprintln!("skipping tame_animal: no vanilla advancement data pack here");
            return;
        }
        with_client(4312, |pname| {
            for kind in ["wolf", "cat", "parrot", "horse"] {
                let Some(etype) = name_to_etype(kind) else { continue };
                reset_progress(any_species, pname);
                adv_event(pname, "tame_animal", Some(etype));
                assert!(
                    granted(any_species, pname),
                    "taming a {kind} fires the unconditional tame_animal trigger"
                );
            }
            // The type arm is evaluated from the JSON: one species must not
            // satisfy another species' criterion (`adventure/kill_all_mobs`
            // tracks hostile monsters, e.g. `minecraft:zombie` vs `minecraft:blaze`).
            reset_progress(kills, pname);
            if let Some(zombie) = name_to_etype("zombie") {
                adv_event(pname, "player_killed_entity", Some(zombie));
                assert!(
                    marked(kills, pname, "minecraft:zombie"),
                    "killing a zombie marks the zombie criterion"
                );
                assert!(
                    !marked(kills, pname, "minecraft:blaze"),
                    "one entity type must not satisfy another's criterion"
                );
            }
            // `whole_pack` narrows further with `type_specific.variant`, a
            // sub-kind no event carrier describes: it fails closed (and names
            // the missing carrier once) instead of granting on any wolf.
            reset_progress(wolves, pname);
            if let Some(wolf) = name_to_etype("wolf") {
                adv_event(pname, "tame_animal", Some(wolf));
                assert!(
                    !marked(wolves, pname, "minecraft:ashen"),
                    "a variant arm without a carrier fails closed"
                );
            }
            cleanup(any_species, pname);
            cleanup(wolves, pname);
            cleanup(kills, pname);
        });
    }

    #[test]
    fn bred_animals_and_villager_trade_fire_their_triggers() {
        let _guard = crate::world_guard();
        let bred = "minecraft:husbandry/bred_all_animals";
        let traded = "minecraft:adventure/trade";
        if !install_vanilla("husbandry/bred_all_animals.json", bred)
            || !install_vanilla("adventure/trade.json", traded)
        {
            eprintln!("skipping bred/trade: no vanilla advancement data pack here");
            return;
        }
        with_client(4313, |pname| {
            reset_progress(bred, pname);
            reset_progress(traded, pname);
            if let Some(cow) = name_to_etype("cow") {
                adv_event(pname, "bred_animals", Some(cow));
                assert!(
                    marked(bred, pname, "minecraft:cow"),
                    "the bred child type selects the matching species criterion"
                );
                assert!(
                    !marked(bred, pname, "minecraft:armadillo"),
                    "one bred species must not satisfy another's criterion"
                );
            }
            adv_event(pname, "villager_trade", None);
            assert!(granted(traded, pname), "a trade fires villager_trade");
            cleanup(bred, pname);
            cleanup(traded, pname);
        });
    }

    #[test]
    fn used_totem_and_consume_item_match_the_item_they_fired_for() {
        let _guard = crate::world_guard();
        let totem = "minecraft:adventure/totem_of_undying";
        let diet = "minecraft:husbandry/balanced_diet";
        if !install_vanilla("adventure/totem_of_undying.json", totem)
            || !install_vanilla("husbandry/balanced_diet.json", diet)
        {
            eprintln!("skipping item triggers: no vanilla advancement data pack here");
            return;
        }
        with_client(4314, |pname| {
            reset_progress(totem, pname);
            reset_progress(diet, pname);
            let totem_item = name_to_item("totem_of_undying").unwrap_or(0);
            let apple = name_to_item("apple").unwrap_or(0);
            adv_event_item(pname, "used_totem", apple);
            assert!(
                !granted(totem, pname),
                "the criterion names the totem, so an apple cannot satisfy it"
            );
            adv_event_item(pname, "used_totem", totem_item);
            assert!(granted(totem, pname), "using the totem grants its advancement");
            adv_event_item(pname, "consume_item", apple);
            assert!(
                marked(diet, pname, "apple"),
                "eating an apple marks only the apple criterion"
            );
            assert!(
                !marked(diet, pname, "bread"),
                "eating an apple must not mark another food's criterion"
            );
            cleanup(totem, pname);
            cleanup(diet, pname);
        });
    }

    #[test]
    fn effects_changed_requires_every_named_effect() {
        let _guard = crate::world_guard();
        let id = "minecraft:nether/all_potions";
        if !install_vanilla("nether/all_potions.json", id) {
            eprintln!("skipping effects_changed: no vanilla advancement data pack here");
            return;
        }
        with_client(4315, |pname| {
            reset_progress(id, pname);
            adv_event(pname, "effects_changed", None);
            assert!(
                !granted(id, pname),
                "an empty effect set cannot satisfy a seventeen-effect criterion"
            );
            // One active effect marks nothing: the criterion lists seventeen.
            let speed = effects::effect_registry_id("speed").unwrap_or(0);
            if let Some(client) = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|client| client.name == pname)
                .cloned()
            {
                client
                    .effs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Eff {
                        id: effects::effect_internal_id(speed).unwrap_or(-1),
                        amp: 0,
                        left: 200,
                    });
            }
            adv_event(pname, "effects_changed", None);
            assert!(!granted(id, pname), "one effect is not all seventeen");
            let facts = AdvPlayerFacts::capture(pname);
            let single = crate::json::jparse(br#"{"minecraft:speed":{}}"#)
                .expect("effect predicate parses");
            assert!(
                advancement_effects_match(&facts, &single, "effects_changed"),
                "the live speed effect satisfies a predicate that names it"
            );
            let absent = crate::json::jparse(br#"{"minecraft:levitation":{}}"#)
                .expect("effect predicate parses");
            assert!(
                !advancement_effects_match(&facts, &absent, "effects_changed"),
                "a predicate naming an absent effect must fail"
            );
            cleanup(id, pname);
        });
    }
}

/// P0 lane: the container store is keyed by dimension, so `/item replace block`
/// must address the block entity in the source's dimension. The Nether and the
/// Overworld can both hold a container at the same coordinates.
#[cfg(all(test, megu_vanilla_data))]
mod item_replace_dimension_tests {
    use super::*;

    fn console(command: &str) -> String {
        run_command_ctx(
            &CmdCtx {
                me: None,
                x: 0.5,
                y: 80.0,
                z: 0.5,
            },
            command,
            &mut None,
        )
    }

    #[test]
    fn item_replace_block_writes_the_container_in_the_source_dimension() {
        let _world = world_guard();
        let pos = (1270, 70, 1270);
        let stone = name_to_item("stone").expect("stone is a registry item");
        let chest_state = breg().expect("block registry").state_of("minecraft:chest", None);
        let old_nether_block = block_at_dim(DimId::Nether, pos.0, pos.1, pos.2);
        set_block_dim(DimId::Nether, pos.0, pos.1, pos.2, chest_state);
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ContainerKey::at(DimId::Nether, pos), HashMap::new());
        assert_eq!(
            console("/execute in minecraft:the_nether run item replace block 1270 70 1270 container.3 with stone 7"),
            "executed 1 command(s)"
        );
        let nether = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::at(DimId::Nether, pos))
            .and_then(|slots| slots.get(&3).cloned());
        assert_eq!(nether, Some((stone, 7, Vec::new())));
        // The Overworld entry at the same coordinates is a different container
        // and must not have been created by the Nether write.
        assert!(chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::ow(pos))
            .is_none());
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ContainerKey::at(DimId::Nether, pos));
        set_block_dim(DimId::Nether, pos.0, pos.1, pos.2, old_nether_block);
    }
}

#[cfg(test)]
mod iron_golem_loot_float_tests {
    use super::*;

    #[test]
    fn jnum_parses_vanilla_float_json_numbers_as_counts() {
        let body = r#"{"min":0.0,"mid":3.0,"max":5.0,"rolls":1.0}"#;
        assert_eq!(jnum(body, "min"), Some(0));
        assert_eq!(jnum(body, "mid"), Some(3));
        assert_eq!(jnum(body, "max"), Some(5));
        assert_eq!(jnum(body, "rolls"), Some(1));
    }

    #[test]
    fn iron_golem_loot_float_counts_roll_three_to_five_ingots_across_seeds() {
        let body = r#"{
            "pools": [
                {
                    "rolls": 1.0,
                    "entries": [{
                        "type": "minecraft:item",
                        "name": "minecraft:poppy",
                        "functions": [{
                            "function": "minecraft:set_count",
                            "count": {"min": 0.0, "max": 2.0}
                        }]
                    }]
                },
                {
                    "rolls": 1.0,
                    "entries": [{
                        "type": "minecraft:item",
                        "name": "minecraft:iron_ingot",
                        "functions": [{
                            "function": "minecraft:set_count",
                            "count": {"min": 3.0, "max": 5.0}
                        }]
                    }]
                }
            ]
        }"#;
        let mut content = DatapackContent::default();
        content.read_loot(
            "minecraft:entities/iron_golem".to_string(),
            "entities/iron_golem",
            body,
        );
        let pools = content
            .loot
            .get("minecraft:entities/iron_golem")
            .expect("iron golem loot table parses");
        let poppy = name_to_item("poppy").expect("poppy item");
        let iron = name_to_item("iron_ingot").expect("iron ingot item");
        let poppy_entry = pools[0].entries.iter().find(|entry| entry.item == poppy).unwrap();
        assert_eq!((poppy_entry.min, poppy_entry.max), (0, 2));
        let iron_entry = pools[1].entries.iter().find(|entry| entry.item == iron).unwrap();
        assert_eq!((iron_entry.min, iron_entry.max), (3, 5));

        let mut seen = [false; 6];
        for seed in 0..48 {
            let drops = roll_loot_seeded(pools, seed);
            for stack in drops.iter().filter(|stack| stack.0 == iron) {
                assert!((3..=5).contains(&stack.1), "seed {seed} dropped {}", stack.1);
                seen[stack.1 as usize] = true;
            }
            for stack in drops.iter().filter(|stack| stack.0 == poppy) {
                assert!((1..=2).contains(&stack.1), "seed {seed} dropped {} poppies", stack.1);
            }
        }
        assert!(seen[3] && seen[4] && seen[5], "3, 4 and 5 ingots must all be reachable: {seen:?}");
    }
}

#[cfg(test)]
mod stage12_lane1_gamerule_tests {
    use super::*;
    use megu_core::gamerules::{GameruleId, GameruleKind, GameruleValue, VANILLA_GAMERULE_COUNT};

    fn ctx() -> CmdCtx {
        CmdCtx {
            me: None,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }
    fn run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    /// The persistence/wire table `COMMAND_GAMERULE_DEFAULTS` (read by
    /// anvil_io/save_v2) must agree with the shared registry on name, kind and
    /// default for all 51 rules — the registry is the authoritative layer.
    #[test]
    fn command_gamerule_defaults_table_matches_the_vanilla_registry() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        assert_eq!(COMMAND_GAMERULE_DEFAULTS.len(), VANILLA_GAMERULE_COUNT);
        assert_eq!(COMMAND_GAMERULE_DEFAULTS.len(), 51);
        for &(name, is_bool, default) in COMMAND_GAMERULE_DEFAULTS {
            let id = GameruleId::parse_name(name)
                .unwrap_or_else(|| panic!("registry is missing '{name}'"));
            assert_eq!(
                id.kind() == GameruleKind::Bool,
                is_bool,
                "kind mismatch for {name}"
            );
            let expected = match id.default_value() {
                GameruleValue::Bool(b) => i32::from(b),
                GameruleValue::Int(v) => v,
            };
            assert_eq!(default, expected, "default mismatch for {name}");
        }
        // And the stored-only map starts from the registry defaults.
        let rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
        for &id in GameruleId::ALL {
            let expected = match id.default_value() {
                GameruleValue::Bool(b) => i32::from(b),
                GameruleValue::Int(v) => v,
            };
            assert_eq!(rules.get(id.name()), Some(&expected), "{}", id.name());
        }
    }

    #[test]
    fn gamerule_command_validates_parses_and_clamps_through_the_registry() {
        let _world = world_guard();
        let ctx = ctx();
        let saved = GR_WEATHER_CYCLE.load(Ordering::Relaxed);
        // Set + query round-trip through the typed registry kinds.
        assert_eq!(
            run(&ctx, "/gamerule doWeatherCycle false"),
            "Gamerule doWeatherCycle is now set to: false"
        );
        assert_eq!(GR_WEATHER_CYCLE.load(Ordering::Relaxed), 0);
        assert_eq!(
            run(&ctx, "/gamerule doWeatherCycle"),
            "Gamerule doWeatherCycle is currently set to: false"
        );
        run(&ctx, "/gamerule doWeatherCycle true");
        assert_eq!(GR_WEATHER_CYCLE.load(Ordering::Relaxed), saved);
        // Int rule: set, query, and the only bounded rule clamps to 0..=32.
        assert!(run(&ctx, "/gamerule randomTickSpeed 17").ends_with("17"));
        assert_eq!(
            run(&ctx, "/gamerule randomTickSpeed"),
            "Gamerule randomTickSpeed is currently set to: 17"
        );
        assert!(
            command_reply_is_error(&run(&ctx, "/gamerule spawnChunkRadius 99")),
            "out-of-range spawnChunkRadius must be rejected"
        );
        assert_eq!(
            run(&ctx, "/gamerule spawnChunkRadius"),
            "Gamerule spawnChunkRadius is currently set to: 2"
        );
        run(&ctx, "/gamerule randomTickSpeed 3");
        run(&ctx, "/gamerule spawnChunkRadius 2");
        // Wrong-kind values and unknown names fail closed.
        assert!(run(&ctx, "/gamerule randomTickSpeed true").starts_with("usage:"));
        assert!(run(&ctx, "/gamerule doWeatherCycle 1").starts_with("usage:"));
        assert_eq!(run(&ctx, "/gamerule notARule"), "unknown gamerule 'notARule'");
        // Vanilla `GameRules.getRule` is case-sensitive.
        assert_eq!(
            run(&ctx, "/gamerule DOWEATHERCYCLE false"),
            "unknown gamerule 'DOWEATHERCYCLE'"
        );
        // The bare list is all 51 rules in the registry's name order.
        let list = run(&ctx, "/gamerule");
        let entries: Vec<&str> = list.split(", ").collect();
        assert_eq!(entries.len(), VANILLA_GAMERULE_COUNT, "{list}");
        assert_eq!(entries[0], "announceAdvancements=true");
        assert!(entries.contains(&"doWeatherCycle=true"));
        assert!(entries.contains(&"randomTickSpeed=3"));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn w38_fill_feedback_matches_vanilla_string() {
        let _world = world_guard();
        let ctx = ctx();
        let reply = run(&ctx, "/fill 220 70 220 221 70 221 minecraft:gold_block");
        assert_eq!(reply, "Successfully filled 4 block(s)");
        let cleanup = run(
            &ctx,
            "/fill 220 70 220 221 70 221 minecraft:air replace minecraft:gold_block",
        );
        assert_eq!(cleanup, "Successfully filled 4 block(s)");
    }

    /// `/weather` must move the shared weather state machine, not just the
    /// persisted timer mirror.
    #[test]
    fn weather_command_moves_the_state_machine_and_mirrors() {
        let _world = world_guard();
        let ctx = ctx();
        let saved_rain = RAINING.load(Ordering::Relaxed);
        let saved_thunder = THUNDERING.load(Ordering::Relaxed);
        let saved_state = *weather_state().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(run(&ctx, "/weather rain 30"), "Weather: rain");
        assert_eq!(RAINING.load(Ordering::Relaxed), 600);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 0);
        assert!(weather_state().lock().unwrap_or_else(|e| e.into_inner()).is_raining());
        assert_eq!(run(&ctx, "/weather thunder 10s"), "Weather: thunder");
        assert_eq!(RAINING.load(Ordering::Relaxed), 200);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 200);
        {
            let w = weather_state().lock().unwrap_or_else(|e| e.into_inner());
            assert!(w.is_raining() && w.is_thundering());
        }
        assert_eq!(run(&ctx, "/weather clear"), "Weather: clear");
        assert_eq!(RAINING.load(Ordering::Relaxed), 0);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 0);
        *weather_state().lock().unwrap_or_else(|e| e.into_inner()) = saved_state;
        RAINING.store(saved_rain, Ordering::Relaxed);
        THUNDERING.store(saved_thunder, Ordering::Relaxed);
    }
}

/// Live-diff lane: `/seed` and `/gamerule` must answer on 0x6c with the
/// Vanilla `commands.*` translatable components, and `/scoreboard` must emit
/// the 0x5e/0x61 pair once the objective is bound to a display slot — the
/// wire shape `tools/live_vanilla_diff.py` records against real 1.21.1.
#[cfg(test)]
mod vanilla_command_feedback_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::Duration;

    fn feedback_client(eid: i32, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair_with_eid(eid);
        client.name = name.into();
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(name, 4, false);
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn drop_feedback_client(eid: i32, name: &str) {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != eid);
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .retain(|entry| entry.name != name);
    }

    fn varint_stream(r: &mut TcpStream) -> Option<i64> {
        let mut value = 0i64;
        for i in 0..5 {
            let mut b = [0u8; 1];
            r.read_exact(&mut b).ok()?;
            value |= ((b[0] & 0x7f) as i64) << (7 * i);
            if b[0] & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    /// One uncompressed frame: varint length, varint packet id, payload.
    fn read_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let len = usize::try_from(varint_stream(r)?).ok()?;
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).ok()?;
        let mut cursor = body.as_slice();
        let id = read_varint(&mut cursor)?;
        Some((id, cursor.to_vec()))
    }

    /// Run `msg` for `client` and return `(reply, next 0x6c payload)`.
    fn chat_payload(client: &Arc<Client>, rx: &mut TcpStream, msg: &str) -> (String, Vec<u8>) {
        let ctx = CmdCtx {
            me: Some(client.clone()),
            x: 0.5,
            y: 16.0,
            z: 0.5,
        };
        let mut s = Some(client.as_ref() as &Client);
        let reply = run_command_ctx(&ctx, msg, &mut s);
        for _ in 0..64 {
            let (id, payload) = read_frame(rx).expect("timed out waiting for a packet");
            if id == 0x6c {
                return (reply, payload);
            }
        }
        panic!("{msg} sent no 0x6c system_chat");
    }

    /// Decode the anonymous-NBT component + overlay flag of a 0x6c payload.
    fn system_chat_component(payload: &[u8]) -> (ExecTag, u8) {
        let mut body = payload;
        let tag = nbt::read_network_nbt(&mut body).expect("0x6c carries NBT");
        assert_eq!(body.len(), 1, "0x6c ends with the overlay flag");
        (tag, body[0])
    }

    fn with_texts(tag: &ExecTag) -> Vec<String> {
        tag.get("with")
            .and_then(ExecTag::list)
            .map(|args| {
                args.iter()
                    .filter_map(|arg| arg.get("text"))
                    .filter_map(|text| match text {
                        ExecTag::String(s) => s.to_utf8().ok(),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn translate_key(tag: &ExecTag) -> String {
        match tag.get("translate") {
            Some(ExecTag::String(key)) => key.to_utf8().expect("utf8 key"),
            other => panic!("expected a translate component, got {other:?}"),
        }
    }

    #[test]
    fn seed_answers_with_the_vanilla_translatable_component() {
        let _world = world_guard();
        let (client, mut rx) = feedback_client(19190, "lv19_seed");
        let (reply, payload) = chat_payload(&client, &mut rx, "/seed");
        drop_feedback_client(client.eid, "lv19_seed");
        let (tag, overlay) = system_chat_component(&payload);
        assert_eq!(overlay, 0);
        assert_eq!(translate_key(&tag), "commands.seed.success");
        let args = tag.get("with").and_then(ExecTag::list).expect("seed args");
        assert_eq!(args.len(), 1);
        assert_eq!(translate_key(&args[0]), "chat.square_brackets");
        assert!(reply.starts_with("Seed: [") && reply.ends_with(']'), "{reply}");
        assert_eq!(
            with_texts(&args[0]),
            vec![WORLD_SEED.load(Ordering::Relaxed).to_string()]
        );
        let literal = &args[0].get("with").and_then(ExecTag::list).expect("bracket args")[0];
        for key in ["clickEvent", "hoverEvent", "insertion", "color"] {
            assert!(literal.get(key).is_some(), "copyOnClickText carries {key}");
        }
    }

    #[test]
    fn gamerule_set_and_query_answer_with_vanilla_translatable_components() {
        let _world = world_guard();
        let (client, mut rx) = feedback_client(19191, "lv19_gamerule");
        let (_, payload) = chat_payload(&client, &mut rx, "/gamerule doDaylightCycle false");
        let (tag, overlay) = system_chat_component(&payload);
        assert_eq!(overlay, 0);
        assert_eq!(translate_key(&tag), "commands.gamerule.set");
        assert_eq!(with_texts(&tag), vec!["doDaylightCycle", "false"]);

        // The query's value arg mirrors live rule state, which sibling tests
        // mutate — pin the wire shape, not the instant's value.
        let (_, payload) = chat_payload(&client, &mut rx, "/gamerule doDaylightCycle");
        let (tag, overlay) = system_chat_component(&payload);
        assert_eq!(overlay, 0);
        assert_eq!(translate_key(&tag), "commands.gamerule.query");
        let args = with_texts(&tag);
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "doDaylightCycle");
        assert!(matches!(args[1].as_str(), "true" | "false"));
        drop_feedback_client(client.eid, "lv19_gamerule");
    }

    /// `(string, bytes consumed)` for a protocol `write_str` field.
    fn packet_string(payload: &[u8], at: usize) -> (String, usize) {
        let mut cursor = &payload[at..];
        let len = read_varint(&mut cursor).expect("string length") as usize;
        let used = payload.len() - at - cursor.len() + len;
        let text = String::from_utf8(cursor[..len].to_vec()).expect("utf8 string");
        (text, used)
    }

    /// The objective name a 0x5e/0x61 payload carries (offset 0 for 0x5e,
    /// second string for 0x61), so parallel tests' scoreboard traffic cannot
    /// be mistaken for this objective's packets.
    fn packet_objective_name(id: i64, payload: &[u8]) -> Option<String> {
        match id {
            0x5e => Some(packet_string(payload, 0).0),
            0x61 => {
                let (_, used) = packet_string(payload, 0);
                Some(packet_string(payload, used).0)
            }
            _ => None,
        }
    }

    /// Read frames until a `want` packet for `objective` arrives; the executor's
    /// 0x6c replies and other objectives' traffic are skipped like the live
    /// probe skips everything that is not the packet it waits for.
    fn packet_until(rx: &mut TcpStream, want: i64, objective: &str) -> Vec<u8> {
        for _ in 0..256 {
            let (id, payload) = read_frame(rx).expect("timed out waiting for a packet");
            if id == want && packet_objective_name(id, &payload).as_deref() == Some(objective) {
                return payload;
            }
        }
        panic!("no packet 0x{want:02x} for {objective} observed");
    }

    #[test]
    fn scoreboard_emits_objective_and_score_packets_once_display_bound() {
        let _world = world_guard();
        let objective = "lv19_wire_obj";
        let (client, mut rx) = feedback_client(19192, "lv19probe");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let ctx = CmdCtx {
            me: Some(client.clone()),
            x: 0.5,
            y: 16.0,
            z: 0.5,
        };
        let mut s = Some(client.as_ref() as &Client);

        // `objectives add` alone must stay silent on the scoreboard wire:
        // Vanilla only tracks objectives bound to a display slot, so the only
        // packet allowed before the executor's 0x6c reply is nothing at all.
        let reply = run_command_ctx(
            &ctx,
            &format!("/scoreboard objectives add {objective} dummy"),
            &mut s,
        );
        assert_eq!(reply, format!("Added objective {objective}"));
        let mut scoreboard_wire = false;
        loop {
            let (id, payload) = read_frame(&mut rx).expect("timed out waiting for a packet");
            if id == 0x6c {
                break;
            }
            if packet_objective_name(id, &payload).as_deref() == Some(objective) {
                scoreboard_wire = true;
            }
        }
        assert!(
            !scoreboard_wire,
            "objectives add stays silent until a display slot binds it"
        );

        run_command_ctx(
            &ctx,
            &format!("/scoreboard objectives setdisplay sidebar {objective}"),
            &mut s,
        );
        let objective_packet = packet_until(&mut rx, 0x5e, objective);
        let (_, used) = packet_string(&objective_packet, 0);
        assert_eq!(objective_packet[used], 0, "0x5e mode 0 = create");

        run_command_ctx(
            &ctx,
            &format!("/scoreboard players set lv19probe {objective} 7"),
            &mut s,
        );
        let score_packet = packet_until(&mut rx, 0x61, objective);
        let (owner, used) = packet_string(&score_packet, 0);
        let (obj, obj_used) = packet_string(&score_packet, used);
        let mut cursor = &score_packet[used + obj_used..];
        let value = read_varint(&mut cursor).expect("score value");
        assert_eq!(owner, "lv19probe");
        assert_eq!(obj, objective);
        assert_eq!(value, 7);

        run_command_ctx(
            &ctx,
            &format!("/scoreboard objectives remove {objective}"),
            &mut s,
        );
        drop_feedback_client(client.eid, "lv19probe");
    }
}

/// Lane GCMD-2A: the Spectator lifecycle (`ServerPlayer.setGameMode`), the
/// advertised Brigadier grammar (`0x11`), `/list uuids`, the two missing
/// `scoreboard objectives modify` arms, `/function … with <NBT source>`, and the
/// JSON function-tag hooks.
#[cfg(test)]
mod gcmd2a_tests {
    use super::*;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    fn gcmd2a_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    /// Live client whose outbound bytes land on a socket this test reads. The
    /// camera packet is a wire fact, so the assertions read frames instead of a
    /// side table.
    fn gcmd2a_client(eid: i32, name: &str, uuid: [u8; 16]) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair_with_eid(eid);
        client.name = name.into();
        client.uuid = uuid;
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    /// Every frame already queued; the read stops at `deadline`.
    fn gcmd2a_frames(rx: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        let mut frames = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(400);
        while let Some((id, body)) = read_packet(rx, deadline) {
            frames.push((id, body));
        }
        frames
    }

    #[test]
    fn leaving_spectator_points_the_camera_back_at_the_player() {
        let _world = world_guard();
        let (client, mut rx) = gcmd2a_client(19181, "gcmd2a_spec", [0x31u8; 16]);
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = GAMEMODE_SPECTATOR;
        // The client had been rendering through a mob: `ServerPlayer.camera`
        // names it, and nothing used to clear that on a gamemode change.
        spectator_cameras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(client.eid, 31337);

        apply_player_gamemode(&client, 0);

        assert_eq!(
            spectator_cameras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&client.eid),
            Some(&client.eid),
            "setCamera(this) must repoint the camera stand-in at the player"
        );
        let frames = gcmd2a_frames(&mut rx);
        let (_, camera) = frames
            .iter()
            .find(|(id, _)| *id == SET_CAMERA_PACKET_767)
            .expect("leaving spectator must emit a 0x52 set_camera");
        let mut body = camera.as_slice();
        assert_eq!(
            read_varint(&mut body).expect("camera eid"),
            i64::from(client.eid),
            "the camera target is the player's own entity id"
        );
        assert!(
            frames.iter().any(|(id, _)| *id == 0x22),
            "the gamemode packet still goes out"
        );
        spectator_cameras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&client.eid);
    }

    #[test]
    fn entering_spectator_drops_the_shoulder_parrot() {
        let _world = world_guard();
        let (client, _rx) = gcmd2a_client(19182, "gcmd2a_perch", [0x32u8; 16]);
        let owner = client.uuid;
        let parrot_eid = 918_273;
        {
            let mut states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut parrot = ParrotState::new(0);
            parrot.tamed = true;
            parrot.owner = Some(owner);
            parrot.on_shoulder = true;
            states.insert(parrot_eid, NativeUtilityState::Parrot(parrot));
        }

        apply_player_gamemode(&client, GAMEMODE_SPECTATOR);

        {
            let states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(NativeUtilityState::Parrot(parrot)) = states.get(&parrot_eid) else {
                panic!("the parrot state vanished");
            };
            assert!(
                !parrot.on_shoulder,
                "removeEntitiesOnShoulder must drop the perch on entering spectator"
            );
        }
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&parrot_eid);
    }

    /// `updateEffectVisibility`: a spectator's own effects keep the icon but stop
    /// emitting particles, so the flags byte loses its particle bit.
    #[test]
    fn entering_spectator_hides_the_players_own_effect_particles() {
        let _world = world_guard();
        let (client, mut rx) = gcmd2a_client(19183, "gcmd2a_fx", [0x33u8; 16]);
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff {
                id: name_to_effect("poison").expect("poison is a vanilla effect"),
                amp: 0,
                left: 200,
            });

        apply_player_gamemode(&client, GAMEMODE_SPECTATOR);

        let frames = gcmd2a_frames(&mut rx);
        let (_, effect) = frames
            .iter()
            .find(|(id, _)| *id == 0x76)
            .expect("the effect visibility resend reaches the client");
        assert_eq!(
            effect.last(),
            Some(&0x04),
            "spectator keeps the icon flag and loses the particle flag"
        );

        // Leaving spectator restores the particles.
        let frames = {
            let mut rx2 = rx;
            apply_player_gamemode(&client, 0);
            gcmd2a_frames(&mut rx2)
        };
        let (_, effect) = frames
            .iter()
            .find(|(id, _)| *id == 0x76)
            .expect("the normal-mode resend reaches the client");
        assert_eq!(effect.last(), Some(&0x06));
    }

    /// `/execute` advertises the `ExecuteClause` grammar instead of one greedy
    /// `arguments` blob, and the pipeline continues past a clause.
    #[test]
    fn execute_advertises_its_typed_clause_tree() {
        let tree = command_tree(true);
        let execute = tree.child("execute").expect("the /execute literal");
        assert!(
            execute.child("arguments").is_none(),
            "the greedy arguments blob must be gone"
        );
        for clause in [
            "run",
            "if",
            "unless",
            "as",
            "at",
            "positioned",
            "rotated",
            "facing",
            "align",
            "anchored",
            "in",
            "summon",
            "on",
            "store",
        ] {
            assert!(
                execute.child(clause).is_some(),
                "/execute must advertise the `{clause}` clause"
            );
        }
        // `as <targets>` is a typed argument node, and the pipeline continues
        // under it — the shape `run_command_ctx` already accepts.
        let targets = execute
            .child("as")
            .expect("as")
            .child("targets")
            .expect("as takes a targets argument");
        assert!(targets.child("run").is_some());
        assert!(targets.child("at").is_some());
        // `run` takes the rest of the line as one greedy argument, like vanilla.
        let run_command = execute.child("run").expect("run").child("command").expect("run <command>");
        assert_eq!(run_command.child_count(), 0);
    }

    /// The commands that were one greedy blob now advertise real sub-literals.
    #[test]
    fn upgraded_commands_advertise_real_sub_literals() {
        let tree = command_tree(true);
        let shapes: &[(&str, &[&str])] = &[
            ("data", &["get", "merge", "modify", "remove"]),
            ("scoreboard", &["objectives", "players"]),
            ("teleport", &["destination", "location", "targets"]),
            ("loot", &["give", "insert", "spawn", "replace"]),
            ("effect", &["give", "clear"]),
            ("team", &["list", "add", "remove", "empty", "join", "leave", "modify"]),
            ("worldborder", &["add", "center", "damage", "get", "set", "warning"]),
            ("schedule", &["function", "clear"]),
            ("gamemode", &["gamemode"]),
            ("gamerule", &["doDaylightCycle"]),
            ("list", &["uuids"]),
            ("tick", &["query", "rate", "freeze", "unfreeze", "step", "sprint"]),
            ("setblock", &["pos"]),
            ("summon", &["entity"]),
            ("playsound", &["sound"]),
            ("spreadplayers", &["center"]),
            ("place", &["feature", "jigsaw", "structure", "template"]),
            ("attribute", &["target"]),
            ("bossbar", &["add", "remove", "list", "get", "set"]),
            ("clone", &["from", "begin"]),
            ("forceload", &["add", "remove", "query"]),
            ("enchant", &["targets"]),
            ("stopsound", &["targets"]),
            ("spectate", &["target"]),
            ("ride", &["target"]),
            ("return", &["value", "fail", "run"]),
            ("recipe", &["give", "take"]),
            ("random", &["value", "roll", "reset"]),
            ("particle", &["name"]),
            ("damage", &["target"]),
            ("clear", &["targets"]),
            ("advancement", &["grant", "revoke"]),
        ];
        for &(command, children) in shapes {
            let node = tree
                .child(command)
                .unwrap_or_else(|| panic!("/{command} is not advertised"));
            assert!(
                node.child("arguments").is_none(),
                "/{command} still advertises the greedy arguments blob"
            );
            for child in children {
                assert!(
                    node.child(child).is_some(),
                    "/{command} must advertise `{child}`"
                );
            }
        }
        // Commands whose first position is a target argument nest their
        // sub-literals under it, exactly as `/title <targets> title …` parses.
        for (command, children) in [
            ("title", &["clear", "reset", "title", "subtitle", "actionbar", "times"][..]),
            ("tag", &["add", "remove", "list"][..]),
        ] {
            let node = tree
                .child(command)
                .unwrap_or_else(|| panic!("/{command} is not advertised"));
            assert!(node.child("arguments").is_none());
            let holder = node
                .child("targets")
                .or_else(|| node.child("target"))
                .unwrap_or_else(|| panic!("/{command} must take a target argument first"));
            for child in children {
                assert!(
                    holder.child(child).is_some(),
                    "/{command} <targets> must advertise `{child}`"
                );
            }
        }
        // `/function <id> with …` — the `with` sub-tree hangs off the name.
        let function = tree.child("function").expect("the /function literal");
        assert!(function.child("arguments").is_none());
        let name = function.child("name").expect("/function takes a function id");
        let with = name.child("with").expect("/function … with <source>");
        for source in ["block", "entity", "storage"] {
            assert!(
                with.child(source).is_some(),
                "/function … with must advertise `{source}`"
            );
        }
        // `/xp` is `/experience`'s Vanilla Brigadier redirect, so its redirect target carries the sub-tree.
        let xp = tree.child("xp").expect("the /xp alias");
        let Some(xp_target) = xp.redirect() else {
            panic!("/xp must redirect to /experience");
        };
        for child in ["add", "set", "query"] {
            assert!(
                xp_target.child(child).is_some(),
                "/xp redirect target must advertise `{child}`"
            );
        }
    }

    /// `ListPlayersCommand`'s `uuids` variant prints `name (uuid)`.
    #[test]
    fn list_uuids_prints_each_players_uuid() {
        let _world = world_guard();
        let (client, _rx) = gcmd2a_client(19184, "gcmd2a_list", [0x34u8; 16]);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let ctx = gcmd2a_ctx(None);

        let plain = run_command_ctx(&ctx, "/list", &mut None);
        assert!(plain.contains("gcmd2a_list"), "{plain}");
        assert!(
            !plain.contains(uuid_text(&[0x34u8; 16]).as_str()),
            "{plain}"
        );

        let uuids = run_command_ctx(&ctx, "/list uuids", &mut None);
        assert!(
            uuids.contains(&format!("gcmd2a_list ({})", uuid_text(&[0x34u8; 16]))),
            "{uuids}"
        );
        assert!(
            run_command_ctx(&ctx, "/list bogus", &mut None).contains("usage: /list [uuids]")
        );

        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|candidate| candidate.eid != client.eid);
    }

    /// `scoreboard objectives modify <obj> displayautoupdate|numberformat`.
    #[test]
    fn scoreboard_objectives_modify_writes_auto_update_and_number_format() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);
        assert!(
            run_command_ctx(&ctx, "/scoreboard objectives add gcmd2a_obj dummy", &mut None)
                .contains("Added objective")
        );

        assert_eq!(
            run_command_ctx(
                &ctx,
                "/scoreboard objectives modify gcmd2a_obj displayautoupdate false",
                &mut None
            ),
            "Changed auto-update of objective gcmd2a_obj"
        );
        assert_eq!(
            scoreboard_objective_auto_update()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("gcmd2a_obj"),
            Some(&false)
        );
        run_command_ctx(
            &ctx,
            "/scoreboard objectives modify gcmd2a_obj displayautoupdate true",
            &mut None,
        );
        assert_eq!(
            scoreboard_objective_auto_update()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("gcmd2a_obj"),
            Some(&true)
        );
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/scoreboard objectives modify gcmd2a_obj displayautoupdate maybe",
                &mut None
            ),
            "Invalid boolean 'maybe'"
        );

        for (line, want) in [
            (
                "/scoreboard objectives modify gcmd2a_obj numberformat blank",
                ObjectiveNumberFormat::Blank,
            ),
            (
                "/scoreboard objectives modify gcmd2a_obj numberformat styled {\"bold\":true}",
                ObjectiveNumberFormat::Styled("{\"bold\":true}".into()),
            ),
            (
                "/scoreboard objectives modify gcmd2a_obj numberformat fixed {\"text\":\"7\"}",
                ObjectiveNumberFormat::Fixed("{\"text\":\"7\"}".into()),
            ),
        ] {
            assert_eq!(
                run_command_ctx(&ctx, line, &mut None),
                "Changed number format of objective gcmd2a_obj"
            );
            assert_eq!(
                scoreboard_objective_number_formats()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get("gcmd2a_obj"),
                Some(&want)
            );
        }
        assert!(
            run_command_ctx(
                &ctx,
                "/scoreboard objectives modify gcmd2a_obj numberformat fixed not-json",
                &mut None
            )
            .contains("Invalid JSON text component")
        );
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/scoreboard objectives modify absent_obj numberformat blank",
                &mut None
            ),
            "Unknown objective: absent_obj"
        );

        // `removeObjective` takes the command-layer facts with it.
        run_command_ctx(&ctx, "/scoreboard objectives remove gcmd2a_obj", &mut None);
        assert!(!scoreboard_objective_auto_update()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key("gcmd2a_obj"));
        assert!(!scoreboard_objective_number_formats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key("gcmd2a_obj"));
    }

    /// `/function <id> with storage <id> <path>`: the compound comes from the
    /// `/data` storage reader and drives the macro substitution.
    #[test]
    fn function_with_storage_resolves_macro_arguments() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Datapack {
                name: "gcmd2a-macro".into(),
                functions: [(
                    "a9src:macro".to_owned(),
                    vec!["$scoreboard objectives add $(name) dummy".to_owned()],
                )]
                .into_iter()
                .collect(),
                load: Vec::new(),
                tick: Vec::new(),
            });
        {
            let mut inner = BTreeMap::new();
            inner.insert(
                NbtString::text("name"),
                ExecTag::String(NbtString::text("gcmd2a_macro_obj")),
            );
            let mut root = BTreeMap::new();
            root.insert(NbtString::text("args"), ExecTag::Compound(inner));
            execute_storage()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("a9src:vars".to_owned(), ExecTag::Compound(root));
        }

        let reply = run_command_ctx_level(
            &ctx,
            "/function a9src:macro with storage a9src:vars args",
            &mut None,
            Some(4),
        );
        assert_eq!(reply, "ran 1 commands");
        assert!(
            scoreboard()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .objectives
                .contains_key("gcmd2a_macro_obj"),
            "the macro substituted $(name) from the storage compound"
        );

        // The source forms fail loudly on a missing path instead of running an
        // unsubstituted function.
        assert!(
            run_command_ctx_level(
                &ctx,
                "/function a9src:macro with storage a9src:vars nope",
                &mut None,
                Some(4),
            )
            .contains("Found no elements")
        );

        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|pack| pack.name != "gcmd2a-macro");
        execute_storage()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("a9src:vars");
        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .objectives
            .remove("gcmd2a_macro_obj");
    }

    /// `FunctionTagLoader`: a `tags/function/tick.json` `values` list is real
    /// JSON, `#nested` members resolve across packs, and `"replace": true` in a
    /// later pack clears what an earlier pack declared.
    #[test]
    fn function_hooks_expand_nested_tags_and_honour_replace() {
        let mut content = DatapackContent::default();
        content.read_tag_entry(
            "function",
            "minecraft:inner",
            r#"{"values": ["demo:one", "demo:two"]}"#,
        );
        content.read_tag_entry(
            "function",
            "minecraft:tick",
            r##"{"values": ["demo:outer", "#minecraft:inner", {"id": "demo:optional", "required": false}]}"##,
        );
        let (load, tick) = function_hook_lists(
            content
                .registry
                .tags
                .get("function")
                .expect("the function tag category"),
        );
        assert!(load.is_empty(), "no `minecraft:load` tag was declared");
        assert_eq!(
            tick.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
            vec!["demo:outer", "demo:one", "demo:two"],
            "the `#minecraft:inner` member expands in place"
        );

        // A later pack replaces the hook outright.
        content.read_tag_entry(
            "function",
            "minecraft:tick",
            r#"{"replace": true, "values": ["demo:replacement"]}"#,
        );
        let (_, tick) = function_hook_lists(
            content
                .registry
                .tags
                .get("function")
                .expect("the function tag category"),
        );
        assert_eq!(
            tick.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
            vec!["demo:replacement"],
            "\"replace\": true drops the earlier pack's members"
        );
    }

    /// A `#` cycle terminates instead of recursing forever.
    #[test]
    fn function_tag_cycles_terminate() {
        let mut content = DatapackContent::default();
        content.read_tag_entry(
            "function",
            "minecraft:tick",
            r##"{"values": ["demo:entry", "#minecraft:loop"]}"##,
        );
        content.read_tag_entry(
            "function",
            "minecraft:loop",
            r##"{"values": ["#minecraft:tick"]}"##,
        );
        let (_, tick) = function_hook_lists(
            content
                .registry
                .tags
                .get("function")
                .expect("the function tag category"),
        );
        assert_eq!(
            tick.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
            vec!["demo:entry"]
        );
    }
}

/// Lane GCMD-2C: the three seams that had a working owner but no live caller —
/// `chest_loot`'s `item_modifier` registry plus `/item modify`,
/// `DynamicDataRegistries::read_pack_entries` on the DPC1 path, and
/// `Objective.numberFormat` on clientbound `0x5e`.
#[cfg(test)]
mod gcmd2c_tests {
    use super::*;

    /// A live client whose outbound bytes land on a socket this test reads: the
    /// number format is a wire fact, so the assertions read frames.
    fn gcmd2c_client(eid: i32, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair_with_eid(eid);
        client.name = name.into();
        client.uuid = [0x2cu8; 16];
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    /// Every frame already queued; the read stops at the deadline.
    fn gcmd2c_frames(rx: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        let mut frames = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(400);
        while let Some((id, body)) = read_packet(rx, deadline) {
            frames.push((id, body));
        }
        frames
    }

    /// `ClientboundSetObjectivePacket` (0x5e) for a `dummy` objective: name,
    /// method, the anonymous-NBT display name, the `INTEGER` render type id, then
    /// the number-format presence byte plus its payload.
    fn gcmd2c_objective_payload(name: &str, method: u8, number_format: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, name);
        out.push(method);
        out.extend_from_slice(&nbt_string(name));
        write_varint(&mut out, 0); // `ObjectiveCriteria.RenderType.INTEGER`
        out.extend_from_slice(number_format);
        out
    }

    /// A `sequence` document: `set_custom_model_data` (never in the retired
    /// 4-function parser), `set_lore` and `set_name`, in that order.
    const GCMD2C_MODIFIER: &str = r#"{
        "function": "minecraft:sequence",
        "functions": [
            {"function": "minecraft:set_custom_model_data", "value": 7},
            {"function": "minecraft:set_lore", "lore": [{"text": "marked"}, {"text": "second"}]},
            {"function": "minecraft:set_name", "name": {"text": "Renamed"}}
        ]
    }"#;

    /// The datapack loader transports an `item_modifier` body to the one owner
    /// (`chest_loot`) and `/item modify` executes it there. Against the retired
    /// architecture this cannot even resolve: `parse_loot_funcs` knew four
    /// functions and no `sequence`, so the loader inserted nothing and the
    /// command answered `Unknown item modifier`.
    #[test]
    fn item_modify_runs_a_sequence_modifier_through_chest_loot() {
        let _world = world_guard();
        let mut content = DatapackContent::default();
        let mut pack = Datapack {
            name: "gcmd2c".into(),
            functions: HashMap::new(),
            load: Vec::new(),
            tick: Vec::new(),
        };
        content.read_entry(
            &mut pack,
            "data/gcmd2c/item_modifier/composite.json",
            GCMD2C_MODIFIER,
        );
        assert_eq!(
            crate::chest_loot::item_modifier_body("gcmd2c:composite").as_deref(),
            Some(GCMD2C_MODIFIER),
            "the loader has to hand the document over verbatim, not re-parse it"
        );

        let pos = (1271, 70, 1271);
        let stone = name_to_item("stone").expect("stone is a registry item");
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ContainerKey::ow(pos), HashMap::from([(0, (stone, 3, Vec::new()))]));
        let ctx = CmdCtx {
            me: None,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        };
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/item modify block 1271 70 1271 container.0 gcmd2c:composite",
                &mut None
            ),
            "Modified item"
        );

        let stack = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::ow(pos))
            .and_then(|slots| slots.get(&0).cloned())
            .expect("the modified stack stays in its slot");
        assert_eq!(stack.0, stone, "the modifier only wrote components");
        assert_eq!(stack.1, 3, "count is untouched");
        assert_eq!(
            comp_get(&stack.2, COMP_CUSTOM_MODEL_DATA),
            Some(&[7u8][..]),
            "`set_custom_model_data.value` is the plain int component of 1.21.1"
        );
        assert_eq!(
            comp_get(&stack.2, COMP_CUSTOM_NAME),
            Some(nbt_string("Renamed").as_slice())
        );
        let mut lore = Vec::new();
        write_varint(&mut lore, 2);
        lore.extend_from_slice(&nbt_string("marked"));
        lore.extend_from_slice(&nbt_string("second"));
        assert_eq!(
            comp_get(&stack.2, COMP_LORE),
            Some(lore.as_slice()),
            "`sequence` applies its members in order"
        );

        // An id no enabled pack defines is still the command's own error text.
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/item modify block 1271 70 1271 container.0 gcmd2c:missing",
                &mut None
            ),
            "Unknown item modifier: gcmd2c:missing"
        );
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ContainerKey::ow(pos));
    }

    /// The live DPC1 path folds each pack through `read_pack_entries`, so its
    /// `pack.mcmeta` `overlays` and `filter.block` apply to the dynamic
    /// registries: the overlay's `data/` tree wins over the pack root and a
    /// blocked entry disappears instead of leaking to a lower layer.
    #[test]
    fn dpc1_snapshot_reads_pack_overlays_and_filter_block() {
        let mcmeta = r#"{"pack":{"pack_format":48},
            "overlays":{"entries":[{"formats":48,"directory":"v48"}]},
            "filter":{"block":[{"namespace":"test","path":"hidden/.*"}]}}"#;
        let body = |range: &str| {
            format!(r#"{{"sound_event":"minecraft:admire_goat_horn","use_duration":7.0,"range":{range}}}"#)
        };
        let raw = RawDatapack {
            name: "gcmd2c-overlay".into(),
            mcmeta: Some(mcmeta.to_owned()),
            entries: vec![
                ("data/test/instrument/base.json".to_owned(), body("256.0")),
                // Vanilla `MultiPackResourceManager` searches an overlay before
                // the pack root, and the entry list is what carries it here.
                ("v48/data/test/instrument/base.json".to_owned(), body("32.0")),
                ("data/test/instrument/hidden/gone.json".to_owned(), body("1.0")),
            ],
        };
        let mut content = DatapackContent::default();
        let snapshot = dpc1_snapshot_of(&mut content, std::slice::from_ref(&raw));
        let base = snapshot
            .dynamic
            .instrument
            .get("test:base")
            .expect("the pack root entry registers");
        assert_eq!(
            base.range, 32.0,
            "the applicable overlay's file overrides the pack root"
        );
        assert!(
            !snapshot.dynamic.instrument.contains_key("test:hidden/gone"),
            "`filter.block` hides the entry on the DPC1 path too"
        );
    }

    /// `/scoreboard objectives modify <obj> numberformat …` now emits the
    /// `NumberFormat` on clientbound `0x5e`: presence byte, the
    /// `minecraft:number_format_type` registry id, then the type's anonymous NBT.
    #[test]
    fn scoreboard_numberformat_emits_the_0x5e_wire_form() {
        let _world = world_guard();
        let (client, mut rx) = gcmd2c_client(19293, "gcmd2c_nf");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        let ctx = CmdCtx {
            me: None,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        };
        run_command_ctx(&ctx, "/scoreboard objectives add gcmd2c_nf dummy", &mut None);
        run_command_ctx(
            &ctx,
            "/scoreboard objectives setdisplay sidebar gcmd2c_nf",
            &mut None,
        );
        // The start-tracking create packet carries no override yet.
        let start = gcmd2c_frames(&mut rx);
        assert!(
            start
                .iter()
                .any(|(id, body)| *id == 0x5e && *body == gcmd2c_objective_payload("gcmd2c_nf", 0, &[0])),
            "a fresh objective has no number format: {start:?}"
        );

        let mut styled = vec![1u8, 1]; // present, `minecraft:styled`
        styled.extend_from_slice(&[10, 1]);
        nbt_str(&mut styled, "bold");
        styled.extend_from_slice(&[1, 0]); // TAG_Byte 1, TAG_End
        let mut fixed = vec![1u8, 2]; // present, `minecraft:fixed`
        fixed.extend_from_slice(&nbt_string("7"));
        for (line, number_format) in [
            (
                "/scoreboard objectives modify gcmd2c_nf numberformat blank",
                vec![1u8, 0], // present, `minecraft:blank` (unit payload)
            ),
            (
                "/scoreboard objectives modify gcmd2c_nf numberformat styled {\"bold\":true}",
                styled,
            ),
            (
                "/scoreboard objectives modify gcmd2c_nf numberformat fixed {\"text\":\"7\"}",
                fixed,
            ),
        ] {
            gcmd2c_frames(&mut rx); // drop whatever the previous step queued
            assert_eq!(
                run_command_ctx(&ctx, line, &mut None),
                "Changed number format of objective gcmd2c_nf"
            );
            let frames = gcmd2c_frames(&mut rx);
            let (_, body) = frames
                .iter()
                .find(|(id, _)| *id == 0x5e)
                .unwrap_or_else(|| panic!("{line} must emit a 0x5e set_objective: {frames:?}"));
            assert_eq!(
                *body,
                gcmd2c_objective_payload("gcmd2c_nf", 2, &number_format),
                "{line}"
            );
        }

        // `ServerScoreboard.getStartTrackingPackets` builds the create packet
        // from the live `Objective`, so a display slot bound *after* the modify
        // still receives the format.
        run_command_ctx(&ctx, "/scoreboard objectives add gcmd2c_nf2 dummy", &mut None);
        run_command_ctx(
            &ctx,
            "/scoreboard objectives modify gcmd2c_nf2 numberformat fixed {\"text\":\"7\"}",
            &mut None,
        );
        let create = {
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            scoreboard_start_tracking_packets(&board, "gcmd2c_nf2")
        };
        let mut fixed_new = vec![1u8, 2];
        fixed_new.extend_from_slice(&nbt_string("7"));
        assert_eq!(
            create[0],
            (0x5e, gcmd2c_objective_payload("gcmd2c_nf2", 0, &fixed_new)),
            "the create packet carries `Objective.numberFormat`"
        );

        // A `styled` payload the client's `Style.Serializer` could not decode is
        // refused instead of being stored as a format that never reaches the wire.
        assert!(
            run_command_ctx(
                &ctx,
                "/scoreboard objectives modify gcmd2c_nf numberformat styled not-an-object",
                &mut None
            )
            .starts_with("Invalid JSON text component")
        );

        run_command_ctx(&ctx, "/scoreboard objectives remove gcmd2c_nf", &mut None);
        run_command_ctx(&ctx, "/scoreboard objectives remove gcmd2c_nf2", &mut None);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|candidate| candidate.eid != client.eid);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod w15_server_tag_migration_tests {
    use super::*;

    #[test]
    fn builtin_block_and_item_tags_resolve_from_breg() {
        let blocks = builtin_block_tags();
        let items = builtin_item_tags();
        for tag in ["minecraft:logs", "minecraft:planks", "minecraft:wool"] {
            let b_members = blocks.get(tag).expect("block tag present");
            let i_members = items.get(tag).expect("item tag present");
            assert!(!b_members.is_empty(), "{tag} must resolve members from BReg");
            assert_eq!(b_members, i_members, "{tag} item seed mirrors BReg block tag");
        }
        assert!(blocks["minecraft:logs"].iter().any(|m| m == "oak_log"));
        assert!(blocks["minecraft:logs"].iter().any(|m| m == "warped_stem"));
        assert!(blocks["minecraft:planks"].iter().any(|m| m == "oak_planks"));
        assert!(blocks["minecraft:planks"].iter().any(|m| m == "bamboo_planks"));
        assert!(blocks["minecraft:wool"].iter().any(|m| m == "white_wool"));
        assert!(blocks["minecraft:wool"].iter().any(|m| m == "red_wool"));
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod w22_place_command_tests {
    use super::*;

    struct OpsStateGuard {
        prev_registry: OpsRegistry,
        prev_operators: std::collections::BTreeSet<String>,
    }

    impl OpsStateGuard {
        fn capture() -> Self {
            let prev_registry = ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let prev_operators = OPERATORS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            Self {
                prev_registry,
                prev_operators,
            }
        }
    }

    impl std::ops::Drop for OpsStateGuard {
        fn drop(&mut self) {
            *ops_registry().lock().unwrap_or_else(|e| e.into_inner()) = self.prev_registry.clone();
            *OPERATORS.lock().unwrap_or_else(|e| e.into_inner()) = self.prev_operators.clone();
        }
    }

    #[test]
    fn place_command_permission_gate_rejects_non_op_and_allows_op_level_2() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let _ops = OpsStateGuard::capture();
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("w22_place_tester");
        OPERATORS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("w22_place_tester");

        let (mut client, _rx) = crate::effect_tests::client_pair_with_eid(922_001);
        client.name = "w22_place_tester".into();
        let ctx = CmdCtx {
            me: Some(Arc::new(client)),
            x: 3010.5,
            y: 90.0,
            z: 3020.5,
        };

        // Level 0 (non-OP) is rejected on both /place and /help place.
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place feature minecraft:patch_taiga_grass ~ ~ ~",
                &mut None,
            ),
            "You do not have permission to run that command"
        );
        assert_eq!(
            run_command_ctx(&ctx, "/help place", &mut None),
            "Unknown command or insufficient permissions"
        );

        // Level 1 is still below /place's OP level 2 requirement.
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("w22_place_tester", 1, false);
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place structure minecraft:village_plains ~ ~ ~",
                &mut None,
            ),
            "You do not have permission to run that command"
        );

        // Level 2 passes the gate, sees full usage, and resolves relative coords.
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("w22_place_tester", 2, false);
        let usage = run_command_ctx(&ctx, "/help place", &mut None);
        assert!(usage.contains("/place feature"), "{usage}");
        assert!(usage.contains("/place structure"), "{usage}");
        assert!(usage.contains("/place template"), "{usage}");
        assert!(usage.contains("/place jigsaw"), "{usage}");

        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place feature minecraft:patch_taiga_grass ~1 ~2 ~-1",
                &mut None,
            ),
            "Placed \"minecraft:patch_taiga_grass\" at 3011, 92, 3019"
        );
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place structure minecraft:village_plains ~ ~ ~",
                &mut None,
            ),
            "Generated structure \"minecraft:village_plains\" at 3010, 90, 3020"
        );
    }

    #[test]
    fn place_command_rejects_invalid_subcommand_and_unknown_ids() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let ctx = CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        };

        assert!(run_command_ctx(&ctx, "/place", &mut None).starts_with("usage:"));
        assert!(run_command_ctx(&ctx, "/place unknown minecraft:oak", &mut None).starts_with("usage:"));
        assert!(
            run_command_ctx(&ctx, "/place feature INVALID!ID 0 80 0", &mut None)
                .contains("Invalid id")
        );
        assert_eq!(
            run_command_ctx(&ctx, "/place feature minecraft:does_not_exist_w22 0 80 0", &mut None),
            "There is no feature with type \"minecraft:does_not_exist_w22\""
        );
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place structure minecraft:does_not_exist_w22 0 80 0",
                &mut None,
            ),
            "There is no structure with type \"minecraft:does_not_exist_w22\""
        );
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place template minecraft:does_not_exist_w22 0 80 0",
                &mut None,
            ),
            "There is no template with id \"minecraft:does_not_exist_w22\""
        );
    }

    #[test]
    fn place_command_executes_template_and_default_and_relative_coords() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let ctx = CmdCtx {
            me: None,
            x: 5040.5,
            y: 250.0,
            z: 5040.5,
        };
        let dim = cmd_dim(&ctx);

        // Default position uses executor feet.
        assert_eq!(
            run_command_ctx(&ctx, "/place feature minecraft:patch_taiga_grass", &mut None),
            "Placed \"minecraft:patch_taiga_grass\" at 5040, 250, 5040"
        );
        // Relative coordinates offset from executor feet.
        assert_eq!(
            run_command_ctx(&ctx, "/place structure minecraft:village_plains ~5 ~ ~-5", &mut None),
            "Generated structure \"minecraft:village_plains\" at 5045, 250, 5035"
        );
        // Template placement stamps blocks into the world via place_template_live.
        assert_eq!(
            run_command_ctx(
                &ctx,
                "/place template minecraft:woodland_mansion/carpet_north ~ ~ ~",
                &mut None,
            ),
            "Loaded template \"minecraft:woodland_mansion/carpet_north\" at 5040, 250, 5040"
        );
        for dx in -2..8 {
            for dz in -2..8 {
                for dy in 0..4 {
                    place_block_dim(dim, 5040 + dx, 250 + dy, 5040 + dz, 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod w26_player_commands_tests {
    use super::*;

    #[test]
    fn dynamic_text_component_resolves_score_and_nbt_storage() {
        let _guard = crate::world_guard();
        let ctx = CmdCtx {
            me: None,
            x: 0.0,
            y: 64.0,
            z: 0.0,
        };
        {
            let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            let _ = apply_scoreboard_command(&mut board, &["objectives", "add", "w26_pts", "dummy"]);
            let _ = apply_scoreboard_command(&mut board, &["players", "set", "Alex", "w26_pts", "42"]);
        }
        {
            let mut fields = std::collections::BTreeMap::new();
            fields.insert(
                NbtString::text("greeting"),
                ExecTag::String(NbtString::text("hello_w26")),
            );
            execute_storage()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("w26:box".to_owned(), ExecTag::Compound(fields));
        }
        let score_json = r#"{"score":{"name":"Alex","objective":"w26_pts"},"color":"gold"}"#;
        let resolved_score = resolve_dynamic_text_component(&ctx, score_json, None);
        assert!(resolved_score.contains("\"text\":\"42\""), "{resolved_score}");
        assert!(resolved_score.contains("\"color\":\"gold\""), "{resolved_score}");

        let nbt_json = r#"{"nbt":"greeting","storage":"w26:box"}"#;
        let resolved_nbt = resolve_dynamic_text_component(&ctx, nbt_json, None);
        assert!(
            resolved_nbt.contains("\"text\":\"hello_w26\""),
            "{resolved_nbt}"
        );

        let static_json = r#"{"text":"plain"}"#;
        assert_eq!(resolve_dynamic_text_component(&ctx, static_json, None), static_json);

        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_objective("w26_pts");
        execute_storage()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("w26:box");
    }

    #[test]
    fn difficulty_peaceful_stopsound_wildcard_and_damage_strict_pos() {
        let _guard = crate::world_guard();
        let ctx = CmdCtx {
            me: None,
            x: 0.0,
            y: 64.0,
            z: 0.0,
        };
        let diff_reply = run_command_ctx(&ctx, "/difficulty peaceful", &mut None);
        assert_eq!(diff_reply, "The difficulty has been set to Peaceful");
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 0);

        let stop_all = run_command_ctx(&ctx, "/stopsound @a *", &mut None);
        assert!(stop_all.starts_with("Stopped sound for "), "{stop_all}");

        let stop_omit = run_command_ctx(&ctx, "/stopsound @a", &mut None);
        assert!(stop_omit.starts_with("Stopped sound for "), "{stop_omit}");

        let bad_dmg = run_command_ctx(&ctx, "/damage @a 2 generic at nope 0 0", &mut None);
        assert_eq!(bad_dmg, "Invalid damage source position");
    }

    #[test]
    fn clear_predicate_parser_supports_equals_has_and_negation() {
        let tests = match parse_clear_predicate_tests(Some(
            "custom_name='Blade',!damage,enchantments",
        )) {
            Ok(t) => t,
            Err(err) => panic!("predicate parse failed: {err}"),
        };
        assert_eq!(tests.len(), 3);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn give_potion_contents_parses_snbt_compound_and_shorthand() {
        let snbt = parse_item_comps(
            r#"minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}]"#,
        );
        let potion_item = name_to_item("potion").expect("potion item");
        let stack = (potion_item, 1, snbt);
        let decoded = live_potion_stack(&stack).expect("snbt potion_contents must decode");
        assert_eq!(decoded.form, PotionForm::Drinkable);
        assert_eq!(decoded.kind, PotionKind::Water);

        let shorthand = parse_item_comps(r#"minecraft:potion[potion_contents="minecraft:awkward"]"#);
        let decoded2 = live_potion_stack(&(potion_item, 1, shorthand))
            .expect("shorthand potion_contents must decode");
        assert_eq!(decoded2.kind, PotionKind::Awkward);
    }

    #[test]
    fn give_enchantments_parses_snbt_levels_compound_and_shorthand() {
        let sharpness = enchant_id("minecraft:sharpness").expect("sharpness id");
        let full = parse_item_comps(
            r#"minecraft:diamond_sword[minecraft:enchantments={levels:{"minecraft:sharpness":3}}]"#,
        );
        assert_eq!(enchantments_get(&full), vec![(sharpness, 3)]);

        let shorthand = parse_item_comps(
            r#"minecraft:diamond_sword[minecraft:enchantments={"minecraft:sharpness":4}]"#,
        );
        assert_eq!(enchantments_get(&shorthand), vec![(sharpness, 4)]);

        let stored = parse_item_comps(
            r#"minecraft:enchanted_book[minecraft:stored_enchantments={levels:{"minecraft:sharpness":2}}]"#,
        );
        assert_eq!(wm_stored_enchantments_get(&stored), vec![(sharpness, 2)]);
    }

    #[test]
    fn give_item_comps_roundtrip_eight_vanilla_components() {
        let stick = name_to_item("stick").expect("stick item");
        let cases = [
            (
                r#"minecraft:stick[minecraft:fire_resistant={}]"#,
                "minecraft:fire_resistant",
            ),
            (
                r#"minecraft:stick[minecraft:map_color=4603950]"#,
                "minecraft:map_color",
            ),
            (
                r#"minecraft:stick[minecraft:entity_data={id:"minecraft:zombie",CustomName:"Bucket"}]"#,
                "minecraft:entity_data",
            ),
            (
                r#"minecraft:stick[minecraft:bucket_entity_data={Health:4.0f,BucketVariant:"minecraft:cod"}]"#,
                "minecraft:bucket_entity_data",
            ),
            (
                r#"minecraft:stick[minecraft:container_loot={loot_table:"minecraft:chests/simple_dungeon",seed:7L}]"#,
                "minecraft:container_loot",
            ),
            (
                r#"minecraft:stick[minecraft:profile={name:"Megu",id:[I;1,2,3,4],properties:[{name:"textures",value:"wire"}]}]"#,
                "minecraft:profile",
            ),
            (
                r#"minecraft:stick[minecraft:writable_book_content={pages:[{raw:"page one"},{raw:"page two"}]}]"#,
                "minecraft:writable_book_content",
            ),
            (
                r#"minecraft:stick[minecraft:written_book_content={title:{raw:"Wire"},author:"Megu",pages:[{raw:"one"}],generation:1,resolved:1b}]"#,
                "minecraft:written_book_content",
            ),
        ];
        for (spec, comp_key) in cases {
            let comps = parse_item_comps(spec);
            assert_eq!(comps.len(), 1, "expected 1 component for {spec}");
            let nbt = stack_to_nbt(0, &(stick, 1, comps.clone())).expect("stack_to_nbt");
            let comp_tag = nbt
                .get("components")
                .and_then(|c| c.get(comp_key))
                .unwrap_or_else(|| panic!("missing {comp_key} in {nbt:?}"));
            let reloaded = comps_from_nbt_entry(&nbt, 0);
            assert_eq!(reloaded, comps, "wire round-trip mismatch for {comp_key}");
            let nbt2 = stack_to_nbt(0, &(stick, 1, reloaded)).expect("second stack_to_nbt");
            assert_eq!(
                nbt2.get("components").and_then(|c| c.get(comp_key)),
                Some(comp_tag),
                "nbt round-trip mismatch for {comp_key}"
            );
        }
    }

    #[test]
    fn w65_unmodeled_item_component_snbt_passthrough_roundtrips() {
        let stick = name_to_item("stick").expect("stick item");
        let spec = r#"minecraft:stick[minecraft:lock="secret",minecraft:pot_decorations=["minecraft:angler_pottery_sherd"]]"#;
        let comps = parse_item_comps(spec);
        let nbt = stack_to_nbt(0, &(stick, 1, comps.clone())).expect("stack_to_nbt");
        let lock = nbt
            .get("components")
            .and_then(|c| c.get("minecraft:lock"))
            .expect("minecraft:lock passthrough");
        assert_eq!(lock, &ExecTag::String(NbtString::text("secret")));
        let pots = nbt
            .get("components")
            .and_then(|c| c.get("minecraft:pot_decorations"))
            .expect("minecraft:pot_decorations passthrough");
        assert_eq!(pots.list().map(<[ExecTag]>::len), Some(4));
        let reloaded = comps_from_nbt_entry(&nbt, 0);
        let nbt2 = stack_to_nbt(0, &(stick, 1, reloaded)).expect("second stack_to_nbt");
        assert_eq!(
            nbt2.get("components").and_then(|c| c.get("minecraft:lock")),
            Some(lock)
        );
        // Wire slot encoding must skip negative synthetic passthrough IDs (0 added comps).
        let wire = slot_wire_parts(stick, 1, &comps);
        let mut p = 0;
        assert_eq!(slot_read_varint(&wire, &mut p), Some(1));
        assert_eq!(slot_read_varint(&wire, &mut p), Some(stick));
        assert_eq!(slot_read_varint(&wire, &mut p), Some(0));
        assert_eq!(slot_read_varint(&wire, &mut p), Some(0));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn w65_entity_defaults_merge_and_clean_checkout_fallback() {
        let defaults = vanilla_entity_defaults();
        if std::env::var_os("MEGU_ASSETS_DIR").is_some() {
            assert!(defaults.by_id.is_empty());
            assert!(defaults.default_health.is_empty());
        } else {
            assert!(
                defaults.by_id.len() >= 100,
                "expected >= 100 entity defaults, got {}",
                defaults.by_id.len()
            );
            assert_eq!(vanilla_entity_default_health("allay"), Some(20.0));
            assert!(defaults.by_id.contains_key("minecraft:allay"));
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn w65_block_entity_defaults_fallback_covers_chain_command_block() {
        let _guard = crate::world_guard();
        let defaults = vanilla_block_entity_defaults();
        if std::env::var_os("MEGU_ASSETS_DIR").is_some() {
            assert!(defaults.is_empty());
            return;
        }
        assert!(
            defaults.len() >= 150,
            "expected >= 150 block entity default entries, got {}",
            defaults.len()
        );
        let reg = crate::block_registry::breg().expect("breg");
        let chain = reg.state_of("minecraft:chain_command_block", None);
        set_block_dim(DimId::Overworld, 120, 80, 120, chain);
        let data = execute_block_data(DimId::Overworld, (120, 80, 120))
            .expect("chain_command_block should return block entity defaults");
        assert_eq!(
            data.get("id"),
            Some(&ExecTag::String(NbtString::text("minecraft:command_block")))
        );
        assert_eq!(data.get("auto"), Some(&ExecTag::Byte(1)));
        set_block_dim(DimId::Overworld, 120, 80, 120, COMMAND_AIR_STATE);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn w65_property_driven_update_block_shape_handles_in_wall_and_tripwire() {
        let _guard = crate::world_guard();
        let reg = crate::block_registry::breg().expect("breg");
        let wall = reg.state_of("minecraft:cobblestone_wall", None);
        let gate = reg.state_of("minecraft:oak_fence_gate", None);
        let tripwire = reg.state_of("minecraft:tripwire", None);
        let hook = reg.state_of("minecraft:tripwire_hook", None);

        set_block_dim(DimId::Overworld, 125, 80, 120, wall);
        set_block_dim(DimId::Overworld, 126, 80, 120, COMMAND_AIR_STATE);
        let gate_facing_north = reg.with_prop(gate, "facing", "north");
        let updated_gate =
            setblock_update_from_neighbour_shapes(DimId::Overworld, 126, 80, 120, gate_facing_north);
        assert_eq!(reg.get_prop(updated_gate, "in_wall").as_deref(), Some("true"));

        // Unsupported tripwire_hook in midair collapses to air.
        set_block_dim(DimId::Overworld, 128, 80, 121, COMMAND_AIR_STATE);
        let updated_hook = setblock_update_from_neighbour_shapes(
            DimId::Overworld,
            128,
            80,
            120,
            reg.with_prop(hook, "facing", "north"),
        );
        assert_eq!(updated_hook, COMMAND_AIR_STATE);

        // Tripwire connects to adjacent tripwire.
        set_block_dim(DimId::Overworld, 130, 80, 119, tripwire);
        let updated_wire =
            setblock_update_from_neighbour_shapes(DimId::Overworld, 130, 80, 120, tripwire);
        assert_eq!(reg.get_prop(updated_wire, "north").as_deref(), Some("true"));

        for (x, z) in [(125, 120), (126, 120), (128, 120), (130, 119), (130, 120)] {
            set_block_dim(DimId::Overworld, x, 80, z, COMMAND_AIR_STATE);
        }
    }

    #[test]
    fn w66_item_component_codecs_canonicalize_like_vanilla() {
        let stick = name_to_item("stick").expect("stick");
        // 1) can_place_on: single-element blocks list -> string, nbt compound -> compact SNBT string, show_in_tooltip:1b omitted.
        let spec_cpo = r#"minecraft:stick[minecraft:can_place_on={predicates:[{blocks:["minecraft:stone"]},{blocks:["minecraft:dirt"],nbt:{facing:"north"}}],show_in_tooltip:1b}]"#;
        let nbt_cpo = stack_to_nbt(0, &(stick, 1, parse_item_comps(spec_cpo))).expect("cpo nbt");
        let cpo = nbt_cpo
            .get("components")
            .and_then(|c| c.get("minecraft:can_place_on"))
            .expect("can_place_on");
        assert!(cpo.get("show_in_tooltip").is_none());
        let preds = cpo.get("predicates").and_then(ExecTag::list).expect("predicates");
        assert_eq!(preds[0].get("blocks"), Some(&ExecTag::String(NbtString::text("minecraft:stone"))));
        assert_eq!(
            preds[1].get("nbt"),
            Some(&ExecTag::String(NbtString::text(r#"{facing:"north"}"#)))
        );

        // 2) map_decorations: x and z coerce to Double.
        let spec_map = r#"minecraft:stick[minecraft:map_decorations={"megu:1":{type:"minecraft:mansion",x:96,z:-96,rotation:0.5f}}]"#;
        let nbt_map = stack_to_nbt(0, &(stick, 1, parse_item_comps(spec_map))).expect("map nbt");
        let entry = nbt_map
            .get("components")
            .and_then(|c| c.get("minecraft:map_decorations"))
            .and_then(|m| m.get("megu:1"))
            .expect("map decoration entry");
        assert_eq!(entry.get("x"), Some(&ExecTag::Double(96.0f64.to_bits())));
        assert_eq!(entry.get("z"), Some(&ExecTag::Double((-96.0f64).to_bits())));

        // 3) empty enchantments with show_in_tooltip:1b omitted along with empty components.
        let spec_ench = r#"minecraft:stick[minecraft:enchantments={levels:{},show_in_tooltip:1b}]"#;
        let nbt_ench = stack_to_nbt(0, &(stick, 1, parse_item_comps(spec_ench))).expect("ench nbt");
        assert!(nbt_ench.get("components").is_none());
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn w66_entity_and_block_entity_parity() {
        let _guard = crate::world_guard();
        let ctx = CmdCtx {
            me: None,
            x: 0.0,
            y: 80.0,
            z: 0.0,
        };
        // 1) /summon minecraft:tnt applies Tags and serializes fuse: 0s.
        let _ = run_command_ctx(
            &ctx,
            r#"/summon minecraft:tnt 142.5 80.0 142.5 {Tags:["w66_tnt"]}"#,
            &mut None,
        );
        let tnt_ex = run_command_ctx(
            &ctx,
            "/execute if entity @e[type=minecraft:tnt,tag=w66_tnt,limit=1]",
            &mut None,
        );
        assert!(tnt_ex.contains("passed"), "tnt tag must match: {tnt_ex}");
        let tnt_data = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:tnt,tag=w66_tnt,limit=1]",
            &mut None,
        );
        assert!(tnt_data.contains("fuse: 0s"), "tnt fuse must be 0s: {tnt_data}");

        // 2) /summon minecraft:creeper has Fuse: 30s; item_frame has TileX/TileY/TileZ.
        let _ = run_command_ctx(
            &ctx,
            r#"/summon minecraft:creeper 144.5 80.0 142.5 {Tags:["w66_crp"]}"#,
            &mut None,
        );
        let crp_data = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:creeper,tag=w66_crp,limit=1]",
            &mut None,
        );
        assert!(crp_data.contains("Fuse: 30s"), "creeper Fuse must be 30s: {crp_data}");

        let _ = run_command_ctx(
            &ctx,
            r#"/summon minecraft:item_frame 146.5 80.0 142.5 {Tags:["w66_if"]}"#,
            &mut None,
        );
        let if_data = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:item_frame,tag=w66_if,limit=1]",
            &mut None,
        );
        assert!(
            if_data.contains("TileX: 146") && if_data.contains("TileY: 80") && if_data.contains("TileZ: 142"),
            "item_frame must have TileX/TileY/TileZ: {if_data}"
        );

        // 3) structure_block fresh defaults + fill torchflower_crop breaks without farmland.
        let _ = run_command_ctx(&ctx, "/setblock 148 80 142 minecraft:structure_block replace", &mut None);
        let sb_data = run_command_ctx(&ctx, "/data get block 148 80 142", &mut None);
        assert!(
            sb_data.contains("ignoreEntities: 1b")
                && sb_data.contains(r#"mode: "LOAD""#)
                && sb_data.contains("posY: 1")
                && sb_data.contains("showboundingbox: 1b"),
            "structure_block fresh defaults mismatch: {sb_data}"
        );
        let _ = run_command_ctx(&ctx, "/setblock 148 80 142 minecraft:air replace", &mut None);

        let _ = run_command_ctx(&ctx, "/fill 150 79 140 152 79 142 minecraft:stone", &mut None);
        let _ = run_command_ctx(&ctx, "/fill 150 80 140 152 80 142 minecraft:torchflower_crop", &mut None);
        let crop_ex = run_command_ctx(
            &ctx,
            "/execute if block 151 80 141 minecraft:torchflower_crop",
            &mut None,
        );
        assert!(crop_ex.contains("failed"), "torchflower_crop fill on stone must break: {crop_ex}");
    }
}
