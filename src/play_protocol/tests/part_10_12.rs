// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_tests_part_10.rs ===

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


// === Consolidated from play_protocol_tests_part_11.rs ===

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
            .lock_unpoison()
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
            .lock_unpoison()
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
            .inv_guard()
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
        me.gm.set(1);
        set_bogged_sheared(eid, false);
        let creative = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(matches!(creative, PlayPacketControl::Skip));
        let creative_hand = me
            .inv_guard()
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(
            comp_varint(&creative_hand.2, COMP_DAMAGE).unwrap_or(0),
            comp_varint(&hand.2, COMP_DAMAGE).unwrap_or(0),
            "creative shear leaves the durability untouched"
        );

        mobs()
            .lock_unpoison().remove_by_eid(eid);
        entity_sides().retire_mob(eid, false);
        drops()
            .lock_unpoison()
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
            .lock_unpoison()
            .push(bogged.clone());
        set_bogged_sheared(eid, false);

        let control = play_c2s_use_entity_interact(&me, eid, slot);
        assert!(!matches!(control, PlayPacketControl::Skip));
        assert!(!is_bogged_sheared(eid), "no shear without shears");

        mobs()
            .lock_unpoison().remove_by_eid(eid);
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
            .lock_unpoison()
            .push(golem);
        let before: HashSet<i32> = drops()
            .lock_unpoison()
            .iter()
            .map(|d| d.eid)
            .collect();

        assert!(utility_mob_interact(&me, eid, slot));
        let spawned: Vec<i64> = drops()
            .lock_unpoison()
            .iter()
            .filter(|d| !before.contains(&d.eid))
            .map(|d| d.item)
            .collect();
        assert!(spawned.contains(&carved_pumpkin));
        let survival_hand = me
            .inv_guard()
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(comp_varint(&survival_hand.2, COMP_DAMAGE).unwrap_or(0), 1);
        assert!(!utility_mob_interact(&me, eid, slot));

        // Creative mode leaves shears undamaged on a fresh snow golem.
        me.gm.set(1);
        let golem2 = test_mob(941_011, golem_type, DimId::Overworld);
        let eid2 = golem2.eid;
        mobs()
            .lock_unpoison()
            .push(golem2);
        assert!(utility_mob_interact(&me, eid2, slot));
        let creative_hand = me
            .inv_guard()
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(comp_varint(&creative_hand.2, COMP_DAMAGE).unwrap_or(0), 1);

        mobs()
            .lock_unpoison()
            .retain(|m| m.eid != eid && m.eid != eid2);
        drops()
            .lock_unpoison()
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
            .lock_unpoison()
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
            .lock_unpoison()
            .retain(|d| before.contains(&d.eid));
    }
}


// === Consolidated from play_protocol_tests_part_12.rs ===

#[cfg(test)]
mod connection_slot_tests {
    use super::*;
    #[test]
    fn initial_chunk_window_is_the_burst_ring_clamped_to_the_view() {
        // A two-chunk burst: the 45-column rounded square, not the spawn
        // column alone. The login stream sends its nearest batch and the tick
        // pump fills the rest.
        let window = initial_chunk_window(8.0, 8.0, 10);
        assert_eq!(window.radius, 2);
        assert_eq!(window.center, (0, 0));
        assert_eq!(window_batch(window.radius), 45);
        assert!(window.contains((0, 0)));
        assert!(window.contains((2, 0)));
        // A view smaller than the burst radius wins the clamp.
        assert_eq!(initial_chunk_window(8.0, 8.0, 1).radius, 1);
        assert_eq!(initial_chunk_window(8.0, 8.0, 0).radius, 0);
    }

    #[test]
    fn panic_does_not_leak_connection_slot() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let count = AtomicUsize::new(1);
        let result = std::panic::catch_unwind(|| {
            let _slot = ConnectionSlot(&count);
            panic!("synthetic handler panic");
        });
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stalled_writer_is_interrupted_before_join() {
        use std::io::Write as _;
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test peer");
        let socket = TcpStream::connect(listener.local_addr().expect("listener address"))
            .expect("connect test peer");
        let (_peer, _) = listener.accept().expect("accept test peer");
        let writer_socket = socket.try_clone().expect("clone writer socket");
        // Mirror production (`start_play_writer` sets SO_SNDTIMEO before spawn):
        // on Windows Winsock, changing SO_SNDTIMEO from another thread does not
        // interrupt a `send()` that is already blocked with an infinite timeout.
        writer_socket
            .set_write_timeout(Some(Duration::from_millis(250)))
            .expect("set initial writer timeout");
        let writer = std::thread::spawn(move || {
            let payload = vec![0; 1024 * 1024];
            let mut stream = writer_socket;
            while stream.write_all(&payload).is_ok() {}
        });
        let started = Instant::now();
        shutdown_and_join_writer(&socket, Some(writer), "test");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "socket shutdown must release a blocked writer promptly"
        );
    }
}

#[cfg(test)]
mod handshake_security_tests {
    use super::*;

    #[test]
    fn protocol767_play_empty_and_scalar_packet_bytes() {
        assert_eq!(encode_play_bundle_delimiter(), (0x00, vec![]));
        assert_eq!(encode_play_start_configuration(), (0x69, vec![]));
        assert_eq!(encode_play_player_combat_enter(), (0x3b, vec![]));
        assert_eq!(encode_play_open_book(1), Some((0x32, vec![1])));
        assert_eq!(encode_play_open_book(2), None);
        assert_eq!(encode_play_ping(-2), (0x35, vec![0xff, 0xff, 0xff, 0xfe]));
        assert_eq!(encode_play_player_combat_end(300), (0x3a, vec![0xac, 0x02]));
        assert_eq!(encode_play_resource_pack_pop(None), (0x45, vec![0]));
        let mut expected = vec![1];
        expected.extend_from_slice(&[7; 16]);
        assert_eq!(encode_play_resource_pack_pop(Some([7; 16])), (0x45, expected));
        assert_eq!(encode_play_select_advancements_tab(None), (0x4a, vec![0]));
        assert_eq!(
            encode_play_select_advancements_tab(Some("a")),
            (0x4a, vec![1, 1, b'a'])
        );
        assert_eq!(encode_play_cookie_request("a"), (0x16, vec![1, b'a']));
        assert_eq!(
            encode_play_store_cookie("a", &[0x12, 0x34]),
            Some((0x6b, vec![1, b'a', 2, 0x12, 0x34]))
        );
        assert_eq!(encode_play_store_cookie("a", &[0; 5121]), None);
        assert_eq!(
            encode_play_place_ghost_recipe(7, "a"),
            (0x37, vec![7, 1, b'a'])
        );
        assert_eq!(
            encode_play_horse_screen_open(3, 128, -2),
            (0x23, vec![3, 0x80, 1, 0xff, 0xff, 0xff, 0xfe])
        );
    }

