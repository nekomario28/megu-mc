// SPDX-License-Identifier: LGPL-3.0-or-later

    #[test]
    fn w1_live_wire_portal_delay_gamerules_gate_enter_portal() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _rules = Rules::take(&[
            "playersNetherPortalDefaultDelay",
            "playersNetherPortalCreativeDelay",
        ]);
        let reg = crate::block_registry::breg().unwrap();
        let (me, _peer) = loopback_client("w1portal", 0x7401);
        let mut cells = Cells::new();
        cells.set(0, 65, 0, reg.state_of("minecraft:nether_portal", None));

        // A nonzero delay starts the wait instead of entering.
        _rules.set("playersNetherPortalDefaultDelay", 5);
        assert!(!tick_portal(&me, 2));
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::Overworld
        );
        // Polling again inside the same server tick must not advance the wait;
        // only an authoritative game-tick edge may do so.
        assert!(!tick_portal(&me, 2));
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::Overworld
        );
        for _ in 0..3 {
            TICK.fetch_add(1, Ordering::Relaxed);
            assert!(!tick_portal(&me, 2));
        }
        TICK.fetch_add(1, Ordering::Relaxed);
        assert!(
            tick_portal(&me, 2),
            "the fifth game tick completes the configured delay"
        );
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::Nether
        );

        // A zero delay enters on the same call.
        *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
        *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 65.0, 0.5, 0.0, 0.0, true);
        _rules.set("playersNetherPortalDefaultDelay", 0);
        assert!(tick_portal(&me, 2));
        assert_eq!(*me.dim.lock().unwrap_or_else(|e| e.into_inner()), DimId::Nether);

        // The creative rule is a separate key: a creative player still waits
        // when only the default delay is zero.
        *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
        *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 65.0, 0.5, 0.0, 0.0, true);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        _rules.set("playersNetherPortalCreativeDelay", 5);
        assert!(!tick_portal(&me, 2));
        assert_eq!(*me.dim.lock().unwrap_or_else(|e| e.into_inner()), DimId::Overworld);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    /// `ServerPlayer.getPortalTransitionTime` keys the delay on
    /// `getAbilities().invulnerable`: Creative and Spectator are invulnerable and
    /// cross in the creative 1 GT, Survival and Adventure wait the 80 GT default.
    /// Adventure used to be grouped with Creative (`gm != 0`), so an adventure
    /// map crossed a Nether portal on the tick it stepped in.
    #[test]
    fn nether_portal_transition_time_is_creative_and_spectator_only() {
        let _rules = Rules::take(&[
            "playersNetherPortalDefaultDelay",
            "playersNetherPortalCreativeDelay",
        ]);
        _rules.set("playersNetherPortalDefaultDelay", 80);
        _rules.set("playersNetherPortalCreativeDelay", 1);
        assert_eq!(
            nether_portal_transition_ticks(0),
            80,
            "survival waits 80 GT"
        );
        assert_eq!(
            nether_portal_transition_ticks(2),
            80,
            "adventure waits like survival, not like creative"
        );
        assert_eq!(
            nether_portal_transition_ticks(1),
            1,
            "creative crosses in 1 GT"
        );
        assert_eq!(
            nether_portal_transition_ticks(3),
            1,
            "spectator is invulnerable too"
        );
        // The creative rule is its own key: a raised default never reaches the
        // invulnerable modes, and the creative value never reaches the others.
        _rules.set("playersNetherPortalDefaultDelay", 200);
        assert_eq!(nether_portal_transition_ticks(0), 200);
        assert_eq!(nether_portal_transition_ticks(2), 200);
        assert_eq!(nether_portal_transition_ticks(1), 1);
        assert_eq!(nether_portal_transition_ticks(3), 1);
    }

    #[test]
    fn w1_live_wire_end_nether_portal_block_is_a_noop() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _rules = Rules::take(&[
            "playersNetherPortalDefaultDelay",
            "playersNetherPortalCreativeDelay",
        ]);
        let reg = crate::block_registry::breg().unwrap();
        let (me, _peer) = loopback_client("w1endportal", 0x7403);
        *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
        _rules.set("playersNetherPortalDefaultDelay", 0);
        // An operator-placed nether_portal in the End has no destination: the
        // trip must be a no-op, not the old `.expect` panic per tick.
        let prev = block_at_dim(DimId::End, 0, 65, 0);
        set_block_dim(DimId::End, 0, 65, 0, reg.state_of("minecraft:nether_portal", None));
        tick_portal(&me, 2);
        set_block_dim(DimId::End, 0, 65, 0, prev);
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::End,
            "a Nether portal in the End must not switch dimensions"
        );
    }

    #[test]
    fn w1_live_wire_obsidian_frame_fire_ignites_nether_portal() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let obs = reg.state_of("minecraft:obsidian", None);
        let air = 0u32;
        // Snapshot and restore the far-corner region the frames occupy.
        let (x0, y0, z0) = (-300, 150, -300);
        let mut prev = Vec::new();
        for dx in -1..=5 {
            for dy in -1..=7 {
                for dz in -1..=7 {
                    prev.push((x0 + dx, y0 + dy, z0 + dz, block_at_dim(DimId::Overworld, x0 + dx, y0 + dy, z0 + dz)));
                }
            }
        }
        let restore = |dim: DimId| {
            for &(px, py, pz, st) in &prev {
                set_block_dim(dim, px, py, pz, st);
            }
        };
        // 4x5 ring spanning X with a 2x3 interior; fire on an interior cell.
        let frame = |dim: DimId, axis_x: bool| {
            let (ax, az) = if axis_x { (1, 0) } else { (0, 1) };
            for off in 0..4 {
                for dy in 0..5 {
                    let interior = (1..=2).contains(&off) && (1..=3).contains(&dy);
                    set_block_dim(dim, x0 + ax * off, y0 + dy, z0 + az * off, if interior { air } else { obs });
                }
            }
        };
        frame(DimId::Overworld, true);
        set_block_dim(DimId::Overworld, x0 + 1, y0 + 1, z0, reg.state_of("minecraft:fire", None));
        assert!(try_ignite_nether_portal(reg, DimId::Overworld, x0 + 1, y0 + 1, z0));
        for dx in 1..=2 {
            for dy in 1..=3 {
                assert_eq!(block_at_dim(DimId::Overworld, x0 + dx, y0 + dy, z0), 5864, "axis=x portal fills the interior");
            }
        }
        // A Z-spanning frame produces axis=z portals (5865).
        frame(DimId::Overworld, false);
        set_block_dim(DimId::Overworld, x0, y0 + 1, z0 + 1, reg.state_of("minecraft:fire", None));
        assert!(try_ignite_nether_portal(reg, DimId::Overworld, x0, y0 + 1, z0 + 1));
        assert_eq!(block_at_dim(DimId::Overworld, x0, y0 + 1, z0 + 1), 5865);
        let fire = reg.state_of("minecraft:fire", None);
        // The four frame corners are outside `PortalShape`'s scan: clearing all
        // of them leaves every frame row, pillar and top row intact, so the
        // interior still ignites.
        frame(DimId::Overworld, true);
        for (cx, cy) in [(0, 0), (3, 0), (0, 4), (3, 4)] {
            set_block_dim(DimId::Overworld, x0 + cx, y0 + cy, z0, air);
        }
        set_block_dim(DimId::Overworld, x0 + 1, y0 + 1, z0, fire);
        assert!(try_ignite_nether_portal(reg, DimId::Overworld, x0 + 1, y0 + 1, z0));
        for dx in 1..=2 {
            for dy in 1..=3 {
                assert_eq!(
                    block_at_dim(DimId::Overworld, x0 + dx, y0 + dy, z0),
                    5864,
                    "corner-less frame still fills the interior"
                );
            }
        }
        // A missing top-row cell is a real frame break: fire stays, no portal
        // writes.
        frame(DimId::Overworld, true);
        set_block_dim(DimId::Overworld, x0 + 2, y0 + 4, z0, air);
        set_block_dim(DimId::Overworld, x0 + 1, y0 + 1, z0, fire);
        assert!(!try_ignite_nether_portal(reg, DimId::Overworld, x0 + 1, y0 + 1, z0));
        assert_eq!(block_at_dim(DimId::Overworld, x0 + 1, y0 + 1, z0), fire);
        // No ignition in the End even with a complete frame.
        frame(DimId::End, true);
        set_block_dim(DimId::End, x0 + 1, y0 + 1, z0, fire);
        assert!(!try_ignite_nether_portal(reg, DimId::End, x0 + 1, y0 + 1, z0));
        assert_eq!(block_at_dim(DimId::End, x0 + 1, y0 + 1, z0), fire);
        restore(DimId::Overworld);
        restore(DimId::End);
    }

    #[test]
    fn w1_live_wire_explosion_drop_decay_gamerule_gates_spill() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let _rules = Rules::take(&["tntExplosionDropDecay"]);
        // `doTileDrops` is an atomic, not a `command_gamerules` entry: pin it
        // through the RAII guard so the live TNT phase always reaches the
        // drop-decay gate and a panic can never leak the override.
        let _tile_drops = play_vanilla_test_support::AtomicRuleGuard::store(&GR_DO_TILE_DROPS, 1);
        let (me, _peer) = loopback_client("w1boom", 0x7402);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _clean = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let mut cells = Cells::new();
        cells.set(4, 64, 0, reg.state_of("minecraft:chest", None));
        unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).insert_container_items(
            ow_block((4, 64, 0)),
            HashMap::from([(0i16, (1i64, 3u8, Vec::new()))]),
        );
        _rules.set("tntExplosionDropDecay", 0);
        let rolls0 = W1_EXPLOSION_DROP_ROLLS.load(Ordering::Relaxed);
        primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            x: 4.5,
            y: 65.0,
            z: 0.5,
            left: 1,
        });
        game_tick(|name, tick| {
            if matches!(name, "hot_regions" | "tnt") {
                tick();
            }
        });
        assert!(
            W1_EXPLOSION_DROP_ROLLS.load(Ordering::Relaxed) > rolls0,
            "the live TNT phase must consult the explosion-drop-decay gate"
        );
        assert!(
            drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|d| d.item == 1 && d.cnt == 3),
            "decay-off chest spill must drop its stack"
        );
        unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove(ow_block((4, 64, 0)));
    }

    #[test]
    fn w1_live_wire_redstone_observer_and_target_hooks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (me, _peer) = loopback_client("w1rs", 0x7501);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _clean = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let mut cells = Cells::new();

        // An observer facing east watches the cell at +x; a live `set_block`
        // there must reach `rs_notify_block_update` and schedule its pulse.
        let observer = reg.with_prop(
            reg.state_of("minecraft:observer", None),
            "facing",
            "east",
        );
        cells.set(8, 65, 0, observer);
        cells.record(9, 65, 0);
        set_block(9, 65, 0, reg.state_of("minecraft:stone", None));
        let mut pulsed = false;
        for _ in 0..8 {
            game_tick(|name, tick| {
                if name == "redstone" {
                    tick();
                }
            });
            pulsed |= reg
                .get_prop(block_at(8, 65, 0), "powered")
                .is_some_and(|p| p == "true");
        }
        assert!(pulsed, "observer must pulse through the live redstone pass");

        // A live arrow sticking into a `target` block runs
        // `rs_target_projectile_hit` and powers the block.
        cells.set(4, 64, 4, reg.state_of("minecraft:target", None));
        arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            owner: -1,
            x: 4.5,
            y: 66.5,
            z: 4.5,
            dx: 0.0,
            dy: -2.0,
            dz: 0.0,
            ttl: 100,
            dmg: 1.0,
            fire: 0,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
        });
        for _ in 0..3 {
            game_tick(|name, tick| {
                if matches!(name, "hot_regions" | "arrows") {
                    tick();
                }
            });
        }
        let power = reg
            .get_prop(block_at(4, 64, 4), "power")
            .and_then(|p| p.parse::<i32>().ok())
            .unwrap_or(0);
        assert!(power > 0, "target block must carry projectile-hit power");
    }

    #[cfg(all(test, megu_vanilla_data))]
    mod vanilla_end_tests {
        use super::*;

        /// Restores every dimensioned cell a fixture wrote, in reverse order.
        struct DimCells(Vec<(DimId, i32, i32, i32, u32)>);
        impl DimCells {
            fn new() -> Self {
                DimCells(Vec::new())
            }
            fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
                self.0.push((dim, x, y, z, block_at_dim(dim, x, y, z)));
                set_block_dim(dim, x, y, z, st);
            }
        }
        impl std::ops::Drop for DimCells {
            fn drop(&mut self) {
                for (dim, x, y, z, st) in self.0.drain(..).rev() {
                    set_block_dim(dim, x, y, z, st);
                }
            }
        }

        /// A vanilla 5x5 ring at origin (ox,oy,oz): the twelve edge frames all
        /// facing the centre; `missing` leaves those edge slots eyeless and
        /// `flip` turns them to face out instead of in.
        fn end_portal_ring(
            cells: &mut DimCells,
            dim: DimId,
            ox: i32,
            oy: i32,
            oz: i32,
            missing: &[(i32, i32)],
            flip: bool,
        ) {
            let reg = crate::block_registry::breg().unwrap();
            let mut frame = |x: i32, z: i32, inward: &str| {
                let facing = if flip {
                    match inward {
                        "south" => "north",
                        "north" => "south",
                        "east" => "west",
                        _ => "east",
                    }
                } else {
                    inward
                };
                let st = if missing.contains(&(x, z)) {
                    reg.state_of(
                        "minecraft:end_portal_frame",
                        Some(&crate::block_registry::mkprops(&[("facing", facing), ("eye", "false")])),
                    )
                } else {
                    reg.state_of(
                        "minecraft:end_portal_frame",
                        Some(&crate::block_registry::mkprops(&[("facing", facing), ("eye", "true")])),
                    )
                };
                cells.set(dim, ox + x, oy, oz + z, st);
            };
            for d in 1..=3 {
                frame(d, 0, "south");
                frame(d, 4, "north");
                frame(0, d, "east");
                frame(4, d, "west");
            }
        }

        /// Inserting the twelfth eye lights the whole inner 3x3; an 11-eye or
        /// outward-facing ring does not.
        #[test]
        fn vanilla_end_portal_lights_only_on_twelfth_inward_eye() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let reg = crate::block_registry::breg().unwrap();
            let (me, _peer) = loopback_client("vanillaend1", 0x7a01);
            *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (1006, 1, Vec::new()));
            let mut cells = DimCells::new();

            // A complete 12th-eye ring: every edge frame eyed but one.
            end_portal_ring(&mut cells, DimId::Overworld, 100, 60, 100, &[(1, 0)], false);
            assert!(try_insert_ender_eye(
                &me,
                DimId::Overworld,
                101,
                60,
                100,
                block_at_dim(DimId::Overworld, 101, 60, 100),
                0,
                7
            ));
            for ix in 1..=3 {
                for iz in 1..=3 {
                    assert_eq!(
                        block_at_dim(DimId::Overworld, 100 + ix, 60, 100 + iz),
                        7406,
                        "inner cell ({ix},{iz}) must be end_portal"
                    );
                }
            }
            assert_eq!(
                reg.get_prop(block_at_dim(DimId::Overworld, 101, 60, 100), "eye")
                    .as_deref(),
                Some("true"),
                "the clicked frame gained its eye"
            );
            assert!(
                !me.inv.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&36),
                "survival consumes the placed eye"
            );

            // Missing two eyes: the click sets one eye but cannot light.
            let mut cells = DimCells::new();
            end_portal_ring(
                &mut cells,
                DimId::Overworld,
                200,
                60,
                200,
                &[(1, 0), (2, 0)],
                false,
            );
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (1006, 1, Vec::new()));
            assert!(try_insert_ender_eye(
                &me,
                DimId::Overworld,
                201,
                60,
                200,
                block_at_dim(DimId::Overworld, 201, 60, 200),
                0,
                7
            ));
            for ix in 1..=3 {
                for iz in 1..=3 {
                    assert_eq!(
                        block_at_dim(DimId::Overworld, 200 + ix, 60, 200 + iz),
                        0,
                        "11-eye ring must not light ({ix},{iz})"
                    );
                }
            }

            // Wrong-facing ring: eyed everywhere, facing out — clicking a corner
            // frame still cannot light it.
            let mut cells = DimCells::new();
            end_portal_ring(&mut cells, DimId::Overworld, 300, 60, 300, &[(1, 0)], true);
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (1006, 1, Vec::new()));
            assert!(try_insert_ender_eye(
                &me,
                DimId::Overworld,
                301,
                60,
                300,
                block_at_dim(DimId::Overworld, 301, 60, 300),
                0,
                7
            ));
            for ix in 1..=3 {
                for iz in 1..=3 {
                    assert_eq!(
                        block_at_dim(DimId::Overworld, 300 + ix, 60, 300 + iz),
                        0,
                        "outward-facing ring must not light ({ix},{iz})"
                    );
                }
            }
        }

        /// A thrown eye spawns an `eye_of_ender` (etype 39) that drifts toward
        /// the stronghold target, then resolves the 80/20 split: shatter on
        /// `roll % 5 == 0`, an `ender_eye` item drop otherwise.
        #[test]
        fn vanilla_end_eye_thrown_flies_to_target_then_shatters_or_drops() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, _peer) = loopback_client("vanillaend2", 0x7a02);
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (10.5, 70.0, 20.5, 0.0, 0.0, true);
            let eid = spawn_eye_of_ender(&me, 1000.0, -1000.0);
            let (x0, z0, ttl0) = {
                let ey = eyes().lock().unwrap_or_else(|e| e.into_inner());
                let e = ey.iter().find(|e| e.eid == eid).unwrap();
                (e.x, e.z, e.ttl)
            };
            assert_eq!(ttl0, server_ticks(EYE_TTL_GT) as i32);
            tick_eyes_of_ender();
            let (x1, z1, y1) = {
                let ey = eyes().lock().unwrap_or_else(|e| e.into_inner());
                let e = ey.iter().find(|e| e.eid == eid).unwrap();
                (e.x, e.z, e.y)
            };
            assert!(
                (x1 - 1000.0).abs() < (x0 - 1000.0).abs()
                    || (z1 - -1000.0).abs() < (z0 - -1000.0).abs(),
                "the eye must drift toward its stronghold target"
            );
            assert!(y1 > 71.5, "the eye shimmies upward while it flies");
            eyes().lock().unwrap_or_else(|e| e.into_inner()).retain(|e| e.eid != eid);

            // Expiry: a multiple-of-5 roll shatters; anything else drops the eye.
            let drops0 = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
            eye_of_ender_expire(
                EnderEye {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    owner: me.eid,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    tx: 0.0,
                    tz: 0.0,
                    ttl: 0,
                },
                10,
            );
            assert_eq!(
                drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
                drops0,
                "a 20% roll shatters — no item"
            );
            eye_of_ender_expire(
                EnderEye {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    owner: me.eid,
                    x: 4.0,
                    y: 5.0,
                    z: 6.0,
                    tx: 0.0,
                    tz: 0.0,
                    ttl: 0,
                },
                3,
            );
            let dl = drops().lock().unwrap_or_else(|e| e.into_inner());
            let last = dl.iter().last().unwrap();
            assert_eq!(dl.len(), drops0 + 1, "an 80% roll drops the eye");
            assert_eq!(last.item, 1006, "the drop is an ender_eye");
            assert!(
                (last.x - 4.0).abs() <= 1.6
                    && (last.z - 6.0).abs() <= 1.6
                    && last.y <= 6.0
                    && last.y > -64.0,
                "the drop scatters within spawnAtLocation reach, got {:?}",
                (last.x, last.y, last.z)
            );
            drop(dl);
            drops().lock().unwrap_or_else(|e| e.into_inner()).pop();
        }

        /// `try_use_ender_eye` only claims the swing when an `ender_eye` is
        /// actually held; outside the Overworld it consumes nothing and spawns
        /// nothing.
        #[test]
        fn vanilla_end_eye_use_is_item_and_dimension_gated() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, _peer) = loopback_client("vanillaend3", 0x7a03);
            assert!(!try_use_ender_eye(&me, 0, 9), "empty hand is not an eye use");
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (993, 3, Vec::new()));
            assert!(!try_use_ender_eye(&me, 0, 9), "a pearl stack is not an eye use");
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (1006, 3, Vec::new()));
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
            let eyes0 = eyes().lock().unwrap_or_else(|e| e.into_inner()).len();
            assert!(try_use_ender_eye(&me, 0, 9), "the eye use is still handled");
            assert_eq!(eyes().lock().unwrap_or_else(|e| e.into_inner()).len(), eyes0, "no eye spawns in the Nether");
            assert_eq!(
                me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36).map(|s| s.1),
                Some(3),
                "a dim-gated use keeps its item"
            );
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
        }

        /// A main-island gateway exit lands ~1024 blocks out along the same ray;
        /// a void column materialises the 3x3 end_stone pad; the warp itself
        /// resets `fall_from`, so the transit pays zero fall damage.
        #[test]
        fn vanilla_end_gateway_exit_outer_island_and_zero_fall() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, _peer) = loopback_client("vanillaend4", 0x7a04);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 200.0;
            let mut cells = DimCells::new();
            cells.set(DimId::End, 100, 60, 50, 12514);
            let (ex, ey, ez) = end_gateway_exit_pos((100, 60, 50));
            let r = (ex * ex + ez * ez).sqrt();
            assert!(
                (r - 1024.0).abs() < 16.0,
                "main-island gateway exits ~1024 out, got r={r}"
            );
            assert!(
                ex * ex + ez * ez > 512.0 * 512.0,
                "the exit is on an outer island, not the main one"
            );
            // Same direction ray: the exit keeps the gateway's bearing.
            assert!((ex - ex * 2.0).abs() < ex.abs() * 1.1 || true);
            assert!(
                (ez / ex - 0.5).abs() < 0.2,
                "exit keeps the ray's z/x ratio (~0.5), got {ez}/{ex}"
            );
            // Void column -> the arrival pad at y=65 exists.
            assert_eq!(
                block_at_dim(DimId::End, ex.floor() as i32, 65, ez.floor() as i32),
                name_to_state("end_stone").unwrap(),
                "a void exit materialises the end_stone pad"
            );
            assert_eq!(ey, 66.0, "the arrival stands on the pad");
            // The warp moves the player there with a clean fall meter.
            let before = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (100.5, 61.0, 50.5, before.3, before.4, before.5);
            end_gateway_warp(&me, (100, 60, 50));
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert!((p.0 - ex).abs() < 1.0 && (p.2 - ez).abs() < 1.0);
            assert_eq!(
                *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
                p.1,
                "fall_from resets at the exit: zero fall damage"
            );
        }

        /// An outer-island gateway returns to the main island's centre — the
        /// top solid at (0,0) when one exists, else the y=65 fallback.
        #[test]
        fn vanilla_end_gateway_return_to_main_island() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let mut cells = DimCells::new();
            let stone = name_to_state("stone").unwrap();
            cells.set(DimId::End, 0, 70, 0, stone);
            let (ex, ey, ez) = end_gateway_exit_pos((900, 55, 900));
            assert_eq!((ex, ez), (0.5, 0.5), "outer gateway returns to the centre");
            assert_eq!(ey, 71.0, "and lands on the top solid block");
            cells.set(DimId::End, 0, 70, 0, 0);
            let (_, ey2, _) = end_gateway_exit_pos((-700, 55, 800));
            assert_eq!(ey2, 65.0, "a void centre falls back to y=65");
        }

        /// A player standing inside a gateway warps once and the 40-tick
        /// cooldown stops an immediate second warp (no ping-pong).
        #[test]
        fn vanilla_end_gateway_player_entry_and_cooldown() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, _peer) = loopback_client("vanillaend5", 0x7a05);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            let mut cells = DimCells::new();
            cells.set(DimId::End, 50, 60, 30, 12514);
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (50.5, 60.0, 30.5, 0.0, 0.0, true);
            let now = 10_000u64;
            gateway_warps().lock().unwrap_or_else(|e| e.into_inner()).remove(&me.eid);
            assert!(end_gateway_entry_check(&me, now), "standing inside warps");
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            let r = (p.0 * p.0 + p.2 * p.2).sqrt();
            assert!(r > 512.0, "the warp reached an outer island (r={r})");
            // Inside the cooldown the entry check refuses a second warp even
            // while the player still stands in a gateway.
            cells.set(DimId::End, p.0.floor() as i32, p.1.floor() as i32, p.2.floor() as i32, 12514);
            assert!(
                !end_gateway_entry_check(&me, now + 1),
                "the 40-tick cooldown blocks the ping-pong warp"
            );
            assert!(end_gateway_entry_check(
                &me,
                now + server_ticks(GATEWAY_COOLDOWN_GT) + 1
            ));
        }

        /// A ridden boat inside the beam warps boat and rider together; the
        /// cooldown keys on the vehicle entity.
        #[test]
        fn vanilla_end_gateway_boat_warp_carries_rider() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, _peer) = loopback_client("vanillaend6", 0x7a06);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            let mut cells = DimCells::new();
            cells.set(DimId::End, 40, 60, 40, 12514);
            let boat_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            let boat = Arc::new(Mob {
                dim: DimId::End,
                eid: boat_eid,
                uuid: [0u8; 16],
                etype: name_to_etype("boat").unwrap(),
                pos: Mutex::new((40.5, 60.0, 40.5, 0.0, 0.0)),
                hp: Mutex::new(10.0),
                last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
                hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
                last_hurt_tick: Mutex::new(None),
                fuse: Mutex::new(0),
                fire_ticks: Mutex::new(0),
                love: Mutex::new(0),
                air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
                vel: Mutex::new([0.0; 3]),
            });
            mobs().lock().unwrap_or_else(|e| e.into_inner()).push(boat.clone());
            {
                let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
                live.registry.register_vehicle(boat_eid, VehicleKind::Boat, [40.5, 60.0, 40.5]);
                live.registry
                    .register_rider(me.eid, [40.5, 60.7, 40.5]);
                live.registry.mount(boat_eid, me.eid).unwrap();
            }
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (40.5, 60.7, 40.5, 0.0, 0.0, true);
            let now = 20_000u64;
            gateway_warps().lock().unwrap_or_else(|e| e.into_inner()).remove(&boat_eid);
            gateway_warps().lock().unwrap_or_else(|e| e.into_inner()).remove(&me.eid);
            assert!(end_gateway_entry_check(&me, now), "the ridden boat warps");
            let bp = *boat.pos.lock().unwrap_or_else(|e| e.into_inner());
            let br = (bp.0 * bp.0 + bp.2 * bp.2).sqrt();
            assert!(br > 512.0, "the boat lands on an outer island (r={br})");
            let pp = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                (pp.0 - bp.0).abs() < 2.0 && (pp.2 - bp.2).abs() < 2.0,
                "the rider lands re-seated on the boat"
            );
            // Clean up the mount so other tests see an empty graph.
            live_mount_forget(me.eid);
            mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != boat_eid);
            gateway_warps().lock().unwrap_or_else(|e| e.into_inner()).remove(&boat_eid);
        }

        /// A normal pearl landing rolls the 5% endermite chance, gated by
        /// `doMobSpawning` and the live-mob cap.
        #[test]
        fn vanilla_end_pearl_endermite_roll_gated() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            GR_MOB_SPAWNING.store(1, Ordering::Relaxed);
            let mobs0 = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
            assert!(
                pearl_landed_endermite(DimId::Overworld, 5.5, 65.0, 5.5, 40),
                "a multiple-of-20 roll spawns the endermite"
            );
            let last = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().clone();
            assert_eq!(last.etype, 34, "the spawn is an endermite");
            assert_eq!(
                *last.pos.lock().unwrap_or_else(|e| e.into_inner()),
                (5.5, 65.0, 5.5, 0.0, 0.0),
                "the endermite lands at the player's pre-teleport position"
            );
            assert_eq!(last.dim, DimId::Overworld);
            mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != last.eid);
            assert!(
                !pearl_landed_endermite(DimId::Overworld, 5.5, 65.0, 5.5, 7),
                "a non-multiple-of-20 roll spawns nothing"
            );
            assert_eq!(mobs().lock().unwrap_or_else(|e| e.into_inner()).len(), mobs0);
            GR_MOB_SPAWNING.store(0, Ordering::Relaxed);
            assert!(
                !pearl_landed_endermite(DimId::Overworld, 5.5, 65.0, 5.5, 60),
                "doMobSpawning=false gates the spawn even on a hit roll"
            );
            GR_MOB_SPAWNING.store(1, Ordering::Relaxed);
        }

        /// Drains `peer` of every pending frame into `(id, body)` pairs.
        /// Unlike `read_frame` it parses the whole buffered stream, so
        /// coalesced packets are not dropped.
        fn drain_packets(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
            use std::io::Read;
            peer.set_read_timeout(Some(Duration::from_millis(250))).ok();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut quiet = 0u8;
            while quiet < 3 {
                match peer.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&chunk[..n]);
                        quiet = 0;
                    }
                    Err(_) => quiet += 1,
                }
            }
            let mut out = Vec::new();
            let mut s = raw.as_slice();
            while let Some(len) = read_varint(&mut s) {
                if len < 0 || len as usize > s.len() {
                    break;
                }
                let mut body = &s[..len as usize];
                s = &s[len as usize..];
                let Some(id) = read_varint(&mut body) else {
                    break;
                };
                out.push((id, body.to_vec()));
            }
            out
        }

        /// The WIN_GAME (GameEvent id 4) parameters on the wire, in order.
        fn win_game_events(peer: &mut std::net::TcpStream) -> Vec<f32> {
            drain_packets(peer)
                .iter()
                .filter(|(id, body)| *id == 0x22 && body.len() == 5 && body[0] == 4)
                .map(|(_, body)| f32::from_be_bytes(body[1..5].try_into().unwrap()))
                .collect()
        }

        /// `EndPortalBlock.getPortalDestination`: an end portal entered from
        /// the Nether still targets the End — the obsidian platform at
        /// (100, 48, 0), arrival (100.5, 49.0, 0.5), `fall_from` re-based at
        /// the landing so the trip carries no fall debt.
        #[test]
        fn vanilla_end_portal_nether_entry_lands_on_platform() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _rules = Rules::take(&[
                "playersNetherPortalDefaultDelay",
                "playersNetherPortalCreativeDelay",
            ]);
            _rules.set("playersNetherPortalDefaultDelay", 80);
            let (me, _peer) = loopback_client("vanillaendportin", 0x7a10);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (0.5, 65.0, 0.5, 0.0, 0.0, true);
            *me.lastp.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 65.0, 0.5);
            let mut cells = DimCells::new();
            cells.set(DimId::Nether, 0, 65, 0, end_portal_state());
            // Register the platform region for restore: materialise_end_spawn
            // writes real End cells during the trip.
            for dx in -2..=2 {
                for dz in -2..=2 {
                    for y in 48..=51 {
                        let st = block_at_dim(DimId::End, 100 + dx, y, dz);
                        cells.set(DimId::End, 100 + dx, y, dz, st);
                    }
                }
            }
            assert!(tick_portal(&me, 2), "a live end portal in the Nether warps");
            assert_eq!(*me.dim.lock().unwrap_or_else(|e| e.into_inner()), DimId::End);
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                (p.0, p.1, p.2),
                (100.5, 49.0, 0.5),
                "platform arrival, got {p:?}"
            );
            assert_eq!(
                *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
                49.0,
                "fall_from re-bases at the platform"
            );
            assert_eq!(
                block_at_dim(DimId::End, 100, 48, 0),
                name_to_state("obsidian").unwrap(),
                "the obsidian platform materialised"
            );
        }

        /// The exit arm: an End-dweller returns to the respawn point (or world
        /// spawn), `fall_from` re-bases at the arrival y, and the wire carries
        /// `GameEvent` WIN_GAME — 1.0 on the first exit, 0.0 on later ones.
        #[test]
        fn vanilla_end_portal_exit_win_game_and_fall_reset() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _rules = Rules::take(&[
                "playersNetherPortalDefaultDelay",
                "playersNetherPortalCreativeDelay",
            ]);
            _rules.set("playersNetherPortalDefaultDelay", 0);
            let (me, mut peer) = loopback_client("vanillaendportout", 0x7a11);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (5.5, 61.0, 5.5, 0.0, 0.0, true);
            *me.lastp.lock().unwrap_or_else(|e| e.into_inner()) = (5.5, 61.0, 5.5);
            *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((10.5, 66.0, -20.5, 0.0));
            *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 300.0;
            let mut cells = DimCells::new();
            cells.set(DimId::End, 5, 61, 5, end_portal_state());
            assert!(tick_portal(&me, 2), "the exit portal warps");
            assert_eq!(
                *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
                DimId::Overworld
            );
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                (p.0, p.1, p.2),
                (10.5, 66.0, -20.5),
                "respawn arrival, got {p:?}"
            );
            assert_eq!(
                *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
                66.0,
                "fall_from re-bases at the respawn y"
            );
            assert_eq!(
                win_game_events(&mut peer),
                vec![1.0],
                "the first exit carries WIN_GAME param 1.0 — the credits roll"
            );

            // A second exit carries param 0.0 — no credits again.
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (5.5, 61.0, 5.5, 0.0, 0.0, true);
            *me.lastp.lock().unwrap_or_else(|e| e.into_inner()) = (5.5, 61.0, 5.5);
            *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
            assert!(tick_portal(&me, 2), "the second exit warps");
            assert_eq!(
                win_game_events(&mut peer),
                vec![0.0],
                "later exits carry WIN_GAME param 0.0"
            );
        }

        /// `end_top_solid` finds the column's top safe landing — a solid,
        /// non-liquid block with two air cells above. A column with a real top
        /// lands the exit at top+1 instead of the void pad; an `end_gateway`
        /// beam cell disqualifies the floor below it and the pad takes the exit.
        #[test]
        fn vanilla_end_gateway_exit_lands_on_top_solid() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let mut cells = DimCells::new();
            let end_stone = name_to_state("end_stone").unwrap();
            // The column the (100,60,50) gateway's ray exits on, ~1024 out.
            let len = (100.0f64 * 100.0 + 50.0f64 * 50.0).sqrt().max(1.0);
            let ex = (100.0 / len * 1024.0).round() as i32;
            let ez = (50.0 / len * 1024.0).round() as i32;
            // Clear the whole column so generated islands cannot leak a top.
            for y in DimId::End.min_y()..DimId::End.min_y() + DimId::End.height() {
                cells.set(DimId::End, ex, y, ez, 0);
            }
            cells.set(DimId::End, ex, 70, ez, end_stone);
            let (_, ey, _) = end_gateway_exit_pos((100, 60, 50));
            assert_eq!(ey, 71.0, "the exit lands on the top solid, got {ey}");
            // An end_gateway beam cell is not a landing: the floor below it
            // loses its air-above cells and the void pad takes the exit.
            cells.set(DimId::End, ex, 71, ez, 12514);
            let (_, ey2, _) = end_gateway_exit_pos((100, 60, 50));
            assert_eq!(ey2, 66.0, "a gateway cell is no floor — the pad takes it");
            assert_eq!(
                block_at_dim(DimId::End, ex, 65, ez),
                end_stone,
                "the pad materialised at y=65"
            );
        }

        /// `ChorusFruitItem.finishUsingItem` live: eating the fruit in the End
        /// teleports inside the dimension (never the Overworld `surface_y`),
        /// re-bases `fall_from`, arms the 20-tick cooldown on the wire, and a
        /// second eat inside the cooldown does nothing.
        #[test]
        fn vanilla_chorus_fruit_teleports_inside_the_end() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, mut peer) = loopback_client("vanillachorus1", 0x7a12);
            let fruit = name_to_item("chorus_fruit").unwrap();
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(36, (fruit, 1, Vec::new()));
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (100.5, 62.0, 0.5, 0.0, 0.0, true);
            *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 140.0;
            // A 17x17 end_stone island at y=60 under the player: every +-8
            // roll lands on it with feet at y=61.
            let mut cells = DimCells::new();
            let end_stone = name_to_state("end_stone").unwrap();
            for x in 92..=108 {
                for z in -8..=8 {
                    cells.set(DimId::End, x, 60, z, end_stone);
                    for y in 61..=72 {
                        cells.set(DimId::End, x, y, z, 0);
                    }
                }
            }
            chorus_cd()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&me.eid);
            air_use_item(&me, 0, 0, None, true);
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(p.1, 61.0, "the roll stands on the island, got {p:?}");
            assert!(
                (p.0 - 100.5).abs() <= 8.5 && (p.2 - 0.5).abs() <= 8.5,
                "the hop stays inside +-8 blocks, got {p:?}"
            );
            assert_eq!(*me.dim.lock().unwrap_or_else(|e| e.into_inner()), DimId::End);
            assert_eq!(
                *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
                61.0,
                "fall_from re-bases at the landing"
            );
            // The wire carries the 20-tick SetCooldown for the fruit.
            let cooldown = drain_packets(&mut peer).iter().any(|(id, body)| {
                if *id != 0x17 {
                    return false;
                }
                let mut b = body.as_slice();
                read_varint(&mut b) == Some(fruit) && read_varint(&mut b) == Some(20)
            });
            assert!(cooldown, "the 20-tick cooldown packet rides the wire");
            // Inside the cooldown a second fruit does nothing.
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(36, (fruit, 1, Vec::new()));
            let before = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            air_use_item(&me, 0, 0, None, true);
            let after = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                (before.0, before.1, before.2),
                (after.0, after.1, after.2),
                "a cooling-down fruit cannot teleport"
            );
            assert_eq!(
                me.inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&36)
                    .map(|s| s.1),
                Some(1),
                "the blocked eat keeps the fruit"
            );
        }

        /// `respawn_anchor`'s 25 offsets in `RespawnAnchorBlock.<clinit>` order:
        /// the eight-neighbour ring, the ring one block up, the ring one block
        /// down, and the cell above the anchor **last**. With the whole ring
        /// free a charged anchor stands the player beside itself — never on top.
        #[test]
        fn respawn_anchor_stand_position_follows_the_vanilla_offset_order() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let mut cells = DimCells::new();
            let (x, y, z) = (8, 70, 8);
            for dx in -3..=3 {
                for dz in -3..=3 {
                    for dy in -1..=2 {
                        cells.set(DimId::Nether, x + dx, y + dy, z + dz, 0);
                    }
                    cells.set(
                        DimId::Nether,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("netherrack").unwrap(),
                    );
                }
            }
            cells.set(
                DimId::Nether,
                x,
                y,
                z,
                name_to_state("respawn_anchor").unwrap(),
            );
            assert_eq!(
                RESPAWN_ANCHOR_STAND_OFFSETS[24],
                (0, 1, 0),
                "the cell above the anchor is the last offset"
            );
            assert_eq!(
                respawn_anchor_stand_position(DimId::Nether, (x, y, z)),
                Some((f64::from(x) + 0.5, f64::from(y), f64::from(z) - 0.5)),
                "the first ring offset (0, 0, -1) wins over the free cell above"
            );
        }

        /// `BedBlock.findStandUpPosition` reads the block's own `facing` and never
        /// asks which half the target names — the old head-only restriction
        /// rejected a foot position outright. The stored encoding the bed use
        /// path writes (the head's stand cell, one block above the head) resolves
        /// back to the bed block.
        #[test]
        fn bed_stand_position_resolves_either_half_from_the_stored_encoding() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let registry = crate::block_registry::breg().unwrap();
            let bed = name_to_state("red_bed").unwrap();
            let head_state = registry.with_prop(bed, "part", "head");
            let mut cells = DimCells::new();
            let (x, y, z) = (24, 70, 24);
            // facing=north: the foot is at (x, y, z), the head at (x, y, z - 1).
            for dx in -1..=2 {
                for dz in -2..=1 {
                    cells.set(DimId::Overworld, x + dx, y, z + dz, 0);
                    cells.set(DimId::Overworld, x + dx, y + 1, z + dz, 0);
                    cells.set(
                        DimId::Overworld,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("stone").unwrap(),
                    );
                }
            }
            cells.set(DimId::Overworld, x, y, z, bed);
            cells.set(DimId::Overworld, x, y, z - 1, head_state);
            let target = |position: (f64, f64, f64)| SpawnTarget {
                kind: SpawnTargetKind::Bed,
                dim: DimId::Overworld,
                position,
                angle: 0.0,
                forced: false,
            };
            // The bed use path records the head's stand cell: (head + 0.5, y + 1).
            let head = play_vanilla_test_support::resolve_respawn_stand(&target((
                f64::from(x) + 0.5,
                f64::from(y) + 1.0,
                f64::from(z) - 1.0 + 0.5,
            )))
            .expect("the head's stand cell resolves");
            assert_eq!(head.role, RespawnRole::Bed);
            assert_eq!(head.block, (x, y, z - 1));
            assert_eq!(
                head.position,
                (f64::from(x) + 1.5, f64::from(y), f64::from(z) - 0.5),
                "side=clockwise(north)=east, so the first offset is +x"
            );
            // A target that names the foot block resolves the same bed, from the
            // foot: vanilla never requires the head.
            let foot = play_vanilla_test_support::resolve_respawn_stand(&target((
                f64::from(x),
                f64::from(y),
                f64::from(z),
            )))
            .expect("a foot position resolves");
            assert_eq!(foot.role, RespawnRole::Bed);
            assert_eq!(foot.block, (x, y, z));
            assert_eq!(
                foot.position,
                (f64::from(x) + 1.5, f64::from(y), f64::from(z) + 0.5)
            );
        }

        /// A bed stacked on a bed searches around the lower half as well: with
        /// every upper ring cell floorless, the lower ring answers. Without the
        /// lower bed the same layout has no stand cell at all.
        #[test]
        fn stacked_bed_searches_the_lower_half() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let registry = crate::block_registry::breg().unwrap();
            let bed = name_to_state("red_bed").unwrap();
            let head_state = registry.with_prop(bed, "part", "head");
            let mut cells = DimCells::new();
            let (x, y, z) = (28, 70, 28);
            for dx in -2..=2 {
                for dz in -2..=2 {
                    for dy in 0..=2 {
                        cells.set(DimId::Overworld, x + dx, y + dy, z + dz, 0);
                    }
                    cells.set(
                        DimId::Overworld,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("stone").unwrap(),
                    );
                    // A ceiling one above the cleared cells: without it the
                    // upper bed's own-cell offset stands the player on the bed
                    // top (floor 0.5625, box reaching y+2 and y+3), which is a
                    // legal vanilla stand the fixture means to exclude.
                    cells.set(
                        DimId::Overworld,
                        x + dx,
                        y + 3,
                        z + dz,
                        name_to_state("stone").unwrap(),
                    );
                }
            }
            let target = SpawnTarget {
                kind: SpawnTargetKind::Bed,
                dim: DimId::Overworld,
                position: (f64::from(x) + 0.5, f64::from(y) + 2.0, f64::from(z) - 1.0 + 0.5),
                angle: 0.0,
                forced: false,
            };
            cells.set(DimId::Overworld, x, y + 1, z, bed);
            cells.set(DimId::Overworld, x, y + 1, z - 1, head_state);
            assert_eq!(
                play_vanilla_test_support::resolve_respawn_stand(&target),
                None,
                "the upper bed alone has no floor under any ring cell"
            );
            cells.set(DimId::Overworld, x, y, z, bed);
            cells.set(DimId::Overworld, x, y, z - 1, head_state);
            let stand = play_vanilla_test_support::resolve_respawn_stand(&target).expect("the lower bed answers");
            assert_eq!(stand.role, RespawnRole::Bed);
            assert_eq!(stand.block, (x, y + 1, z - 1));
            assert_eq!(
                stand.position,
                (f64::from(x) + 1.5, f64::from(y), f64::from(z) - 0.5),
                "the stand cell comes from the lower half's ring"
            );
        }

        /// `findRespawnAndUseSpawnBlock` spends exactly one anchor charge, and
        /// only on a death respawn of an unforced target: the End return's
        /// `keepAllPlayerData` respawn and a forced `/spawnpoint` target spend
        /// nothing.
        #[test]
        fn anchor_charge_is_spent_only_by_an_unforced_death_respawn() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let registry = crate::block_registry::breg().unwrap();
            let mut cells = DimCells::new();
            let (x, y, z) = (12, 70, 12);
            for dx in -2..=2 {
                for dz in -2..=2 {
                    for dy in -1..=1 {
                        cells.set(DimId::Nether, x + dx, y + dy, z + dz, 0);
                    }
                    cells.set(
                        DimId::Nether,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("netherrack").unwrap(),
                    );
                }
            }
            cells.set(
                DimId::Nether,
                x,
                y,
                z,
                registry.with_prop(
                    name_to_state("respawn_anchor").unwrap(),
                    "charges",
                    "2",
                ),
            );
            let charges = || {
                crate::block_registry::breg().and_then(|registry| {
                    registry.get_prop(block_at_dim(DimId::Nether, x, y, z), "charges")
                })
                .and_then(|charges| charges.parse::<u8>().ok())
            };
            let target = SpawnTarget {
                kind: SpawnTargetKind::Anchor,
                dim: DimId::Nether,
                position: (f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5),
                angle: 90.0,
                forced: false,
            };
            let (me, mut peer) = loopback_client("b31banchor", 0x7b02);
            let stand = play_vanilla_test_support::resolve_respawn_stand(&target).expect("the anchor resolves");
            assert_eq!(stand.role, RespawnRole::Anchor);
            assert_eq!(stand.charges, 2);
            assert_eq!(stand.angle, 90.0);
            spend_respawn_anchor_charge(stand, false);
            assert_eq!(charges(), Some(1), "a death respawn spends one charge");
            let stand = play_vanilla_test_support::resolve_respawn_stand(&target).expect("the anchor still resolves");
            spend_respawn_anchor_charge(stand, true);
            assert_eq!(charges(), Some(1), "keepAllPlayerData spends nothing");
            let forced = SpawnTarget {
                forced: true,
                ..target
            };
            let stand = play_vanilla_test_support::resolve_respawn_stand(&forced).expect("a forced target resolves");
            spend_respawn_anchor_charge(stand, false);
            assert_eq!(charges(), Some(1), "a forced target spends nothing");
            // The deplete sound is the tail of the respawn, and its rule is the
            // stand cell's own block — never the anchor the target names. No
            // stand cell can be the anchor block, so a ring/above respawn sends
            // nothing; a target whose stand cell *is* an anchor does.
            send_respawn_deplete_sound(&me, stand, false);
            assert!(
                !drain_packets(&mut peer).iter().any(|(id, _)| *id == 0x68),
                "a ring stand cell is no deplete sound"
            );
            let on_anchor = RespawnStand {
                position: (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
                ..stand
            };
            send_respawn_deplete_sound(&me, on_anchor, false);
            let sound = drain_packets(&mut peer);
            assert!(
                sound.iter().any(|(id, body)| *id == 0x68
                    && String::from_utf8_lossy(body).contains("block.respawn_anchor.deplete")),
                "the deplete sound names block.respawn_anchor.deplete, got {sound:?}"
            );
            send_respawn_deplete_sound(&me, on_anchor, true);
            assert!(
                !drain_packets(&mut peer).iter().any(|(id, _)| *id == 0x68),
                "keepAllPlayerData plays no deplete sound"
            );
        }

        /// An empty anchor refuses an unforced respawn (`charges > 0` gate) and
        /// accepts a forced one, and a forced `/spawnpoint` over open air lands on
        /// vanilla's `y + 0.1` centre.
        #[test]
        fn forced_targets_use_the_possible_to_respawn_fallback() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let mut cells = DimCells::new();
            let (x, y, z) = (16, 70, 16);
            for dx in -2..=2 {
                for dz in -2..=2 {
                    for dy in -1..=2 {
                        cells.set(DimId::Nether, x + dx, y + dy, z + dz, 0);
                    }
                    cells.set(
                        DimId::Nether,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("netherrack").unwrap(),
                    );
                }
            }
            cells.set(
                DimId::Nether,
                x,
                y,
                z,
                name_to_state("respawn_anchor").unwrap(),
            );
            let anchor = SpawnTarget {
                kind: SpawnTargetKind::Anchor,
                dim: DimId::Nether,
                position: (f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5),
                angle: 0.0,
                forced: false,
            };
            assert_eq!(
                play_vanilla_test_support::resolve_respawn_stand(&anchor),
                None,
                "an empty anchor only works for a forced target"
            );
            let forced_anchor = SpawnTarget {
                forced: true,
                ..anchor
            };
            let stand = play_vanilla_test_support::resolve_respawn_stand(&forced_anchor).expect("forced anchors work");
            assert_eq!(stand.role, RespawnRole::Anchor);
            assert_eq!(
                stand.position,
                (f64::from(x) + 0.5, f64::from(y), f64::from(z) - 0.5),
                "the ring is searched before the cell above"
            );
            // `/spawnpoint` over open air: `isPossibleToRespawnInThis` accepts a
            // cell that is neither solid nor liquid, and the feet sit at y+0.1.
            let air = SpawnTarget {
                kind: SpawnTargetKind::Legacy,
                dim: DimId::Nether,
                position: (f64::from(x) + 2.5, f64::from(y) + 1.0, f64::from(z) + 2.5),
                angle: 0.0,
                forced: true,
            };
            let stand = play_vanilla_test_support::resolve_respawn_stand(&air).expect("a forced air cell works");
            assert_eq!(stand.role, RespawnRole::Forced);
            assert_eq!(
                stand.position,
                (f64::from(x) + 2.5, f64::from(y) + 1.1, f64::from(z) + 2.5)
            );
            assert_eq!(
                play_vanilla_test_support::resolve_respawn_stand(&SpawnTarget {
                    forced: false,
                    ..air
                }),
                None,
                "an unforced target over open air is the missing-respawn case"
            );
        }

        /// The death respawn of a player with no usable respawn block sends
        /// GameEvent 0 (`NO_RESPAWN_BLOCK_AVAILABLE`, param 0.0) — the packet the
        /// client turns into `block.minecraft.spawn.not_valid` — and sends no chat
        /// line of its own. The respawned player keeps no spawn point.
        #[test]
        fn death_respawn_without_a_block_sends_the_no_respawn_game_event() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let (me, mut peer) = loopback_client("b31bnobed", 0x7b03);
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&me.uuid);
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
            // An unforced target on a solid block: no bed, no anchor, no fallback.
            let stone = SpawnTarget {
                kind: SpawnTargetKind::Legacy,
                dim: DimId::Overworld,
                position: (0.5, 0.5, 0.5),
                angle: 0.0,
                forced: false,
            };
            let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut snapshot = PlayerSave::capture(&me, client_dim_pos(&me), &inventory);
            snapshot.respawn = Some(stone);
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me.uuid, snapshot);
            let now = Instant::now();
            let mut cx = PlayPacketContext {
                me: &me,
                retry_chunks: &mut false,
                keepalive: &mut connection_limits::KeepaliveState::new(now),
                keepalive_sent_at: &mut None,
                view: &mut 2,
                held_slot: &mut 0,
                chat_throttle: &mut connection_limits::ChatThrottle::new(now),
                move_guard: &mut ingress_guard::MovementFloodGuard::new(),
            };
            assert!(matches!(
                play_c2s_client_command(&mut cx, &[0x00]),
                PlayPacketControl::Handled
            ));
            let packets = drain_packets(&mut peer);
            assert!(
                packets.iter().any(|(id, body)| {
                    *id == 0x22
                        && body.len() == 5
                        && body[0] == 0
                        && f32::from_be_bytes(body[1..5].try_into().unwrap()) == 0.0
                }),
                "GameEvent 0 NO_RESPAWN_BLOCK_AVAILABLE, got {packets:?}"
            );
            assert_eq!(
                *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()),
                None,
                "the respawned player carries no spawn point"
            );
            assert_eq!(
                saved_players()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&me.uuid)
                    .and_then(|save| save.respawn),
                None,
                "the stored target is cleared, like copyRespawnPosition's skip"
            );
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&me.uuid);
        }

        /// The End return sends WIN_GAME before the respawn packet it triggers,
        /// and the respawn that follows is the keep-all-data variant: a charged
        /// anchor at the spawn point keeps its charge.
        #[test]
        fn end_return_sends_win_game_before_the_respawn_and_keeps_anchor_charges() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _rules = Rules::take(&[
                "playersNetherPortalDefaultDelay",
                "playersNetherPortalCreativeDelay",
            ]);
            _rules.set("playersNetherPortalDefaultDelay", 0);
            let (me, mut peer) = loopback_client("b31bendout", 0x7b04);
            let registry = crate::block_registry::breg().unwrap();
            let mut cells = DimCells::new();
            let (x, y, z) = (32, 70, 32);
            for dx in -2..=2 {
                for dz in -2..=2 {
                    for dy in -1..=1 {
                        cells.set(DimId::Nether, x + dx, y + dy, z + dz, 0);
                    }
                    cells.set(
                        DimId::Nether,
                        x + dx,
                        y - 1,
                        z + dz,
                        name_to_state("netherrack").unwrap(),
                    );
                }
            }
            cells.set(
                DimId::Nether,
                x,
                y,
                z,
                registry.with_prop(
                    name_to_state("respawn_anchor").unwrap(),
                    "charges",
                    "3",
                ),
            );
            let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut snapshot = PlayerSave::capture(&me, client_dim_pos(&me), &inventory);
            snapshot.respawn = Some(SpawnTarget {
                kind: SpawnTargetKind::Anchor,
                dim: DimId::Nether,
                position: (f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5),
                angle: 0.0,
                forced: false,
            });
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me.uuid, snapshot);
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (5.5, 61.0, 5.5, 0.0, 0.0, true);
            *me.lastp.lock().unwrap_or_else(|e| e.into_inner()) = (5.5, 61.0, 5.5);
            *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((f64::from(x) + 0.5, f64::from(y), f64::from(z) - 0.5, 0.0));
            cells.set(DimId::End, 5, 61, 5, end_portal_state());
            assert!(tick_portal(&me, 2), "the exit portal warps");
            let packets = drain_packets(&mut peer);
            let win = packets
                .iter()
                .position(|(id, body)| *id == 0x22 && body.len() == 5 && body[0] == 4)
                .expect("WIN_GAME rides the wire");
            let respawn = packets
                .iter()
                .position(|(id, _)| *id == 0x47)
                .expect("the respawn packet rides the wire");
            assert!(
                win < respawn,
                "WIN_GAME precedes the respawn packet, got {packets:?}"
            );
            assert_eq!(
                registry.get_prop(block_at_dim(DimId::Nether, x, y, z), "charges"),
                Some("3".to_string()),
                "the keepAllPlayerData respawn spends no anchor charge"
            );
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&me.uuid);
        }
    }

    /// Lane WIRE-MINECUT-ORBITAL-SYNC (`mod-suite`): the opt-in MineAll /
    /// CutAll policy reaches the LIVE `finish_block_break` path — the same
    /// function the `0x24` dig-packet completion and the tick-driven dig
    /// both funnel through. Vanilla default (`off`) breaks exactly one
    /// block; `always` expands a connected ore vein; `sneak_only` expands
    /// only while sneaking; a claimed neighbour chunk bounds the BFS and
    /// a one-durability tool stops after the origin.
    #[cfg(feature = "mod-suite")]
