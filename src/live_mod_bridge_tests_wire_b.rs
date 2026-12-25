// SPDX-License-Identifier: LGPL-3.0-or-later
// Test module `wire_mods_tests` (second half). Same module scope, so every
// fixture the first half defines is reachable through the one explicit import.
#[cfg(all(test, feature = "mod-suite"))]
mod wire_mods_tests_scan {
    use super::*;
    use crate::block_registry::LIVE_CREATE_TEST_GATE;
    use super::live_create_tests::live_create_tick_body;
    use mod_adapter_core::mixin_lifter::StandardEventHook;
    use super::wire_mods_tests::{fresh_suite, Ev, ann, ev_s, ev_cls, meth, build_class, lmb_test_jar, INJECT, at, mixin, lmb_fabric_manifest, lmb_inject_jar, lmb_culinary_jar, lmb_temp_dir, lmb_socket_pair, lmb_client, lmb_read_frame, lmb_decode_payload, lmb_silent};

    #[test]
    fn w_mod_live_mixed_loader_boot_and_manifest_diagnostics() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("dual-loader");
        let fabric = br#"{"schemaVersion":1,"id":"fabricharm","version":"1.0.0",
            "environment":"*","depends":{"mylibrary":">=1.0"}}"#;
        let neoforge = br#"modLoader="javafml"
loaderVersion="[4.0.39]"
license="MIT"
[[mods]]
modId="neoharm"
version="2.0.0"
"#;
        let duplicate = br#"modLoader="javafml"