    #[test]
    fn protocol767_play_coordinates_and_entity_packets() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut experience = vec![2];
        for coord in [1.0f64, -2.0, 3.5] {
            experience.extend_from_slice(&coord.to_be_bytes());
        }
        experience.extend_from_slice(&12i16.to_be_bytes());
        assert_eq!(
            encode_play_add_experience_orb(2, 1.0, -2.0, 3.5, 12),
            (0x02, experience)
        );

        let mut block_break = vec![0x05];
        block_break.extend_from_slice(&((1i64 << 38) | (0x3ffffffi64 << 12) | 64).to_be_bytes());
        block_break.push(9);
        assert_eq!(
            encode_play_block_destruction(5, (1, 64, -1), 9),
            (0x06, block_break)
        );

        assert_eq!(
            encode_play_chunks_biomes(&[(-2, 3, &[0xab, 0xcd])]),
            (0x0e, vec![1, 0, 0, 0, 3, 0xff, 0xff, 0xff, 0xfe, 2, 0xab, 0xcd])
        );
        let mut vehicle = Vec::new();
        for coord in [1.0f64, -2.0, 3.0] {
            vehicle.extend_from_slice(&coord.to_be_bytes());
        }
        vehicle.extend_from_slice(&90f32.to_be_bytes());
        vehicle.extend_from_slice(&(-45f32).to_be_bytes());
        assert_eq!(
            encode_play_move_vehicle((1.0, -2.0, 3.0), 90.0, -45.0),
            (0x31, vehicle)
        );

        let mut look = vec![1];
        for coord in [1.0f64, 2.0, 3.0] {
            look.extend_from_slice(&coord.to_be_bytes());
        }
        look.extend_from_slice(&[1, 42, 0]);
        assert_eq!(
            encode_play_player_look_at(1, (1.0, 2.0, 3.0), Some((42, 0))),
            Some((0x3f, look.clone()))
        );
        assert_eq!(
            encode_play_player_look_at(1, (1.0, 2.0, 3.0), None),
            Some((0x3f, look[..look.len() - 3].iter().copied().chain([0]).collect()))
        );
        assert_eq!(encode_play_player_look_at(2, (0.0, 0.0, 0.0), None), None);

        let mut power = vec![7];
        power.extend_from_slice(&1.25f64.to_be_bytes());
        assert_eq!(encode_play_set_projectile_power(7, 1.25), (0x79, power));
    }

    #[test]
    fn protocol767_play_chat_and_combat_packet_bytes() {
        assert_eq!(
            encode_play_delete_chat(PlayChatDeletion::Indexed(0)),
            Some((0x1c, vec![1]))
        );
        assert_eq!(encode_play_delete_chat(PlayChatDeletion::Indexed(u32::MAX)), None);
        let mut signed = vec![0];
        signed.extend_from_slice(&[0x23u8; 256]);
        assert_eq!(
            encode_play_delete_chat(PlayChatDeletion::Signature(&[0x23; 256])),
            Some((0x1c, signed))
        );
        let nbt = [10, 8, 0, 4, b't', b'e', b'x', b't', 0, 3, b'b', b'y', b'e', 0];
        let mut killed = vec![7];
        killed.extend_from_slice(&nbt);
        assert_eq!(encode_play_player_combat_kill(7, "bye"), (0x3c, killed));

        let mut data = nbt.to_vec();
        data.extend_from_slice(&[1, 2, 0xab, 0xcd]);
        assert_eq!(encode_play_server_data("bye", Some(&[0xab, 0xcd])), (0x4b, data));
        let mut data = nbt.to_vec();
        data.push(0);
        assert_eq!(encode_play_server_data("bye", None), (0x4b, data));
    }

    #[test]
    fn protocol767_play_map_optional_and_patch_wire_bytes() {
        let icons = [PlayMapIcon {
            kind: 2, x: -1, z: 2, direction: 3, name_nbt: None,
        }];
        let patch = PlayMapPatch {
            columns: 2, rows: 1, x: 4, y: 5, colors: &[9, 8],
        };
        assert_eq!(
            encode_play_map_item_data(1, 0, true, Some(&icons), Some(&patch)),
            Some((0x2c, vec![
                1, 0, 1, 1, 1, 2, 0xff, 2, 3, 0, 2, 1, 4, 5, 2, 9, 8,
            ]))
        );
        assert_eq!(
            encode_play_map_item_data(1, 0, false, None, None),
            Some((0x2c, vec![1, 0, 0, 0, 0]))
        );
        let named = [PlayMapIcon {
            kind: 0, x: 0, z: 0, direction: 1, name_nbt: Some(&[10, 0]),
        }];
        assert_eq!(
            encode_play_map_item_data(0, 0, false, Some(&named), None),
            Some((0x2c, vec![0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 10, 0, 0]))
        );
        let broken = PlayMapPatch {
            columns: 2, rows: 2, x: 0, y: 0, colors: &[1],
        };
        assert_eq!(encode_play_map_item_data(1, 0, false, None, Some(&broken)), None);
    }

    #[test]
    fn protocol767_play_sound_and_tags_wire_bytes() {
        let mut custom = vec![0, 1, b'a', 1];
        custom.extend_from_slice(&8f32.to_be_bytes());
        custom.extend_from_slice(&[2, 4]);
        custom.extend_from_slice(&1f32.to_be_bytes());
        custom.extend_from_slice(&0.5f32.to_be_bytes());
        custom.extend_from_slice(&(-2i64).to_be_bytes());
        assert_eq!(
            encode_play_sound_entity(
                PlaySound::Custom { identifier: "a", fixed_range: Some(8.0) },
                2, 4, 1.0, 0.5, -2,
            ),
            Some((0x67, custom))
        );
        assert!(encode_play_sound_entity(
            PlaySound::Custom { identifier: "a", fixed_range: Some(-1.0) },
            2, 4, 1.0, 0.5, 2,
        ).is_none());

        let tags = [PlayTag { name: "a", entries: &[0, 128] }];
        let registries = [PlayTagRegistry { name: "b", tags: &tags }];
        assert_eq!(
            encode_play_update_tags(&registries),
            (0x78, vec![1, 1, b'b', 1, 1, b'a', 2, 0, 0x80, 1])
        );
    }

    #[test]
    fn protocol767_play_custom_report_details_and_server_links() {
        assert_eq!(
            encode_play_custom_report_details(&[("a", "b")]),
            (0x7a, vec![1, 1, b'a', 1, b'b'])
        );
        assert_eq!(
            encode_play_server_links(&[
                (PlayServerLinkLabel::BuiltIn(2), "x"),
                (PlayServerLinkLabel::Custom(&[10, 0]), "y"),
            ]),
            (0x7b, vec![2, 1, 2, 1, b'x', 0, 10, 0, 1, b'y'])
        );
    }

    #[test]
    fn valid_handshake_and_login_identity() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut h = Vec::new();
        write_varint(&mut h, 767);
        write_str(&mut h, "localhost");
        h.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut h, 2);
        assert_eq!(handshake_parts(&h), Some((767, 2)));
        let mut login = Vec::new();
        write_str(&mut login, "Test_Player");
        login.extend_from_slice(&[7u8; 16]);
        let expected = [
            0xa3, 0x3a, 0xc9, 0xaa, 0x13, 0xa8, 0x30, 0x09, 0xa0, 0x68, 0xbb, 0x13, 0x80,
            0xa2, 0xd0, 0xb0,
        ];
        assert_eq!(login_identity(&login), Some(("Test_Player".into(), expected)));
    }
    #[test]
    fn malformed_handshake_is_rejected_without_panicking() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut h = Vec::new();
        write_varint(&mut h, 767);
        write_varint(&mut h, i64::MAX);
        assert_eq!(handshake_parts(&h), None);
        let mut truncated = Vec::new();
        write_varint(&mut truncated, 767);
        write_str(&mut truncated, "localhost");
        truncated.extend_from_slice(&25565u16.to_be_bytes());
        assert_eq!(handshake_parts(&truncated), None);
        let mut bad_proto = Vec::new();
        write_varint(&mut bad_proto, 766);
        write_str(&mut bad_proto, "localhost");
        bad_proto.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut bad_proto, 2);
        assert_eq!(handshake_parts(&bad_proto), Some((766, 2)));
    }

    #[test]
    fn status_and_login_handshakes_preserve_unsupported_protocol() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for next in [1, 2] {
            let mut hs = Vec::new();
            write_varint(&mut hs, 766);
            write_str(&mut hs, "localhost");
            hs.extend_from_slice(&25565u16.to_be_bytes());
            write_varint(&mut hs, next);
            assert_eq!(handshake_parts(&hs), Some((766, next)));
        }
    }
    #[test]
    fn malformed_login_does_not_assume_zero_uuid() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut short = Vec::new();
        write_str(&mut short, "Alice");
        assert!(login_identity(&short).is_none());
        let mut long_name = Vec::new();
        write_str(&mut long_name, "APlayerWithAVeryLongUsername");
        long_name.extend_from_slice(&[1u8; 16]);
        assert!(login_identity(&long_name).is_none());
    }
}

