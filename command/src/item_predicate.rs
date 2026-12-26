// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure parser for the `/give`/`/item` `item[components]` and block-predicate
//! argument syntax (protocol 767 component ids and SNBT payloads).
//!
//! The parser owns the argument grammar, the component-key dispatch and the
//! tag transforms; every game-data table (block registry, item facts, component
//! encoders) reaches it through [`ItemComponentEnv`], so this module compiles
//! against `std` and `megu-core` only.  The root server crate implements the
//! environment over its live registries.

use megu_core::nbt::{NbtString, Tag as SnbtTag};

/// Component list shape the command layer stores: `(component_type_id, payload)`.
pub type ComponentList = Vec<(i64, Vec<u8>)>;

/// Vanilla 1.21.1 component kinds the argument parser resolves through the
/// environment so protocol component ids stay owned by the command layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentType {
    AttributeModifiers,
    BaseColor,
    Bees,
    BlockEntityData,
    BlockState,
    BucketEntityData,
    BundleContents,
    ChargedProjectiles,
    Container,
    ContainerLoot,
    CustomData,
    CustomModelData,
    CustomName,
    Damage,
    DebugStickState,
    DyedColor,
    Enchantments,
    EnchantmentGlintOverride,
    EntityData,
    FireworkExplosion,
    Fireworks,
    FireResistant,
    Food,
    HideAdditionalTooltip,
    HideTooltip,
    Instrument,
    ItemName,
    JukeboxPlayable,
    LodestoneTracker,
    Lore,
    MapColor,
    MapId,
    MaxDamage,
    NoteBlockSound,
    OminousBottleAmplifier,
    PotionContents,
    Profile,
    Rarity,
    Recipes,
    StoredEnchantments,
    SuspiciousStewEffects,
    Tool,
    Trim,
    Unbreakable,
    WritableBookContent,
    WrittenBookContent,
}

/// Typed seam to the game facts and component codecs owned by the server.
pub trait ItemComponentEnv {
    type PotionEffect;

    fn parse_snbt(&self, raw: &str) -> Option<SnbtTag>;
    fn render_snbt(&self, tag: &SnbtTag) -> String;
    fn write_network_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;

    fn has_block_registry(&self) -> bool;
    fn block_state_of(&self, name: &str) -> u32;
    fn block_id_of(&self, state: u32) -> Option<i32>;

    fn component_type(&self, kind: ComponentType) -> i64;
    fn comp_set(&self, comps: &mut ComponentList, ty: i64, data: Vec<u8>);
    fn comp_set_varint(&self, comps: &mut ComponentList, ty: i64, v: i64);
    fn comp_set_passthrough(&self, comps: &mut ComponentList, key: &str, value: &SnbtTag);
    fn comp_write_string(&self, out: &mut Vec<u8>, text: &str);

    fn enchant_id(&self, name: &str) -> Option<i64>;
    fn enchantments_get(&self, comps: &ComponentList) -> Vec<(i64, i64)>;
    fn wm_stored_enchantments_get(&self, comps: &ComponentList) -> Vec<(i64, i64)>;
    fn enchantments_data(&self, list: &[(i64, i64)], show_tip: bool) -> Vec<u8>;

    fn name_to_item(&self, name: &str) -> Option<i64>;
    fn item_stack_max(&self, item: i64, comps: &ComponentList) -> i64;
    fn item_max_stack_size(&self, name: &str) -> Option<i32>;
    fn nbt_string(&self, text: &str) -> Vec<u8>;
    fn json_text(&self, s: &str) -> String;
    fn encode_rarity_name(&self, name: &str) -> Option<i64>;
    fn encode_base_color_name(&self, name: &str) -> Option<i64>;

