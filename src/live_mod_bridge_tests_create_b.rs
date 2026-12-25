// SPDX-License-Identifier: LGPL-3.0-or-later
// Test module `live_create_tests` (second half). Same module scope, so every
// fixture the first half defines is reachable through the one explicit import.
#[cfg(all(test, feature = "mod-suite"))]
mod live_create_tests_scan {
    use super::*;
    use crate::block_registry::LIVE_CREATE_TEST_GATE;
    use super::live_create_tests::{arm, live_create_tick_body, registry, state_of, put, clear, test_water, pos_of, step_until, W11, W12, WOPT1, WOPT2, WOPT3, opt_reset};

    #[test]
    fn live_mod_opt_memoizer_hits_misses_and_invalidates() {
        let _g = world_guard();
        opt_reset();
        // Production machine kinds come from `live_machine_kind_key`; the
        // memoizer contract is kind-agnostic, so this test pins two arbitrary
        // disjoint kinds.
        const KIND_A: u32 = 0;
        const KIND_B: u32 = 1;
        let calls = std::sync::atomic::AtomicU64::new(0);
        let fp = live_fingerprint_held_items(&[5, 7]);

        // Miss: compute runs exactly once, its result is returned...
        let first = live_auto_recipe_lookup(KIND_A, fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(3)
        });
        assert_eq!(first, Some(3));
        // ...and the identical fingerprint hits the cache without
        // re-running compute — even a different result never lands.
        let second = live_auto_recipe_lookup(KIND_A, fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(9)
        });
        assert_eq!(second, Some(3));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Negative results cache on equal footing: a `None` compute runs
        // once and then answers every subsequent lookup for free.
        let miss_fp = fp.wrapping_add(1);
        let third = live_auto_recipe_lookup(KIND_A, miss_fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            None
        });
        let fourth = live_auto_recipe_lookup(KIND_A, miss_fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(1)
        });
        assert_eq!(third, None);
        assert_eq!(fourth, None);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Kind is part of the key: the same fingerprint under the mixer
        // table misses again instead of cross-hitting the press verdict.
        let fifth = live_auto_recipe_lookup(KIND_B, fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(2)
        });
        assert_eq!(fifth, Some(2));
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        // A registry revision bump (the `scan_mods_dir` invalidation
        // channel) clears every cached verdict — the next lookup
        // re-resolves and runs compute again.
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.registry_revision = suite.registry_revision.wrapping_add(1);
        }
        let sixth = live_auto_recipe_lookup(KIND_A, fp, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(7)
        });
        assert_eq!(sixth, Some(7));
        assert_eq!(calls.load(Ordering::Relaxed), 4);

        let stats = live_mod_auto_optimizer_stats();
        assert_eq!(stats.memo_misses, 4);
        assert_eq!(stats.memo_hits, 1);
        assert_eq!(stats.memo_negative_hits, 1);
        // The invalidation cleared the table; only the post-bump
        // recompute stands.
        assert_eq!(stats.memo_len, 1);
    }

    #[test]
    fn live_mod_opt_backoff_escalates_and_wakes() {
        let _g = world_guard();
        opt_reset();
        let pos = pos_of(WOPT2);

        // Fresh machine: first poll grants and schedules cadence 1.
        assert!(live_auto_machine_should_tick(pos, 100));
        // Four unchanged polls -> ladder step 2 (2-tick interval).
        for _ in 0..4 {
            live_auto_machine_record(pos, false);
        }
        assert!(!live_auto_machine_should_tick(pos, 101));
        assert!(live_auto_machine_should_tick(pos, 102));
        // Four more unchanged -> step 4: ticks 103..106 all skip.
        for _ in 0..4 {
            live_auto_machine_record(pos, false);
        }
        assert!(!live_auto_machine_should_tick(pos, 105));
        assert!(live_auto_machine_should_tick(pos, 106));
        // A dirty-event wake restores cadence 1 with 0-tick latency: the
        // very same tick grants another poll instead of waiting out the
        // 4-tick step.
        live_auto_machine_wake_positions(&[pos]);
        assert!(live_auto_machine_should_tick(pos, 106));
        // A changed result also snaps back to cadence 1.
        live_auto_machine_record(pos, true);
        assert!(live_auto_machine_should_tick(pos, 107));

        let stats = live_mod_auto_optimizer_stats();
        assert_eq!(stats.backoff_tracked, 1);
        assert!(stats.backoff_ticks_saved >= 2);
    }

    /// The live depot+press path: identical held contents hit the
    /// memoizer every poll, an unmatched product backs the machine off,
    /// and a hopper pull / scripted feed wakes it at 0-tick latency.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn live_mod_opt_depot_press_memoizes_and_backs_off() {
        let _g = world_guard();
        arm();
        opt_reset();
        let (wx, wy, wz) = WOPT1;
        // Same powered press-over-depot rig as the right-click test.
        let water = (wx + 1, wy, wz);
        let shaft = (wx - 1, wy, wz);
        let press = (wx - 2, wy, wz);
        let depot = (wx - 2, wy - 2, wz);
        for c in [water, shaft, press, depot] {
            clear(c.0, c.1, c.2);
        }
        put(DimId::Overworld, water.0, water.1, water.2, test_water());
        put(
            DimId::Overworld,
            wx,
            wy,
            wz,
            state_of("create:water_wheel", &[("facing", "east")]),
        );
        put(
            DimId::Overworld,
            shaft.0,
            shaft.1,
            shaft.2,
            state_of("create:shaft", &[("axis", "x")]),
        );
        put(
            DimId::Overworld,
            press.0,
            press.1,
            press.2,
            state_of("create:mechanical_press", &[("facing", "east")]),
        );
        put(
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            state_of("create:depot", &[]),
        );
        let depot_pos = pos_of(depot);
        live_create_with(|rt| {
            let sol = rt
                .factory
                .kinetic_solution(pos_of(press))
                .expect("press in graph");
            assert!(
                matches!(
                    sol.status,
                    mod_offload::kinetic_graph::NetworkStatus::Running
                ),
                "press must be powered, got {:?}",
                sol.status
            );
        });

        // Feed the depot through the shared duct-insert entry point and
        // press the ingot to a sheet. Every granted poll after the first
        // reads the memoized recipe match — the matcher never rescans.
        let iron = name_to_item("minecraft:iron_ingot").expect("iron item");
        assert!(live_create_duct_insert(
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            iron
        ));
        let sheet = name_to_item("create:iron_sheet").expect("sheet item");
        assert!(
            step_until(2_000, |rt| rt
                .held
                .get(&depot_pos)
                .is_some_and(|h| h.items.as_slice() == [sheet])),
            "iron must press to a sheet"
        );
        let stats = live_mod_auto_optimizer_stats();
        assert_eq!(stats.memo_misses, 1, "the first lookup misses once");
        assert!(
            stats.memo_hits >= 1,
            "identical held contents must hit the memoizer"
        );

        // The finished sheet matches no recipe: the machine goes idle,
        // its verdict negative-caches, and its cadence slides down the
        // backoff ladder so most ticks cost one probe.
        for _ in 0..40 {
            TICK_IDX.fetch_add(1, Ordering::Relaxed);
            let _ = live_create_tick_body();
        }
        let stats = live_mod_auto_optimizer_stats();
        assert!(
            stats.memo_negative_hits >= 1,
            "unmatched contents must negative-cache, got {stats:?}"
        );
        assert!(
            stats.backoff_ticks_saved > 0,
            "an idle machine must save polls, got {stats:?}"
        );

        // Hopper-style pull of the product fires the dirty-event wake —
        // the next poll grants immediately instead of sleeping out the
        // ladder step.
        let pulled =
            live_cap_extract_item(DimId::Overworld, depot.0, depot.1, depot.2, None, 1, false);
        assert_eq!(
            pulled.map(|s| (s.item_id, s.count)),
            Some(("create:iron_sheet".to_string(), 1))
        );
        let next = TICK_IDX.load(Ordering::Relaxed) + 1;
        assert!(
            live_auto_machine_should_tick(depot_pos, next),
            "a pull wake must grant the very next poll"
        );

        // A fresh feed wakes + presses again end to end.
        assert!(live_create_duct_insert(
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            iron
        ));
        assert!(
            step_until(2_000, |rt| rt
                .held
                .get(&depot_pos)
                .is_some_and(|h| h.items.as_slice() == [sheet])),
            "re-fed iron must press to a sheet after the wake"
        );

        for c in [water, shaft, press, depot] {
            clear(c.0, c.1, c.2);
        }
    }

    /// Delta-coalescer and bulk-batcher surface: duplicate payloads drop,
    /// mid-tier churn throttles, and `A -> B -> A` section writes cancel
    /// before the drain.
    #[test]
    fn live_mod_opt_delta_coalescer_and_bulk_batcher() {
        let _g = world_guard();
        opt_reset();

        // First payload ships; the byte-identical repeat drops; a changed
        // payload inside the Mid window defers; after the interval it
        // ships.
        assert!(live_mod_delta_should_emit(7, b"payload-a", 100, 0));
        assert!(!live_mod_delta_should_emit(7, b"payload-a", 101, 0));
        assert!(!live_mod_delta_should_emit(7, b"payload-b", 102, 1));
        assert!(live_mod_delta_should_emit(7, b"payload-b", 104, 1));
        // Out-of-range sources never ship.
        assert!(!live_mod_delta_should_emit(8, b"payload-c", 104, 9));

        // Unarmed vanilla fast-path: writes are ignored with zero batching.
        live_mod_bulk_record_set_block(DimId::Overworld, 5, 64, 5, 0, 100);
        assert!(live_mod_bulk_drain().is_empty());

        // `A -> B -> A` cancels outright; the lone surviving unlit write
        // keeps the batch's `dirty_light` clean.
        LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(true, Ordering::Relaxed);
        live_mod_bulk_record_set_block(DimId::Overworld, 5, 64, 5, 0, 100);
        live_mod_bulk_record_set_block(DimId::Overworld, 5, 64, 5, 100, 0);
        live_mod_bulk_record_set_block_unlit(DimId::Overworld, 6, 64, 5, 0, 200);
        let batches = live_mod_bulk_drain();
        assert_eq!(batches.len(), 1, "cancelled writes must not drain");
        assert_eq!(batches[0].cells.len(), 1);
        assert_eq!(batches[0].cells[0].new_state, 200);
        // `dirty_light` is conservative: the cancelled lit write still
        // taints the section even though no lit change survives.
        assert!(batches[0].dirty_light);
        let stats = live_mod_auto_optimizer_stats();
        assert_eq!(stats.bulk_raw_writes, 3);
        assert_eq!(stats.bulk_coalesced_writes, 1);
        assert_eq!(stats.bulk_cancelled_writes, 1);
        assert!(live_mod_bulk_drain().is_empty());
    }

    /// Fail-closed catch-up: the default state does zero work, the
    /// explicit arm computes the exact O(1) result, and headless nodes
    /// accumulate output across ticks with carry.
    #[test]
    fn live_mod_lazy_catchup_disabled_default_exact_when_enabled() {
        let _g = world_guard();
        opt_reset();

        // Fail-closed by default: the report echoes the state and
        // reports zero work.
        assert!(!live_mod_lazy_catchup_enabled());
        let furnace = FurnaceCatchUpState {
            input_count: 10,
            fuel_count: 10,
            fuel_burn_ticks_each: 200,
            current_burn_remaining: 0,
            cook_progress: 0,
            cook_time_total: 200,
            output_count: 0,
            output_max_stack: 64,
        };
        let report = live_mod_lazy_catchup_furnace(&furnace, 400);
        assert_eq!(report.items_smelted, 0);
        assert_eq!(report.fuel_consumed, 0);
        assert_eq!(report.state, furnace);

        // Armed explicitly: 400 ticks at 200 ticks/smelt smelts exactly
        // two items and consumes exactly two fuel units.
        live_mod_lazy_catchup_set_enabled(true);
        assert!(live_mod_lazy_catchup_enabled());
        let report = live_mod_lazy_catchup_furnace(&furnace, 400);
        assert_eq!(report.items_smelted, 2);
        assert_eq!(report.fuel_consumed, 2);
        assert_eq!(report.state.input_count, 8);
        assert_eq!(report.state.output_count, 2);
        assert_eq!(report.state.fuel_count, 8);
        assert_eq!(report.state.cook_progress, 0);
        assert_eq!(report.state.current_burn_remaining, 0);

        // Growth: a guaranteed random tick advances deterministically to
        // the stage cap; a seeded draw is monotone and bounded.
        assert_eq!(live_mod_lazy_catchup_growth(2, 7, 1.0, 10, 42), 7);
        let seeded = live_mod_lazy_catchup_growth(0, 7, 0.5, 20, 1234);
        assert!(seeded <= 7);
        let seeded_more = live_mod_lazy_catchup_growth(0, 7, 0.5, 40, 1234);
        assert!(seeded_more >= seeded);

        // Machine batch: 50 ticks at 5 ticks/cycle = 10 slots, input of 5
        // caps the cycles; 10 energy/cycle drains 50 of the 100 buffer.
        let machine = MachineCatchUpState {
            input_count: 5,
            energy: 100,
            energy_per_cycle: 10,
            ticks_per_cycle: 5,
            cycle_progress: 0,
            output_count: 0,
            output_space: 64,
        };
        let mreport = live_mod_lazy_catchup_machine(&machine, 50);
        assert_eq!(mreport.cycles_completed, 5);
        assert_eq!(mreport.energy_consumed, 50);
        assert_eq!(mreport.state.input_count, 0);
        assert_eq!(mreport.state.output_count, 5);
        assert_eq!(mreport.state.energy, 50);

        // Headless factory: a 0.5 item/tick node carries its half-item
        // remainder across steps — two ticks move one item, the banked
        // carry plus one more tick moves the second.
        let node = HeadlessFactoryNode {
            node_id: 7,
            dim_id: 0,
            cx: 0,
            cz: 0,
            rate_per_tick_milli: 500,
            input_buffer: 10,
            output_buffer: 0,
            max_buffer: 64,
            carry_milli: 0,
        };
        assert!(live_mod_headless_factory_register(node));
        // Duplicate ids refuse.
        assert!(!live_mod_headless_factory_register(node));
        assert_eq!(live_mod_headless_factory_len(), 1);
        assert_eq!(live_mod_headless_factory_step(2), 1);
        assert_eq!(live_mod_headless_factory_step(1), 0);
        assert_eq!(live_mod_headless_factory_step(1), 1);
        assert!(live_mod_headless_factory_remove(7));
        assert_eq!(live_mod_headless_factory_len(), 0);

        // Disabled again mid-flight: every entry point goes back to
        // echoing state and moving nothing.
        live_mod_lazy_catchup_set_enabled(false);
        let report = live_mod_lazy_catchup_furnace(&furnace, 400);
        assert_eq!(report.items_smelted, 0);
        assert_eq!(report.state, furnace);
    }

    /// The multi-block forge on the live capability bus: hopper pushes
    /// feed the input buffer, breath + ticks smelt, and hopper pulls
    /// collect the product — all through the same
    /// `live_cap_insert_item`/`live_cap_extract_item` paths vanilla
    /// hoppers use.
    #[test]
    fn live_mod_forge_bus_round_trip_and_multipart_hitbox() {
        use mod_adapter_core::colossal_and_forge::{
            forge_shell_3x3, AlloyRecipe, ForgeCellExpect, MultiPartHitbox, PartKind,
            PartOffsetSpec,
        };
        let _g = world_guard();
        arm();
        opt_reset();
        let (fx, fy, fz) = WOPT3;

        // An all-Air shell validates in the empty test world regardless
        // of whether `breg()` is armed — `Air` accepts an unloaded probe
        // or any `minecraft:*_air` id.
        let spec = MultiBlockForgeSpec {
            cells: forge_shell_3x3(ForgeCellExpect::Air, ForgeCellExpect::Air, [0, 0, 1]),
            heat_elements: vec![ElementKind::Fire],
            heat_capacity: 100.0,
            heat_per_breath_tick: 5.0,
            idle_heat_decay_per_tick: 0.0,
            recipes: vec![AlloyRecipe {
                base_ingot: "anyforge:iron".to_string(),
                catalyst_item: "anyforge:catalyst".to_string(),
                element: ElementKind::Fire,
                heat_cost: 50.0,
                smelt_ticks: 2,
                output_item: "anyforge:alloy".to_string(),
                output_count: 1,
            }],
        };
        assert!(live_forge_register(
            DimId::Overworld,
            fx,
            fy,
            fz,
            spec.clone()
        ));

        // Hopper push: recipe inputs land in the forge buffer; a
        // non-recipe item refuses outright (all-or-nothing).
        assert_eq!(
            live_cap_insert_item(
                DimId::Overworld,
                fx,
                fy,
                fz,
                None,
                "anyforge:iron",
                1,
                &[],
                false
            ),
            1
        );
        assert_eq!(
            live_cap_insert_item(
                DimId::Overworld,
                fx,
                fy,
                fz,
                None,
                "anyforge:catalyst",
                1,
                &[],
                false
            ),
            1
        );
        assert_eq!(
            live_cap_insert_item(
                DimId::Overworld,
                fx,
                fy,
                fz,
                None,
                "anyforge:junk",
                1,
                &[],
                false
            ),
            0
        );
        // The output buffer is still empty — nothing pulls yet.
        assert!(live_cap_extract_item(DimId::Overworld, fx, fy, fz, None, 64, false).is_none());

        // 20 breath ticks * 5.0 = 100 heat >= the 50.0 recipe cost;
        // tick 1 starts the smelt, tick 3 completes it (smelt_ticks=2).
        assert_eq!(
            live_forge_apply_breath(DimId::Overworld, fx, fy, fz, ElementKind::Fire, 20),
            Some(true)
        );
        // Ice is not in `heat_elements` — refused.
        assert_eq!(
            live_forge_apply_breath(DimId::Overworld, fx, fy, fz, ElementKind::Ice, 20),
            Some(false)
        );
        let ev1 = live_forge_tick(DimId::Overworld, fx, fy, fz).expect("registered forge");
        assert_eq!(ev1.smelt_started, Some(0));
        let ev2 = live_forge_tick(DimId::Overworld, fx, fy, fz).expect("registered forge");
        assert!(ev2.smelt_completed.is_none());
        let ev3 = live_forge_tick(DimId::Overworld, fx, fy, fz).expect("registered forge");
        assert_eq!(ev3.smelt_completed, Some(0));

        // Hopper pull: the smelted product comes out through the same
        // extract path a vanilla hopper calls.
        let out = live_cap_extract_item(DimId::Overworld, fx, fy, fz, None, 64, false)
            .expect("smelted output must pull");
        assert_eq!(out.item_id, "anyforge:alloy");
        assert_eq!(out.count, 1);
        assert!(live_cap_extract_item(DimId::Overworld, fx, fy, fz, None, 64, false).is_none());

        // Multi-part hitbox: a head weak point outranks the armored torso
        // when the ray crosses both, and a side ray sees only the torso.
        live_colossal_register_hitbox(
            "anyforge:wyrm",
            MultiPartHitbox {
                parts: vec![
                    PartOffsetSpec {
                        kind: PartKind::Head,
                        local_offset: [0.0, 2.0, 0.0],
                        half_extents: [0.5, 0.5, 0.5],
                        damage_multiplier: None,
                    },
                    PartOffsetSpec {
                        kind: PartKind::Torso,
                        local_offset: [0.0, 0.0, 0.0],
                        half_extents: [1.0, 1.0, 1.0],
                        damage_multiplier: None,
                    },
                ],
            },
        );
        let head = live_colossal_hit_test(
            "anyforge:wyrm",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            1.0,
            [0.0, 4.0, 0.0],
            [0.0, -1.0, 0.0],
            32.0,
        )
        .expect("downward ray must strike the head first");
        assert_eq!(head.kind, PartKind::Head);
        assert!((head.damage_multiplier - 1.25).abs() < f32::EPSILON);
        let torso = live_colossal_hit_test(
            "anyforge:wyrm",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            1.0,
            [3.0, 0.5, 0.0],
            [-1.0, 0.0, 0.0],
            32.0,
        )
        .expect("side ray must strike the torso");
        assert_eq!(torso.kind, PartKind::Torso);
        assert!((torso.damage_multiplier - 0.9).abs() < f32::EPSILON);
        // A clean miss and an unknown id both fail closed.
        assert!(live_colossal_hit_test(
            "anyforge:wyrm",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            1.0,
            [9.0, 9.0, 9.0],
            [1.0, 0.0, 0.0],
            1.0,
        )
        .is_none());
        assert!(live_colossal_hit_test(
            "anyforge:ghost",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            1.0,
            [0.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            32.0,
        )
        .is_none());

        assert!(live_forge_unregister(DimId::Overworld, fx, fy, fz));
        assert!(live_forge_tick(DimId::Overworld, fx, fy, fz).is_none());
    }

    /// A registered breath profile evaluates a real cone against live
    /// entities: targets inside the aperture take hits sorted by
    /// distance, targets outside or behind the mouth do not.
    #[test]
    fn live_mod_breath_cone_hits_entities_in_aperture() {
        let _g = world_guard();
        opt_reset();
        live_breath_register("anyforge:wyrm", ElementalBreathSpec::fire());
        let entities = vec![
            BreathEntity {
                entity_id: 11,
                center: [0.5, 0.5, 10.0],
                half_extents: [0.5, 0.5, 0.5],
                conductive: false,
            },
            BreathEntity {
                entity_id: 22,
                center: [0.0, 0.0, 30.0],
                half_extents: [0.5, 0.5, 0.5],
                conductive: false,
            },
            BreathEntity {
                entity_id: 33,
                center: [0.0, 0.0, -10.0],
                half_extents: [0.5, 0.5, 0.5],
                conductive: false,
            },
        ];
        // Yaw 0 faces +Z: id 11 sits inside the cone, id 22 outranges the
        // 16-block reach, id 33 stands behind the mouth.
        let outcome = live_breath_evaluate(
            "anyforge:wyrm",
            DimId::Overworld,
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            &entities,
        )
        .expect("registered breath");
        assert_eq!(
            outcome
                .entity_hits
                .iter()
                .map(|h| h.entity_id)
                .collect::<Vec<_>>(),
            vec![11],
            "only the in-cone entity hits, got {:?}",
            outcome.entity_hits
        );
        assert!((outcome.entity_hits[0].damage - 2.0).abs() < f32::EPSILON);
        // Unknown ids fail closed.
        assert!(live_breath_evaluate(
            "anyforge:ghost",
            DimId::Overworld,
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            &entities,
        )
        .is_none());
    }

    fn reset_idle_fastpath_state() {
        opt_reset();
        crate::wire_mods_tests::fresh_suite();
        *live_magic_state().lock().unwrap_or_else(|e| e.into_inner()) = LiveMagicState::default();
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        LIVE_CREATE_TEST_GATE.store(2, Ordering::Relaxed);
        LIVE_MOD_TICK_ACTIVE.store(1, Ordering::Release);
        LIVE_CREATE_TICK_ACTIVE.store(1, Ordering::Release);
        LIVE_CAP_BUS_ACTIVE.store(1, Ordering::Release);
    }

    #[test]
    fn live_mod_idle_ticks_park_atomic_gates() {
        let _g = world_guard();
        reset_idle_fastpath_state();

        live_mod_tick();
        assert!(
            !live_mod_gate_active(&LIVE_MOD_TICK_ACTIVE),
            "an idle mod-suite tick must park its lock-free ingress gate"
        );

        live_create_tick();
        assert!(
            !live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE),
            "an empty/disabled Create runtime must park its tick gate"
        );

        live_cap_bus_step();
        assert!(
            !live_mod_gate_active(&LIVE_CAP_BUS_ACTIVE),
            "an endpoint-free capability bus must park its tick gate"
        );
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
        LIVE_MOD_TICK_ACTIVE.store(1, Ordering::Release);
        LIVE_CREATE_TICK_ACTIVE.store(1, Ordering::Release);
        LIVE_CAP_BUS_ACTIVE.store(1, Ordering::Release);
    }

    #[test]
    fn live_mod_capability_registration_rewakes_parked_gates() {
        let _g = world_guard();
        reset_idle_fastpath_state();
        LIVE_MOD_TICK_ACTIVE.store(0, Ordering::Release);
        LIVE_CAP_BUS_ACTIVE.store(0, Ordering::Release);

        live_cap_register_slot_inventory(DimId::Overworld, 10, 64, 10, 9, 64);

        assert!(live_mod_gate_active(&LIVE_CAP_BUS_ACTIVE));
        assert!(live_mod_gate_active(&LIVE_MOD_TICK_ACTIVE));
        live_cap_reset();
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    #[test]
    fn live_mod_loader_registrations_feed_neoforge_negotiation() {
        let _g = world_guard();
        reset_idle_fastpath_state();
        let idle_registrations = live_mod_loader_payload_registrations();
        assert_eq!(idle_registrations.len(), 1);
        assert_eq!(
            idle_registrations[0].id,
            neoforge_negotiation::COMMON_VERSION_CHANNEL
        );
        assert!(!idle_registrations[0].optional);

        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.active = true;
            suite.mod_sync_body = Some(Vec::new());
            suite.registry_plan = Some(UnifiedModRegistryPlan {
                base_block_state_id: create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
                base_item_id: LIVE_MRS_GENERIC_ITEM_BASE,
                block_states: vec![DynamicBlockStateEntry {
                    state_id: create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
                    block_id: "mymod:negotiated_block".to_string(),
                    properties: Vec::new(),
                    facts_override: None,
                }],
                items: BTreeMap::new(),
                content: RegistryContentIndex::default(),
                bytecode_facts: BTreeMap::new(),
            });
        }
        let registrations = live_mod_loader_payload_registrations();
        let ids: BTreeSet<&str> = registrations
            .iter()
            .map(|registration| registration.id.as_str())
            .collect();
        assert!(ids.contains(lmb_sync::MOD_SYNC_CHANNEL));
        assert!(ids.contains(MOD_REGISTRY_SYNC_CHANNEL));
        assert!(ids.contains(LIVE_MOD_GUI_V1_CHANNEL));
        assert!(ids.contains(LIVE_MOD_SEASON_CHANNEL));
        assert!(ids.contains(CHANNEL_APPLESKIN_EXHAUSTION));
        assert!(ids.contains(CHANNEL_APPLESKIN_SATURATION));
        assert!(!ids.contains(create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC));
        assert!(
            !ids.contains(lmb_magic::MAGIC_CHANNEL),
            "an empty magic runtime must not advertise its channel merely because the suite is active"
        );
        assert!(registrations
            .iter()
            .filter(|registration| {
                registration.protocol == neoforge_negotiation::ConnectionProtocol::Play
            })
            .all(|registration| registration.optional));
        assert!(registrations.iter().any(|registration| {
            registration.id == neoforge_negotiation::COMMON_VERSION_CHANNEL
                && !registration.optional
        }));
        let mut negotiation = neoforge_negotiation::NeoForgeNegotiation::new(
            live_mod_loader_payload_registrations(),
        )
        .expect("valid local payload table");
        assert_eq!(
            negotiation
                .accept_common_version(&neoforge_negotiation::CommonVersionPayload::supported())
                .expect("shared loader networking version"),
            1
        );
        let play_register = negotiation
            .register_payload(neoforge_negotiation::ConnectionProtocol::Play)
            .expect("play registration payload");
        assert!(play_register
            .channels
            .iter()
            .any(|channel| channel == lmb_sync::MOD_SYNC_CHANNEL));
        // `c:register` never advertises the builtin pre-negotiation payloads.
        assert!(!play_register
            .channels
            .iter()
            .any(|channel| channel == neoforge_negotiation::COMMON_VERSION_CHANNEL));

        // A real NeoForge client builds its query from the modded payload table
        // only, so `c:version` can never appear in it. Requiring it there would
        // reject every genuine peer.
        let client_query = neoforge_negotiation::ModdedNetworkQueryPayload {
            groups: vec![neoforge_negotiation::ModdedNetworkQueryGroup {
                protocol: neoforge_negotiation::ConnectionProtocol::Configuration,
                components: Vec::new(),
            }],
        };
        let outcome = negotiation.negotiate(&client_query);
        assert!(
            outcome.is_accepted(),
            "a query without the builtin c:version must negotiate: {:?}",
            outcome.failure_reasons()
        );
        assert!(outcome.accepted_channels.is_empty());

        // Answering a peer that does advertise it still works and is recorded.
        let echoing_query = neoforge_negotiation::ModdedNetworkQueryPayload {
            groups: vec![neoforge_negotiation::ModdedNetworkQueryGroup {
                protocol: neoforge_negotiation::ConnectionProtocol::Configuration,
                components: vec![neoforge_negotiation::ModdedNetworkQueryComponent::new(
                    neoforge_negotiation::COMMON_VERSION_CHANNEL,
                    "1",
                )],
            }],
        };
        let outcome = negotiation.negotiate(&echoing_query);
        assert!(outcome.is_accepted());
        assert!(outcome
            .accepted_channels
            .iter()
            .any(|channel| channel == neoforge_negotiation::COMMON_VERSION_CHANNEL));

        crate::wire_mods_tests::fresh_suite();
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    /// Publish a block table that carries this test's synthetic `zzzmod` blocks
    /// beside the adapter's own catalog, through the one production publication
    /// point. Roles and property tables are the facts the bridge classifies on;
    /// the ids below only name the blocks, they never decide behaviour.
    fn publish_synthetic_mod_registry() {
        use create_adapter::blockstates::{
            create_jar_first_registry, core_create_block_defs, BlockDef, CreateBlockRole,
            PropertyDef, DEFAULT_BASE_STATE_ID,
        };
        let facing = || PropertyDef::new("facing", &["down", "east", "north", "south", "west"]);
        // The machine declares a horizontal `facing` so its rotation axis follows
        // the shaft beside it (exactly like a press); a processor whose facing
        // cannot point down is never a held terminal.
        let facing_horizontal =
            || PropertyDef::new("facing", &["east", "north", "south", "west"]);
        let mut seed = core_create_block_defs();
        seed.push(BlockDef {
            id: "zzzmod:compactor".to_string(),
            properties: vec![facing_horizontal()],
            load_factor: 4.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        });
        seed.push(BlockDef {
            id: "zzzmod:landing_hatch".to_string(),
            properties: Vec::new(),
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        });
        seed.push(BlockDef {
            id: "zzzmod:item_chute".to_string(),
            properties: vec![facing()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        });
        let mut declared = std::collections::BTreeMap::new();
        declared.insert("zzzmod:compactor".to_string(), vec![facing_horizontal()]);
        declared.insert("zzzmod:landing_hatch".to_string(), Vec::new());
        declared.insert("zzzmod:item_chute".to_string(), vec![facing()]);
        let built = create_jar_first_registry(DEFAULT_BASE_STATE_ID, &seed, &declared)
            .expect("synthetic mod table must build");
        live_mod_publish_block_registry(Some(built));
    }

    /// Fold this test's synthetic mod through the production machine-catalog
    /// ingest: one `data/zzzmod/recipe/compacting.json`-shaped recipe plus the
    /// `.class` facts that bind `zzzmod:compactor` to `zzzmod:compacting`.
    fn fold_synthetic_mod_machine_datapack() {
        use mod_adapter_core::auto_adapter::ModDataBundle;
        use mod_adapter_core::data_loader::{parse_mod_recipe_json_rich, ItemFluidIdTable};
        use mod_adapter_core::{JarBehaviorFacts, JarBlockFacts, JarRecipeTypeFact};
        let mut bundle = ModDataBundle::default();
        let mut ids = ItemFluidIdTable::new();
        let parsed = parse_mod_recipe_json_rich(
            "zzzmod:compacting/cobble_to_stone",
            0,
            br#"{"type":"zzzmod:compacting","ingredients":[{"item":"minecraft:cobblestone"}],"results":[{"item":"minecraft:stone"}]}"#,
            &mut ids,
        )
        .expect("synthetic recipe JSON must parse")
        .expect("synthetic recipe must match the generic processing schema");
        bundle.recipe_metadata.push(parsed.metadata);
        bundle.recipes.push(parsed.recipe);
        let facts = JarBehaviorFacts {
            namespace: "zzzmod".to_string(),
            blocks: vec![JarBlockFacts {
                block_id: "zzzmod:compactor".to_string(),
                recipe_classes: vec!["CompactingRecipe".to_string()],
                ..Default::default()
            }],
            recipe_types: vec![JarRecipeTypeFact {
                recipe_type: "zzzmod:compacting".to_string(),
                class_name: "zzz/mod/content/compacting/CompactingRecipe".to_string(),
            }],
            rejected_classes: 0,
        };
        live_machine_catalog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fold(&bundle, "zzzmod", "zzzmod.jar", &facts);
    }

    /// Duct roles are read from each block's own transported facts, so the
    /// adapter catalog's transport/property tables decide them — not an id list.
    #[test]
    fn duct_roles_come_from_block_facts() {
        let reg = registry();
        let kind = |id: &str| reg.block_def(id).and_then(live_duct_kind_for_def);
        assert_eq!(kind("create:belt"), Some(LiveDuctKind::Belt));
        assert_eq!(kind("create:chute"), Some(LiveDuctKind::Chute));
        assert_eq!(kind("create:andesite_funnel"), Some(LiveDuctKind::Funnel));
        assert_eq!(kind("create:brass_funnel"), Some(LiveDuctKind::Funnel));
        assert_eq!(
            kind("create:andesite_belt_funnel"),
            Some(LiveDuctKind::BeltFunnel)
        );
        assert_eq!(kind("create:depot"), Some(LiveDuctKind::Depot));
        assert_eq!(kind("create:basin"), Some(LiveDuctKind::Basin));
        // Kinetics, casings and the machines above a terminal own no item slot.
        assert_eq!(kind("create:shaft"), None);
        assert_eq!(kind("create:mechanical_press"), None);
        assert_eq!(kind("create:brass_casing"), None);
    }

    /// The compatibility convention only ever joins a recipe type to a
    /// processor in its own namespace.
    #[test]
    fn machine_convention_matches_only_same_namespace_stems() {
        assert!(live_machine_convention_matches(
            "zzzmod:compacting",
            "zzzmod:compactor"
        ));
        assert!(live_machine_convention_matches(
            "create:pressing",
            "create:mechanical_press"
        ));
        assert!(!live_machine_convention_matches(
            "zzzmod:compacting",
            "othermod:compactor"
        ));
        assert!(!live_machine_convention_matches(
            "zzzmod:compacting",
            "zzzmod:bellows"
        ));
    }

    /// The memoizer kind follows the machine's bound recipe types, so two
    /// machines with different bindings can never share a cached verdict.
    #[test]
    fn machine_kind_keys_follow_the_bound_recipe_types() {
        let pressing = vec!["create:pressing".to_string()];
        let mixing = vec!["create:mixing".to_string()];
        assert_eq!(live_machine_kind_key(&pressing), live_machine_kind_key(&pressing));
        assert_ne!(live_machine_kind_key(&pressing), live_machine_kind_key(&mixing));
    }

    /// A synthetic non-Create mod runs a machine end to end: `zzzmod:compactor`
    /// is bound to `zzzmod:compacting` by its own class facts, sits above the
    /// `zzzmod:landing_hatch` transport terminal, and turns cobblestone into
    /// stone. No `create:` block id takes part in the classification.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn zzzmod_compactor_processes_its_own_recipe_binding() {
        let _g = world_guard();
        publish_synthetic_mod_registry();
        arm();
        fold_synthetic_mod_machine_datapack();
        let (wx, wy, wz) = W11;
        let water = (wx + 1, wy, wz);
        let wheel = (wx, wy, wz);
        let shaft = (wx - 1, wy, wz);
        let compactor = (wx - 2, wy, wz);
        let hatch = (wx - 2, wy - 2, wz);
        for c in [water, wheel, shaft, compactor, hatch] {
            clear(c.0, c.1, c.2);
        }
        // `CreateFactory::place_block` links kinetic edges only between cells of
        // one `mod_offload::region_scheduler` region, so the whole train must sit
        // inside one region: a wheel in the neighbouring cell would leave the
        // machine's component solved with no generator in it. Assert the layout
        // invariant instead of letting it show up as an unexplained `Unpowered`.
        let region = pos_of(wheel).region_key();
        for c in [water, wheel, shaft, compactor, hatch] {
            assert_eq!(
                pos_of(c).region_key(),
                region,
                "synthetic train straddles a kinetic region boundary at {c:?}"
            );
        }
        put(DimId::Overworld, water.0, water.1, water.2, test_water());
        put(
            DimId::Overworld,
            wheel.0,
            wheel.1,
            wheel.2,
            state_of("create:water_wheel", &[("facing", "east")]),
        );
        put(
            DimId::Overworld,
            shaft.0,
            shaft.1,
            shaft.2,
            state_of("create:shaft", &[("axis", "x")]),
        );
        let compactor_st = live_mod_state_for_name(
            "zzzmod:compactor",
            &[("facing".to_string(), "east".to_string())],
        )
        .expect("synthetic machine state");
        let hatch_st =
            live_mod_state_for_name("zzzmod:landing_hatch", &[]).expect("synthetic hatch state");
        put(
            DimId::Overworld,
            compactor.0,
            compactor.1,
            compactor.2,
            compactor_st,
        );
        put(DimId::Overworld, hatch.0, hatch.1, hatch.2, hatch_st);
        let hatch_pos = pos_of(hatch);
        // The published table is the one live state id space: the synthetic
        // terminal is a held-slot depot purely from its declared (empty)
        // property table, and the machine above is a running kinetic node.
        live_create_with(|rt| {
            assert_eq!(rt.duct_kind_at(pos_of(hatch)), Some(LiveDuctKind::Depot));
            assert_eq!(rt.duct_kind_at(pos_of(compactor)), None);
            let sol = rt
                .factory
                .kinetic_solution(pos_of(compactor))
                .expect("synthetic machine registers in the kinetic graph");
            assert!(
                matches!(
                    sol.status,
                    mod_offload::kinetic_graph::NetworkStatus::Running
                ),
                "synthetic machine must be powered, got {:?}",
                sol.status
            );
        });

        let cobble = name_to_item("minecraft:cobblestone").expect("cobblestone item");
        assert!(live_create_duct_insert(
            DimId::Overworld,
            hatch.0,
            hatch.1,
            hatch.2,
            cobble
        ));
        let stone = name_to_item("minecraft:stone").expect("stone item");
        assert!(
            step_until(2_000, |rt| rt
                .held
                .get(&hatch_pos)
                .is_some_and(|h| h.items.as_slice() == [stone])),
            "zzzmod:compactor never compacted cobblestone into stone"
        );

        for c in [water, wheel, shaft, compactor, hatch] {
            clear(c.0, c.1, c.2);
        }
        live_mod_publish_block_registry(None);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        live_cap_reset();
    }

    /// Synthetic mod transport: a `zzzmod:item_chute` classified as a gravity
    /// duct from its declared `facing` pushes its cargo down into the
    /// `zzzmod:landing_hatch` terminal below it. No `create:` id decides either
    /// role or either hop.
    #[test]
    fn zzzmod_item_chute_transports_into_its_terminal() {
        let _g = world_guard();
        publish_synthetic_mod_registry();
        arm();
        let (wx, wy, wz) = W12;
        let chute = (wx, wy, wz);
        let hatch = (wx, wy - 1, wz);
        for c in [chute, hatch] {
            clear(c.0, c.1, c.2);
        }
        let chute_st = live_mod_state_for_name("zzzmod:item_chute", &[]).expect("chute state");
        let hatch_st =
            live_mod_state_for_name("zzzmod:landing_hatch", &[]).expect("synthetic hatch state");
        put(DimId::Overworld, chute.0, chute.1, chute.2, chute_st);
        put(DimId::Overworld, hatch.0, hatch.1, hatch.2, hatch_st);
        live_create_with(|rt| {
            assert_eq!(rt.duct_kind_at(pos_of(chute)), Some(LiveDuctKind::Chute));
            assert_eq!(rt.duct_kind_at(pos_of(hatch)), Some(LiveDuctKind::Depot));
        });

        let cobble = name_to_item("minecraft:cobblestone").expect("cobblestone item");
        assert!(live_create_duct_insert(
            DimId::Overworld,
            chute.0,
            chute.1,
            chute.2,
            cobble
        ));
        assert!(
            step_until(600, |rt| rt
                .held
                .get(&pos_of(hatch))
                .is_some_and(|h| h.items.as_slice() == [cobble])),
            "zzzmod:item_chute never delivered its cargo into the terminal below"
        );

        for c in [chute, hatch] {
            clear(c.0, c.1, c.2);
        }
        live_mod_publish_block_registry(None);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        live_cap_reset();
    }
}