#[cfg(test)]
mod skin_cache_tests {
    use super::*;

    fn skin(n: u8) -> Option<(String, String)> {
        Some((format!("v{n}"), format!("s{n}")))
    }

    #[test]
    fn the_cache_never_exceeds_its_cap_and_evicts_the_oldest() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut c = HashMap::new();
        let t0 = Instant::now();
        for i in 0..10u8 {
            skin_cache_put(
                &mut c,
                format!("n{i}"),
                skin(i),
                t0 + Duration::from_secs(i as u64),
                4,
            );
            assert!(c.len() <= 4);
        }
        assert!(skin_cache_get(&c, "n9", t0 + Duration::from_secs(9)).is_some());
        assert!(skin_cache_get(&c, "n0", t0 + Duration::from_secs(9)).is_none());
        // re-inserting an existing key at the cap does not evict anything
        let before = c.len();
        skin_cache_put(
            &mut c,
            "n9".into(),
            skin(99),
            t0 + Duration::from_secs(10),
            4,
        );
        assert_eq!(c.len(), before);
    }

    #[test]
    fn entries_expire_and_misses_expire_sooner_than_hits() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut c = HashMap::new();
        let t0 = Instant::now();
        skin_cache_put(&mut c, "hit".into(), skin(1), t0, 8);
        skin_cache_put(&mut c, "miss".into(), None, t0, 8);
        let soon = t0 + SKIN_TTL_MISS + Duration::from_secs(1);
        assert_eq!(skin_cache_get(&c, "miss", t0), Some(None));
        assert!(skin_cache_get(&c, "miss", soon).is_none());
        assert_eq!(skin_cache_get(&c, "hit", soon), Some(skin(1)));
        assert!(skin_cache_get(&c, "hit", t0 + SKIN_TTL_HIT + Duration::from_secs(1)).is_none());
        // expired entries are dropped before live ones when making room
        skin_cache_put(&mut c, "a".into(), skin(2), soon, 2);
        assert!(c.contains_key("hit") && c.contains_key("a") && !c.contains_key("miss"));
    }

    #[test]
    fn lookups_in_flight_are_bounded() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut held = Vec::new();
        while let Some(slot) = SkinLookupSlot::try_acquire() {
            held.push(slot);
            assert!(held.len() <= SKIN_LOOKUPS_MAX);
        }
        assert_eq!(held.len(), SKIN_LOOKUPS_MAX);
        drop(held);
        assert!(SkinLookupSlot::try_acquire().is_some());
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod connection_limits_wire_tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[test]
    fn uncompressed_254_byte_frame_is_not_hijacked_as_legacy_ping() {
        // An uncompressed frame whose body length is 254 bytes starts with VarInt
        // bytes `[0xfe, 0x01]`. Only the initial Handshake reader may treat a raw
        // `0xfe` byte as Legacy Server List Ping; `read_login_frame` and
        // `read_packet` must decode the full 254-byte frame cleanly.
        let (client, mut peer) = effect_tests::client_pair();
        let payload = vec![0x5au8; 253]; // 1-byte packet id (0x28) + 253 bytes = 254-byte frame
        {
            let mut sock = client.sock.lock_unpoison();
            send_packet(&mut sock, 0x28, payload.clone()).unwrap();
            send_packet(&mut sock, 0x28, payload.clone()).unwrap();
        }
        assert_eq!(
            read_login_frame(&mut peer, deadline(), None),
            Some((0x28, payload.clone()))
        );
        assert_eq!(read_packet(&mut peer, deadline()), Some((0x28, payload)));
    }

    #[test]
    fn login_negotiation_and_play_framing_use_the_same_threshold() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for threshold in [-1, 0, 256] {
            let (client, mut peer) = effect_tests::client_pair();
            let mut login_socket = client.sock.lock_unpoison().try_clone().unwrap();
            let registration = negotiate_compression(&mut login_socket, threshold).unwrap();
            let compression = usize::try_from(threshold).ok();
            if compression.is_some() {
                assert_eq!(
                    read_packet(&mut peer, deadline()),
                    Some((3, connection_limits::set_compression(threshold)))
                );
            }
            send_packet(&mut login_socket, 2, vec![42]).unwrap();
            assert_eq!(
                read_login_frame(&mut peer, deadline(), compression),
                Some((2, vec![42]))
            );
            drop(registration); // Login framing and the Play writer have separate owners.

            client.enter_play_wire(compression, Default::default());
            let mut rx = RxBuf::new(compression);
            for payload in [vec![0x12], vec![0x34; 512]] {
                send_packet(&mut client.sock.lock_unpoison(), 0x26, payload.clone()).unwrap();
                let end = deadline();
                loop {
                    assert!(Instant::now() < end, "Play frame did not arrive");
                    match rx.next(&mut peer) {
                        RxOut::Frame(id, body) => {
                            assert_eq!((id, body), (0x26, payload));
                            break;
                        }
                        RxOut::Idle => {}
                        RxOut::Closed => panic!("Play frame failed to decode"),
                    }
                }
            }
        }
    }

    #[test]
    fn tracking_spawn_delta_and_removal_follow_the_observers_loaded_chunks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, mut peer) = effect_tests::client_pair();
        let client = Arc::new(client);
        client.enter_play_wire(None, Default::default());
        let eid = 77;
        let x = 16.0;
        let y = 70.0;
        let z = 0.0;
        let arrow = TrackedSpawn {
            dim: DimId::Overworld,
            range: entity_tracking_range(4),
            eid,
            x,
            z,
            cx: spatial_chunk_coord(x),
            cz: spatial_chunk_coord(z),
            spawn: SpawnDescriptor::Typed {
                eid,
                etype: 4,
                x,
                y,
                z,
            },
        };
        let entities = [arrow];
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert!(!client.seen.lock_unpoison().contains(&eid));
        client.chunks_state.lock_unpoison().chunks.insert((1, 0));
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(eid, 4, x, y, z)))
        );
        assert!(client.seen.lock_unpoison().contains(&eid));

        let upper = x + f64::from(i16::MAX) / 4096.0;
        let next = upper + 1.5;
        let moves = [
            (upper, 0.0, 0x2e, vec![77, 0x7f, 0xff, 0, 0, 0, 0, 1]),
            (next, 90.0, 0x2f, vec![77, 0x18, 0, 0, 0, 0, 0, 64, 0, 1]),
            (next, 180.0, 0x30, vec![77, 128, 0, 1]),
            (
                next + 8.0,
                180.0,
                0x70,
                entity_teleport(eid, next + 8.0, y, z, 180.0, 0.0, true),
            ),
        ];
        for (position, yaw, id, expected) in moves {
            broadcast_seen_ex_in(std::slice::from_ref(&client), eid, 0, |_| {
                (0x70, entity_teleport(eid, position, y, z, yaw, 0.0, true))
            });
            assert_eq!(read_packet(&mut peer, deadline()), Some((id, expected)));
        }
        broadcast_seen_ex_in(std::slice::from_ref(&client), eid, 0, |_| {
            (0x48, head_rot(eid, 90.0))
        });
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x48, vec![77, 64]))
        );
        assert!(entity_in_tracking_range((0.0, 0.0), (64.0, 0.0), 4, 8));
        assert!(!entity_in_tracking_range((0.0, 0.0), (64.0, 64.0), 4, 8));
        assert!(!entity_in_tracking_range((0.0, 0.0), (64.01, 0.0), 4, 8));
        assert!(!entity_in_tracking_range((0.0, 0.0), (33.0, 0.0), 4, 2));
        client.chunks_state.lock_unpoison().chunks.clear();
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x42, vec![1, 77]))
        );
        assert!(!client.seen.lock_unpoison().contains(&eid));
    }

    #[test]
    fn duplicate_poses_follow_the_entity_interval_and_changed_poses_send_immediately() {
        let mut play = PlayWireState::default();
        let eid = 77;
        play.remember_spawn(&spawn_typed_pkt(eid, 4, 0.0, 70.0, 0.0)); // arrow
        let update = |play: &mut PlayWireState, tick, x| {
            let mut id = 0x70;
            let mut payload = entity_teleport(eid, x, 70.0, 0.0, 0.0, 0.0, false);
            play.update_packet(&mut id, &mut payload, tick)
                .then_some((id, payload))
        };
        assert!(update(&mut play, 10, 1.0).is_some());
        assert_eq!(update(&mut play, 11, 1.0), None);
        assert_eq!(
            update(&mut play, 11, 2.0),
            Some((0x2e, vec![77, 0x10, 0, 0, 0, 0, 0, 0]))
        );
        assert_eq!(update(&mut play, 30, 2.0), None);
        // Vanilla sends nothing for an unchanged pose even past the update
        // interval — the old rewrite emitted a zero-delta Pos packet.
        assert_eq!(update(&mut play, 31, 2.0), None);
    }

    #[test]
    fn entity_movement_follows_vanilla_sendchanges_rules() {
        let mut play = PlayWireState::default();
        let eid = 78;
        play.remember_spawn(&spawn_typed_pkt(eid, 4, 0.0, 70.0, 0.0));
        let update = |play: &mut PlayWireState, tick, x, g| {
            let mut id = 0x70;
            let mut payload = entity_teleport(eid, x, 70.0, 0.0, 0.0, 0.0, g);
            play.update_packet(&mut id, &mut payload, tick)
                .then_some((id, payload))
        };
        // Sub-threshold motion alone sends nothing but stays outstanding.
        assert_eq!(update(&mut play, 1, 0.001, false), None);
        // Crossing the vanilla lenSqr threshold emits a Pos relative move.
        assert_eq!(update(&mut play, 2, 0.01, false).unwrap().0, 0x2e);
        // An on-ground flip is a teleport, not a relative packet.
        assert_eq!(update(&mut play, 3, 0.01, true).unwrap().0, 0x70);
        // The 60th tracked evaluation resyncs position even when unmoved.
        play.poses.get_mut(&eid).unwrap().tick_count = 59;
        assert_eq!(update(&mut play, 60, 0.01, true).unwrap().0, 0x2e);
        // More than 400 evaluations without an absolute sync force one. The
        // pose must differ to reach the delay check past the pacing gate.
        play.poses.get_mut(&eid).unwrap().delay = 401;
        assert_eq!(update(&mut play, 61, 0.02, true).unwrap().0, 0x70);
        // A delta outside the i16 window teleports rather than wrapping.
        assert_eq!(update(&mut play, 62, 9.0, true).unwrap().0, 0x70);
    }

    #[test]
    fn moved_chunk_window_unloads_only_sent_chunks_and_prioritizes_the_look_direction() {
        let previous = ChunkWindow {
            center: (0, 0),
            radius: 2,
        };
        let window = ChunkWindow {
            center: (1, 0),
            radius: 2,
        };
        // Rounded-square window (d=2 tracks 45): the far diagonal cells
        // (-3,-3)/(-3,3) leave, while (-2,-2)/(-2,2) stay tracked.
        let mut sent = HashSet::from([(-3, -3), (-3, 3), (1, 1), (2, 0)]);
        let mut gone = window.leaving(Some(previous), &sent);
        gone.sort();
        assert_eq!(gone, [(-3, -3), (-3, 3)]);
        sent.retain(|&c| window.contains(c));
        // Vanilla `PlayerChunkSender` picks the nearest `floor(quota)` pending
        // chunks by squared chunk distance — there is no yaw term.
        let mut feedback = connection_limits::chunk_feedback(25);
        feedback.acknowledge(&25.0f32.to_be_bytes()).unwrap();
        let window_chunks: Vec<(i32, i32)> = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| (x, z)))
            .filter(|&c| window.contains(c) && !sent.contains(&c))
            .collect();
        for &c in &window_chunks {
            feedback.mark_pending(c);
        }
        let south = feedback.select_batch(window.center, 0, Some);
        assert_eq!(south.len(), 25);
        assert_eq!(south[0].0, window.center);
        let center = window.center;
        let dist = |c: (i32, i32)| {
            let dx = i64::from(c.0) - i64::from(center.0);
            let dz = i64::from(c.1) - i64::from(center.1);
            dx * dx + dz * dz
        };
        assert!(south.windows(2).all(|w| dist(w[0].0) <= dist(w[1].0)));
        assert!(south
            .iter()
            .all(|(c, _)| window.contains(*c) && !sent.contains(c)));
        assert_eq!(
            south.iter().map(|(c, _)| *c).collect::<HashSet<_>>().len(),
            south.len()
        );
        assert_eq!(window.leaving(Some(window), &sent), []);
        let smaller = ChunkWindow {
            center: (5, 0),
            radius: 0,
        };
        assert_eq!(smaller.leaving(Some(window), &sent).len(), 2);
    }

    #[test]
    fn chunk_feedback_seeds_the_vanilla_nine_per_tick_pace_and_backpressures() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `PlayerChunkSender` opens at 9.0 chunks/tick; the view window only
        // bounds `pendingChunks`, it does not lift the seeded rate.
        let mut feedback = ChunkFeedback::new(VANILLA_SEED_CHUNKS_PER_TICK);
        connection_limits::set_chunk_feedback_window(&mut feedback, window_batch(10));

        let window = ChunkWindow {
            center: (0, 0),
            radius: 2,
        };
        let window_chunks: Vec<(i32, i32)> = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| (x, z)))
            .filter(|&c| window.contains(c))
            .collect();
        for &c in &window_chunks {
            feedback.mark_pending(c);
        }
        // First batch is ungated (no ack seen yet) and trickles at the seed.
        let first = feedback.select_batch(window.center, 0, Some);
        assert_eq!(first.len(), VANILLA_SEED_CHUNKS_PER_TICK);
        // One `sendNextChunks` per tick: the same tick cannot send twice.
        assert!(feedback
            .select_batch(window.center, 0, Some)
            .is_empty());
        // `maxUnacknowledgedBatches` is still 1: the next tick waits for the ack.
        assert!(feedback
            .select_batch(window.center, 1, Some)
            .is_empty());
        // The ack lands `unacked` on 0, resetting quota to 1.0 and arming the
        // 10-batch cap; desired becomes the client's 30.
        feedback.acknowledge(&30.0f32.to_be_bytes()).unwrap();
        let second = feedback.select_batch(window.center, 2, Some);
        assert_eq!(second.len(), 30);
        // Batches keep going out at the client pace until ten are outstanding.
        let mut tick = 3u64;
        while !feedback.awaiting() && tick < 40 {
            for i in 0..40 {
                feedback.mark_pending((200 + i, tick as i32));
            }
            feedback.select_batch(window.center, tick, Some);
            tick += 1;
        }
        assert!(
            feedback.awaiting(),
            "ten unacked batches fill the armed cap"
        );
        assert!(feedback
            .select_batch(window.center, tick, Some)
            .is_empty());
        // The next ack drops one slot and the gate reopens.
        feedback.acknowledge(&30.0f32.to_be_bytes()).unwrap();
        for i in 0..40 {
            feedback.mark_pending((300 + i, tick as i32));
        }
        assert!(
            !feedback
                .select_batch(window.center, tick, Some)
                .is_empty(),
            "the ack reopens the gate"
        );
    }

    #[test]
    fn chunk_light_uses_empty_bits_and_keeps_only_nonzero_section_arrays() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for dim in [DimId::Overworld, DimId::Nether] {
            let sky_count = if dim.has_skylight() {
                dim.light_sections()
            } else {
                0
            };
            let mut payload = vec![0x11, 0x22]; // all preceding chunk fields
            for mask in [
                if sky_count == 0 { 0 } else { dim.light_mask() },
                dim.light_mask(),
            ] {
                payload.push(1);
                payload.extend(mask.to_be_bytes());
            }
            payload.extend([0, 0]);
            let block_count = dim.light_sections();
            let mut expected_arrays = [Vec::new(), Vec::new()];
            for (layer, count) in [sky_count, block_count].into_iter().enumerate() {
                write_varint(&mut payload, count as i64);
                for idx in 0..count {
                    write_varint(&mut payload, 2048);
                    let mut section = [0; 2048];
                    if idx == 0 {
                        section.fill(0xff);
                    } else if idx == count - 1 {
                        section[512] = 0x0e;
                    }
                    if idx == 0 || idx == count - 1 {
                        expected_arrays[layer].push(section);
                    }
                    payload.extend(section);
                }
            }
            cull_chunk_light(&mut payload, dim);
            let block_lit = 1 | (1u64 << (block_count - 1));
            let sky_lit = if sky_count == 0 { 0 } else { block_lit };
            let all = dim.light_mask() as u64;
            let expected = [
                sky_lit,
                block_lit,
                if sky_count == 0 { 0 } else { all ^ sky_lit },
                all ^ block_lit,
            ];
            assert_eq!(&payload[..2], &[0x11, 0x22]);
            let mut light = &payload[2..];
            for mask in expected {
                assert_eq!(read_protocol_i32(&mut light), Some(i32::from(mask != 0)));
                if mask != 0 {
                    assert_eq!(light[..8], mask.to_be_bytes());
                    light = &light[8..];
                }
            }
            for arrays in expected_arrays {
                assert_eq!(read_protocol_i32(&mut light), Some(arrays.len() as i32));
                for array in arrays {
                    assert_eq!(read_protocol_i32(&mut light), Some(2048));
                    assert_eq!(light[..2048], array);
                    light = &light[2048..];
                }
            }
            assert!(light.is_empty());
        }
    }

    #[test]
    fn config_sends_datapack_nbt_under_0x07_with_stable_vanilla_ids() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut config = captured_config_packets().unwrap();
        let damage_id = effect_tests::player_attack_damage_wire_id(&config).unwrap();
        let files = [
            (
                "data/minecraft/damage_type/player_attack.json",
                br#"{"message_id":"changed","scaling":"never","exhaustion":0.1}"#.as_slice(),
            ),
            (
                "data/custom/damage_type/first.json",
                br#"{"message_id":"first","scaling":"never","exhaustion":0.0}"#.as_slice(),
            ),
        ];
        let overlays = build_registry_data_payloads([files]).unwrap();
        assert_eq!(
            overlays,
            registry_tests::build_registry_data_payloads([files]).unwrap()
        );
        merge_registry_overlays(&mut config, &overlays).unwrap();
        assert_eq!(effect_tests::player_attack_damage_wire_id(&config), Some(damage_id));
        let (_, packet) = config
            .iter()
            .find(|(pid, packet)| {
                *pid == 0x07 && config_registry_header(packet).unwrap().0 == "minecraft:damage_type"
            })
            .unwrap();
        let (client, mut peer) = effect_tests::client_pair();
        write_frame(&mut client.sock.lock_unpoison(), packet, Some(256)).unwrap();
        let (id, body) = read_login_frame(&mut peer, deadline(), Some(256)).unwrap();
        assert_eq!(id, 0x07);
        let mut body = body.as_slice();
        assert_eq!(registry_wire_name(&mut body), Some("minecraft:damage_type"));
        let entries = registry_wire_entries(body).unwrap();
        assert_eq!(entries[damage_id as usize].0, "minecraft:player_attack");
        assert!(entries[damage_id as usize]
            .1
            .windows(7)
            .any(|window| window == b"changed"));
        assert_eq!(entries.last().unwrap().0, "custom:first");

        let bundled = load_registry_overlays(std::path::Path::new(DATAPACK_DIRECTORY)).unwrap();
        assert!(!bundled.is_empty());
        let config = load_config_packets();
        let names: Vec<_> = config
            .iter()
            .filter(|(id, _)| *id == 0x07)
            .map(|(_, packet)| config_registry_header(packet).unwrap().0)
            .collect();
        assert_eq!(
            names,
            SYNCED_REGISTRIES.map(|name| format!("minecraft:{name}"))
        );
    }

    /// `broadcast_near_in` is `PlayerList.broadcast(except, x, y, z, radius,
    /// dimension, packet)`: only same-dimension clients strictly inside the
    /// packet's own radius receive it.
    #[test]
    fn broadcast_near_in_culls_out_of_range_and_wrong_dimension_clients() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use std::io::Read as _;
        fn arrived(r: &mut TcpStream) -> usize {
            let mut buf = [0u8; 4096];
            let mut total = 0;
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => total += n,
                    Err(_) => break,
                }
            }
            total
        }
        let mk = |eid: i32, x: f64, z: f64| {
            let (mut c, r) = effect_tests::client_pair();
            c.eid = eid;
            *c.pos_guard() = (x, 70.0, z, 0.0, 0.0, true);
            r.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
            (Arc::new(c), r)
        };
        let (near, mut r_near) = mk(11, 10.0, 0.0);
        let (mid, mut r_mid) = mk(12, 30.0, 0.0);
        let (other_dim, mut r_dim) = mk(13, 0.0, 0.0);
        *other_dim.dim_guard() = DimId::Nether;
        let (edge, mut r_edge) = mk(14, 16.0, 0.0);
        let (far, mut r_far) = mk(15, 40.0, 0.0);
        let audience = [near, mid, other_dim, edge, far];

        // `connection_limits::broadcast_radius` reads the registry-holder
        // layout (`id + 1`, source, fixed-point position, volume), which is the
        // form `/playsound` sends; the live play path writes the identifier
        // form instead, so the range policy is pinned with the layout the
        // radius parser owns.
        let registered_sound = |volume: f32| {
            let mut body = Vec::new();
            write_varint(&mut body, 1); // holder: sound_event registry entry 0
            write_varint(&mut body, 0); // source: master
            body.extend_from_slice(&[0u8; 12]); // fixed-point x/y/z
            body.extend_from_slice(&volume.to_be_bytes());
            body.extend_from_slice(&1.0f32.to_be_bytes());
            body.extend_from_slice(&0i64.to_be_bytes());
            body
        };

        // A volume-1.0 sound reaches 16 blocks, strictly inside.
        let snd = registered_sound(1.0);
        broadcast_near_in(DimId::Overworld, &audience, 0.0, 70.0, 0.0, -1, |_| {
            (0x68, snd.clone())
        });
        assert!(arrived(&mut r_near) > 0, "10 blocks is inside 16");
        assert_eq!(arrived(&mut r_mid), 0, "30 blocks is past 16");
        assert_eq!(arrived(&mut r_dim), 0, "another dimension hears nothing");
        assert_eq!(arrived(&mut r_edge), 0, "exactly r is out: the boundary is strict");
        assert_eq!(arrived(&mut r_far), 0, "40 blocks is past 16");

        // A forced (longDistance) particle reaches 512; normal reaches 32.
        let forced = vec![1u8];
        broadcast_near_in(DimId::Overworld, &audience, 0.0, 70.0, 0.0, -1, |_| {
            (0x29, forced.clone())
        });
        assert!(arrived(&mut r_far) > 0, "40 blocks is inside 512");
        for r in [&mut r_near, &mut r_mid, &mut r_dim, &mut r_edge] {
            let _ = arrived(r); // drain so the next broadcast asserts cleanly
        }
        let normal = vec![0u8];
        broadcast_near_in(DimId::Overworld, &audience, 0.0, 70.0, 0.0, -1, |_| {
            (0x29, normal.clone())
        });
        assert!(arrived(&mut r_near) > 0, "10 blocks is inside 32");
        assert!(arrived(&mut r_mid) > 0, "30 blocks is inside 32");
        assert_eq!(arrived(&mut r_far), 0, "40 blocks is past 32");
        let _ = arrived(&mut r_edge); // inside 32, but already pinned above

        // A packet with no vanilla range contract is refused, not sent wide.
        broadcast_near_in(DimId::Overworld, &audience, 0.0, 70.0, 0.0, -1, |_| {
            (0x6c, vec![1, 2, 3])
        });
        assert_eq!(arrived(&mut r_near), 0, "chat carries no positioned range");
    }

    /// Two readers of the same column at the same world revision receive the
    /// same shared frame `Arc`; a `set_block*` write bumps the chunk version,
    /// the revision moves, and the next build replaces the entry.
    #[test]
    fn chunk_packet_frames_are_shared_and_invalidated_by_edits() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = WORLD_TEST_LOCK.lock_unpoison();
        let _gen_guard = crate::worldgen::lock_gen_for_tests();
        assert!(worldgen::init(0, crate::name_to_state), "overworld");
        let dim = DimId::Overworld;
        let (cx, cz) = (0, 0);
        clear_chunk_caches_for_tests();
        chunk_packet_cache().lock_unpoison().clear();
        let mut gen = GenSources::new();
        let f1 = cached_chunk_frame(None, &mut gen, dim, cx, cz, false);
        let mut gen2 = GenSources::new();
        let f2 = cached_chunk_frame(None, &mut gen2, dim, cx, cz, false);
        assert!(
            Arc::ptr_eq(&f1, &f2),
            "a second reader reuses the exact frame Arc"
        );
        assert_eq!(
            gen2.get(&(cx, cz)),
            gen.get(&(cx, cz)),
            "a hit restores the chunk's own emitters like a rebuild"
        );
        {
            let mut body = &f1[..];
            read_protocol_i32(&mut body); // frame length
            assert_eq!(read_protocol_i32(&mut body), Some(0x27));
        }
        // A block edit bumps the 3x3 version tuple; the revision moves.
        let stone = name_to_state("stone").expect("stone in the pinned registry");
        let cur = block_at_dim(dim, 8, 70, 8);
        let st = if cur == stone { 12958 } else { stone };
        set_block_dim(dim, 8, 70, 8, st);
        let f3 = cached_chunk_frame(None, &mut gen, dim, cx, cz, false);
        assert!(!Arc::ptr_eq(&f1, &f3), "the edit must not hit the old frame");
        assert_ne!(f1, f3, "the rebuild carries the edited cell");
        let f4 = cached_chunk_frame(None, &mut GenSources::new(), dim, cx, cz, false);
        assert!(Arc::ptr_eq(&f3, &f4), "the rebuilt frame is shared too");
        // Compressed readers share one lazily compressed frame of the same body.
        let c1 = cached_chunk_frame(Some(256), &mut gen, dim, cx, cz, false);
        let c2 = cached_chunk_frame(Some(256), &mut gen, dim, cx, cz, false);
        assert!(Arc::ptr_eq(&c1, &c2));
        set_block_dim(dim, 8, 70, 8, cur);
        let f5 = cached_chunk_frame(None, &mut gen, dim, cx, cz, false);
        assert_eq!(f1, f5, "restoring the cell restores the bytes");
    }
}

