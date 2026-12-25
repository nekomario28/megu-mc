// SPDX-License-Identifier: LGPL-3.0-or-later
// Test module `live_create_tests` (first half).

// ===========================================================================
// Live Create runtime tests (`mod-suite`).
// ===========================================================================

#[cfg(all(test, feature = "mod-suite"))]
mod live_create_tests {
    use super::*;
    use crate::block_registry::LIVE_CREATE_TEST_GATE;

    /// Legacy single-frame encoding retained for small tests/tools. Runtime
    /// broadcast uses the chunked dimension-scoped frames instead.
    pub(crate) fn live_create_tick_body() -> Option<Vec<u8>> {
        live_create_tick_tags().map(|tags| {
            live_mod_payload_body(
                create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC,
                &create_adapter::neoforge_wire::encode_kinetic_update_batch(&tags),
            )
        })
    }

    /// Force-arm the runtime for the test and reset it to a clean slate.
    /// `world_guard` serializes every test that writes world cells.
    pub(crate) fn arm() {
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        // A rebuilt runtime owns no capability endpoints — drop the stale
        // bus state the previous runtime left registered.
        live_cap_reset();
        // The auto-optimizer's cadence/memo tables are process-global —
        // a stale backoff entry at a reused cell could suppress this
        // test's first polls.
        live_auto_optimizer_reset();
        // No mods/ scan runs in these tests, so mount the one datapack the
        // suite's machines need through the production ingest path. Nothing in
        // `src/live_mod_bridge.rs` supplies machine recipes by hand: the rows
        // below are recipe JSON parsed by the loader's own parser and folded by
        // `LiveMachineCatalog::fold`, exactly as a JAR's `data/` folder is.
        *live_machine_catalog().lock().unwrap_or_else(|e| e.into_inner()) =
            LiveMachineCatalog::default();
        install_create_machine_fixture();
    }

    /// The Create pressing/mixing datapack these tests mount: recipe JSON in the
    /// loader's schema plus the `.class` facts that bind each machine to its
    /// recipe type (a press references `PressingRecipe`, a mixer `MixingRecipe`).
    fn install_create_machine_fixture() {
        use mod_adapter_core::auto_adapter::ModDataBundle;
        use mod_adapter_core::data_loader::{parse_mod_recipe_json_rich, ItemFluidIdTable};
        use mod_adapter_core::{
            JarBlockFacts, JarBehaviorFacts, JarRecipeTypeFact,
        };

        let mut bundle = ModDataBundle::default();
        let mut ids = ItemFluidIdTable::new();
        let mut mount = |json: &str| {
            let parsed = parse_mod_recipe_json_rich("create:fixture", 0, json.as_bytes(), &mut ids)
                .expect("fixture recipe JSON must parse")
                .expect("fixture recipe must match the generic processing schema");
            bundle.recipe_metadata.push(parsed.metadata);
            bundle.recipes.push(parsed.recipe);
        };
        for (input, output) in [
            ("minecraft:iron_ingot", "create:iron_sheet"),
            ("minecraft:gold_ingot", "create:gold_sheet"),
            ("minecraft:copper_ingot", "create:copper_sheet"),
            ("create:brass_ingot", "create:brass_sheet"),
        ] {
            mount(&format!(
                r#"{{"type":"create:pressing","ingredients":[{{"item":"{input}"}}],"results":[{{"item":"{output}"}}]}}"#
            ));
        }
        mount(
            r#"{"type":"create:mixing","ingredients":[{"item":"minecraft:copper_ingot"},{"item":"create:zinc_ingot"}],"results":[{"item":"create:brass_ingot"}]}"#,
        );
        mount(
            r#"{"type":"create:mixing","ingredients":[{"item":"minecraft:andesite"},{"item":"minecraft:iron_nugget"}],"results":[{"item":"create:andesite_alloy"}]}"#,
        );
        mount(
            r#"{"type":"create:mixing","ingredients":[{"item":"minecraft:andesite"},{"tag":"c:nuggets/iron"}],"results":[{"item":"create:andesite_alloy"}]}"#,
        );

        let facts = JarBehaviorFacts {
            namespace: "create".to_string(),
            blocks: vec![
                JarBlockFacts {
                    block_id: "create:mechanical_press".to_string(),
                    recipe_classes: vec!["PressingRecipe".to_string()],
                    ..Default::default()
                },
                JarBlockFacts {
                    block_id: "create:mechanical_mixer".to_string(),
                    recipe_classes: vec!["MixingRecipe".to_string()],
                    ..Default::default()
                },
            ],
            recipe_types: vec![
                JarRecipeTypeFact {
                    recipe_type: "create:pressing".to_string(),
                    class_name: "com/simibubi/create/content/processing/pressing/PressingRecipe"
                        .to_string(),
                },
                JarRecipeTypeFact {
                    recipe_type: "create:mixing".to_string(),
                    class_name: "com/simibubi/create/content/processing/mixing/MixingRecipe"
                        .to_string(),
                },
            ],
            rejected_classes: 0,
        };
        live_machine_catalog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fold(&bundle, "create", "create-fixture.jar", &facts);
    }

