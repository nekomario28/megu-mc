// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod play_protocol_opt_s2_tests {
    use super::*;

    const DIG_REACH_POLICY: megu_core::pose_ray::ReachPolicy =
        megu_core::pose_ray::ReachPolicy::with_server_acceptance(
            megu_core::pose_ray::InteractionReach {
                block_survival: 4.9,
                block_creative: 5.6,
                entity_survival: 3.0,
                entity_creative: 5.0,
            },
        );

    fn hotbar_slot_from_menu(menu: i16) -> Option<megu_core::slot_coords::HotbarSlot> {
        let index = u8::try_from(menu).ok()?;
        let menu = megu_core::slot_coords::PlayerMenuSlot::try_from(index).ok()?;
        megu_core::slot_coords::HotbarSlot::try_from(menu).ok()
    }

    #[test]
    fn hotbar_slot_and_player_menu_slot_boundaries_round_trip() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use megu_core::slot_coords::{HotbarSlot, PlayerMenuSlot};

        for (hotbar_index, menu_index) in [(0, 36), (8, 44)] {
            let hotbar = HotbarSlot::new(hotbar_index).expect("valid hotbar boundary");
            let menu: PlayerMenuSlot = hotbar.into();
            assert_eq!(menu.index(), menu_index);
            assert_eq!(HotbarSlot::try_from(menu).unwrap().index(), hotbar_index);
            assert_eq!(player_menu_hotbar_slot(hotbar), menu);
            assert_eq!(
                hotbar_menu_index(i16::from(hotbar_index)),
                Some(i16::from(menu_index))
            );
            assert_eq!(
                hotbar_slot_from_menu(i16::from(menu_index)).map(HotbarSlot::index),
                Some(hotbar_index)
            );
        }
        assert!(HotbarSlot::new(9).is_none());
        assert!(hotbar_slot_from_menu(35).is_none());
        assert!(hotbar_slot_from_menu(45).is_none());
    }

    #[test]
    fn portal_search_policy_matches_dimension_radii_scales_and_margins() {
        let to_nether = portal_search_policy(DimId::Overworld, DimId::Nether);
        assert_eq!(to_nether.horizontal_radius, 16);
        assert_eq!(to_nether.scale_xz, 0.125);
        assert_eq!(to_nether.landing_min_y_margin, 4);
        assert_eq!(to_nether.landing_max_y_margin, 8);

        let to_overworld = portal_search_policy(DimId::Nether, DimId::Overworld);
        assert_eq!(to_overworld.horizontal_radius, 128);
        assert_eq!(to_overworld.scale_xz, 8.0);
        assert_eq!(to_overworld.landing_min_y_margin, 4);
        assert_eq!(to_overworld.landing_max_y_margin, 8);
    }

    #[test]
    fn reach_policy_dig_and_placement_keep_server_thresholds() {
        const PLACEMENT_REACH_POLICY: megu_core::pose_ray::ReachPolicy =
            megu_core::pose_ray::ReachPolicy::with_server_acceptance(
                megu_core::pose_ray::InteractionReach {
                    block_survival: 5.5,
                    block_creative: 6.0,
                    entity_survival: 3.0,
                    entity_creative: 5.0,
                },
            );
        assert_eq!(DIG_REACH_POLICY.server_block_acceptance(false), 4.9);
        assert_eq!(DIG_REACH_POLICY.server_block_acceptance(true), 5.6);
        assert_eq!(PLACEMENT_REACH_POLICY.server_block_acceptance(false), 5.5);
        assert_eq!(PLACEMENT_REACH_POLICY.server_block_acceptance(true), 6.0);
    }

    #[test]
    fn portal_coordinate_scale_matches_vanilla_and_custom_ratios() {
        assert_eq!(portal_coordinate_ratio(1.0, 8.0), 0.125);
        assert_eq!(portal_coordinate_ratio(8.0, 1.0), 8.0);
        assert_eq!(portal_coordinate_ratio(2.0, 0.5), 4.0);
        assert_eq!(portal_coordinate_ratio(0.5, 1.0), 0.5);
        assert_eq!(portal_coordinate_ratio(f64::NAN, 8.0), 1.0);
        assert_eq!(
            nether_portal_target(DimId::Overworld, 80, 64, -40),
            Some((DimId::Nether, 10, 64, -5))
        );
        assert_eq!(
            nether_portal_target(DimId::Nether, 10, 64, -5),
            Some((DimId::Overworld, 80, 64, -40))
        );
    }

    #[test]
    fn bed_part_and_facing_resolve_one_shared_head_coordinate() {
        for (facing, dx, dz) in [
            ("north", 0, -1),
            ("south", 0, 1),
            ("east", 1, 0),
            ("west", -1, 0),
        ] {
            let head = (10, 64, 20);
            let foot = (10 - dx, 64, 20 - dz);
            assert_eq!(
                bed_head_and_foot(head.0, head.1, head.2, "head", facing),
                Some((head, foot))
            );
            assert_eq!(
                bed_head_and_foot(foot.0, foot.1, foot.2, "foot", facing),
                Some((head, foot))
            );
        }
        assert_eq!(bed_head_and_foot(0, 0, 0, "side", "north"), None);
        assert_eq!(bed_head_and_foot(0, 0, 0, "head", "up"), None);
    }

    #[test]
    fn credits_state_is_persistent_identity_based_and_sleep_status_requires_deep_sleep() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let uuid = [0xA5; 16];
        assert!(!has_seen_credits(uuid));
        mark_seen_credits(uuid);
        assert!(has_seen_credits(uuid));
        assert!(!has_seen_credits([0x5A; 16]));

        let players = [
            (DimId::Overworld, false, Some(100)),
            (DimId::Overworld, false, Some(99)),
            (DimId::Overworld, true, Some(200)),
            (DimId::Nether, false, Some(200)),
            (DimId::Overworld, false, None),
        ];
        assert_eq!(sleep_status_counts(players), (1, 3));
    }

    #[test]
    fn per_connection_state_lookup_does_not_wait_on_another_connection() {
        let first_key = u64::MAX - 101;
        let second_key = u64::MAX - 102;
        let first = wire_state_or_insert(first_key);
        let second = wire_state_or_insert(second_key);
        let held_first = first.lock_unpoison();
        let (done, result) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let second_lookup = wire_state(second_key).expect("second connection remains addressable");
            let _held_second = second_lookup.lock_unpoison();
            done.send(Arc::ptr_eq(&second_lookup, &second)).unwrap();
        });
        assert!(result
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap());
        worker.join().unwrap();
        drop(held_first);
        unregister_socket_wire(first_key);
        unregister_socket_wire(second_key);
    }
}