#[cfg(test)]
mod sleep_protocol_parity_tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[test]
    fn bed_sleep_respects_100_ticks_and_players_sleeping_percentage() {
        let _guard = world_guard();
        let _serial = SLEEP_TEST_LOCK.lock_unpoison();
        let old_clients = std::mem::take(&mut *clients().lock_unpoison());
        let old_world_time = WORLD_TIME.load(Ordering::Relaxed);
        let old_percentage = gamerule_atomic_value("playersSleepingPercentage").unwrap_or(100);
        let (client, _peer) = effect_tests::client_pair();
        let client = Arc::new(client);
        clients().lock_unpoison().push(client.clone());

        WORLD_TIME.store(13000, Ordering::Relaxed);
        enter_bed(&client, 0, 64, 0);
        assert!(client.actions.lock_unpoison().sleeping.is_some());
        // Entering a bed does not skip the night immediately.
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 13000);
        for _ in 0..99 {
            sleep_tick();
        }
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 13000);
        assert!(client.actions.lock_unpoison().sleeping.is_some());
        sleep_tick();
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 24000);
        assert!(client.actions.lock_unpoison().sleeping.is_none());

        // playersSleepingPercentage > 100 can never be met.
        WORLD_TIME.store(13000, Ordering::Relaxed);
        assert!(gamerule_atomic_store("playersSleepingPercentage", 110));
        enter_bed(&client, 0, 64, 0);
        for _ in 0..150 {
            sleep_tick();
        }
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 13000);
        wake_if_sleeping(&client);

        // Waking before the 100th tick keeps the night going.
        assert!(gamerule_atomic_store(
            "playersSleepingPercentage",
            old_percentage
        ));
        enter_bed(&client, 0, 64, 0);
        for _ in 0..50 {
            sleep_tick();
        }
        assert!(wake_if_sleeping(&client));
        for _ in 0..100 {
            sleep_tick();
        }
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 13000);

        *clients().lock_unpoison() = old_clients;
        WORLD_TIME.store(old_world_time, Ordering::Relaxed);
    }

    /// The bed gate is `!Level.isDay()` from the shared world-cycle table: the
    /// clear-sky window is `12542..=23459`, rain widens it to `12010..=23991`,
    /// and a thunderstorm opens it at any hour. The hardcoded `13000..=23500`
    /// this replaced refused a rainy morning and allowed 458 ticks of daylight
    /// at dusk.
    #[test]
    fn bed_gate_reads_the_vanilla_sleep_window() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _serial = SLEEP_TEST_LOCK.lock_unpoison();
        let old_time = WORLD_TIME.load(Ordering::Relaxed);
        let old_raining = RAINING.load(Ordering::Relaxed);
        let old_thundering = THUNDERING.load(Ordering::Relaxed);
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(0, Ordering::Relaxed);
        for (day_time, want) in [
            (0, false),
            (12_541, false),
            (12_542, true),
            (13_000, true),
            (23_459, true),
            (23_460, false),
            // A day time past the first day wraps like `Mth.frac` does.
            (24_000 * 3 + 12_542, true),
            (24_000 * 3 + 23_460, false),
        ] {
            WORLD_TIME.store(day_time, Ordering::Relaxed);
            assert_eq!(sleep_window_open(), want, "clear sky at {day_time}");
        }
        // Rain darkens the sky enough for the earlier dusk window.
        RAINING.store(100, Ordering::Relaxed);
        for (day_time, want) in [(12_009, false), (12_010, true), (23_991, true), (23_992, false)] {
            WORLD_TIME.store(day_time, Ordering::Relaxed);
            assert_eq!(sleep_window_open(), want, "raining at {day_time}");
        }
        // Thunder opens the window whatever the clock says.
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(100, Ordering::Relaxed);
        for day_time in [0u64, 6_000, 12_000, 23_999] {
            WORLD_TIME.store(day_time, Ordering::Relaxed);
            assert!(sleep_window_open(), "thundering at {day_time}");
        }
        WORLD_TIME.store(old_time, Ordering::Relaxed);
        RAINING.store(old_raining, Ordering::Relaxed);
        THUNDERING.store(old_thundering, Ordering::Relaxed);
    }

    #[test]
    fn protocol_sends_view_and_sim_distance_and_validates_container_state_id() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _serial = SLEEP_TEST_LOCK.lock_unpoison();
        // Vanilla 1.21.1 default: 256; `0`/negative disables; positive is the
        // negotiated threshold.
        assert_eq!(connection_limits::compression_threshold_env(|_| None), 256);
        for (raw, want) in [("-1", -1), ("0", -1), ("64", 64), ("junk", 256)] {
            let value = connection_limits::compression_threshold_env(|name| {
                (name == "MEGU_COMPRESSION_THRESHOLD").then(|| raw.to_string())
            });
            assert_eq!(value, want, "threshold for {raw:?}");
        }

        let (client, mut peer) = effect_tests::client_pair();
        client.enter_play_wire(None, Default::default());
        send_view_distance(&mut client.sock.lock_unpoison(), live_view_distance());
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x55, vec![live_view_distance() as u8]))
        );
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x62, vec![live_simulation_distance() as u8]))
        );

        // A matching stateId is accepted; a stale one triggers a full 0x13
        // resync with a freshly incremented counter.
        assert!(!container_state_stale(&client, 0, 0));
        assert!(container_state_stale(&client, 0, 7));
        resend_container_content(&client, 0);
        assert_eq!(client.inv_state_id.load(Ordering::Relaxed), 1);
        let (id, body) = read_packet(&mut peer, deadline()).expect("resync packet");
        assert_eq!(id, 0x13);
        assert_eq!(body[0], 0, "window id");
        let mut sl = &body[1..];
        assert_eq!(read_varint(&mut sl), Some(1), "incremented stateId");
        assert_eq!(read_varint(&mut sl), Some(46), "slot count");
        assert!(!container_state_stale(&client, 0, 1));
    }

    #[test]
    fn chunk_pairing_spawns_eligible_entities_with_their_chunk() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, mut peer) = effect_tests::client_pair();
        client.enter_play_wire(None, Default::default());
        // One mob standing in chunk (0, 0), inside the player's view.
        let entity = TrackedSpawn {
            dim: DimId::Overworld,
            range: 64,
            eid: 777,
            x: 8.5,
            z: 8.5,
            cx: 0,
            cz: 0,
            spawn: SpawnDescriptor::Typed {
                eid: 777,
                etype: 0,
                x: 8.5,
                y: 64.0,
                z: 8.5,
            },
        };
        let index = InterestChunkIndex::new(std::slice::from_ref(&entity));
        let snapshot = InterestSnapshot {
            ents: vec![entity],
            index,
        };
        let mut seen = client.seen.lock_unpoison();
        let mut csock = ChunkSock::Locked(&client.sock);
        pair_chunk_entities(
            &client,
            &mut seen,
            &mut csock,
            DimId::Overworld,
            0,
            0,
            (0.0, 0.0),
            (0, 0),
            8,
            Some(&snapshot),
        );
        drop(seen);
        // Vanilla `ServerEntity.sendPairingData`: the spawn rides the chunk's
        // batch, so the entity is on the wire before `seen` even marks it.
        assert_eq!(
            read_packet(&mut peer, deadline()).map(|(id, _)| id),
            Some(0x01)
        );
        assert!(client
            .seen
            .lock_unpoison()
            .contains(&777));
        // A second delivery of the same column does not respawn it.
        let mut csock = ChunkSock::Locked(&client.sock);
        let mut seen = client.seen.lock_unpoison();
        pair_chunk_entities(
            &client,
            &mut seen,
            &mut csock,
            DimId::Overworld,
            0,
            0,
            (0.0, 0.0),
            (0, 0),
            8,
            Some(&snapshot),
        );
        drop(seen);
        assert_eq!(
            read_packet(&mut peer, Instant::now() + Duration::from_millis(200)),
            None,
            "an already-seen entity must not spawn twice"
        );
    }

    #[test]
    fn light_gate_waits_for_the_three_by_three_emitters() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let gen = GenSources::new();
        // Every 3x3 neighbour recorded: the chunk's fallback light is final.
        let mut full = GenSources::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                full.insert((dx, dz), Vec::new());
            }
        }
        assert!(chunk_light_settled(DimId::Overworld, 0, 0, &full, true));
        // One missing neighbour keeps the chunk out of `pendingChunks` — the
        // warm pass keeps its build queued until the emitters land.
        let mut hole = full.clone();
        hole.remove(&(1, 1));
        assert!(!chunk_light_settled(DimId::Overworld, 0, 0, &hole, true));
        assert!(!chunk_light_settled(DimId::Overworld, 0, 0, &gen, true));
    }

    static SLEEP_TEST_LOCK: Mutex<()> = Mutex::new(());
}