loaderVersion="[4.0.39]"
license="MIT"
[[mods]]
modId="fabricharm"
version="3.0.0"
"#;
        std::fs::write(
            dir.join("fabricharm-1.jar"),
            lmb_test_jar(&[("fabric.mod.json", fabric)]),
        )
        .unwrap();
        std::fs::write(
            dir.join("neoharm-2.jar"),
            lmb_test_jar(&[("META-INF/neoforge.mods.toml", neoforge)]),
        )
        .unwrap();
        std::fs::write(
            dir.join("z-fabricharm-3.jar"),
            lmb_test_jar(&[("META-INF/neoforge.mods.toml", duplicate)]),
        )
        .unwrap();

        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        assert_eq!(
            suite.dual_loader.unified_mod_ids(),
            ["fabricharm", "neoharm"]
        );
        assert_eq!(suite.dual_loader.duplicate_conflicts.len(), 1);
        assert_eq!(
            suite.dual_loader.duplicate_conflicts[0].mod_id,
            "fabricharm"
        );
        assert_eq!(suite.dual_loader.missing_dependencies.len(), 1);
        assert_eq!(
            suite.dual_loader.missing_dependencies[0].required_mod_id,
            "mylibrary"
        );
        assert_eq!(suite.reports.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn w_mod_live_cafebabe_damage_hook_executes_without_jvm() {
        let _guard = crate::world_guard();
        fresh_suite();
        let class = lmb_halve_damage_class();
        assert_eq!(&class[..4], &[0xca, 0xfe, 0xba, 0xbe]);

        // A valid onDamage method alone is not enough to activate a Tier 3 JAR.
        let dir = lmb_temp_dir("damage-class");
        std::fs::write(
            dir.join("damagehook-1.jar"),
            lmb_test_jar(&[
                ("fabric.mod.json", &lmb_fabric_manifest("damagehook")),
                ("example/DamageHook.class", &class),
            ]),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(suite.admitted_jars.contains("damagehook-1.jar"));
        assert_eq!(suite.reports[0].tier, AdaptationTier::Tier3FallbackRequired);
        assert!(suite.damage_hooks.is_empty());

        // The exact same bytecode can execute in an admitted Tier 2 JAR.
        lmb_arm_damage_dispatch(&lmb_damage_dispatch_jar(&class));
        assert_eq!(live_mod_eval_damage_event(14.0), (7.0, false));
        assert_eq!(live_mod_eval_damage_event(6.0), (6.0, false));
        assert!(live_mod_eval_damage_event(f32::NAN).0.is_nan());
        fresh_suite();
    }

    // ---------- live EntityDamagePre dispatch ----------

    /// `example/DamageHook.onDamage` bytecode: `event.setDamage(
    /// event.getDamage() * 0.5)` when the hit exceeds 10 — observes and
    /// rewrites, never cancels.
    fn lmb_halve_damage_class() -> Vec<u8> {
        use mod_adapter_core::bytecode_subset_vm::testkit::{ClassAssembler, MethodSpec};
        let mut asm = ClassAssembler::new("example/DamageHook");
        let get = asm.cp.method_ref("megu/api/Event", "getDamage", "()F");
        let set = asm.cp.method_ref("megu/api/Event", "setDamage", "(F)V");
        let ten = asm.cp.float(10.0);
        let half = asm.cp.float(0.5);
        let code = vec![
            0x2a,
            0xb6,
            (get >> 8) as u8,
            get as u8,
            0x12,
            ten as u8,
            0x95,
            0x9e,
            0,
            14,
            0x2a,
            0x2a,
            0xb6,
            (get >> 8) as u8,
            get as u8,
            0x12,
            half as u8,
            0x6a,
            0xb6,
            (set >> 8) as u8,
            set as u8,
            0xb1,
        ];
        asm.finish(&[MethodSpec::new(
            "onDamage",
            "(Lmegu/api/Event;)V",
            4,
            1,
            code,
        )])
    }

    /// `example/CancelDamage.onDamage` bytecode: `event.cancel()`.
    fn lmb_cancel_damage_class() -> Vec<u8> {
        use mod_adapter_core::bytecode_subset_vm::testkit::{ClassAssembler, MethodSpec};
        let mut asm = ClassAssembler::new("example/CancelDamage");
        let cancel = asm.cp.method_ref("megu/api/Event", "cancel", "()V");
        let code = vec![0x2a, 0xb6, (cancel >> 8) as u8, cancel as u8, 0xb1];
        asm.finish(&[MethodSpec::new(
            "onDamage",
            "(Lmegu/api/Event;)V",
            2,
            1,
            code,
        )])
    }

    /// A jar carrying BOTH a liftable `LivingEntity#hurt` HEAD inject (fires
    /// `EntityDamagePre`) and the given verified `onDamage` class — the
    /// combined fixture proving the real production dispatch path, not
    /// just the VM evaluator.
    fn lmb_damage_dispatch_jar(damage_class: &[u8]) -> Vec<u8> {
        let mixin_class = build_class(
            "com/dmgmod/mixin/DamageMixin",
            vec![mixin(vec![(
                "value",
                Ev::Arr(vec![ev_cls("net/minecraft/world/entity/LivingEntity")]),
            )])],
            vec![meth(
                "onHurt",
                vec![ann(
                    INJECT,
                    vec![
                        ("method", ev_s("hurt")),
                        ("at", at("HEAD")),
                        ("cancellable", Ev::Z(true)),
                    ],
                    true,
                )],
            )],
        );
        let config = r#"{"required":true,"package":"com.dmgmod.mixin","mixins":["DamageMixin"]}"#;
        let manifest = lmb_fabric_manifest("dmgmod");
        lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("test.mixins.json", config.as_bytes()),
            ("com/dmgmod/mixin/DamageMixin.class", mixin_class.as_slice()),
            ("example/DamageHook.class", damage_class),
        ])
    }

    /// Install a scanned damage-dispatch jar as the armed suite.
    fn lmb_arm_damage_dispatch(jar: &[u8]) {
        let dir = lmb_temp_dir("damage-dispatch");
        std::fs::write(dir.join("dmgmod-1.jar"), jar).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn w_mod_live_damage_pre_passthrough_without_hooks_is_vanilla() {
        let _world = crate::world_guard();
        fresh_suite();
        // No suite, no hooks: the fast gate is clear and the amount passes
        // through untouched — identical to a build without mod-suite.
        assert!(!HAS_LIVE_MOD_HOOKS.load(Ordering::Relaxed));
        assert_eq!(live_mod_entity_damage_pre(9.5), Some(9.5));
        let (client, _rx) = crate::effect_tests::client_pair();
        let client = std::sync::Arc::new(client);
        assert!(live_mob_damage_player(
            &client,
            [1.0, 64.0, 1.0],
            10.0,
            None,
            None
        ));
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 10.0);
    }

    #[test]
    fn w_mod_live_damage_pre_binding_and_hook_observe_rewrite_cancel() {
        let _world = crate::world_guard();
        fresh_suite();

        // Rewriting handler + EntityDamagePre binding armed.
        lmb_arm_damage_dispatch(&lmb_damage_dispatch_jar(&lmb_halve_damage_class()));
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(suite.lifted_hooks.len(), 1);
            assert_eq!(suite.damage_hooks.len(), 1);
        }
        assert!(HAS_LIVE_MOD_HOOKS.load(Ordering::Relaxed));

        // Direct path: binding fires (counter proves dispatch), handler
        // observes 14 -> halves to 7; 6 stays 6.
        assert_eq!(live_mod_entity_damage_pre(14.0), Some(7.0));
        assert_eq!(live_mod_entity_damage_pre(6.0), Some(6.0));
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                suite.hook_fires.get(&StandardEventHook::EntityDamagePre),
                Some(&2)
            );
        }

        // Real damage path: a 14-damage mob hit lands as 7 hp damage.
        let (client, _rx) = crate::effect_tests::client_pair();
        let client = std::sync::Arc::new(client);
        assert!(live_mob_damage_player(
            &client,
            [1.0, 64.0, 1.0],
            14.0,
            None,
            None
        ));
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 13.0);
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                suite.hook_fires.get(&StandardEventHook::EntityDamagePre),
                Some(&3)
            );
        }

        // Cancelling handler: same dispatch path returns None and the real
        // damage path refuses the hit outright — hp untouched.
        lmb_arm_damage_dispatch(&lmb_damage_dispatch_jar(&lmb_cancel_damage_class()));
        assert_eq!(live_mod_entity_damage_pre(9.0), None);
        let (client, _rx) = crate::effect_tests::client_pair();
        let client = std::sync::Arc::new(client);
        assert!(!live_mob_damage_player(
            &client,
            [1.0, 64.0, 1.0],
            9.0,
            None,
            None
        ));
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);

        fresh_suite();
    }

    #[test]
    fn live_mod_bridge_vanilla_player_has_no_magic_sync() {
        use super::live_mod_bridge_magic_tests::reset_magic;

        let _world = crate::world_guard();
        fresh_suite();
        reset_magic();

        let (client, mut peer) = lmb_client("vanilla_magic_probe", 977_305);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&client));
        live_mod_tick();
        let no_initial_frame = lmb_silent(&mut peer);
        let no_mana_pool = !live_mod_magic_remove_player(client.uuid);

        live_mod_magic_register_status(lmb_magic::StatusEffectDefinition {
            id: "test:ward".into(),
            ..lmb_magic::StatusEffectDefinition::default()
        })
        .unwrap();
        live_mod_tick();
        let frame = lmb_read_frame(&mut peer, &mut Vec::new());
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|player| player.eid != client.eid);
        reset_magic();

        assert!(no_initial_frame, "vanilla tick emitted a packet");
        assert!(no_mana_pool, "vanilla tick initialized a ManaPool");
        let (id, body) = frame.expect("configured magic sends an initial snapshot");
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, body) = lmb_decode_payload(&body);
        assert_eq!(channel, lmb_magic::MAGIC_CHANNEL);
        assert_eq!(lmb_magic::decode_magic_sync(&body).unwrap().max_mana, 100.0);
    }

    #[test]
    fn w_mod_live_tick_hooks_fire_on_server_tick_path() {
        let _world = crate::world_guard();
        fresh_suite();

        // Zero hooks: the real tick path dispatches nothing.
        live_mod_tick();
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert!(suite.hook_fires.is_empty());
        }

        // A liftable `ServerLevel#tick` HEAD inject binds ServerTickPre;
        // the production `live_mod_tick` must actually dispatch it.
        let dir = lmb_temp_dir("tick-dispatch");
        std::fs::write(
            dir.join("tickmod-1.jar"),
            lmb_inject_jar(
                "com/tickmod",
                "net/minecraft/server/level/ServerLevel",
                "tick",
            ),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();
        let _ = std::fs::remove_dir_all(dir);

        live_mod_tick();
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                suite.hook_fires.get(&StandardEventHook::ServerTickPre),
                Some(&1),
                "registered tick binding must fire on the real tick path"
            );
        }
        fresh_suite();
    }

    #[test]
    fn w_mod_live_pot_sleep_completion_and_unknown_addon_cutting() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("pot-cutting");
        std::fs::write(
            dir.join("farmersdelight.jar"),
            lmb_culinary_jar("farmersdelight"),
        )
        .unwrap();
        let addon_manifest = br#"{"schemaVersion":1,"id":"unknownaddon","version":"1.0.0"}"#;
        let cutting = br#"{"type":"unknownaddon:cutting",
            "ingredients":[{"item":"minecraft:carrot"}],
            "tool":{"item":"unknownaddon:knife"},
            "result":[{"item":"unknownaddon:carrot_slices","count":3}]}"#;
        std::fs::write(
            dir.join("unknownaddon.jar"),
            lmb_test_jar(&[
                ("fabric.mod.json", addon_manifest),
                ("data/unknownaddon/recipes/carrot_slices.json", cutting),
            ]),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        assert!(suite.culinary_stats.cutting_recipes >= 2);
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        let key = (DimId::Overworld, 10, 64, -3);
        let mut pot = CookingPotState::new();
        assert!(pot.insert_input("minecraft:carrot", 1));
        pot.container = Some(("minecraft:bowl".into(), 1));
        live_mod_set_cooking_pot(key.0.raw(), key.1, key.2, key.3, pot.clone(), 100);
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert!(suite.cooking_pots[&key]
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pot()
                .is_sleeping());
            assert!(suite.cooking_deadlines.is_empty());
        }
        assert!(live_mod_tick_cooking_pots(100_000).is_empty());
        pot.heated = true;
        live_mod_set_cooking_pot(key.0.raw(), key.1, key.2, key.3, pot, 100_000);
        assert!(live_mod_tick_cooking_pots(100_199).is_empty());
        let completed = live_mod_tick_cooking_pots(100_200);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].0, key);
        assert_eq!(completed[0].1.result_item, "farmersdelight:test_soup");
        assert!(live_mod_tick_cooking_pots(100_201).is_empty());
        let cut = live_mod_cutting_board_use("minecraft:carrot", "unknownaddon:knife", 42).unwrap();
        assert_eq!(cut.outputs, [("unknownaddon:carrot_slices".to_string(), 3)]);
        live_mod_remove_cooking_pot(key.0.raw(), key.1, key.2, key.3);
        assert!(live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cooking_pots
            .is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn w_mod_live_accessory_aggregation_and_msh1_probe() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use mod_adapter_core::ecosystem_compat::{AttributeModifier, ModifierOperation};

        fresh_suite();
        let attr = "minecraft:generic.armor";
        let ring = AccessoryItem::new("example:ring", ["ring"]).with_modifiers(vec![
            AttributeModifier {
                attribute: attr.into(),
                operation: ModifierOperation::AddValue,
                amount: 2.0,
            },
            AttributeModifier {
                attribute: attr.into(),
                operation: ModifierOperation::AddMultipliedBase,
                amount: 0.1,
            },
            AttributeModifier {
                attribute: attr.into(),
                operation: ModifierOperation::AddMultipliedTotal,
                amount: 0.25,
            },
        ]);
        live_mod_equip_accessory("alice", "ring", 0, ring.clone()).unwrap();
        assert!(matches!(
            live_mod_equip_accessory("alice", "ring", 0, ring.clone()),
            Err(AccessoryError::SlotOccupied { .. })
        ));
        assert!(live_mod_accessory_attributes("bob").is_empty());
        let totals = live_mod_accessory_attributes("alice");
        assert_eq!(totals[attr].add_value, 2.0);
        assert_eq!(totals[attr].add_multiplied_base, 0.1);
        assert_eq!(totals[attr].add_multiplied_total, 0.25);
        assert_eq!(totals[attr].apply(20.0), 30.0);
        live_mod_equip_accessory("bob", "ring", 1, ring).unwrap();
        assert_eq!(live_mod_accessory_attributes("bob")[attr].apply(20.0), 30.0);

        assert!(live_mod_sync_root_hash_probe().is_none());
        let dir = lmb_temp_dir("msh1");
        let file = dir.join("manifest.json");
        let json = format!(
            r#"{{"entries":[{{"mod_id":"jei","file_name":"jei.jar",
            "download_url":"https://cdn.modrinth.com/data/jei/jei.jar",
            "sha256_hex":"{}","size_bytes":12345}}]}}"#,
            "a".repeat(64),
        );
        std::fs::write(&file, json).unwrap();
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .arm_mod_sync_json(&file);
        let probe = live_mod_sync_root_hash_probe().expect("armed MSH1 probe");
        assert_eq!(probe.len(), 36);
        assert_eq!(&probe[..4], b"MSH1");
        assert_eq!(
            lmb_sync::decode_root_hash_probe(&probe).unwrap(),
            probe[4..]
        );
        assert!(live_mod_sync_manifest_for_client_probe(Some(&probe)).is_none());
        let mut mismatch = probe;
        mismatch[10] ^= 1;
        assert!(live_mod_sync_manifest_for_client_probe(Some(&mismatch))
            .unwrap()
            .starts_with(b"MSY1"));
        assert!(live_mod_sync_manifest_for_client_probe(None).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[cfg(feature = "create-offload")]
    #[test]
    fn mega_w3_live_mod_bridge_culinary_season_magic_and_harvest_execute() {
        use mod_adapter_core::dimension_mod as dim_mod;

        let _guard = crate::world_guard();
        crate::wire_mods_tests::fresh_suite();
        *live_magic_state().lock().unwrap_or_else(|e| e.into_inner()) = LiveMagicState::default();
        *dimension_mod_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = DimensionModRuntimeBridge::new();

        // ---- culinary: a real JAR scan feeds the live dispatchers ----
        let dir = lmb_temp_dir("mega-w3");
        std::fs::write(
            dir.join("farmersdelight.jar"),
            lmb_culinary_jar("farmersdelight"),
        )
        .unwrap();
        let addon_manifest = br#"{"schemaVersion":1,"id":"unknownaddon","version":"1.0.0"}"#;
        let cutting = br#"{"type":"unknownaddon:cutting",
            "ingredients":[{"item":"minecraft:carrot"}],
            "tool":{"item":"unknownaddon:knife"},
            "result":[{"item":"unknownaddon:carrot_slices","count":3}]}"#;
        std::fs::write(
            dir.join("unknownaddon.jar"),
            lmb_test_jar(&[
                ("fabric.mod.json", addon_manifest),
                ("data/unknownaddon/recipes/carrot_slices.json", cutting),
            ]),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        // Heated pot with carrot + bowl completes the scanned recipe on its deadline.
        let key = (DimId::Overworld, 30, 64, 30);
        let mut pot = CookingPotState::new();
        assert!(pot.insert_input("minecraft:carrot", 1));
        pot.container = Some(("minecraft:bowl".into(), 1));
        pot.heated = true;
        live_mod_set_cooking_pot(key.0.raw(), key.1, key.2, key.3, pot, 500_000);
        assert!(live_mod_tick_cooking_pots(500_199).is_empty());
        let completed = live_mod_tick_cooking_pots(500_200);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].0, key);
        assert_eq!(completed[0].1.result_item, "farmersdelight:test_soup");
        assert_eq!(completed[0].1.completed_tick, 500_200);
        // The unknown addon's cutting recipe resolves through the same registry.
        let cut = live_mod_cutting_board_use("minecraft:carrot", "unknownaddon:knife", 7)
            .expect("addon cutting recipe");
        assert_eq!(cut.outputs, [("unknownaddon:carrot_slices".to_string(), 3)]);
        live_mod_remove_cooking_pot(key.0.raw(), key.1, key.2, key.3);

        // ---- SSN1 season sync on a real socket, deduplicated per player ----
        let (season_player, mut season_peer) = lmb_client("mega_w3_season", 977_300);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&season_player));
        assert!(live_mod_emit_season_sync(977_300, 0, 0.8));
        let mut stash = Vec::new();
        let (id, body) = lmb_read_frame(&mut season_peer, &mut stash).unwrap();
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, payload) = lmb_decode_payload(&body);
        assert_eq!(channel, "megu:season");
        assert!(payload.starts_with(b"SSN1"));
        assert!(!live_mod_emit_season_sync(977_300, 0, 0.8));
        assert!(lmb_silent(&mut season_peer));
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 977_300);

        // ---- right-click harvest: seed deducted from the loot, crop replanted ----
        assert_eq!(
            live_mod_try_qol_right_click_harvest(
                true,
                "minecraft:wheat",
                7,
                7,
                "minecraft:wheat",
                "minecraft:wheat_seeds",
                3,
                2
            ),
            Some((0, 3, 1))
        );
        assert!(live_mod_try_qol_right_click_harvest(
            true,
            "minecraft:wheat",
            7,
            7,
            "minecraft:wheat",
            "minecraft:wheat_seeds",
            3,
            0
        )
        .is_none());

        // ---- accessories: per-player slots + attribute aggregation ----
        let attr = "minecraft:generic.movement_speed";
        let ring = AccessoryItem::new("mega:ring", ["ring"]).with_modifiers(vec![
            mod_adapter_core::ecosystem_compat::AttributeModifier {
                attribute: attr.into(),
                operation: mod_adapter_core::ecosystem_compat::ModifierOperation::AddValue,
                amount: 0.05,
            },
        ]);
        live_mod_equip_accessory("mega_w3", "ring", 0, ring).unwrap();
        assert!(matches!(
            live_mod_equip_accessory(
                "mega_w3",
                "ring",
                0,
                AccessoryItem::new("mega:ring2", ["ring"])
            ),
            Err(AccessoryError::SlotOccupied { .. })
        ));
        assert_eq!(
            live_mod_accessory_attributes("mega_w3")[attr].apply(1.0),
            1.05
        );
        assert!(live_mod_accessory_attributes("mega_w3_stranger").is_empty());

        // ---- MAG1: mana shield absorbs, cast lands, sync frame encodes ----
        let uuid = [0x77; 16];
        live_mod_magic_set_attributes(uuid, lmb_magic::MagicAttributes::default()).unwrap();
        live_mod_magic_register_status(lmb_magic::StatusEffectDefinition {
            id: "mega:ward".into(),
            absorption_per_level: 4.0,
            ..lmb_magic::StatusEffectDefinition::default()
        })
        .unwrap();
        live_mod_magic_apply_status(uuid, "mega:ward", 0, 40).unwrap();
        assert_eq!(live_mod_magic_absorb_damage(uuid, 3.0), 0.0);
        assert_eq!(live_mod_magic_absorb_damage(uuid, 5.0), 4.0);
        let instant = lmb_magic::SpellDefinition {
            id: "mega:zap".into(),
            mana_cost: 10.0,
            base_cooldown_ticks: 4,
            cast: lmb_magic::SpellCastState::Instant,
            interrupt_on_damage: false,
            interrupt_on_move: false,
            steps: vec![lmb_magic::SpellNode {
                form: lmb_magic::SpellForm::SelfCast,
                effects: vec![lmb_magic::SpellEffect::Heal { base_amount: 5.0 }],
            }],
        };
        assert!(live_mod_magic_cast(uuid, &instant).is_ok());
        assert!(matches!(
            live_mod_magic_cast(uuid, &instant),
            Err(LiveMagicError::Cast(
                lmb_magic::CastError::OnCooldown { .. }
            ))
        ));
        let tick = live_mod_magic_tick_player(uuid).unwrap();
        let frame = tick.frame.expect("MAG1 sync frame");
        assert!(frame.windows(4).any(|w| w == b"MAG1"));

        // ---- dimension portal: transition -> intent -> anti-cheat grace ----
        {
            let mut b = dimension_mod_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            b.register_portal_rule(dim_mod::PortalRule::new(
                "megaw3:nether_portal",
                dim_mod::PortalTrigger::VerticalFrame {
                    frame_block: "minecraft:obsidian".into(),
                    min_width: 2,
                    min_height: 3,
                    max_width: 4,
                    max_height: 5,
                    igniter_item: "minecraft:flint_and_steel".into(),
                    portal_block: "minecraft:nether_portal".into(),
                },
                "minecraft:the_nether",
            ));
        }
        let transition = dim_mod::PortalTransition {
            rule_name: "megaw3:nether_portal".into(),
            target_dim: "minecraft:the_nether".into(),
            anchor: [0, 60, 0],
            cell_count: 6,
        };
        let (traveller, _tp) = lmb_client("mega_w3_travel", 977_301);
        let (control, _cp) = lmb_client("mega_w3_control", 977_302);
        for c in [&traveller, &control] {
            ac_test_set_player_preset(&c.name, AcPreset::Standard);
            let v = ac_check_move(c, (0.5, 80.0, 0.5), (0.6, 80.0, 0.5), false);
            assert!(matches!(v, AcMoveVerdict::Accept { .. }));
        }
        let source_pos = [4000.5, 70.0, -2000.5];
        let intent = {
            let b = dimension_mod_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            b.try_mod_portal_teleport(
                traveller.eid,
                DimId::Overworld,
                DimId::Nether,
                source_pos,
                &transition,
            )
            .expect("nether transition must produce a teleport intent")
        };
        assert_eq!(intent.target_dim, "minecraft:the_nether");
        assert_eq!(intent.expect_teleport_grace_ticks, 20);
        // Nether coordinate scale 8.0 maps x/z by source_scale / target_scale.
        assert!((intent.target_pos[0] - 500.0625).abs() < 1e-9);
        assert!((intent.target_pos[1] - 70.0).abs() < 1e-9);
        assert!((intent.target_pos[2] - (-250.0625)).abs() < 1e-9);
        let to = (
            intent.target_pos[0],
            intent.target_pos[1],
            intent.target_pos[2],
        );
        let v = ac_check_move(&traveller, (4000.5, 70.0, -2000.5), to, false);
        assert!(
            matches!(v, AcMoveVerdict::Accept { .. }),
            "portal grace must absorb the dimensional jump"
        );
        let v = ac_check_move(&control, (0.6, 80.0, 0.5), (4000.6, 80.0, -2000.5), false);
        assert!(
            matches!(v, AcMoveVerdict::Setback),
            "a non-portal jump of the same distance must still flag"
        );

        // Leave every global clean for the next test.
        *dimension_mod_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = DimensionModRuntimeBridge::new();
        *live_magic_state().lock().unwrap_or_else(|e| e.into_inner()) = LiveMagicState::default();
        fresh_suite();
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---------- MRS1 dynamic registry sync ----------

    /// Vanilla / unarmed: `live_mod_registry_sync_frame` must stay `None`
    /// and the join hook must put zero bytes on the wire.
    #[test]
    fn wire_mods_mrs1_vanilla_emits_nothing() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(2, Ordering::Relaxed);
        assert!(
            live_mod_registry_sync_frame().is_none(),
            "unarmed server must not emit an MRS1 frame"
        );
        let (mut send, mut peer) = lmb_socket_pair();
        live_mod_registry_sync_on_join(&mut send);
        assert!(
            lmb_silent(&mut peer),
            "vanilla join must emit no MRS1 packet"
        );
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// Create armed: the frame decodes under the client contract — `MRS1`
    /// magic, IEEE CRC32 and monotonic ids are all enforced by
    /// `decode_registry_sync_frame` — and carries the `create:*` item table.
    /// When `breg()` is loaded with the mod extension, block states join too.
    #[test]
    fn wire_mods_mrs1_create_armed_frame_decodes() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(1, Ordering::Relaxed);
        let frame = live_mod_registry_sync_frame().expect("armed Create must emit MRS1");
        assert!(frame.starts_with(b"MRS1"));
        let synced = mod_adapter_core::live_registry_bridge::decode_registry_sync_frame(&frame)
            .expect("server MRS1 frame must satisfy the client decoder");
        for name in ["create:shaft", "create:wrench", "create:brass_ingot"] {
            assert!(
                synced.items.values().any(|n| n == name),
                "missing create item {name}"
            );
        }
        if breg().and_then(|reg| reg.create_registry()).is_some() {
            assert!(
                synced
                    .block_states
                    .iter()
                    .any(|e| e.block_id == "create:shaft"),
                "armed Create registry must sync its block states"
            );
            assert!(synced
                .block_states
                .iter()
                .all(|e| { e.state_id >= create_adapter::blockstates::DEFAULT_BASE_STATE_ID }));
        }
        // The join path emits exactly one 0x19 custom_payload on the MRS1
        // channel carrying the identical frame bytes.
        let (mut send, mut peer) = lmb_socket_pair();
        live_mod_registry_sync_on_join(&mut send);
        let mut stash = Vec::new();
        let (id, body) = lmb_read_frame(&mut peer, &mut stash).expect("mrs1 frame");
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, payload) = lmb_decode_payload(&body);
        assert_eq!(channel, MOD_REGISTRY_SYNC_CHANNEL);
        assert_eq!(payload.as_slice(), &frame[..]);
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// The encoded `MRS1` frame is cached per registry revision: repeated
    /// joins get the same `Arc` (zero re-encode), and a rescan — which
    /// bumps `registry_revision` — forces exactly one rebuild that still
    /// produces byte-identical bytes for unchanged inputs.
    #[test]
    fn wire_mods_mrs1_frame_is_cached_and_rescan_rebuilds() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(1, Ordering::Relaxed);
        let first = live_mod_registry_sync_frame().expect("armed Create must emit MRS1");
        let second = live_mod_registry_sync_frame().expect("cache hit must emit MRS1");
        assert!(
            Arc::ptr_eq(&first, &second),
            "repeat joins must share one encoded frame"
        );

        // A real rescan of a scanned dir is the only production
        // invalidation path — drive it rather than poking fields.
        let dir = lmb_temp_dir("mrs1-rescan");
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.scan_mods_dir(&dir);
        }
        let third = live_mod_registry_sync_frame().expect("post-rescan join must emit MRS1");
        assert!(
            !Arc::ptr_eq(&first, &third),
            "registry revision bump must rebuild the frame"
        );
        assert_eq!(
            &first[..],
            &third[..],
            "unchanged inputs must rebuild byte-identical bytes"
        );
        let fourth = live_mod_registry_sync_frame().expect("second post-rescan join");
        assert!(
            Arc::ptr_eq(&third, &fourth),
            "rebuilt frame must cache again"
        );

        let _ = std::fs::remove_dir_all(&dir);
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// `MEGU_MODS_DIR` content: a scanned JAR's declared blockstates/items
    /// land in the suite's registry plan and ride the same MRS1 frame — block
    /// states in the one modded id space from `DEFAULT_BASE_STATE_ID`, items at
    /// the dedicated generic item base.
    #[test]
    fn wire_mods_mrs1_includes_mods_dir_registry_plan() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(2, Ordering::Relaxed);
        let dir = lmb_temp_dir("mrs1");
        let blockstates = br#"{"variants":{"axis=x,waterlogged=false":{"model":"testmod:block/rock"},"axis=y,waterlogged=false":{"model":"testmod:block/rock"}}}"#;
        let item_model = br#"{"parent":"minecraft:item/generated"}"#;
        let manifest = lmb_fabric_manifest("testmod");
        let jar = lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("assets/testmod/blockstates/rock.json", blockstates),
            ("assets/testmod/models/item/rock.json", item_model),
            ("assets/testmod/items/geode.json", item_model),
        ]);
        std::fs::write(dir.join("testmod.jar"), &jar).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        assert!(
            suite.registry_plan.is_some(),
            "adapted JAR must produce an MRS1 registry plan"
        );
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        let frame = live_mod_registry_sync_frame().expect("generic mods must emit MRS1");
        let synced = mod_adapter_core::live_registry_bridge::decode_registry_sync_frame(&frame)
            .expect("merged frame must satisfy the client decoder");
        let rock = synced
            .block_states
            .iter()
            .find(|e| e.block_id == "testmod:rock")
            .expect("testmod:rock block state missing");
        assert!(rock.state_id >= create_adapter::blockstates::DEFAULT_BASE_STATE_ID);
        assert!(rock.properties.iter().any(|(k, v)| k == "axis" && v == "x"));
        assert!(
            synced.items.values().any(|n| n == "testmod:geode"),
            "testmod:geode item missing"
        );
        assert!(
            synced
                .items
                .keys()
                .all(|id| *id >= LIVE_MRS_GENERIC_ITEM_BASE),
            "generic item ids must stay in their dedicated range"
        );

        let _ = std::fs::remove_dir_all(&dir);
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// P2 regression — one id space, JAR-first (fails on the pre-wave shape,
    /// where the plan started at `1_000_000` while the adapter registry started
    /// at `DEFAULT_BASE_STATE_ID`). A JAR that ships `create:*` blockstate
    /// tables must place every block at the SAME state id in
    /// (a) the adapter registry `create_registry_with_mod_data` builds,
    /// (b) the authoritative table the live bridge publishes and `BReg`
    /// extends, and (c) the MRS1 plan the client is handed — including the
    /// JAR-only Create blocks the 31-block catalog never listed.
    #[test]
    fn wire_mods_jar_first_create_ids_match_the_adapter_registry() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        let dir = lmb_temp_dir("jar-first-create");
        let shaft = br#"{"variants":{"axis=x":{"model":"create:block/shaft"},"axis=y":{"model":"create:block/shaft"},"axis=z":{"model":"create:block/shaft"}}}"#;
        let cogwheel = br#"{"variants":{"axis=x":{"model":"create:block/cogwheel"},"axis=y":{"model":"create:block/cogwheel"}}}"#;
        // A real Create 6.x block the built-in catalog never listed.
        let encased_fan = br#"{"variants":{"facing=north":{"model":"create:block/encased_fan"},"facing=south":{"model":"create:block/encased_fan"}}}"#;
        let manifest = lmb_fabric_manifest("create");
        let jar = lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("assets/create/blockstates/shaft.json", shaft),
            ("assets/create/blockstates/cogwheel.json", cogwheel),
            ("assets/create/blockstates/encased_fan.json", encased_fan),
        ]);
        std::fs::write(dir.join("create-6.0.10.jar"), &jar).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        let plan = suite.registry_plan.clone().expect("JAR-loaded plan");
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        // (a) The adapter registry the same JAR builds.
        let mut ids = mod_adapter_core::data_loader::ItemFluidIdTable::new();
        let loaded = mod_adapter_core::data_loader::load_from_stored_zip(&jar, &mut ids)
            .expect("adapter JAR blockstate harvest");
        let catalog = create_adapter::blockstates::create_registry_with_mod_data(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
            &loaded,
        )
        .expect("adapter registry");
        // (b) The authoritative table the live bridge publishes (what
        // `BReg::extend_create_registry` appends).
        let live = live_create_block_registry().expect("published JAR-first table");

        for block_id in ["create:shaft", "create:cogwheel", "create:encased_fan"] {
            let catalog_state = catalog
                .default_state(block_id)
                .unwrap_or_else(|| panic!("{block_id} missing from the adapter registry"));
            // (c) The plan answers the registry's own id — one space.
            assert_eq!(
                plan.state_of(block_id),
                Some(catalog_state),
                "plan and adapter registry must share one id for {block_id}"
            );
            assert_eq!(
                live.default_state(block_id),
                Some(catalog_state),
                "the published table must project the same id for {block_id}"
            );
            assert_eq!(
                live_mod_state_for_name(block_id, &[]),
                plan.state_of(block_id),
                "live resolution must answer the plan id for {block_id}"
            );
        }
        // The JAR-only block is registered in the one space, not a second one,
        // and the JAR's own property table (not the catalog's) is what applies.
        let fan = plan
            .state_of("create:encased_fan")
            .expect("encased fan state");
        assert_eq!(
            catalog.encode_canonical(fan),
            Some("create:encased_fan[facing=north]")
        );
        assert_eq!(
            catalog.decode_canonical("create:encased_fan[facing=south]"),
            Some(fan + 1)
        );
        assert_eq!(
            live_mod_state_canonical(fan).as_deref(),
            catalog.encode_canonical(fan)
        );

        // The catalog is only the seed: blocks the JAR did not declare stay at
        // `Provenance::NameFallback` and are still in the same space.
        let provenance = live_mod_block_registry_provenance().expect("published provenance");
        assert!(provenance.jar_blockstates_loaded);
        assert_eq!(provenance.jar_blockstate_blocks, 3);
        assert_eq!(
            provenance.name_fallback_blocks,
            create_adapter::blockstates::core_create_block_defs().len() - 2
        );
        assert_eq!(provenance.base_block_state_id, plan.base_block_state_id);

        let _ = std::fs::remove_dir_all(&dir);
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    /// P2 regression: arbitrary modpack namespaces (`othermod:`, `secondmod:`)
    /// register in the SAME unified id space as `create:*` — deterministic
    /// sorted order, contiguous ids, zero collisions, and Save-v2 canonical
    /// strings that round-trip through every consumer.
    #[test]
    fn wire_mods_jar_first_third_party_namespaces_share_the_one_space() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        // Create itself stays unarmed: an arbitrary modpack namespace must not
        // need the flagship adapter's catalog to get a state id.
        LIVE_CREATE_TEST_GATE.store(2, Ordering::Relaxed);
        let dir = lmb_temp_dir("jar-first-third-party");
        let crusher = br#"{"variants":{"facing=north":{"model":"othermod:block/crusher"},"facing=south":{"model":"othermod:block/crusher"}}}"#;
        let pipe = br#"{"variants":{"":{"model":"secondmod:block/pipe"}}}"#;
        let shaft = br#"{"variants":{"axis=x":{"model":"create:block/shaft"},"axis=y":{"model":"create:block/shaft"}}}"#;
        let manifest = lmb_fabric_manifest("othermod");
        let jar = lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("assets/othermod/blockstates/crusher.json", crusher),
            ("assets/secondmod/blockstates/pipe.json", pipe),
            ("assets/create/blockstates/shaft.json", shaft),
        ]);
        std::fs::write(dir.join("othermod-1.0.jar"), &jar).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        let plan = suite.registry_plan.clone().expect("JAR-loaded plan");
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        let registry = live_create_block_registry().expect("published JAR-first table");
        // One contiguous space from the single base, no duplicate ids.
        assert_eq!(
            plan.base_block_state_id,
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID
        );
        assert_eq!(plan.block_states.len(), registry.state_count());
        let mut seen = BTreeSet::new();
        for (offset, entry) in plan.block_states.iter().enumerate() {
            assert_eq!(
                entry.state_id,
                plan.base_block_state_id + offset as u32,
                "{} is not contiguous",
                entry.block_id
            );
            assert!(
                seen.insert(entry.state_id),
                "duplicate id {}",
                entry.state_id
            );
            assert_eq!(
                registry
                    .state(entry.state_id)
                    .map(|state| state.block_id.as_str()),
                Some(entry.block_id.as_str())
            );
        }
        // Every namespace landed in that one table, sorted canonically.
        let block_ids: Vec<&str> = registry
            .blocks()
            .iter()
            .map(|def| def.id.as_str())
            .collect();
        assert_eq!(
            block_ids,
            vec!["create:shaft", "othermod:crusher", "secondmod:pipe"]
        );
        // Create is unarmed, so no catalog block was invented.
        assert!(registry.default_state("create:cogwheel").is_none());

        // Save-v2 canonical strings round-trip, and `/setblock` resolves to the
        // plan's own id.
        let south = live_mod_state_for_name(
            "othermod:crusher",
            &[("facing".to_string(), "south".to_string())],
        )
        .expect("othermod:crusher[facing=south]");
        let canonical = registry
            .encode_canonical(south)
            .expect("canonical spelling");
        assert_eq!(canonical, "othermod:crusher[facing=south]");
        assert_eq!(registry.decode_canonical(canonical), Some(south));
        assert_eq!(
            plan.block_state_id("othermod:crusher", &[("facing".into(), "south".into())]),
            Some(south)
        );
        assert_eq!(modification_block_state(canonical), Some(south));
        assert_eq!(state_from_arg(canonical), Some(south));
        assert_eq!(
            live_mod_name_for_state(south).as_deref(),
            Some("othermod:crusher")
        );
        assert_eq!(live_mod_state_canonical(south).as_deref(), Some(canonical));
        let pipe_state = plan
            .state_of("secondmod:pipe")
            .expect("secondmod:pipe state");
        assert_eq!(
            live_mod_state_for_name("secondmod:pipe", &[]),
            Some(pipe_state)
        );

        // Deterministic: a second independent scan assigns byte-identical ids.
        fresh_suite();
        let mut again = LiveModSuite::new();
        again.scan_mods_dir(&dir);
        let repeated = again.registry_plan.clone().expect("rescan plan");
        assert_eq!(repeated.block_states, plan.block_states);
        assert_eq!(repeated.items, plan.items);

        let _ = std::fs::remove_dir_all(&dir);
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    /// Every block the JAR block table extracted must resolve through the
    /// live lookup — `/fill`/`/clone` (`modification_block_state`),
    /// `/setblock` (`state_from_arg`), and the state→name reverse mapping.
    #[test]
    fn wire_mods_generic_blocks_resolve_for_fill_setblock() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _g = world_guard();
        fresh_suite();
        let prev_gate = LIVE_CREATE_TEST_GATE.swap(2, Ordering::Relaxed);
        let dir = lmb_temp_dir("generic-blocks");
        let blockstates = br#"{"variants":{"axis=x,waterlogged=false":{"model":"testmod:block/rock"},"axis=y,waterlogged=false":{"model":"testmod:block/rock"},"axis=x,waterlogged=true":{"model":"testmod:block/rock"},"axis=y,waterlogged=true":{"model":"testmod:block/rock"}}}"#;
        let manifest = lmb_fabric_manifest("testmod");
        let jar = lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("assets/testmod/blockstates/rock.json", blockstates),
        ]);
        std::fs::write(dir.join("testmod.jar"), &jar).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        // Partial-property selectors overlay the default state, exactly
        // like `BReg::checked_state` does for vanilla ids.
        let rock_y =
            live_mod_state_for_name("testmod:rock", &[("axis".to_string(), "y".to_string())])
                .expect("testmod:rock y-axis state resolves");
        assert!(rock_y >= create_adapter::blockstates::DEFAULT_BASE_STATE_ID);
        assert_eq!(
            live_mod_name_for_state(rock_y).as_deref(),
            Some("testmod:rock")
        );

        // `/fill` resolves through `modification_block_state`; `/setblock`
        // through `state_from_arg` — both must answer the same states.
        assert_eq!(
            modification_block_state("testmod:rock[axis=y]"),
            Some(rock_y)
        );
        assert_eq!(state_from_arg("testmod:rock[axis=y]"), Some(rock_y));
        let rock_default =
            live_mod_state_for_name("testmod:rock", &[]).expect("default rock state");
        assert_eq!(state_from_arg("testmod:rock"), Some(rock_default));
        assert_eq!(modification_block_state("testmod:rock"), Some(rock_default));

        // Bad properties and unknown blocks still fail closed; vanilla and
        // unnamespaced names never consult the mod tables.
        assert_eq!(modification_block_state("testmod:rock[axis=q]"), None);
        assert_eq!(modification_block_state("testmod:missing"), None);
        assert_eq!(live_mod_state_for_arg("minecraft:stone"), None);
        assert_eq!(live_mod_state_for_arg("stone"), None);

        let _ = std::fs::remove_dir_all(&dir);
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(prev_gate, Ordering::Relaxed);
    }

    /// MCF2 must serialize a plan-table (non-core-catalog) state under a
    /// resolvable canonical name — never `""` — and the decoder must hand
    /// the same state id back. Before the fix, `encode_canonical` wrote an
    /// empty string for such states and the reload failed closed on the
    /// whole sidecar.
    #[test]
    fn wire_mods_sidecar_plan_state_survives_roundtrip() {
        // Serializes against `live_create_tests`' world_guard too — this
        // test mutates LIVE_CREATE_TEST_GATE, which the armed runtime reads.
        let _world = crate::world_guard();
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        // A minimal plan with one custom block — no real JAR needed.
        let mut suite = LiveModSuite::new();
        suite.registry_plan = Some(UnifiedModRegistryPlan {
            base_block_state_id: create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
            base_item_id: LIVE_MRS_GENERIC_ITEM_BASE,
            block_states: vec![
                DynamicBlockStateEntry {
                    state_id: create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
                    block_id: "mymod:custom_block".to_string(),
                    properties: vec![("facing".to_string(), "north".to_string())],
                    facts_override: None,
                },
                DynamicBlockStateEntry {
                    state_id: create_adapter::blockstates::DEFAULT_BASE_STATE_ID + 1,
                    block_id: "mymod:custom_block".to_string(),
                    properties: vec![("facing".to_string(), "south".to_string())],
                    facts_override: None,
                },
            ],
            items: BTreeMap::new(),
            content: RegistryContentIndex::default(),
            bytecode_facts: BTreeMap::new(),
        });
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        // A tracked cell holding the plan state serializes under the
        // JAR-table canonical name and the decoder returns the same id.
        let pos = FactoryPos::new(DimId::Overworld.raw() as i32, 4_000_001, 80, 4_000_001);
        live_create_with(|rt| {
            rt.placed
                .insert(pos, create_adapter::blockstates::DEFAULT_BASE_STATE_ID + 1);
        });
        let blob = live_create_serialize().expect("armed runtime serializes");
        let entries = live_create_decode_sidecar(&blob).expect("plan state decodes");
        assert_eq!(
            entries
                .iter()
                .map(|(p, st, _)| (*p, *st))
                .collect::<Vec<_>>(),
            vec![(pos, create_adapter::blockstates::DEFAULT_BASE_STATE_ID + 1)]
        );

        // The truly-unresolvable fallback stays non-empty and decodes to
        // the raw id rather than corrupting the file.
        let registry = create_adapter::blockstates::core_create_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
        );
        let unresolvable = u32::MAX - 7;
        assert!(registry.state(unresolvable).is_none());
        let fallback = live_create_encode_state(&registry, unresolvable);
        assert_eq!(
            fallback,
            format!("megu:unresolved_block_state[{unresolvable}]")
        );
        assert_eq!(live_create_unresolved_state(&fallback), Some(unresolvable));

        fresh_suite();
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
    }

    // ---------- XMOD1: unified tags + shared cross-mod capability bus ----------

    /// Synthetic-JAR nested tags: `#c:` and `#forge:`/`#neoforge:`
    /// spellings, Jar-in-Jar members and the vanilla baseline all resolve
    /// through ONE index, and the culinary `TagIndex` picks up the
    /// flattened export on both spellings.
    #[test]
    fn wire_mods_xmod1_unified_tags_nested_cross_mod() {
        let _g = world_guard();
        fresh_suite();
        let dir = lmb_temp_dir("xmod1-tags");
        // Mod A: `c:ingots` nested-references the shared
        // `#forge:ingots/iron` subtag — the index resolves the chain
        // uniformly across conventions.
        std::fs::write(
            dir.join("mod_a.jar"),
            lmb_test_jar(&[
                ("fabric.mod.json", lmb_fabric_manifest("mod_a").as_slice()),
                (
                    "data/c/tags/item/ingots.json",
                    br##"{"values":["#forge:ingots/iron"]}"##.as_slice(),
                ),
            ]),
        )
        .unwrap();
        // Mod B contributes the `forge:` subtag plus a `c:plates/brass`
        // member, and nests an inner JAR whose `c:` tag must fold in
        // through the bounded Jar-in-Jar recursion.
        let inner = lmb_test_jar(&[(
            "data/c/tags/item/gems/focus.json",
            br#"{"values":["mod_inner:focus_gem"]}"#.as_slice(),
        )]);
        std::fs::write(
            dir.join("mod_b.jar"),
            lmb_test_jar(&[
                ("fabric.mod.json", lmb_fabric_manifest("mod_b").as_slice()),
                (
                    "data/forge/tags/item/ingots/iron.json",
                    br#"{"values":["mod_b:steel_ingot","minecraft:iron_ingot"]}"#.as_slice(),
                ),
                (
                    "data/c/tags/item/plates/brass.json",
                    br#"{"values":["mod_b:brass_plate"]}"#.as_slice(),
                ),
                ("META-INF/jarjar/inner.jar", inner.as_slice()),
            ]),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        // `c:`, `forge:` and `neoforge:` spellings hit the same canonical
        // chain.
        for tag in [
            "#c:ingots/iron",
            "#forge:ingots/iron",
            "#neoforge:ingots/iron",
        ] {
            assert!(
                live_unified_tag_matches(TagDomain::Item, tag, "mod_b:steel_ingot"),
                "{tag} must match the cross-mod member"
            );
        }
        // Nested: `c:ingots` -> `#forge:ingots/iron`.
        assert!(live_unified_tag_matches(
            TagDomain::Item,
            "#c:ingots",
            "mod_b:steel_ingot"
        ));
        assert!(live_unified_tag_matches(
            TagDomain::Item,
            "#forge:plates/brass",
            "mod_b:brass_plate"
        ));
        // Jar-in-Jar member tags merged too.
        assert!(live_unified_tag_matches(
            TagDomain::Item,
            "#c:gems/focus",
            "mod_inner:focus_gem"
        ));
        // The vanilla 1.21.1 `c:` baseline still applies with mods loaded.
        assert!(live_unified_tag_matches(
            TagDomain::Item,
            "#c:crops",
            "minecraft:carrot"
        ));
        assert!(!live_unified_tag_matches(
            TagDomain::Item,
            "#c:ingots",
            "minecraft:stone"
        ));
        // The culinary flat `TagIndex` picked up the flattened export on
        // both spellings — `#` chains pre-expanded.
        {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            assert!(mod_adapter_core::culinary_adapter::tag_contains(
                &suite.culinary.tags,
                "c:ingots/iron",
                "mod_b:steel_ingot"
            ));
            assert!(mod_adapter_core::culinary_adapter::tag_contains(
                &suite.culinary.tags,
                "forge:ingots/iron",
                "mod_b:steel_ingot"
            ));
        }
        let _ = std::fs::remove_dir_all(dir);
        fresh_suite();
    }

    /// Mod A item carrying 1.21.1 `raw_components` bytes rides a Create
    /// chute's bus endpoint into a foreign `SimpleSlotInventory` one bus
    /// step later — byte-identical on extraction, in the Overworld, the
    /// Nether and an unregistered custom `DimId`.
    #[test]
    fn wire_mods_xmod1_cap_bus_item_components_roundtrip() {
        let _g = world_guard();
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        live_cap_reset();

        let reg = live_create_block_registry().expect("armed registry");
        let chute_st = reg.default_state("create:chute").expect("create:chute");
        for (dim, (x, y, z)) in [
            (DimId::Overworld, (200, 70, 200)),
            (DimId::Nether, (210, 70, 210)),
            (DimId::from_raw(7), (220, 70, 220)),
        ] {
            live_create_on_block_set(dim, x, y, z, 0, chute_st);
            // Mod B storage cell directly below the chute.
            live_cap_register_slot_inventory(dim, x, y - 1, z, 4, 64);
            let comps = vec![0xDE, 0xAD, 0xBE, 0xEF, x as u8];
            assert_eq!(
                live_cap_insert_item(
                    dim,
                    x,
                    y,
                    z,
                    Some(FaceDirection::Up),
                    "mod_a:focus_gem",
                    3,
                    &comps,
                    false
                ),
                3,
                "chute endpoint accepted the whole stack"
            );
            // A simulate probe leaves the stack in place.
            assert_eq!(
                live_cap_insert_item(
                    dim,
                    x,
                    y,
                    z,
                    Some(FaceDirection::Up),
                    "mod_a:focus_gem",
                    1,
                    &comps,
                    true
                ),
                1
            );
            live_cap_bus_step();
            let out = live_cap_extract_item(dim, x, y - 1, z, Some(FaceDirection::Up), 64, false)
                .expect("mod B storage received the pushed stack");
            assert_eq!(out.item_id, "mod_a:focus_gem");
            assert_eq!(out.count, 3, "zero duplication/loss across the hop");
            assert_eq!(
                out.raw_components, comps,
                "1.21.1 components must survive byte-identical"
            );
            assert!(
                live_cap_extract_item(dim, x, y, z, None, 64, false).is_none(),
                "the chute's endpoint is drained after the push"
            );
            live_cap_unregister(dim, x, y - 1, z);
            live_create_on_block_set(dim, x, y, z, chute_st, 0);
        }
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
        fresh_suite();
    }

    /// The full cross-mod story with zero glue: a Create chute pushes a
    /// component-tagged ingredient straight into a culinary cooking pot's
    /// canonical state, the deadline scheduler cooks it, and the finished
    /// meal is served back out through the same bus.
    #[test]
    fn wire_mods_xmod1_cap_bus_chute_feeds_cooking_pot() {
        let _g = world_guard();
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        live_cap_reset();

        let dir = lmb_temp_dir("xmod1-pot");
        std::fs::write(
            dir.join("farmersdelight.jar"),
            lmb_culinary_jar("farmersdelight"),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        live_mod_refresh_hook_gate();

        let reg = live_create_block_registry().expect("armed registry");
        let chute_st = reg.default_state("create:chute").expect("create:chute");
        let (px, py, pz) = (300, 64, 300);
        let mut pot = CookingPotState::new();
        pot.heated = true;
        pot.container = Some(("minecraft:bowl".into(), 1));
        TICK_IDX.store(0, Ordering::Relaxed);
        live_mod_set_cooking_pot(DimId::Overworld.raw(), px, py, pz, pot, 0);
        live_create_on_block_set(DimId::Overworld, px, py + 1, pz, 0, chute_st);

        // A carrot with component bytes enters the chute; one bus step
        // delivers it into the SAME adapter the deadline scheduler owns.
        let comps = vec![0x0C, 0xA0];
        assert_eq!(
            live_cap_insert_item(
                DimId::Overworld,
                px,
                py + 1,
                pz,
                None,
                "minecraft:carrot",
                1,
                &comps,
                false
            ),
            1
        );
        live_cap_bus_step();
        let adapter = {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.cooking_pots[&(DimId::Overworld, px, py, pz)].clone()
        };
        {
            let guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
            assert!(guard.pot().inputs.iter().any(|s| {
                s.as_ref()
                    .is_some_and(|(id, c)| id == "minecraft:carrot" && *c == 1)
            }));
            // The bus-fed ingredient armed the cook deadline — the pot is
            // no longer sleeping on its 200-tick recipe.
            assert!(guard.pot().next_completion_tick.is_some());
        }
        let completed = live_mod_tick_cooking_pots(200);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].1.result_item, "farmersdelight:test_soup");
        // …and the meal comes back out through the pot's Down face on the
        // very same bus.
        let meal = live_cap_extract_item(
            DimId::Overworld,
            px,
            py,
            pz,
            Some(FaceDirection::Down),
            1,
            false,
        )
        .expect("the cooked meal is served through the bus");
        assert_eq!(meal.item_id, "farmersdelight:test_soup");
        assert_eq!(meal.count, 1);

        live_mod_remove_cooking_pot(DimId::Overworld.raw(), px, py, pz);
        live_create_on_block_set(DimId::Overworld, px, py + 1, pz, chute_st, 0);
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(dir);
        fresh_suite();
    }

    /// The `live_create_duct_insert` entry path: a component-free bus
    /// insert into a depot lands in the live `held` slot (and pulls back
    /// out through the bus), and the same insert into a chute rides the
    /// transport FIFO until a bus step ejects it into the foreign
    /// endpoint below — zero duplication, zero loss.
    #[test]
    fn wire_mods_xmod1_cap_bus_duct_insert_rides_transport() {
        let _g = world_guard();
        fresh_suite();
        LIVE_CREATE_TEST_GATE.store(1, Ordering::Relaxed);
        *live_create_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        live_cap_reset();
        let reg = live_create_block_registry().expect("armed registry");
        let chute_st = reg.default_state("create:chute").expect("create:chute");
        let depot_st = reg.default_state("create:depot").expect("create:depot");
        let dim = DimId::Overworld;
        let (x, y, z) = (600, 70, 600);

        // Depot: the hopper-style insert lands in the live `held` slot.
        live_create_on_block_set(dim, x, y, z, 0, depot_st);
        assert_eq!(
            live_cap_insert_item(dim, x, y, z, None, "minecraft:carrot", 1, &[], false),
            1
        );
        {
            let guard = live_create_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let rt = guard.as_ref().expect("runtime armed");
            let held = rt
                .held
                .get(&FactoryPos::new(0, x, y, z))
                .expect("depot held slot populated");
            assert_eq!(held.items.len(), 1);
        }
        // …and the same item pulls back out through the bus.
        let pulled = live_cap_extract_item(dim, x, y, z, None, 64, false)
            .expect("depot held slot serves bus pulls");
        assert_eq!(pulled.item_id, "minecraft:carrot");
        assert_eq!(pulled.count, 1);

        // Chute: the insert enters the transport machine FIFO; one
        // immediate bus step finds nothing staged in output yet.
        live_create_on_block_set(dim, x, y + 2, z, 0, chute_st);
        live_cap_register_slot_inventory(dim, x, y + 1, z, 4, 64);
        assert_eq!(
            live_cap_insert_item(dim, x, y + 2, z, None, "minecraft:wheat", 1, &[], false),
            1
        );
        live_cap_bus_step();
        assert!(
            live_cap_extract_item(dim, x, y + 1, z, Some(FaceDirection::Up), 64, false).is_none()
        );
        // Advance the transport clock past the chute's staging delay —
        // the staged output then hops into the foreign endpoint on the
        // next bus step.
        let base = TICK_IDX.load(Ordering::Relaxed);
        let mut delivered = None;
        for i in 1..=16u64 {
            TICK_IDX.store(base + i, Ordering::Relaxed);
            let _ = live_create_tick_body();
            live_cap_bus_step();
            if let Some(stack) =
                live_cap_extract_item(dim, x, y + 1, z, Some(FaceDirection::Up), 64, false)
            {
                delivered = Some(stack);
                break;
            }
        }
        let out = delivered.expect("wheat reached the foreign endpoint through the duct");
        assert_eq!(out.item_id, "minecraft:wheat");
        assert_eq!(out.count, 1);

        live_cap_unregister(dim, x, y + 1, z);
        live_create_on_block_set(dim, x, y + 2, z, chute_st, 0);
        live_create_on_block_set(dim, x, y, z, depot_st, 0);
        LIVE_CREATE_TEST_GATE.store(0, Ordering::Relaxed);
        fresh_suite();
    }

    /// Cross-mod fluid + FE energy over the shared bus: a Mod A tank's
    /// molten zinc (component bytes in tow) moves into a Mod B tank, and
    /// FE hops between two generic buffers — all atomically.
    #[test]
    fn wire_mods_xmod1_cap_bus_fluid_energy_cross_mod() {
        let _g = world_guard();
        fresh_suite();
        let dim = DimId::Nether;
        let (ax, ay, az) = (400, 70, 400);
        let (bx, by, bz) = (401, 70, 400);
        live_cap_register_fluid_tank(dim, ax, ay, az, 8_000);
        live_cap_register_fluid_tank(dim, bx, by, bz, 16_000);
        assert_eq!(
            live_cap_fill_fluid(
                dim,
                ax,
                ay,
                az,
                "mod_a:molten_zinc",
                3_000,
                &[7, 7, 7],
                false
            ),
            3_000
        );
        assert_eq!(
            live_cap_transfer_fluid(
                dim,
                [ax, ay, az],
                FaceDirection::East,
                [bx, by, bz],
                FaceDirection::West,
                2_000
            ),
            2_000
        );
        let drained =
            live_cap_drain_fluid(dim, bx, by, bz, 4_000, false).expect("mod B tank content");
        assert_eq!(drained.fluid_id, "mod_a:molten_zinc");
        assert_eq!(drained.amount_mb, 2_000);
        assert_eq!(drained.raw_components, vec![7, 7, 7]);

        live_cap_register_energy_buffer(dim, ax, ay, az, 10_000);
        live_cap_register_energy_buffer(dim, bx, by, bz, 10_000);
        assert_eq!(
            live_cap_receive_energy(dim, ax, ay, az, 5_000, false),
            5_000
        );
        assert_eq!(
            live_cap_transfer_energy(
                dim,
                [ax, ay, az],
                FaceDirection::East,
                [bx, by, bz],
                FaceDirection::West,
                4_000
            ),
            4_000
        );
        live_cap_unregister(dim, ax, ay, az);
        live_cap_unregister(dim, bx, by, bz);
        fresh_suite();
    }

    /// A declarative `ModOffloadProfile` block drops its declared
    /// endpoints straight onto the live bus — no mod-specific glue.
    #[cfg(feature = "create-offload")]
    #[test]
    fn wire_mods_xmod1_cap_bus_profile_endpoint() {
        let _g = world_guard();
        fresh_suite();
        // Stage the Mekanism-class reference profile on the shared bridge,
        // restoring whatever was loaded after the test.
        let saved = {
            let mut bridge = mod_offload_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::replace(
                &mut bridge.profiles,
                vec![mod_adapter_core::profile::mekanism_class_profile()],
            )
        };
        let dim = DimId::Overworld;
        let (x, y, z) = (500, 70, 500);
        assert!(live_cap_register_profile_block(
            dim,
            x,
            y,
            z,
            "mekanism:basic_fluid_tank"
        ));
        // Mekanism's basic tank declares 16 000 mB.
        assert_eq!(
            live_cap_fill_fluid(dim, x, y, z, "mekanism:water", 16_000, &[], false),
            16_000
        );
        assert_eq!(
            live_cap_fill_fluid(dim, x, y, z, "mekanism:water", 1, &[], false),
            0,
            "a full tank accepts nothing more"
        );
        let drained = live_cap_drain_fluid(dim, x, y, z, 16_000, false).expect("tank content");
        assert_eq!(drained.fluid_id, "mekanism:water");
        assert_eq!(drained.amount_mb, 16_000);
        // A block id no profile declares registers nothing.
        assert!(!live_cap_register_profile_block(
            dim,
            x,
            y,
            z + 1,
            "mekanism:unknown_block"
        ));
        live_cap_unregister(dim, x, y, z);
        mod_offload_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profiles = saved;
        fresh_suite();
    }
}
