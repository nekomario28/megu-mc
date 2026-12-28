// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(all(test, megu_vanilla_data))]
mod bogged_shear_interact_tests {
    use super::*;
    use crate::animal_interaction_tests::{drop_eids, held_client, test_mob};

    /// `Bogged.mobInteract` with shears runs `Shearable.shear` through
    /// `utility_mob_interact`: the data-driven `minecraft:shearing/bogged`
    /// table drops its two mushroom rolls at the mob, `set_bogged_sheared`
    /// flips `DATA_SHEARED` (meta index 16), and the shears lose a durability
    /// point outside creative. A second click on the sheared bogged falls
    /// through unconsumed.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn bogged_right_click_with_shears_shears_and_damages_the_tool() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let slot = held_player_menu_slot(0);
        let shears = name_to_item("shears").expect("shears item");
        let me = held_client(940_001, slot, shears, 1);
        let bogged = test_mob(
            940_010,
            name_to_etype("bogged").expect("bogged entity type"),
            DimId::Overworld,
        );
        let eid = bogged.eid;
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(bogged.clone());
        set_bogged_sheared(eid, false);
        let before = drop_eids();

        let control = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(
            matches!(control, PlayPacketControl::Skip),
            "shearing consumes the interact"
        );
        assert!(is_bogged_sheared(eid), "DATA_SHEARED index 16 flips");
        let spawned: Vec<(i64, u8, String)> = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|d| !before.contains(&d.eid))
            .map(|d| {
                (
                    d.item,
                    d.cnt,
                    item_to_name(d.item).unwrap_or("").to_owned(),
                )
            })
            .collect();
        assert_eq!(
            spawned.len(),
            2,
            "the bogged table performs exactly two one-count mushroom rolls: {spawned:?}"
        );
        for (_, cnt, name) in &spawned {
            assert!(name.ends_with("mushroom"), "bogged drops mushrooms, got {name}");
            assert_eq!(*cnt, 1);
        }
        let hand = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(hand.0, shears, "the shears stay in hand");
        assert!(
            comp_varint(&hand.2, COMP_DAMAGE).unwrap_or(0) > 0,
            "survival shears take one durability point"
        );

        // Already sheared: `readyForShearing` refuses and the click falls
        // through to the ordinary handlers.
        let again = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(matches!(again, PlayPacketControl::Handled));

        // Creative mode never damages the tool.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        set_bogged_sheared(eid, false);
        let creative = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(matches!(creative, PlayPacketControl::Skip));
        let creative_hand = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(
            comp_varint(&creative_hand.2, COMP_DAMAGE).unwrap_or(0),
            comp_varint(&hand.2, COMP_DAMAGE).unwrap_or(0),
            "creative shear leaves the durability untouched"
        );

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != eid);
        entity_sides().retire_mob(eid, false);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| before.contains(&d.eid));
    }

    /// A non-shear held item never reaches `Shearable.shear`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn bogged_right_click_without_shears_does_nothing() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let slot = held_player_menu_slot(0);
        let dirt = name_to_item("dirt").expect("dirt item");
        let me = held_client(940_002, slot, dirt, 1);
        let bogged = test_mob(
            940_011,
            name_to_etype("bogged").expect("bogged entity type"),
            DimId::Overworld,
        );
        let eid = bogged.eid;
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(bogged.clone());
        set_bogged_sheared(eid, false);

        let control = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(!matches!(control, PlayPacketControl::Skip));
        assert!(!is_bogged_sheared(eid), "no shear without shears");

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != eid);
        entity_sides().retire_mob(eid, false);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod w24_block_use_and_snow_golem_shear_tests {
    use super::*;
    use crate::animal_interaction_tests::{held_client, test_mob};

    #[test]
    fn snow_golem_shearing_drops_carved_pumpkin_and_respects_creative() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let slot = held_player_menu_slot(0);
        let Some(shears) = name_to_item("shears") else {
            return;
        };
        let Some(carved_pumpkin) = name_to_item("carved_pumpkin") else {
            return;
        };
        let Some(golem_type) = name_to_etype("snow_golem") else {
            return;
        };
        let me = held_client(941_001, slot, shears, 1);
        let golem = test_mob(941_010, golem_type, DimId::Overworld);
        let eid = golem.eid;
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(golem);
        let before: HashSet<i32> = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|d| d.eid)
            .collect();

        assert!(utility_mob_interact(&me, eid, slot));
        let spawned: Vec<i64> = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|d| !before.contains(&d.eid))
            .map(|d| d.item)
            .collect();
        assert!(spawned.contains(&carved_pumpkin));
        let survival_hand = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(comp_varint(&survival_hand.2, COMP_DAMAGE).unwrap_or(0), 1);
        assert!(!utility_mob_interact(&me, eid, slot));

        // Creative mode leaves shears undamaged on a fresh snow golem.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let golem2 = test_mob(941_011, golem_type, DimId::Overworld);
        let eid2 = golem2.eid;
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(golem2);
        assert!(utility_mob_interact(&me, eid2, slot));
        let creative_hand = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(comp_varint(&creative_hand.2, COMP_DAMAGE).unwrap_or(0), 1);

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != eid && m.eid != eid2);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| before.contains(&d.eid));
    }

    #[test]
    fn redstone_wire_toggles_isolated_dot_and_cross_only() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else {
            return;
        };
        let me = held_client(941_002, held_player_menu_slot(0), 0, 0);
        let pos = (420, 72, 420);
        let mut dot = reg.state_of("minecraft:redstone_wire", None);
        for side in ["north", "south", "east", "west"] {
            dot = reg.with_prop(dot, side, "none");
        }
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, dot);
        assert!(try_use_block_family(&me, DimId::Overworld, pos, dot, 0, 1));
        let after_first = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        for side in ["north", "south", "east", "west"] {
            assert_eq!(reg.get_prop(after_first, side).as_deref(), Some("side"));
        }

        assert!(try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            after_first,
            0,
            1
        ));
        let after_second = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        for side in ["north", "south", "east", "west"] {
            assert_eq!(reg.get_prop(after_second, side).as_deref(), Some("none"));
        }

        let partial = reg.with_prop(after_second, "north", "side");
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, partial);
        assert!(!try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            partial,
            0,
            1
        ));
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, 0);
    }

    #[test]
    fn cave_vines_harvests_berries_and_jigsaw_structure_enforce_op_creative_gate() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else {
            return;
        };
        let me = held_client(941_003, held_player_menu_slot(0), 0, 0);
        let pos = (421, 72, 421);

        let vine_base = reg.state_of("minecraft:cave_vines_plant", None);
        let vine_with_berries = reg.with_prop(vine_base, "berries", "true");
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, vine_with_berries);
        let before: HashSet<i32> = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|d| d.eid)
            .collect();
        assert!(try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            vine_with_berries,
            0,
            1
        ));
        let vine_after = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(vine_after, "berries").as_deref(), Some("false"));
        assert!(!try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            vine_after,
            0,
            1
        ));

        let jigsaw = reg.state_of("minecraft:jigsaw", None);
        let structure = reg.state_of("minecraft:structure_block", None);
        let fletching = reg.state_of("minecraft:fletching_table", None);
        // Non-OP survival client is rejected on jigsaw/structure and PASS on fletching_table.
        assert!(!try_use_block_family(&me, DimId::Overworld, pos, jigsaw, 0, 1));
        assert!(!try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            structure,
            0,
            1
        ));
        assert!(!try_use_block_family(
            &me,
            DimId::Overworld,
            pos,
            fletching,
            0,
            1
        ));

        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, 0);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| before.contains(&d.eid));
    }
}