    fn encode_attribute_modifiers_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_bundle_contents_nbt(&self, tag: &SnbtTag, depth: usize) -> Option<Vec<u8>>;
    fn encode_container_nbt(&self, tag: &SnbtTag, depth: usize) -> Option<Vec<u8>>;
    fn encode_dyed_color_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn jukebox_playable_data(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_instrument_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_bees_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_trim_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_recipes_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_firework_explosion_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_fireworks_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_suspicious_stew_effects_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_food_nbt(&self, tag: &SnbtTag, depth: usize) -> Option<Vec<u8>>;
    fn encode_block_state_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_container_loot_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_profile_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn book_content_data(&self, ty: i64, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_lodestone_tracker_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;
    fn encode_tool_component_nbt(&self, tag: &SnbtTag) -> Option<Vec<u8>>;

    fn parse_snbt_custom_potion_effect(
        &self,
        tag: &SnbtTag,
        depth: usize,
        require_id: bool,
    ) -> Option<Self::PotionEffect>;
    fn encode_potion_contents_payload(
        &self,
        potion: Option<i64>,
        custom_color: Option<i32>,
        effects: &[Self::PotionEffect],
    ) -> Vec<u8>;
    fn potion_id(&self, name: &str) -> Option<i64>;
}

fn write_varint(out: &mut Vec<u8>, v: i64) {
    if (i32::MIN as i64..=i32::MAX as i64).contains(&v) {
        megu_core::varint::write_varint_i32(v as i32, out);
    } else {
        megu_core::varint::write_varlong_i64(v, out);
    }
}

fn nbt_int_val(tag: &SnbtTag) -> Option<i64> {
    match tag {
        SnbtTag::Byte(v) => Some(i64::from(*v)),
        SnbtTag::Short(v) => Some(i64::from(*v)),
        SnbtTag::Int(v) => Some(i64::from(*v)),
        SnbtTag::Long(v) => Some(*v),
        _ => None,
    }
}

fn data_nbt_f64(tag: &SnbtTag) -> Option<f64> {
    match tag {
        SnbtTag::Byte(v) => Some(f64::from(*v)),
        SnbtTag::Short(v) => Some(f64::from(*v)),
        SnbtTag::Int(v) => Some(f64::from(*v)),
        SnbtTag::Long(v) => Some(*v as f64),
        SnbtTag::Float(v) => Some(f64::from(f32::from_bits(*v))),
        SnbtTag::Double(v) => Some(f64::from_bits(*v)),
        _ => None,
    }
}

fn parse_block_predicates_comp<C: ItemComponentEnv>(raw: &str, ctx: &C) -> Option<Vec<u8>> {
    let tag = ctx.parse_snbt(raw)?;
    let mut show_in_tooltip = true;
    let preds: Vec<&SnbtTag> = match &tag {
        SnbtTag::Compound(_) => {
            if matches!(
                tag.get("show_in_tooltip"),
                Some(SnbtTag::Byte(0)) | Some(SnbtTag::Int(0))
            ) {
                show_in_tooltip = false;
            }
            if let Some(SnbtTag::List(_, items)) = tag.get("predicates") {
                items.iter().collect()
            } else {
                vec![&tag]
            }
        }
        SnbtTag::List(_, items) => items.iter().collect(),
        _ => return None,
    };
    if !ctx.has_block_registry() {
        return None;
    }
    let mut out = Vec::new();
    write_varint(&mut out, preds.len() as i64);
    for pred in preds {
        let mut block_names: Vec<String> = Vec::new();
        let mut block_tag: Option<String> = None;
        if let Some(blocks) = pred.get("blocks") {
            match blocks {
                SnbtTag::String(s) => {
                    if let Ok(name) = s.to_utf8() {
                        if let Some(t) = name.strip_prefix('#') {
                            block_tag = Some(if t.contains(':') {
                                t.to_owned()
                            } else {
                                format!("minecraft:{t}")
                            });
                        } else {
                            block_names.push(name);
                        }
                    }
                }
                SnbtTag::List(_, items) => {
                    for it in items {
                        if let SnbtTag::String(s) = it {
                            if let Ok(name) = s.to_utf8() {
                                block_names.push(name);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(tag_name) = block_tag {
            out.push(1);
            write_varint(&mut out, -1);
            write_varint(&mut out, tag_name.len() as i64);
            out.extend_from_slice(tag_name.as_bytes());
        } else if !block_names.is_empty() {
            let mut ids = Vec::new();
            for name in &block_names {
                let norm = if name.contains(':') {
                    name.clone()
                } else {
                    format!("minecraft:{name}")
                };
                let st = ctx.block_state_of(&norm);
                if st != 0 || norm == "minecraft:air" {
                    if let Some(bid) = ctx.block_id_of(st) {
                        ids.push(i64::from(bid));
                    }
                }
            }
            if ids.is_empty() {
                out.push(0);
            } else {
                out.push(1);
                write_varint(&mut out, ids.len() as i64);
                for id in ids {
                    write_varint(&mut out, id);
                }
            }
        } else {
            out.push(0);
        }
        out.push(0); // no state properties
        out.push(0); // no nbt matcher
    }
    out.push(u8::from(show_in_tooltip));
    Some(out)
}

pub fn parse_item_comps<C: ItemComponentEnv>(arg: &str, ctx: &C) -> ComponentList {
    let Some(lb) = arg.find('[') else {
        return Vec::new();
    };
    let Some(rb) = arg.rfind(']') else {
        return Vec::new();
    };
    if rb <= lb {
        return Vec::new();
    }
    let mut out: ComponentList = Vec::new();
    // split on top-level commas only — {}, [], '' nesting must not break
    let body = &arg[lb + 1..rb];
    let mut kvs: Vec<String> = Vec::new();
    {
        let mut depth = 0i32;
        let mut q = '\0';
        let mut cur = String::new();
        for ch in body.chars() {
            if q != '\0' {
                cur.push(ch);
                if ch == q {
                    q = '\0';
                }
                continue;
            }
            match ch {
                '\'' | '"' => {
                    q = ch;
                    cur.push(ch)
                }
                '{' | '[' | '(' => {
                    depth += 1;
                    cur.push(ch)
                }
                '}' | ']' | ')' => {
                    depth -= 1;
                    cur.push(ch)
                }
                ',' if depth == 0 => {
                    kvs.push(std::mem::take(&mut cur));
                }
                _ => cur.push(ch),
            }
        }
        if !cur.is_empty() {
            kvs.push(cur);
        }
    }
    for kv in &kvs {
        let kv = kv.trim();
        let (k, v) = match kv.split_once('=') {
            Some(t) => t,
            None => (kv, ""),
        };
        let kn = k.trim().trim_start_matches("minecraft:");
        match kn {
            "enchantments" | "stored_enchantments" => {
                // Vanilla 1.21.1 `ItemEnchantments.CODEC` accepts both the full
                // compound `{levels:{"minecraft:sharpness":3},show_in_tooltip:true}`
                // and the shorthand map `{"minecraft:sharpness":3}`.
                let comp_ty = if kn == "stored_enchantments" {
                    ctx.component_type(ComponentType::StoredEnchantments)
                } else {
                    ctx.component_type(ComponentType::Enchantments)
                };
                let mut list: Vec<(i64, i64)> =
                    if comp_ty == ctx.component_type(ComponentType::StoredEnchantments) {
                        ctx.wm_stored_enchantments_get(&out)
                    } else {
                        ctx.enchantments_get(&out)
                    };
                let mut show_tip = true;
                let raw = v.trim();
                let mut parsed_snbt = false;
                if raw.starts_with('{') {
                    if let Some(ref tag @ SnbtTag::Compound(ref root)) = ctx.parse_snbt(raw) {
                        parsed_snbt = true;
                        if matches!(
                            tag.get("show_in_tooltip"),
                            Some(SnbtTag::Byte(0)) | Some(SnbtTag::Int(0))
                        ) {
                            show_tip = false;
                        }
                        let entries = match tag.get("levels") {
                            Some(SnbtTag::Compound(levels)) => levels,
                            _ => root,
                        };
                        for (name, val) in entries {
                            let key = String::from_utf16_lossy(&name.0);
                            let lvl = match val {
                                SnbtTag::Int(n) => Some(i64::from(*n)),
                                SnbtTag::Byte(n) => Some(i64::from(*n)),
                                SnbtTag::Short(n) => Some(i64::from(*n)),
                                SnbtTag::Long(n) => Some(*n),
                                _ => None,
                            };
                            if let (Some(id), Some(l)) = (ctx.enchant_id(&key), lvl) {
                                list.retain(|(x, _)| *x != id);
                                list.push((id, l.max(1)));
                            }
                        }
                    }
                }
                if !parsed_snbt {
                    let inner = raw.trim_start_matches('{').trim_end_matches('}');
                    for e in inner.split(',') {
                        if let Some((en, lv)) = e.rsplit_once(':') {
                            let en = en.trim().trim_matches('"').trim_matches('\'');
                            if let (Some(id), Ok(l)) =
                                (ctx.enchant_id(en), lv.trim().parse::<i64>())
                            {
                                list.retain(|(x, _)| *x != id);
                                list.push((id, l.max(1)));
                            }
                        }
                    }
                }
                ctx.comp_set(&mut out, comp_ty, ctx.enchantments_data(&list, show_tip));
            }
            "damage" => {
                if let Ok(n) = v.parse() {
                    ctx.comp_set_varint(&mut out, ctx.component_type(ComponentType::Damage), n)
                }
            }
            "max_damage" => {
                if let Ok(n) = v.parse() {
                    ctx.comp_set_varint(&mut out, ctx.component_type(ComponentType::MaxDamage), n)
                }
            }
            "max_stack_size" => {
                if let Ok(n) = v.parse::<i64>() {
                    let item_name = arg[..lb].trim();
                    let empty = ComponentList::new();
                    let default_max = ctx
                        .name_to_item(item_name)
                        .map(|id| ctx.item_stack_max(id, &empty))
                        .or_else(|| ctx.item_max_stack_size(item_name).map(i64::from))
                        .unwrap_or(64);
                    if n != default_max {
                        ctx.comp_set_varint(&mut out, 1, n);
                    }
                }
            }
            "repair_cost" => {
                if let Ok(n) = v.parse() {
                    ctx.comp_set_varint(&mut out, 16, n)
                }
            }
            "unbreakable" => ctx.comp_set(
                &mut out,
                ctx.component_type(ComponentType::Unbreakable),
                vec![1u8],
            ),
            "can_break" | "can_place_on" => {
                let comp_ty = if kn == "can_break" { 11i64 } else { 10i64 };
                if let Some(bytes) = parse_block_predicates_comp(v.trim(), ctx) {
                    ctx.comp_set(&mut out, comp_ty, bytes);
                }
                let raw_key = k.trim();
                let raw_val = v.trim();
                if kv.contains('=') && !raw_key.is_empty() && !raw_val.is_empty() {
                    if let Some(tag) = ctx.parse_snbt(raw_val) {
                        let canonical = canonicalize_passthrough_component(raw_key, tag, ctx);
                        ctx.comp_set_passthrough(&mut out, raw_key, &canonical);
                    }
                }
            }
            "custom_name" => {
                let t = v.trim().trim_matches('\'').trim_matches('"');
                ctx.comp_set(
                    &mut out,
                    ctx.component_type(ComponentType::CustomName),
                    ctx.nbt_string(t),
                );
            }
            "item_name" => {
                let raw = v.trim();
                let json = if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
                    raw[1..raw.len() - 1].to_string()
                } else if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
                    || raw.starts_with('{')
                    || raw.starts_with('[')
                {
                    raw.to_string()
                } else {
                    ctx.json_text(raw)
                };
                ctx.comp_set(
                    &mut out,
                    ctx.component_type(ComponentType::ItemName),
                    ctx.nbt_string(&json),
                );
            }
            "map_id" => {
                if let Ok(n) = v.trim().parse::<i64>() {
                    ctx.comp_set_varint(&mut out, ctx.component_type(ComponentType::MapId), n);
                }
            }
            "hide_tooltip" => {
                ctx.comp_set(
                    &mut out,
                    ctx.component_type(ComponentType::HideTooltip),
                    Vec::new(),
                );
            }
            "hide_additional_tooltip" => {
                ctx.comp_set(
                    &mut out,
                    ctx.component_type(ComponentType::HideAdditionalTooltip),
                    Vec::new(),
                );
            }
            "fire_resistant" => {
                ctx.comp_set(
                    &mut out,
                    ctx.component_type(ComponentType::FireResistant),
                    Vec::new(),
                );
            }
            "custom_model_data" => {
                if let Ok(n) = v.trim().parse::<i64>() {
                    ctx.comp_set_varint(
                        &mut out,
                        ctx.component_type(ComponentType::CustomModelData),
                        n,
                    );
                }
            }
            "map_color" => {
                if let Ok(n) = v.trim().parse::<i32>() {
                    ctx.comp_set(
                        &mut out,
                        ctx.component_type(ComponentType::MapColor),
                        n.to_be_bytes().to_vec(),
                    );
                }
            }
            "rarity" => {
                let name = v.trim().trim_matches(['\'', '"']);
                if let Some(id) = ctx.encode_rarity_name(name) {
                    ctx.comp_set_varint(&mut out, ctx.component_type(ComponentType::Rarity), id);
                }
            }
            "base_color" => {
                let name = v.trim().trim_matches(['\'', '"']);
                if let Some(id) = ctx.encode_base_color_name(name) {
                    ctx.comp_set_varint(&mut out, ctx.component_type(ComponentType::BaseColor), id);
                }
            }
            "note_block_sound" => {
                let sound = v.trim().trim_matches(['\'', '"']);
                if !sound.is_empty() {
                    let mut data = Vec::new();
                    ctx.comp_write_string(&mut data, sound);
                    ctx.comp_set(
                        &mut out,
                        ctx.component_type(ComponentType::NoteBlockSound),
                        data,
                    );
                }
            }
            "attribute_modifiers" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_attribute_modifiers_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::AttributeModifiers),
                            data,
                        );
                    }
                }
            }
            "bundle_contents" | "charged_projectiles" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_bundle_contents_nbt(&tag, 0) {
                        let comp_id = if kn == "charged_projectiles" {
                            ctx.component_type(ComponentType::ChargedProjectiles)
                        } else {
                            ctx.component_type(ComponentType::BundleContents)
                        };
                        ctx.comp_set(&mut out, comp_id, data);
                    }
                }
            }
            "container" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_container_nbt(&tag, 0) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Container), data);
                    }
                }
            }
            "dyed_color" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_dyed_color_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::DyedColor), data);
                    }
                }
            }
            "jukebox_playable" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.jukebox_playable_data(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::JukeboxPlayable),
                            data,
                        );
                    }
                }
            }
            "instrument" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_instrument_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::Instrument),
                            data,
                        );
                    }
                }
            }
            "bees" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_bees_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Bees), data);
                    }
                }
            }
            "trim" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_trim_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Trim), data);
                    }
                }
            }
            "recipes" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_recipes_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Recipes), data);
                    }
                }
            }
            "debug_stick_state" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(bytes) = ctx.write_network_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::DebugStickState),
                            bytes,
                        );
                    }
                }
            }
            "custom_data" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    let compound = match tag {
                        c @ SnbtTag::Compound(_) => Some(c),
                        SnbtTag::String(s) => {
                            s.to_utf8().ok().and_then(|txt| match ctx.parse_snbt(&txt) {
                                Some(c @ SnbtTag::Compound(_)) => Some(c),
                                _ => None,
                            })
                        }
                        _ => None,
                    };
                    if let Some(c) = compound {
                        if let Some(bytes) = ctx.write_network_nbt(&c) {
                            ctx.comp_set(
                                &mut out,
                                ctx.component_type(ComponentType::CustomData),
                                bytes,
                            );
                        }
                    }
                }
            }
            "firework_explosion" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_firework_explosion_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::FireworkExplosion),
                            data,
                        );
                    }
                }
            }
            "fireworks" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_fireworks_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Fireworks), data);
                    }
                }
            }
            "suspicious_stew_effects" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_suspicious_stew_effects_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::SuspiciousStewEffects),
                            data,
                        );
                    }
                }
            }
            "food" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_food_nbt(&tag, 0) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Food), data);
                    }
                }
            }
            "block_state" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_block_state_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::BlockState),
                            data,
                        );
                    }
                }
            }
            "ominous_bottle_amplifier" => {
                if let Ok(n) = v.trim().parse::<i64>() {
                    if (0..=4).contains(&n) {
                        ctx.comp_set_varint(
                            &mut out,
                            ctx.component_type(ComponentType::OminousBottleAmplifier),
                            n,
                        );
                    }
                }
            }
            "intangible_projectile" => {
                ctx.comp_set(&mut out, 19, vec![0x0a, 0x00]);
            }
            "enchantment_glint_override" => {
                let flag = match v.trim() {
                    "true" | "1" | "1b" | "1B" => Some(true),
                    "false" | "0" | "0b" | "0B" => Some(false),
                    _ => None,
                };
                if let Some(flag) = flag {
                    ctx.comp_set(
                        &mut out,
                        ctx.component_type(ComponentType::EnchantmentGlintOverride),
                        vec![u8::from(flag)],
                    );
                }
            }
            "block_entity_data" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(bytes) = ctx.write_network_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::BlockEntityData),
                            bytes,
                        );
                    }
                }
            }
            "entity_data" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(bytes) = ctx.write_network_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::EntityData),
                            bytes,
                        );
                    }
                }
            }
            "bucket_entity_data" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(bytes) = ctx.write_network_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::BucketEntityData),
                            bytes,
                        );
                    }
                }
            }
            "container_loot" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_container_loot_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::ContainerLoot),
                            data,
                        );
                    }
                }
            }
            "profile" => {
                let raw = v.trim();
                if let Some(tag) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_profile_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Profile), data);
                    }
                }
            }
            "writable_book_content" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.book_content_data(
                        ctx.component_type(ComponentType::WritableBookContent),
                        &tag,
                    ) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::WritableBookContent),
                            data,
                        );
                    }
                }
            }
            "written_book_content" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.book_content_data(
                        ctx.component_type(ComponentType::WrittenBookContent),
                        &tag,
                    ) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::WrittenBookContent),
                            data,
                        );
                    }
                }
            }
            "lodestone_tracker" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_lodestone_tracker_nbt(&tag) {
                        ctx.comp_set(
                            &mut out,
                            ctx.component_type(ComponentType::LodestoneTracker),
                            data,
                        );
                    }
                }
            }
            "tool" => {
                let raw = v.trim();
                if let Some(tag @ SnbtTag::Compound(_)) = ctx.parse_snbt(raw) {
                    if let Some(data) = ctx.encode_tool_component_nbt(&tag) {
                        ctx.comp_set(&mut out, ctx.component_type(ComponentType::Tool), data);
                    }
                }
            }
            "potion_contents" => {
                let raw = v.trim();
                let (potion_name, custom_color, custom_effects): (
                    Option<String>,
                    Option<i32>,
                    Vec<C::PotionEffect>,
                ) = if raw.starts_with('{') {
                    match ctx.parse_snbt(raw) {
                        Some(tag @ SnbtTag::Compound(_)) => {
                            let p = match tag.get("potion") {
                                Some(SnbtTag::String(s)) => s.to_utf8().ok(),
                                _ => None,
                            };
                            let c = tag
                                .get("custom_color")
                                .and_then(nbt_int_val)
                                .and_then(|n| i32::try_from(n).ok());
                            let effects = tag
                                .get("custom_effects")
                                .and_then(SnbtTag::list)
                                .map(|list| {
                                    list.iter()
                                        .filter_map(|e| {
                                            ctx.parse_snbt_custom_potion_effect(e, 0, true)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            (p, c, effects)
                        }
                        _ => (None, None, Vec::new()),
                    }
                } else {
                    (
                        Some(raw.trim_matches(['\'', '"']).to_string()),
                        None,
                        Vec::new(),
                    )
                };
                let potion_id = potion_name.as_deref().and_then(|p| {
                    let name = p.strip_prefix("minecraft:").unwrap_or(p);
                    ctx.potion_id(name)
                });
                if potion_id.is_some() || custom_color.is_some() || !custom_effects.is_empty() {
                    let data = ctx.encode_potion_contents_payload(
                        potion_id.map(|id| id as i64),
                        custom_color,
                        &custom_effects,
                    );
                    ctx.comp_set(
                        &mut out,
                        ctx.component_type(ComponentType::PotionContents),
                        data,
                    );
                }
            }
            "lore" => {
                // ['a','b',...] — list of anonymous-NBT string elements
                let inner = v.trim().trim_start_matches('[').trim_end_matches(']');
                let mut d = Vec::new();
                let parts: Vec<String> = inner
                    .split(',')
                    .map(|x| x.trim().trim_matches('\'').trim_matches('"').to_string())
                    .filter(|x| !x.is_empty())
                    .collect();
                write_varint(&mut d, parts.len() as i64);
                for t in parts {
                    d.extend_from_slice(&ctx.nbt_string(&t));
                }
                ctx.comp_set(&mut out, ctx.component_type(ComponentType::Lore), d);
            }
            _ => {
                let raw_key = k.trim();
                let raw_val = v.trim();
                if kv.contains('=')
                    && !raw_key.is_empty()
                    && !raw_key.starts_with('!')
                    && !raw_val.is_empty()
                {
                    if let Some(tag) = ctx.parse_snbt(raw_val) {
                        let canonical = canonicalize_passthrough_component(raw_key, tag, ctx);
                        ctx.comp_set_passthrough(&mut out, raw_key, &canonical);
                    }
                }
            }
        }
    }
    out
}

fn compact_snbt_for_nbt_predicate<C: ItemComponentEnv>(tag: &SnbtTag, ctx: &C) -> String {
    match tag {
        SnbtTag::Compound(fields) => {
            let mut entries: Vec<String> = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                let key = k.to_utf8().unwrap_or_default();
                let rendered_key = if !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
                {
                    key
                } else {
                    ctx.render_snbt(&SnbtTag::String(k.clone()))
                };
                entries.push(format!(
                    "{rendered_key}:{}",
                    compact_snbt_for_nbt_predicate(v, ctx)
                ));
            }
            format!("{{{}}}", entries.join(","))
        }
        SnbtTag::List(_, items) => format!(
            "[{}]",
            items
                .iter()
                .map(|v| compact_snbt_for_nbt_predicate(v, ctx))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => ctx.render_snbt(tag),
    }
}

fn canonicalize_passthrough_component<C: ItemComponentEnv>(
    raw_key: &str,
    mut tag: SnbtTag,
    ctx: &C,
) -> SnbtTag {
    let key = raw_key.strip_prefix("minecraft:").unwrap_or(raw_key);
    match key {
        "can_place_on" | "can_break" => {
            if let SnbtTag::Compound(fields) = &mut tag {
                if let Some(SnbtTag::List(_, preds)) =
                    fields.get_mut(&NbtString::text("predicates"))
                {
                    for pred in preds.iter_mut() {
                        if let SnbtTag::Compound(pfields) = pred {
                            if let Some(SnbtTag::List(_, blocks)) =
                                pfields.get(&NbtString::text("blocks"))
                            {
                                if blocks.len() == 1 {
                                    let single = blocks[0].clone();
                                    pfields.insert(NbtString::text("blocks"), single);
                                }
                            }
                            if let Some(nbt_val @ SnbtTag::Compound(_)) =
                                pfields.get(&NbtString::text("nbt"))
                            {
                                let compact = compact_snbt_for_nbt_predicate(nbt_val, ctx);
                                pfields.insert(
                                    NbtString::text("nbt"),
                                    SnbtTag::String(NbtString::text(&compact)),
                                );
                            }
                        }
                    }
                }
                if matches!(
                    fields.get(&NbtString::text("show_in_tooltip")),
                    Some(SnbtTag::Byte(1))
                ) {
                    fields.remove(&NbtString::text("show_in_tooltip"));
                }
            }
        }
        "pot_decorations" => {
            if let SnbtTag::List(elem_ty, items) = &mut tag {
                if !items.is_empty() && items.len() < 4 {
                    *elem_ty = 8;
                    while items.len() < 4 {
                        items.push(SnbtTag::String(NbtString::text("minecraft:brick")));
                    }
                }
            }
        }
        "map_decorations" => {
            if let SnbtTag::Compound(entries) = &mut tag {
                for entry in entries.values_mut() {
                    if let SnbtTag::Compound(efields) = entry {
                        for coord_key in ["x", "z"] {
                            if let Some(val) = efields
                                .get(&NbtString::text(coord_key))
                                .and_then(data_nbt_f64)
                            {
                                efields.insert(
                                    NbtString::text(coord_key),
                                    SnbtTag::Double(val.to_bits()),
                                );
                            }
                        }
                        if let Some(rot) = efields
                            .get(&NbtString::text("rotation"))
                            .and_then(data_nbt_f64)
                        {
                            efields.insert(
                                NbtString::text("rotation"),
                                SnbtTag::Float((rot as f32).to_bits()),
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }
    tag
}
