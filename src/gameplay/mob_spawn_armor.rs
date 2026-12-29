// SPDX-License-Identifier: LGPL-3.0-or-later
//! Data-driven Vanilla 1.21.1 `Mob.populateDefaultEquipmentSlots` armour roller.
//!
//! Probabilities (`0.15F * specialMultiplier`, `0.095F` × 3 tier upgrades,
//! `0.1F`/`0.25F` slot stop chances) and the 4×5 `Mob.getEquipmentForSlot`
//! tier ladder are loaded from `assets/vanilla_world_facts_1211.json#finalize_spawn.mob_armor_equipment`.

use super::*;

struct MobArmorEquipmentFacts {
    base_chance: f32,
    initial_tier_bound: u32,
    stop_chance_hard: f32,
    stop_chance_normal: f32,
    tier_upgrade_chance: f32,
    tier_upgrade_rolls: u32,
    /// `[Feet, Legs, Chest, Head]` (`EquipmentSlot.values()` order), 5 tiers each.
    slots: [[i64; 5]; 4],
}

fn mob_armor_equipment_facts() -> Option<&'static MobArmorEquipmentFacts> {
    static FACTS: OnceLock<Option<MobArmorEquipmentFacts>> = OnceLock::new();
    FACTS
        .get_or_init(|| {
            let bytes = std::env::var_os("MEGU_ASSETS_DIR")
                .filter(|d| !d.is_empty())
                .and_then(|d| {
                    std::fs::read(
                        std::path::PathBuf::from(d).join("vanilla_world_facts_1211.json"),
                    )
                    .ok()
                })
                .or_else(|| {
                    crate::structure_transform::pinned_data_bytes(
                        "assets/vanilla_world_facts_1211.json",
                    )
                })?;
            let root = jparse(&bytes)?;
            let armor = root.get("finalize_spawn")?.get("mob_armor_equipment")?;
            let num = |k: &str| match armor.get(k) {
                Some(J::Num(v)) if v.is_finite() => Some(*v),
                _ => None,
            };
            let slots_obj = armor.get("slots")?;
            let mut slots = [[0i64; 5]; 4];
            for (idx, key) in ["feet", "legs", "chest", "head"].into_iter().enumerate() {
                let Some(J::Arr(arr)) = slots_obj.get(key) else {
                    return None;
                };
                if arr.len() != 5 {
                    return None;
                }
                for (tier, val) in arr.iter().enumerate() {
                    let raw = val.str();
                    slots[idx][tier] =
                        name_to_item(raw.strip_prefix("minecraft:").unwrap_or(raw)).unwrap_or(0);
                }
            }
            Some(MobArmorEquipmentFacts {
                base_chance: num("base_chance")? as f32,
                initial_tier_bound: (num("initial_tier_bound")? as u32).max(1),
                stop_chance_hard: num("stop_chance_hard")? as f32,
                stop_chance_normal: num("stop_chance_normal")? as f32,
                tier_upgrade_chance: num("tier_upgrade_chance")? as f32,
                tier_upgrade_rolls: num("tier_upgrade_rolls")? as u32,
                slots,
            })
        })
        .as_ref()
}

pub(super) fn roll_mob_spawn_armor(eq: &mut EntityEquipment, difficulty: u8, roll: u64, class: &str) {
    let Some(facts) = mob_armor_equipment_facts() else {
        note_mob_armor_spawn_debt(class);
        return;
    };
    #[inline]
    fn splitmix_next(s: &mut u64) -> u64 {
        *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline]
    fn splitmix_f32(s: &mut u64) -> f32 {
        ((splitmix_next(s) >> 40) as f32) / ((1u32 << 24) as f32)
    }
    let mut s = roll ^ 0x9E37_79B9_7F4A_7C15;
    if splitmix_f32(&mut s) >= facts.base_chance * mob_spawn_special_multiplier() {
        return;
    }
    let mut tier = (splitmix_next(&mut s) as u32 % facts.initial_tier_bound) as usize;
    let stop = if difficulty == 3 {
        facts.stop_chance_hard
    } else {
        facts.stop_chance_normal
    };
    for _ in 0..facts.tier_upgrade_rolls {
        if splitmix_f32(&mut s) < facts.tier_upgrade_chance {
            tier += 1;
        }
    }
    let mut first = true;
    for (idx, slot) in [
        EquipmentSlot::Feet,
        EquipmentSlot::Legs,
        EquipmentSlot::Chest,
        EquipmentSlot::Head,
    ]
    .into_iter()
    .enumerate()
    {
        if !first && splitmix_f32(&mut s) < stop {
            break;
        }
        first = false;
        if eq.get(slot).1 == 0 {
            if let Some(&item) = facts.slots[idx].get(tier).filter(|&&id| id > 0) {
                eq.set(slot, (item, 1u8, Vec::new()));
            }
        }
    }
}