    pub(crate) fn registry() -> create_adapter::blockstates::CreateBlockRegistry {
        create_adapter::blockstates::core_create_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
        )
    }

    pub(crate) fn state_of(id: &str, props: &[(&str, &str)]) -> u32 {
        let reg = registry();
        let mut st = reg.default_state(id).expect(id);
        for (k, v) in props {
            st = reg.with_property(st, k, v).expect(k);
        }
        st
    }

    /// Write `st` directly into the world overlay (no hooks), then fire the
    /// real write hook so the test exercises the same path as `set_block`.
    pub(crate) fn put(dim: DimId, x: i32, y: i32, z: i32, st: u32) {
        let old = world()
            .read(&(dim, x >> 4, z >> 4))
            .get(&(dim, x >> 4, z >> 4))
            .and_then(|m| m.get(&local_idx(x, y, z)).copied())
            .unwrap_or(0);
        world()
            .write(&(dim, x >> 4, z >> 4))
            .entry((dim, x >> 4, z >> 4))
            .or_default()
            .insert(local_idx(x, y, z), st);
        live_create_on_block_set(dim, x, y, z, old, st);
    }

    pub(crate) fn clear(x: i32, y: i32, z: i32) {
        put(DimId::Overworld, x, y, z, 0);
    }

    /// A water state id resolved from the vanilla registry's own name for
    /// `minecraft:water`, so no test depends on a numeric state window.
    pub(crate) fn test_water() -> u32 {
        breg()
            .expect("vanilla block registry")
            .state_of("minecraft:water", None)
    }

    // Unique far-away coordinates per test so parallel world writes never
    // meet a foreign cell. W1 sits mid-region: negative offsets stay inside
    // the same kinetic region, keeping every link intra-region.
    const W1: (i32, i32, i32) = (9_000_008, 80, 0);
    const W2: (i32, i32, i32) = (9_000_000, 80, 100);
    const W3: (i32, i32, i32) = (9_000_000, 80, 200);
    const W4: (i32, i32, i32) = (9_000_000, 80, 300);
    const W5: (i32, i32, i32) = (9_000_000, 80, 400);
    const W6: (i32, i32, i32) = (9_000_008, 80, 500);
    const W7: (i32, i32, i32) = (9_000_000, 80, 600);
    const W8: (i32, i32, i32) = (9_000_000, 80, 700);

    pub(crate) fn pos_of(c: (i32, i32, i32)) -> FactoryPos {
        FactoryPos::new(DimId::Overworld.raw() as i32, c.0, c.1, c.2)
    }

    #[test]
    fn create_item_resolution_and_names() {
        let _g = world_guard();
        arm();
        let wrench = live_create_resolve_item("create:wrench").expect("wrench item");
        assert_eq!(live_create_item_name(wrench), Some("create:wrench"));
        assert_eq!(live_create_item_block_name(wrench), None);
        let shaft = live_create_resolve_item("create:shaft").expect("shaft item");
        assert_eq!(live_create_item_name(shaft), Some("create:shaft"));
        assert_eq!(live_create_item_block_name(shaft), Some("create:shaft"));
        // The canonical belt block is `create:belt`; the legacy
        // `create:mechanical_belt` item stays accepted as an alias.
        let belt = live_create_resolve_item("create:belt").expect("belt item");
        assert_eq!(live_create_item_block_name(belt), Some("create:belt"));
        let legacy = live_create_resolve_item("create:mechanical_belt").expect("legacy belt item");
        assert_eq!(live_create_item_block_name(legacy), Some("create:belt"));
        // Processed material items resolve through the same tables but
        // never place a block.
        for item in [
            "create:iron_sheet",
            "create:gold_sheet",
            "create:copper_sheet",
            "create:brass_sheet",
            "create:andesite_alloy",
            "create:brass_ingot",
            "create:zinc_ingot",
        ] {
            let id =
                live_create_resolve_item(item).unwrap_or_else(|| panic!("missing item for {item}"));
            assert_eq!(live_create_item_name(id), Some(item));
            assert_eq!(live_create_item_block_name(id), None);
            assert_eq!(name_to_item(item), Some(id));
            assert_eq!(item_to_name(id), Some(item));
        }
        for block in [
            "create:water_wheel",
            "create:cogwheel",
            "create:large_cogwheel",
            "create:gearbox",
            "create:clutch",
            "create:gearshift",
            "create:mechanical_press",
            "create:depot",
            "create:basin",
        ] {
            assert!(
                live_create_resolve_item(block).is_some(),
                "missing item for {block}"
            );
        }
        // /give entry points resolve through the real tables.
        assert_eq!(name_to_item("create:wrench"), Some(wrench));
        assert_eq!(name_to_item("create:shaft"), Some(shaft));
        assert_eq!(item_to_name(wrench), Some("create:wrench"));
        assert_eq!(item_to_name(shaft), Some("create:shaft"));
        // Vanilla items are untouched.
        assert_eq!(name_to_item("minecraft:stone"), Some(1));
        assert_eq!(live_create_resolve_item("minecraft:stone"), None);
        assert_eq!(live_create_resolve_item("diamond"), None);
    }

    #[test]
    fn create_belt_alias_resolves_and_creative_motor_spins() {
        let _g = world_guard();
        arm();
        let reg = registry();
        // Legacy `create:mechanical_belt` spellings resolve to the same
        // states as canonical `create:belt` through every lookup surface.
        let belt = state_of("create:belt", &[("facing", "north")]);
        assert_eq!(
            reg.default_state("create:mechanical_belt"),
            reg.default_state("create:belt")
        );
        assert_eq!(
            live_mod_state_for_name(
                "create:mechanical_belt",
                &[("facing".to_string(), "north".to_string())]
            ),
            Some(belt)
        );
        assert_eq!(
            live_mod_state_for_arg("create:mechanical_belt[facing=north]"),
            Some(belt)
        );
        assert_eq!(
            state_from_arg("create:mechanical_belt[facing=north]"),
            Some(belt)
        );

        // A creative motor drives an adjacent shaft at its driven RPM —
        // no water, wind, or contraption required.
        let (mx, my, mz) = (9_000_008, 80, 900);
        let (sx, sy, sz) = (9_000_008, 80, 901);
        clear(mx, my, mz);
        clear(sx, sy, sz);
        let motor_st = state_of("create:creative_motor", &[("facing", "north")]);
        let shaft_st = state_of("create:shaft", &[("axis", "z")]);
        put(DimId::Overworld, mx, my, mz, motor_st);
        put(DimId::Overworld, sx, sy, sz, shaft_st);
        live_create_with(|rt| {
            let motor = rt
                .factory
                .kinetic_solution(pos_of((mx, my, mz)))
                .expect("motor registers in the kinetic graph");
            assert!(
                motor.capacity > 0.0,
                "creative motor must provide stress capacity"
            );
            let shaft = rt
                .factory
                .kinetic_solution(pos_of((sx, sy, sz)))
                .expect("shaft joins the motor's network");
            assert_eq!(
                shaft.speed, 256.0,
                "shaft must spin at the motor's driven RPM"
            );
        });
        clear(mx, my, mz);
        clear(sx, sy, sz);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn create_kinetic_lifecycle_rpm_wire_wrench_break() {
        let _g = world_guard();
        arm();
        let (wx, wy, wz) = W1;
        let wheel_pos = pos_of(W1);
        // A real Create train: water -> water_wheel(x) -> shaft(x) ->
        // gearbox(x) -> shaft(y) + mechanical_press(facing=east, axis X).
        // The gearbox turns one shaft vertical; the press links axially in
        // the direction its facing resolves to (east -> X axis).
        let water = (wx + 1, wy, wz);
        let shaft = (wx - 1, wy, wz);
        let gearbox = (wx - 2, wy, wz);
        let shaft_y = (wx - 2, wy - 1, wz);
        let press = (wx - 3, wy, wz);
        for c in [water, shaft, gearbox, shaft_y, press] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);

        // Water, then the wheel: adjacency is checked on the wheel write.
        put(DimId::Overworld, water.0, water.1, water.2, test_water());
        let wheel = state_of("create:water_wheel", &[("facing", "east")]);
        put(DimId::Overworld, wx, wy, wz, wheel);
        let shaft_st = state_of("create:shaft", &[("axis", "x")]);
        put(DimId::Overworld, shaft.0, shaft.1, shaft.2, shaft_st);
        let gearbox_st = state_of("create:gearbox", &[("axis", "x")]);
        put(
            DimId::Overworld,
            gearbox.0,
            gearbox.1,
            gearbox.2,
            gearbox_st,
        );
        let shaft_y_st = state_of("create:shaft", &[("axis", "y")]);
        put(
            DimId::Overworld,
            shaft_y.0,
            shaft_y.1,
            shaft_y.2,
            shaft_y_st,
        );
        let press_st = state_of("create:mechanical_press", &[("facing", "east")]);
        put(DimId::Overworld, press.0, press.1, press.2, press_st);

        // Generator -> shaft -> gearbox -> press: non-zero RPM propagates.
        live_create_with(|rt| {
            assert!(rt.placed.contains_key(&wheel_pos));
            assert!(!rt.dormant.contains(&wheel_pos));
            for c in [shaft, gearbox, shaft_y] {
                let sol = rt
                    .factory
                    .kinetic_solution(pos_of(c))
                    .expect("node in graph");
                assert!(
                    sol.speed.abs() > 1e-6,
                    "{c:?} must carry non-zero RPM, got {}",
                    sol.speed
                );
            }
            let press_sol = rt
                .factory
                .kinetic_solution(pos_of(press))
                .expect("press in graph");
            assert!(
                matches!(
                    press_sol.status,
                    mod_offload::kinetic_graph::NetworkStatus::Running
                ),
                "press must be powered, got {:?}",
                press_sol.status
            );
        });

        // Tick drains the accumulated UpdateTags into one S2C batch whose
        // exact bytes are the play-phase 0x19 custom payload body.
        let body = live_create_tick_body().expect("kinetic batch emitted");
        // body = write_str(channel) + payload
        let mut rest: &[u8] = &body;
        let chan_len = read_varint(&mut rest).expect("channel varint") as usize;
        let channel = std::str::from_utf8(&rest[..chan_len]).unwrap();
        assert_eq!(
            channel,
            create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC
        );
        let tags = create_adapter::neoforge_wire::decode_kinetic_update_batch(&rest[chan_len..])
            .expect("batch decodes");
        assert!(tags
            .iter()
            .any(|t| t.pos == pos_of(shaft) && t.speed_rpm.abs() > 1e-6));

        // The snapshot the join packet carries names the same nodes.
        live_create_with(|rt| {
            let snap = rt.snapshot_tags();
            assert!(snap.iter().any(|t| t.pos == pos_of(shaft)));
        });

        // Wrench on the shaft cycles axis x -> y and re-solves the graph.
        let rotated =
            live_create_wrench_rotate(pos_of(shaft), shaft_st).expect("wrench rotates shaft");
        assert_ne!(rotated, shaft_st);
        assert_eq!(
            registry().encode_canonical(rotated).unwrap(),
            "create:shaft[axis=y]"
        );
        live_create_with(|rt| {
            assert_eq!(rt.placed.get(&pos_of(shaft)), Some(&rotated));
            let sol = rt
                .factory
                .kinetic_solution(pos_of(shaft))
                .expect("shaft still tracked");
            // Axis Y disconnects it from the x-axis wheel: network re-solved.
            assert!(
                sol.speed.abs() <= 1e-6,
                "disconnected shaft must stop, got {}",
                sol.speed
            );
        });

        // Breaking the shaft removes the graph node and the tracking entry.
        put(DimId::Overworld, shaft.0, shaft.1, shaft.2, 0);
        live_create_with(|rt| {
            assert!(rt.factory.kinetic_solution(pos_of(shaft)).is_none());
            assert!(!rt.placed.contains_key(&pos_of(shaft)));
        });

        for c in [water, shaft, gearbox, shaft_y, press] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn live_mod_create_water_wheel_dormant_until_flow_arrives() {
        let _g = world_guard();
        arm();
        let (wx, wy, wz) = W2;
        clear(wx, wy, wz);
        clear(wx + 1, wy, wz);
        let wheel = state_of("create:water_wheel", &[("facing", "east")]);
        LIVE_CREATE_TICK_ACTIVE.store(0, Ordering::Release);
        put(DimId::Overworld, wx, wy, wz, wheel);
        assert!(
            live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE),
            "placing a wheel must wake the Create tick long enough to classify it"
        );
        live_create_tick();
        assert!(
            !live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE),
            "a waterless dormant wheel must not keep the Create tick hot"
        );
        // No adjacent water: tracked as placed but dormant — no graph node.
        live_create_with(|rt| {
            assert!(rt.dormant.contains(&pos_of(W2)));
            assert!(rt.factory.kinetic_solution(pos_of(W2)).is_none());
        });
        // Water arriving beside it flips the wheel live through the same
        // water-edge hook a real fluid write fires.
        put(DimId::Overworld, wx + 1, wy, wz, test_water());
        assert!(
            live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE),
            "the water-edge event must re-wake the dormant wheel"
        );
        live_create_with(|rt| {
            assert!(!rt.dormant.contains(&pos_of(W2)));
            let sol = rt
                .factory
                .kinetic_solution(pos_of(W2))
                .expect("wheel joined graph");
            assert!(sol.speed.abs() > 1e-6, "wheel must spin, got {}", sol.speed);
        });
        // Removing the water idles the wheel again.
        put(DimId::Overworld, wx + 1, wy, wz, 0);
        live_create_tick();
        assert!(
            !live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE),
            "removing the flow must let the Create tick park again"
        );
        live_create_with(|rt| {
            assert!(rt.dormant.contains(&pos_of(W2)));
            assert!(rt.factory.kinetic_solution(pos_of(W2)).is_none());
        });
        clear(wx, wy, wz);
        LIVE_CREATE_TICK_ACTIVE.store(1, Ordering::Release);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn create_sidecar_roundtrip_and_fail_closed() {
        let _g = world_guard();
        arm();
        let (sx, sy, sz) = W3;
        clear(sx, sy, sz);
        clear(sx + 1, sy, sz);
        put(DimId::Overworld, sx + 1, sy, sz, test_water());
        let wheel = state_of("create:water_wheel", &[("facing", "east")]);
        put(DimId::Overworld, sx, sy, sz, wheel);

        let bytes = live_create_serialize().expect("armed runtime serializes");
        let entries = live_create_decode_sidecar(&bytes).expect("sidecar decodes");
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].0, entries[0].1), (pos_of(W3), wheel));
        assert!(entries[0].2.is_empty());

        // Rebuild into a fresh runtime and confirm the graph re-solves.
        live_create_with(|rt| rt.load_entries(entries.clone()));
        live_create_with(|rt| {
            let sol = rt
                .factory
                .kinetic_solution(pos_of(W3))
                .expect("wheel restored");
            assert!(sol.speed.abs() > 1e-6);
            assert_eq!(rt.placed.get(&pos_of(W3)), Some(&wheel));
        });

        // Fail-closed: corrupt magic, checksum, truncation, trailing bytes.
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert!(live_create_decode_sidecar(&bad).is_err());
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 1] ^= 0xff;
        assert!(live_create_decode_sidecar(&bad).is_err());
        assert!(live_create_decode_sidecar(&bytes[..bytes.len() - 2]).is_err());
        let mut bad = bytes.clone();
        bad.push(0);
        assert!(live_create_decode_sidecar(&bad).is_err());
        // A state id not in the registry must not decode.
        let mut bogus = Vec::new();
        bogus.extend_from_slice(LIVE_CREATE_SIDECAR_MAGIC);
        write_varint(&mut bogus, 1);
        bogus.extend_from_slice(&0i32.to_be_bytes());
        bogus.extend_from_slice(&0i32.to_be_bytes());
        bogus.extend_from_slice(&0i32.to_be_bytes());
        bogus.extend_from_slice(&0i32.to_be_bytes());
        write_str(&mut bogus, "create:not_a_block[axis=x]");
        let sum = live_create_fnv32(&bogus);
        bogus.extend_from_slice(&sum.to_be_bytes());
        assert!(live_create_decode_sidecar(&bogus).is_err());

        clear(sx, sy, sz);
        clear(sx + 1, sy, sz);
    }

    /// A 12-byte crafted `MCF2` — magic + VarInt `count = 1_000_000` + one pad
    /// byte + a *valid* FNV trailer — must fail closed on the entry walk
    /// without pre-allocating `count` entries (~44 MB).
    #[test]
    fn create_sidecar_huge_count_fails_without_huge_alloc() {
        let mut body = Vec::new();
        body.extend_from_slice(LIVE_CREATE_SIDECAR_MAGIC);
        write_varint(&mut body, 1_000_000);
        body.push(0);
        let sum = live_create_fnv32(&body);
        body.extend_from_slice(&sum.to_be_bytes());
        assert_eq!(body.len(), 12);
        assert!(live_create_decode_sidecar(&body).is_err());
    }

    /// Drive `live_create_tick_body` for up to `max` game ticks, returning
    /// early once `done` observes its condition inside the runtime.
    pub(crate) fn step_until(max: u64, done: impl Fn(&mut LiveCreateRuntime) -> bool) -> bool {
        let base = TICK_IDX.load(Ordering::Relaxed);
        for i in 1..=max {
            TICK_IDX.store(base + i, Ordering::Relaxed);
            let _ = live_create_tick_body();
            if live_create_with(&done).unwrap_or(false) {
                return true;
            }
        }
        false
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn create_depot_right_click_press_and_retrieve() {
        let _g = world_guard();
        arm();
        let (wx, wy, wz) = W6;
        // water -> water_wheel(x) -> shaft(x) -> press(facing=east -> axis
        // X); the depot sits two blocks below the press head.
        let water = (wx + 1, wy, wz);
        let shaft = (wx - 1, wy, wz);
        let press = (wx - 2, wy, wz);
        let depot = (wx - 2, wy - 2, wz);
        for c in [water, shaft, press, depot] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);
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
        let depot_st = state_of("create:depot", &[]);
        put(DimId::Overworld, depot.0, depot.1, depot.2, depot_st);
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

        let (me, _peer) = wire_mods_tests::lmb_client("create_p2b_depot", 977_410);
        ac_test_set_player_preset(&me.name, AcPreset::Standard);
        let iron = name_to_item("minecraft:iron_ingot").expect("iron item");
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (iron, 4, Vec::new()));
        *me.held.lock().unwrap_or_else(|e| e.into_inner()) = 0;

        // Right-click inserts one ingot onto the depot and consumes it.
        assert!(live_create_interact_block(
            &me,
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            depot_st,
            0
        ));
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|s| s.1),
            Some(3),
            "insertion consumes one held item"
        );
        live_create_with(|rt| {
            assert_eq!(
                rt.held.get(&depot_pos).map(|h| h.items.as_slice()),
                Some(&[iron][..])
            );
        });
        // The depot's single slot is occupied: a second insert is refused.
        assert!(!live_create_interact_block(
            &me,
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            depot_st,
            0
        ));

        // A powered press two blocks above converts the ingot at a rate
        // proportional to RPM; the sheet stays on the depot.
        let sheet = name_to_item("create:iron_sheet").expect("sheet item");
        assert!(
            step_until(600, |rt| rt
                .held
                .get(&depot_pos)
                .is_some_and(|h| h.items.as_slice() == [sheet])),
            "press never produced create:iron_sheet"
        );

        // Persistence: the processed item rides the sidecar entry.
        let bytes = live_create_serialize().expect("serialize");
        let entries = live_create_decode_sidecar(&bytes).expect("decode");
        let entry = entries.iter().find(|(p, _, _)| *p == depot_pos).unwrap();
        assert_eq!(entry.2, vec![sheet]);
        live_create_with(|rt| rt.load_entries(entries));
        live_create_with(|rt| {
            assert_eq!(
                rt.held.get(&depot_pos).map(|h| h.items.as_slice()),
                Some(&[sheet][..]),
                "held item must survive a save/load roundtrip"
            );
        });

        // Empty-handed right-click returns the sheet to the inventory.
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&36);
        assert!(live_create_interact_block(
            &me,
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            depot_st,
            0
        ));
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|s| (s.0, s.1)),
            Some((sheet, 1))
        );
        live_create_with(|rt| assert!(rt.held.get(&depot_pos).is_none_or(|h| h.items.is_empty())));
        // Nothing left to take: empty hand on an empty depot is unhandled.
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&36);
        assert!(!live_create_interact_block(
            &me,
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            depot_st,
            0
        ));

        for c in [water, shaft, press, depot] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);
    }

    #[test]
    fn create_belt_insert_transport_and_retrieve() {
        let _g = world_guard();
        arm();
        let (bx, by, bz) = W7;
        clear(bx, by, bz);
        let belt_st = state_of("create:mechanical_belt", &[("facing", "north")]);
        put(DimId::Overworld, bx, by, bz, belt_st);
        let belt_pos = pos_of(W7);

        let (me, _peer) = wire_mods_tests::lmb_client("create_p2b_belt", 977_411);
        ac_test_set_player_preset(&me.name, AcPreset::Standard);
        let iron = name_to_item("minecraft:iron_ingot").expect("iron item");
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (iron, 2, Vec::new()));

        // Insert one ingot onto the belt's transport machine.
        assert!(live_create_interact_block(
            &me,
            DimId::Overworld,
            bx,
            by,
            bz,
            belt_st,
            0
        ));
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|s| s.1),
            Some(1)
        );
        live_create_with(|rt| assert!(rt.duct_machines.contains_key(&belt_pos)));

        // After the traversal delay the item reaches the machine output.
        let machine = live_create_with(|rt| rt.duct_machines[&belt_pos]).unwrap();
        assert!(step_until(200, |rt| rt
            .factory
            .scheduler()
            .region(belt_pos.region_key())
            .is_some_and(|r| r
                .transport()
                .machine(machine)
                .is_some_and(|m| m.output_items == 1))));

        // Empty-handed click collects it back into the inventory.
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&36);
        assert!(live_create_interact_block(
            &me,
            DimId::Overworld,
            bx,
            by,
            bz,
            belt_st,
            0
        ));
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|s| (s.0, s.1)),
            Some((iron, 1))
        );

        clear(bx, by, bz);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn create_join_snapshot_and_tick_frame_shape() {
        use wire_mods_tests::{lmb_decode_payload, lmb_read_frame, lmb_socket_pair};

        let _g = world_guard();
        arm();
        let (wx, wy, wz) = W4;
        clear(wx, wy, wz);
        clear(wx + 1, wy, wz);
        clear(wx + 2, wy, wz);
        put(DimId::Overworld, wx + 1, wy, wz, test_water());
        let wheel = state_of("create:water_wheel", &[("facing", "east")]);
        put(DimId::Overworld, wx, wy, wz, wheel);
        let shaft = state_of("create:shaft", &[("axis", "x")]);
        put(DimId::Overworld, wx + 2, wy, wz, shaft);

        // Join sends the dynamic registry before the dimension-scoped snapshot.
        let (mut send, mut recv) = lmb_socket_pair();
        live_create_sync_on_join(&mut send);
        drop(send);
        let mut stash = Vec::new();
        let (id, body) = lmb_read_frame(&mut recv, &mut stash).expect("registry frame");
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, payload) = lmb_decode_payload(&body);
        assert_eq!(channel, MOD_REGISTRY_SYNC_CHANNEL);
        mod_adapter_core::live_registry_bridge::decode_registry_sync_frame(&payload)
            .expect("registry decodes");

        let (id, body) = lmb_read_frame(&mut recv, &mut stash).expect("kinetic frame");
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, payload) = lmb_decode_payload(&body);
        assert_eq!(
            channel,
            create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC
        );
        let chunk = create_adapter::neoforge_wire::decode_kinetic_batch_chunk(&payload)
            .expect("snapshot chunk decodes");
        assert_eq!(chunk.dimension_id, DimId::Overworld.raw() as i32);
        assert_eq!(chunk.snapshot_generation, TICK_IDX.load(Ordering::Relaxed));
        assert_eq!((chunk.chunk_index, chunk.chunk_total), (0, 1));
        assert!(chunk.tags.iter().any(|t| t.pos == pos_of(W4)));
        assert!(lmb_read_frame(&mut recv, &mut stash).is_none());
        assert!(stash.is_empty(), "no partial frame after the snapshot");

        for c in [(wx, wy, wz), (wx + 1, wy, wz), (wx + 2, wy, wz)] {
            clear(c.0, c.1, c.2);
        }
    }

    #[test]
    fn create_disabled_gate_is_inert() {
        let _g = world_guard();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(2, Ordering::Relaxed);
        assert!(!live_create_enabled());
        assert!(live_create_resolve_item("create:shaft").is_none());
        assert_eq!(live_create_item_name(LIVE_CREATE_ITEM_BASE), None);
        assert!(live_create_serialize().is_none());
        // on_block_set with a create state id is a no-op while disabled.
        live_create_on_block_set(DimId::Overworld, W5.0, W5.1, W5.2, 0, 26_684);
        live_create_with(|_rt| panic!("runtime must not arm while disabled"));
        // Restoring the gate for later tests.
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// `breg()`-dependent coverage: only meaningful when the vanilla assets
    /// are checked out (the `megu_vanilla_data` cfg). With the test gate on,
    /// the extension ran at `BReg::load` whenever it initialized — assert
    /// the Create block table answers through the vanilla accessors.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn create_breg_extension_resolves_states() {
        let _g = world_guard();
        arm();
        let Some(reg) = breg() else {
            return;
        };
        let Some(_create) = reg.create_registry() else {
            // BReg loaded before the test gate armed the env flag; the
            // extension is env-gated at load time — nothing to assert here.
            return;
        };
        let shaft = reg.state_of("create:shaft", None);
        assert!(shaft >= create_adapter::blockstates::DEFAULT_BASE_STATE_ID);
        assert_eq!(reg.name_of(shaft), "create:shaft");
        let rotated = reg.with_prop(shaft, "axis", "y");
        assert_eq!(reg.get_prop(rotated, "axis").as_deref(), Some("y"));
        assert_eq!(
            reg.canonical_state(rotated),
            "create:shaft[axis=y]"
        );
        assert!(reg.is_solid_render(shaft));
        assert!(!reg.is_air(shaft));
        assert!(!reg.is_replaceable(shaft));
        // Vanilla states are untouched by the extension.
        assert_eq!(reg.name_of(0), "minecraft:air");
    }

    /// Regression: `live_create_tick_body` must drive the factory through
    /// `CreateFactory::step_tick`'s parallel region stepping and idle-sleep
    /// bookkeeping — not just drain kinetic tags. A placed network creates
    /// a real region; once it goes idle the scheduler parks it and later
    /// ticks skip it entirely (counted in `idle_export_skips`).
    #[cfg(megu_vanilla_data)]
    #[test]
    fn create_factory_parallel_step_and_idle_sleep_are_wired() {
        let _g = world_guard();
        arm();
        let (wx, wy, wz) = W8;
        // water -> water_wheel(x) -> shaft(x): one kinetic region, no items.
        let water = (wx + 1, wy, wz);
        let shaft = (wx - 1, wy, wz);
        for c in [water, shaft] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);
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

        // First live tick: the region is stepped through step_tick.
        let _ = live_create_tick_body();
        live_create_with(|rt| {
            assert!(
                rt.factory.active_regions_last_tick() >= 1 || rt.factory.sleeping_regions() >= 1,
                "step_tick must step or park the placed region"
            );
        });

        // Idle region parks: subsequent ticks skip it entirely and count
        // the skipped exports — proof the sleep path is live, not
        // decorative. (`active_regions_last_tick` can transiently report
        // scheduler error results if a concurrent test rewinds the shared
        // tick clock, so the counters are the stable signal.)
        for _ in 0..4 {
            let _ = live_create_tick_body();
        }
        live_create_with(|rt| {
            assert!(
                rt.factory.sleeping_regions() >= 1,
                "idle region must be parked asleep"
            );
            assert!(
                rt.factory.idle_export_skips() > 0,
                "skipped idle exports must be counted"
            );
        });

        for c in [water, shaft] {
            clear(c.0, c.1, c.2);
        }
        clear(wx, wy, wz);
    }

    // ---------- .nbt schematic placement + end-to-end duct flow ----------

    fn nbt_name(out: &mut Vec<u8>, name: &str) {
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }

    fn nbt_str(name: &str, value: &str) -> Vec<u8> {
        let mut t = vec![8];
        nbt_name(&mut t, name);
        t.extend_from_slice(&(value.len() as u16).to_be_bytes());
        t.extend_from_slice(value.as_bytes());
        t
    }

    fn nbt_int(name: &str, value: i32) -> Vec<u8> {
        let mut t = vec![3];
        nbt_name(&mut t, name);
        t.extend_from_slice(&value.to_be_bytes());
        t
    }

    /// `name: [x, y, z]` as a `TAG_List` of three `TAG_Int` — the spelling
    /// Structure Blocks write for `size`/`pos`.
    fn nbt_int3(name: &str, v: [i32; 3]) -> Vec<u8> {
        let mut t = vec![9];
        nbt_name(&mut t, name);
        t.push(3);
        t.extend_from_slice(&3i32.to_be_bytes());
        for n in v {
            t.extend_from_slice(&n.to_be_bytes());
        }
        t
    }

    /// `TAG_Compound` payload (named children + `TAG_End`) without a
    /// tag/name header — the shape list elements and the root take.
    fn nbt_compound_payload(fields: Vec<Vec<u8>>) -> Vec<u8> {
        let mut p = Vec::new();
        for f in fields {
            p.extend_from_slice(&f);
        }
        p.push(0);
        p
    }

    fn nbt_named_compound(name: &str, fields: Vec<Vec<u8>>) -> Vec<u8> {
        let mut t = vec![10];
        nbt_name(&mut t, name);
        t.extend_from_slice(&nbt_compound_payload(fields));
        t
    }

    fn nbt_list(name: &str, elem_tag: u8, items: Vec<Vec<u8>>) -> Vec<u8> {
        let mut t = vec![9];
        nbt_name(&mut t, name);
        t.push(elem_tag);
        t.extend_from_slice(&(items.len() as i32).to_be_bytes());
        for i in items {
            t.extend_from_slice(&i);
        }
        t
    }

    /// One structure-block `.nbt` document: `size`, a `palette` of
    /// `(Name, partial Properties)` entries, and `blocks` of
    /// `(pos, state-index)` pairs.
    fn structure_nbt(
        size: [i32; 3],
        palette: &[(&str, &[(&str, &str)])],
        blocks: &[([i32; 3], usize)],
    ) -> Vec<u8> {
        let mut root = nbt_int3("size", size);
        let pal: Vec<Vec<u8>> = palette
            .iter()
            .map(|(id, props)| {
                let mut fields = vec![nbt_str("Name", id)];
                if !props.is_empty() {
                    fields.push(nbt_named_compound(
                        "Properties",
                        props.iter().map(|(k, v)| nbt_str(k, v)).collect(),
                    ));
                }
                nbt_compound_payload(fields)
            })
            .collect();
        root.extend_from_slice(&nbt_list("palette", 10, pal));
        let bl: Vec<Vec<u8>> = blocks
            .iter()
            .map(|(pos, state)| {
                nbt_compound_payload(vec![nbt_int3("pos", *pos), nbt_int("state", *state as i32)])
            })
            .collect();
        root.extend_from_slice(&nbt_list("blocks", 10, bl));
        let mut out = vec![10, 0, 0];
        out.extend_from_slice(&root);
        out.push(0);
        out
    }

    /// Single-member RFC 1952 gzip wrapper around stored deflate blocks —
    /// real framing so the loader exercises its full header/inflate/
    /// CRC32-trailer path.
    fn gzip_stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        let mut chunks = data.chunks(0xffff).peekable();
        if chunks.peek().is_none() {
            out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
        }
        while let Some(chunk) = chunks.next() {
            let len = chunk.len() as u16;
            out.push(u8::from(chunks.peek().is_none()));
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&megu_core::hash::crc32_ieee(data).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn m3c_schematic_preflight_aborts_before_any_cell_write() {
        let _g = world_guard();
        arm();
        let (ox, oy, oz) = (9_000_000, 80, 1_300);
        clear(ox, oy, oz);
        clear(ox + 1, oy, oz);
        let stone = name_to_state("stone").expect("stone state");
        put(DimId::Overworld, ox + 1, oy, oz, stone);
        let nbt = structure_nbt(
            [2, 1, 1],
            &[("minecraft:stone", &[])],
            &[([0, 0, 0], 0), ([1, 0, 0], 0)],
        );
        let err = live_place_nbt_schematic_in_dim(DimId::Overworld, (ox, oy, oz), &nbt)
            .expect_err("obstructed schematic must reject in preflight");
        assert!(err.contains("obstructed"), "{err}");
        assert_eq!(block_at_dim(DimId::Overworld, ox, oy, oz), 0);
        assert_eq!(block_at_dim(DimId::Overworld, ox + 1, oy, oz), stone);
        clear(ox + 1, oy, oz);
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    const W9: (i32, i32, i32) = (9_000_000, 80, 1_100);
    const W10: (i32, i32, i32) = (9_000_000, 80, 1_200);
    /// Cells the synthetic-mod machine/transport tests own: no other test writes
    /// here, so their kinetic neighbourhood is exactly what they place.
    ///
    /// `W11`'s x origin sits mid-cell (`mod_offload::region_scheduler::REGION_SIDE_BLOCKS`
    /// wide, here offset 8 of 0..32) because its train spreads west from the
    /// origin, exactly like `W1`. The factory's kinetic graph is region-local, so
    /// a machine test whose generator and machine land in different cells would
    /// solve a component with no generator in it. `W12` only spreads vertically,
    /// which never changes the column region.
    pub(crate) const W11: (i32, i32, i32) = (9_000_008, 80, 1_300);
    pub(crate) const W12: (i32, i32, i32) = (9_000_000, 80, 1_400);

    /// End-to-end: a gzipped `.nbt` Create factory — creative motor ->
    /// shaft -> mechanical press over a depot fed by chute -> andesite
    /// funnel -> two belts — is placed through
    /// `live_place_nbt_schematic_in_dim`, then an iron ingot dropped into
    /// the chute rides the whole duct chain and lands on the depot as a
    /// pressed `create:iron_sheet`.
    #[test]
    fn create_nbt_schematic_duct_chain_presses_iron() {
        let _g = world_guard();
        arm();
        let (ox, oy, oz) = W9;
        let cells: [[i32; 3]; 10] = [
            [0, 1, 0], // chute
            [0, 0, 0], // funnel (insert mode: staged items push out east)
            [1, 0, 0], // belt
            [2, 0, 0], // belt
            [3, 0, 0], // depot
            [4, 0, 0], // brass casing (decorative)
            [4, 1, 0], // andesite casing (decorative)
            [1, 2, 0], // creative motor
            [2, 2, 0], // shaft
            [3, 2, 0], // mechanical press (2 over the depot)
        ];
        for [dx, dy, dz] in cells {
            clear(ox + dx, oy + dy, oz + dz);
        }
        let nbt = structure_nbt(
            [5, 3, 1],
            &[
                ("create:chute", &[("facing", "east")]),
                (
                    "create:andesite_funnel",
                    &[("extracting", "false"), ("facing", "east")],
                ),
                ("create:belt", &[("facing", "east")]),
                ("create:depot", &[]),
                ("create:brass_casing", &[]),
                ("create:andesite_casing", &[]),
                ("create:creative_motor", &[("facing", "east")]),
                ("create:shaft", &[("axis", "x")]),
                ("create:mechanical_press", &[("facing", "east")]),
            ],
            &[
                (cells[0], 0),
                (cells[1], 1),
                (cells[2], 2),
                (cells[3], 2),
                (cells[4], 3),
                (cells[5], 4),
                (cells[6], 5),
                (cells[7], 6),
                (cells[8], 7),
                (cells[9], 8),
            ],
        );
        let report =
            live_place_nbt_schematic_in_dim(DimId::Overworld, (ox, oy, oz), &gzip_stored(&nbt))
                .expect("schematic must place");
        assert_eq!(report.placed_blocks, 10);
        assert_eq!(report.unresolved_palette_entries, 0);
        assert_eq!(report.skipped_blocks, 0);
        assert_eq!(
            report.kinetic_nodes_armed, 10,
            "every Create cell must register in the live runtime"
        );

        // The placed press must be a Running node on the motor's network.
        let press_pos = pos_of((ox + 3, oy + 2, oz));
        live_create_with(|rt| {
            let sol = rt
                .factory
                .kinetic_solution(press_pos)
                .expect("press registers in the kinetic graph");
            assert!(
                matches!(
                    sol.status,
                    mod_offload::kinetic_graph::NetworkStatus::Running
                ),
                "press must be powered, got {:?}",
                sol.status
            );
        });

        // Drop one ingot into the chute and let the duct chain carry it.
        let iron = name_to_item("minecraft:iron_ingot").expect("iron item");
        assert!(live_create_duct_insert(
            DimId::Overworld,
            ox,
            oy + 1,
            oz,
            iron
        ));
        let depot_pos = pos_of((ox + 3, oy, oz));
        let sheet = name_to_item("create:iron_sheet").expect("sheet item");
        assert!(
            step_until(2_000, |rt| rt
                .held
                .get(&depot_pos)
                .is_some_and(|h| h.items.as_slice() == [sheet])),
            "iron must flow chute -> funnel -> belts -> depot and press to a sheet"
        );

        for [dx, dy, dz] in cells {
            clear(ox + dx, oy + dy, oz + dz);
        }
    }

    /// The extracting pull path: a belt dead-ending into air accumulates
    /// items in its output FIFO; a `create:brass_funnel` facing the belt
    /// with `extracting=true` pulls one per cycle into the depot attached
    /// behind it.
    #[test]
    fn create_extracting_funnel_pulls_belt_end_into_depot() {
        let _g = world_guard();
        arm();
        let (ox, oy, oz) = W10;
        let belt = (ox, oy, oz);
        let funnel = (ox + 1, oy, oz);
        let depot = (ox + 2, oy, oz);
        for c in [belt, funnel, depot] {
            clear(c.0, c.1, c.2);
        }
        put(
            DimId::Overworld,
            belt.0,
            belt.1,
            belt.2,
            state_of("create:belt", &[("facing", "north")]),
        );
        put(
            DimId::Overworld,
            funnel.0,
            funnel.1,
            funnel.2,
            state_of(
                "create:brass_funnel",
                &[("facing", "west"), ("extracting", "true")],
            ),
        );
        put(
            DimId::Overworld,
            depot.0,
            depot.1,
            depot.2,
            state_of("create:depot", &[]),
        );

        let iron = name_to_item("minecraft:iron_ingot").expect("iron item");
        assert!(live_create_duct_insert(
            DimId::Overworld,
            belt.0,
            belt.1,
            belt.2,
            iron
        ));
        let depot_pos = pos_of(depot);
        assert!(
            step_until(200, |rt| rt
                .held
                .get(&depot_pos)
                .is_some_and(|h| h.items.as_slice() == [iron])),
            "extracting funnel must pull the belt-end item into the depot"
        );

        for c in [belt, funnel, depot] {
            clear(c.0, c.1, c.2);
        }
    }

    // ---------- SERVER-LIVE-MOD-BRIDGE-OPT-WIRE ----------

    /// Fresh coordinates for the optimizer/forge tests, disjoint from the
    /// `W1`..`W10` ranges the transport tests own.
    pub(crate) const WOPT1: (i32, i32, i32) = (9_000_008, 80, 1_400);
    pub(crate) const WOPT2: (i32, i32, i32) = (9_000_008, 80, 1_500);
    pub(crate) const WOPT3: (i32, i32, i32) = (9_000_008, 80, 1_600);

    /// Reset every `live_opt_wire` process-global between tests so stale
    /// cadences, memo entries, forge endpoints and catch-up limits never
    /// leak across cases.
    pub(crate) fn opt_reset() {
        live_auto_optimizer_reset();
        *live_lazy_catchup_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = LiveLazyCatchUpState::default();
        *live_colossal_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = LiveColossalAndForgeRegistry::default();
        live_cap_reset();
        // The block probe's id source prefers the JAR registry plan —
        // drop any plan a previous test installed so an empty world cell
        // probes as air/unloaded rather than a stale modded id.
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.registry_plan = None;
        }
    }

}