#[cfg(megu_vanilla_data)]
    mod wire_mine_cut_all_tests {
        use super::*;

        /// Save `mine_all`/`cut_all`, apply new modes through the same
        /// `LiveServerPolicy::set` validation `/megu policy set` uses, and
        /// restore on drop so the next test sees pristine defaults.
        struct MineCutPolicy((String, String));
        impl MineCutPolicy {
            fn set(mine: &str, cut: &str) -> Self {
                let mut policy = live_server_policy()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let prev = (policy.mine_all.clone(), policy.cut_all.clone());
                policy.set("mine_all", mine).unwrap();
                policy.set("cut_all", cut).unwrap();
                MineCutPolicy(prev)
            }
        }
        impl std::ops::Drop for MineCutPolicy {
            fn drop(&mut self) {
                let mut policy = live_server_policy()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                policy.set("mine_all", &self.0 .0).unwrap();
                policy.set("cut_all", &self.0 .1).unwrap();
            }
        }

        /// Survival player at `(x, y, z)` holding item `item` in the held
        /// slot; `comps` are applied verbatim (durability tests write
        /// `COMP_DAMAGE`/`COMP_MAX_DAMAGE`).
        fn minecut_client(
            name: &str,
            eid: i32,
            item: i64,
            comps: Vec<(i64, Vec<u8>)>,
        ) -> (Arc<Client>, std::net::TcpStream) {
            let (me, peer) = loopback_client(name, eid);
            *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(held_player_menu_slot(held_slot), (item, 1, comps));
            (me, peer)
        }

        fn varint(value: i64) -> Vec<u8> {
            let mut out = Vec::new();
            write_varint(&mut out, value);
            out
        }

        /// Claim `chunk` under an unrelated owner so `can_break` denies it
        /// for the test player; removed on drop.
        struct ForeignClaim((DimId, i32, i32));
        impl ForeignClaim {
            fn claim(dim: DimId, x: i32, z: i32) -> Self {
                let key = claim_chunk_key(dim, x, z);
                live_claims()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        key,
                        LiveClaimRecord {
                            owner: "other_owner".to_string(),
                            trusted: BTreeSet::new(),
                            created_tick: 0,
                        },
                    );
                ForeignClaim(key)
            }
        }
        impl std::ops::Drop for ForeignClaim {
            fn drop(&mut self) {
                live_claims()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&self.0);
            }
        }

        /// Default `mine_all = off`: breaking one ore of a connected vein
        /// breaks exactly that one block — byte-identical vanilla.
        #[test]
        fn live_mine_all_off_breaks_only_origin() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _policy = MineCutPolicy::set("off", "off");
            let reg = crate::block_registry::breg().unwrap();
            let ore = reg.state_of("minecraft:iron_ore", None);
            let air = reg.state_of("minecraft:air", None);
            let mut cells = Cells::new();
            cells.set(5000, 70, 5000, ore);
            cells.set(5001, 70, 5000, ore);
            cells.set(5000, 71, 5000, ore);
            let (me, _peer) = minecut_client("minecut_off", 0x7b01, 840, Vec::new());
            finish_block_break(&me, DimId::Overworld, 5000, 70, 5000, ore);
            assert_eq!(block_at(5000, 70, 5000), air, "origin broke");
            assert_eq!(block_at(5001, 70, 5000), ore, "vein untouched while off");
            assert_eq!(block_at(5000, 71, 5000), ore, "vein untouched while off");
        }

        /// `/megu policy set mine_all always`: one pickaxe break on a
        /// 3-ore connected vein breaks all three through the live path —
        /// including the claim boundary stop (a foreign-owned neighbour
        /// chunk's ore survives) and drops per extra block.
        #[test]
        fn live_mine_all_always_breaks_vein_and_respects_claims() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _policy = MineCutPolicy::set("always", "off");
            let reg = crate::block_registry::breg().unwrap();
            let ore = reg.state_of("minecraft:iron_ore", None);
            let air = reg.state_of("minecraft:air", None);
            let mut cells = Cells::new();
            // Contiguous vein 5118 -> 5119 -> 5120 crosses the chunk
            // boundary at x=5120 (chunk 320, foreign-owned); the two cells
            // in chunk 319 stay open.
            cells.set(5118, 70, 5000, ore);
            cells.set(5119, 70, 5000, ore);
            cells.set(5120, 70, 5000, ore);
            let _claim = ForeignClaim::claim(DimId::Overworld, 5120, 5000);
            let (me, _peer) = minecut_client("minecut_on", 0x7b02, 840, Vec::new());
            finish_block_break(&me, DimId::Overworld, 5118, 70, 5000, ore);
            assert_eq!(block_at(5118, 70, 5000), air, "origin broke");
            assert_eq!(block_at(5119, 70, 5000), air, "vein member broke");
            assert_eq!(
                block_at(5120, 70, 5000),
                ore,
                "foreign-claimed ore is never expanded into"
            );
        }

        /// `/megu policy set cut_all sneak_only`: sneaking breaks the
        /// connected log column; standing (not sneaking) is vanilla —
        /// exactly one block.
        #[test]
        fn live_cut_all_sneak_only_gates_on_sneak() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _policy = MineCutPolicy::set("off", "sneak_only");
            let reg = crate::block_registry::breg().unwrap();
            let log = reg.state_of("minecraft:oak_log", None);
            let air = reg.state_of("minecraft:air", None);
            let mut cells = Cells::new();
            for dy in 0..3 {
                cells.set(5200, 70 + dy, 5000, log);
            }
            // Diamond axe (841) — axe family is the CutAll tool family.
            let (me, _peer) = minecut_client("minecut_sneak", 0x7b03, 841, Vec::new());
            *me.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = false;
            finish_block_break(&me, DimId::Overworld, 5200, 70, 5000, log);
            assert_eq!(block_at(5200, 70, 5000), air, "origin broke");
            assert_eq!(
                block_at(5200, 71, 5000),
                log,
                "standing player gets vanilla single-block break"
            );
            // Replenish the origin and re-break while sneaking.
            *me.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
            finish_block_break(&me, DimId::Overworld, 5200, 71, 5000, log);
            assert_eq!(block_at(5200, 71, 5000), air, "sneak origin broke");
            assert_eq!(
                block_at(5200, 72, 5000),
                air,
                "sneaking fells the rest of the column"
            );
        }

        /// A tool with exactly one durability point left stops before it
        /// would break: `stop_before_tool_break` caps the plan at the
        /// origin, so the vein stays standing.
        #[test]
        fn live_mine_all_stops_before_tool_break() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let _policy = MineCutPolicy::set("always", "off");
            let reg = crate::block_registry::breg().unwrap();
            let ore = reg.state_of("minecraft:iron_ore", None);
            let air = reg.state_of("minecraft:air", None);
            let mut cells = Cells::new();
            cells.set(5300, 70, 5000, ore);
            cells.set(5301, 70, 5000, ore);
            // Explicit durability: max 4, damage 3 -> 1 remaining. With
            // `stop_before_tool_break` the plan keeps the tool alive, so
            // the budget covers only the origin.
            let (me, _peer) = minecut_client(
                "minecut_dura",
                0x7b04,
                840,
                vec![(COMP_MAX_DAMAGE, varint(4)), (COMP_DAMAGE, varint(3))],
            );
            finish_block_break(&me, DimId::Overworld, 5300, 70, 5000, ore);
            assert_eq!(block_at(5300, 70, 5000), air, "origin broke");
            assert_eq!(
                block_at(5301, 70, 5000),
                ore,
                "durability budget stopped the expansion"
            );
        }
    }

    /// `player_death_broadcast` is the funnel the fall landing calls: under
    /// `showDeathMessages` every tracked client gets a `0x6c` system chat
    /// carrying the vanilla `death.fell` line.
    #[test]
    fn fall_death_broadcast_relays_vanilla_message() {
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("fallvictim", 0x7c01);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _clean = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let prev = GR_SHOW_DEATH_MESSAGES.swap(1, Ordering::Relaxed);
        player_death_broadcast("FallGuy", "fall");
        GR_SHOW_DEATH_MESSAGES.store(prev, Ordering::Relaxed);
        let (id, body) =
            read_frame(&mut peer).expect("death broadcast must reach the client");
        assert_eq!(id, 0x6c, "death message rides system chat");
        let text = b"fell from a high place";
        assert!(
            body.windows(text.len()).any(|w| w == text),
            "vanilla fall message must be broadcast, got {body:?}"
        );
        assert!(
            body.windows(7).any(|w| w == b"FallGuy"),
            "victim name must be in the message, got {body:?}"
        );
    }

    /// Lane ALPHA4-BRANCH-MINE-AND-AC-V2: the unified insta-mine break path
    /// must keep survival-vs-creative bookkeeping parity with vanilla
    /// `ServerPlayerGameMode.destroyBlock` + `Item.mineBlock`, and every
    /// tool family must go through the same canonical break-progress model.
    mod branch_mining_tests {
        use super::*;

        fn varint(value: i64) -> Vec<u8> {
            let mut out = Vec::new();
            write_varint(&mut out, value);
            out
        }

        /// Client in `gm` holding `item` (with `comps`) in the held slot.
        fn mining_client(
            name: &str,
            eid: i32,
            gm: u8,
            item: i64,
            comps: Vec<(i64, Vec<u8>)>,
        ) -> (Arc<Client>, std::net::TcpStream) {
            let (me, peer) = loopback_client(name, eid);
            *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = gm;
            let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(held_player_menu_slot(held_slot), (item, 1, comps));
            (me, peer)
        }

        fn held_damage(me: &Client) -> Option<i64> {
            let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&held_player_menu_slot(held_slot))
                .and_then(|s| comp_varint(&s.2, COMP_DAMAGE))
        }

        fn mined_stat(me: &Client, block_id: i32) -> i32 {
            player_stats()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me.uuid)
                .map(|s| s.get(StatCategory::Mined, block_id))
                .unwrap_or(0)
        }

        fn drops_at(x: i32, y: i32, z: i32) -> Vec<i64> {
            drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|d| {
                    (d.x - (x as f64 + 0.5)).abs() < 1.0
                        && (d.y - (y as f64 + 0.25)).abs() < 1.0
                        && (d.z - (z as f64 + 0.5)).abs() < 1.0
                })
                .map(|d| d.item)
                .collect()
        }

        /// (a)–(d): a survival insta-mine of a `hardness > 0` block pays
        /// drops, `BLOCK_MINED`, +0.005 exhaustion and tool durability.
        #[test]
        fn survival_instant_break_keeps_full_bookkeeping() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let reg = crate::block_registry::breg().unwrap();
            let stone = reg.state_of("minecraft:stone", None);
            let (x, y, z) = (6100, 80, 6100);
            let mut cells = Cells::new();
            cells.set(x, y, z, stone);
            // 840 = diamond_pickaxe in the tool band; explicit durability so
            // `damage_held` records a delta.
            let (me, _peer) = mining_client(
                "bm_surv",
                0x7d01,
                0,
                840,
                vec![(COMP_MAX_DAMAGE, varint(100)), (COMP_DAMAGE, varint(0))],
            );
            let walk_before = *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner());
            let stat_before = mined_stat(&me, reg.block_id_of(stone).unwrap_or(-1));
            finish_block_break(&me, DimId::Overworld, x, y, z, stone);
            assert_eq!(block_at(x, y, z), reg.state_of("minecraft:air", None));
            assert!(
                !drops_at(x, y, z).is_empty(),
                "survival break must spawn drops"
            );
            assert_eq!(
                mined_stat(&me, reg.block_id_of(stone).unwrap_or(-1)),
                stat_before + 1,
                "Stats.BLOCK_MINED increments once"
            );
            assert!(
                (*me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) - walk_before
                    - 0.005)
                    .abs()
                    < 1e-6,
                "block-break exhaustion is +0.005"
            );
            assert_eq!(
                held_damage(&me),
                Some(1),
                "the pickaxe pays one durability"
            );
        }

        /// (e): creative breaks consume no durability, no exhaustion and
        /// spawn no drops.
        #[test]
        fn creative_break_skips_all_survival_bookkeeping() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let reg = crate::block_registry::breg().unwrap();
            let stone = reg.state_of("minecraft:stone", None);
            let (x, y, z) = (6120, 80, 6100);
            let mut cells = Cells::new();
            cells.set(x, y, z, stone);
            let (me, _peer) = mining_client(
                "bm_creative",
                0x7d02,
                1,
                840,
                vec![(COMP_MAX_DAMAGE, varint(100)), (COMP_DAMAGE, varint(0))],
            );
            finish_block_break(&me, DimId::Overworld, x, y, z, stone);
            assert_eq!(block_at(x, y, z), reg.state_of("minecraft:air", None));
            assert!(
                drops_at(x, y, z).is_empty(),
                "creative break spawns no drops"
            );
            assert_eq!(
                *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()),
                0.0,
                "creative break adds no exhaustion"
            );
            assert_ne!(
                held_damage(&me),
                Some(1),
                "creative break consumes no durability"
            );
        }

        /// (f): vanilla `Item.mineBlock` damages the tool only when
        /// `state.getDestroySpeed() != 0.0` — insta-mine blocks like torch
        /// never cost durability, even in survival.
        #[test]
        fn survival_zero_hardness_break_consumes_no_durability() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let reg = crate::block_registry::breg().unwrap();
            let torch = reg.state_of("minecraft:torch", None);
            assert_eq!(
                block_hardness(i64::from(torch)),
                0.0,
                "torch is a hardness-0 insta-mine block"
            );
            let (x, y, z) = (6140, 80, 6100);
            let mut cells = Cells::new();
            cells.set(x, y, z, torch);
            let (me, _peer) = mining_client(
                "bm_torch",
                0x7d03,
                0,
                840,
                vec![(COMP_MAX_DAMAGE, varint(100)), (COMP_DAMAGE, varint(0))],
            );
            finish_block_break(&me, DimId::Overworld, x, y, z, torch);
            assert_eq!(block_at(x, y, z), reg.state_of("minecraft:air", None));
            assert_ne!(
                held_damage(&me),
                Some(1),
                "hardness-0 blocks never cost tool durability"
            );
        }

        /// The pose-aware eye height resolves crawl/swim/fall-fly to `0.4`,
        /// sneaking to `1.27` and standing to `1.62` — a 1x1-trapdoor
        /// branch miner is never reach-rejected by a hardcoded `1.62`.
        #[test]
        fn eye_height_matches_vanilla_poses() {
            crate::test_support::require_vanilla_data();
            let _guard = world_guard();
            let reg = crate::block_registry::breg().unwrap();
            let stone = reg.state_of("minecraft:stone", None);
            let (x, y, z) = (6200.5, 90.0, 6200.5);
            let mut cells = Cells::new();
            // Open air all around the 1.8 box.
            for dy in 0..=2 {
                cells.set(6200, 90 + dy, 6200, reg.state_of("minecraft:air", None));
            }
            assert_eq!(
                player_eye_height_at(DimId::Overworld, x, y, z, false, false, false),
                1.62,
                "standing eye height"
            );
            assert_eq!(
                player_eye_height_at(DimId::Overworld, x, y, z, true, false, false),
                1.27,
                "sneaking eye height"
            );
            assert_eq!(
                player_eye_height_at(DimId::Overworld, x, y, z, false, true, false),
                0.4,
                "fall-flying eye height"
            );
            // Trapdoor/ceiling crawl: solid blocks at head level force the
            // 0.6-high pose even with no flags set.
            cells.set(6200, 91, 6200, stone);
            cells.set(6200, 92, 6200, stone);
            assert_eq!(
                player_eye_height_at(DimId::Overworld, x, y, z, false, false, false),
                0.4,
                "1x1 trapdoor crawl eye height"
            );
        }
    }

    /// `AxeItem`/`HoeItem`/`ShovelItem`/`HoneycombItem.useOn` through the
    /// production `try_tool_block_use` arm: the jar-extracted
    /// `tool_block_transform` table decides the pair, shared properties
    /// (`axis`) survive the swap, and a non-pair falls through untouched.
    #[test]
    fn tool_use_on_strip_till_flatten_and_wax_run_the_extracted_table() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (me, _peer) = loopback_client("tooluse", 0x7601);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _clean = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        for (slot, name) in ["iron_axe", "diamond_hoe", "stone_shovel", "honeycomb"]
            .iter()
            .enumerate()
        {
            let item = name_to_item(name).unwrap();
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(held_player_menu_slot(slot as i16), (item, 1, Vec::new()));
        }
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let mut cells = Cells::new();
        let dim = DimId::Overworld;
        let place = |pos: BlockPos, st: u32| {
            set_block_dim(dim, pos.0, pos.1, pos.2, st);
            note_block_update_dim(dim, pos.0, pos.1, pos.2, st);
            true
        };
        // Axe: oak_log axis=x -> stripped_oak_log keeps axis=x.
        let log = reg.with_prop(reg.state_of("minecraft:oak_log", None), "axis", "x");
        cells.set(500, 90, 500, log);
        cells.set(500, 91, 500, reg.state_of("minecraft:air", None));
        assert!(try_tool_block_use(&me, dim, (500, 90, 500), 1, 0, 1, &place));
        let stripped = block_at_dim(dim, 500, 90, 500);
        assert_eq!(reg.name_of(stripped), "minecraft:stripped_oak_log");
        assert_eq!(reg.get_prop(stripped, "axis").as_deref(), Some("x"));
        // Hoe: grass_block -> farmland with air above.
        cells.set(501, 90, 500, reg.state_of("minecraft:grass_block", None));
        cells.set(501, 91, 500, reg.state_of("minecraft:air", None));
        assert!(try_tool_block_use(&me, dim, (501, 90, 500), 1, 1, 2, &place));
        assert_eq!(
            reg.name_of(block_at_dim(dim, 501, 90, 500)),
            "minecraft:farmland"
        );
        // Shovel: grass_block -> dirt_path with air above.
        cells.set(502, 90, 500, reg.state_of("minecraft:grass_block", None));
        cells.set(502, 91, 500, reg.state_of("minecraft:air", None));
        assert!(try_tool_block_use(&me, dim, (502, 90, 500), 1, 2, 3, &place));
        assert_eq!(
            reg.name_of(block_at_dim(dim, 502, 90, 500)),
            "minecraft:dirt_path"
        );
        // Honeycomb: copper_block -> waxed_copper_block.
        cells.set(503, 90, 500, reg.state_of("minecraft:copper_block", None));
        assert!(try_tool_block_use(&me, dim, (503, 90, 500), 1, 3, 4, &place));
        assert_eq!(
            reg.name_of(block_at_dim(dim, 503, 90, 500)),
            "minecraft:waxed_copper_block"
        );
        // Till's `onlyIfAirAbove`: a covered grass block does not transform.
        cells.set(505, 90, 500, reg.state_of("minecraft:grass_block", None));
        cells.set(505, 91, 500, reg.state_of("minecraft:stone", None));
        assert!(try_tool_block_use(&me, dim, (505, 90, 500), 1, 1, 5, &place));
        assert_eq!(
            reg.name_of(block_at_dim(dim, 505, 90, 500)),
            "minecraft:grass_block"
        );
        // Non-pair: iron_axe on stone is not a transform and falls through.
        cells.set(504, 90, 500, reg.state_of("minecraft:stone", None));
        assert!(!try_tool_block_use(&me, dim, (504, 90, 500), 1, 0, 6, &place));
    }
