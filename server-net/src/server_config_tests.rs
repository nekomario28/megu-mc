// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

#[cfg(test)]
mod server_config_tests {
    use super::*;
    use crate::server_ops::live_whitelist_enforced;

    #[test]
    fn live_runtime_accessors_apply_overrides_and_clamps() {
        // The `live_*` atomics are process-global; every test mutating them
        // (here and in the ops/protocol suites) holds the world guard.
        assert_eq!(live_view_distance(), LIVE_VIEW_DISTANCE_DEFAULT);
        assert_eq!(live_simulation_distance(), LIVE_SIMULATION_DISTANCE_DEFAULT);
        assert_eq!(live_max_players(), LIVE_MAX_PLAYERS_DEFAULT);

        apply_runtime_server_config(Some(1), Some(40), Some(0), None, None, None);
        assert_eq!(live_view_distance(), 2);
        assert_eq!(live_simulation_distance(), 32);
        assert_eq!(live_max_players(), 1);

        apply_runtime_server_config(Some(12), Some(6), Some(200), None, None, None);
        assert_eq!(live_view_distance(), 12);
        assert_eq!(live_simulation_distance(), 6);
        assert_eq!(live_max_players(), 200);

        apply_runtime_server_config(None, None, None, None, None, None);
        assert_eq!(live_view_distance(), LIVE_VIEW_DISTANCE_DEFAULT);
        assert_eq!(live_simulation_distance(), LIVE_SIMULATION_DISTANCE_DEFAULT);
        assert_eq!(live_max_players(), LIVE_MAX_PLAYERS_DEFAULT);
    }

    #[test]
    fn live_runtime_pvp_flight_and_whitelist_seed_apply() {
        // The gameplay flags ride the same install: `pvp=false` and
        // `allow-flight=true` reach their getters, and the whitelist seed
        // drives the shared enforcement switch `/whitelist on|off` flips.
        apply_runtime_server_config(None, None, None, Some(false), Some(true), Some(true));
        assert!(!live_pvp_enabled());
        assert!(live_allow_flight());
        assert!(live_whitelist_enforced());

        apply_runtime_server_config(None, None, None, Some(true), Some(false), Some(false));
        assert!(live_pvp_enabled());
        assert!(!live_allow_flight());
        assert!(!live_whitelist_enforced());
    }

    #[test]
    fn server_properties_gameplay_and_admin_keys_export() {
        let props = server_properties_parse(
            "view-distance=12\n\
             simulation-distance=6\n\
             max-players=42\n\
             white-list=true\n\
             pvp=false\n\
             allow-flight=true\n\
             enable-command-block=true\n\
             resource-pack=https://example.invalid/pack.zip\n\
             require-resource-pack=true\n\
             enforce-secure-profile=true\n\
             enable-rcon=true\n",
        );
        let env = server_properties_env(&props, None, |_| false);
        let got: BTreeMap<&str, String> = env.into_iter().collect();
        assert_eq!(got["MEGU_VIEW_DISTANCE"], "12");
        assert_eq!(got["MEGU_SIMULATION_DISTANCE"], "6");
        assert_eq!(got["MEGU_MAX_PLAYERS"], "42");
        assert_eq!(got["MEGU_WHITELIST_ENABLED"], "true");
        assert_eq!(got["MEGU_PVP"], "false");
        assert_eq!(got["MEGU_ALLOW_FLIGHT"], "true");
        assert_eq!(got["MEGU_ENABLE_COMMAND_BLOCK"], "true");
        assert_eq!(
            got["MEGU_RESOURCE_PACK_URL"],
            "https://example.invalid/pack.zip"
        );
        assert_eq!(got["MEGU_RESOURCE_PACK_REQUIRED"], "true");
        assert_eq!(got["MEGU_ENFORCE_SECURE_PROFILE"], "true");
        // `enable-rcon` is consumed semantically: it exports nothing itself
        // but is still a recognized (not unknown) key.
        assert!(!got.contains_key("MEGU_ENABLE_RCON"));
        // Every one of these keys is mapped or handled, so none is reported
        // unknown.
        assert!(server_properties_unknown_keys(&props).is_empty());
    }

    #[test]
    fn server_properties_enable_rcon_gates_the_rcon_fills() {
        // Vanilla semantics: `enable-rcon` defaults off, so a bare `rcon.port`
        // must not open the listener that reads `MEGU_RCON_PORT`.
        for body in ["rcon.port=25575\n", "rcon.port=25575\nenable-rcon=false\n"] {
            let props = server_properties_parse(body);
            let got: BTreeMap<&str, String> =
                server_properties_env(&props, None, |_| false).into_iter().collect();
            assert!(
                !got.contains_key("MEGU_RCON_PORT") && !got.contains_key("MEGU_RCON_PASS"),
                "rcon fills must be suppressed without enable-rcon=true: {body:?}"
            );
            assert!(server_properties_unknown_keys(&props).is_empty());
        }
        // `enable-rcon=true` releases the port and password fills.
        let props = server_properties_parse(
            "enable-rcon=true\nrcon.port=25575\nrcon.password=secret\n",
        );
        let got: BTreeMap<&str, String> =
            server_properties_env(&props, None, |_| false).into_iter().collect();
        assert_eq!(got["MEGU_RCON_PORT"], "25575");
        assert_eq!(got["MEGU_RCON_PASS"], "secret");
        assert!(
            !got.contains_key("MEGU_RCON_PASSWORD"),
            "dead MEGU_RCON_PASSWORD alias must not be emitted"
        );
        // An already-set `MEGU_RCON_PORT` is upper-layer state: the gate only
        // decides what the properties file itself fills.
        let got: BTreeMap<&str, String> = server_properties_env(
            &server_properties_parse("rcon.port=25575\n"),
            None,
            |name| name == "MEGU_RCON_PORT",
        )
        .into_iter()
        .collect();
        assert!(!got.contains_key("MEGU_RCON_PORT"));
    }

    #[test]
    fn server_properties_unknown_keys_are_reported_not_dropped() {
        let props = server_properties_parse(
            "view-distance=12\n\
             viwe-distance=4\n\
             motd=hi\n\
             not-a-real-key=x\n",
        );
        let unknown = server_properties_unknown_keys(&props);
        assert_eq!(
            unknown,
            vec![
                "unknown key `not-a-real-key`".to_owned(),
                "unknown key `viwe-distance`".to_owned(),
            ]
        );
        // The real keys still exported while the typos were only warnings.
        let env = server_properties_env(&props, None, |_| false);
        let got: BTreeMap<&str, String> = env.into_iter().collect();
        assert_eq!(got["MEGU_VIEW_DISTANCE"], "12");
        assert_eq!(got["MEGU_MOTD"], "hi");
    }

    #[test]
    fn default_file_is_five_switches_with_one_line_comments() {
        let (doc, warnings) = server_config_parse(SERVER_CONFIG_DEFAULT_FILE);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(server_config_unknown_keys(&doc).is_empty());
        let keys: Vec<&str> = doc["anticheat"].keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "antifullbright",
                "antixray",
                "check_ops",
                "enabled",
                "hide_underground"
            ]
        );
        assert_eq!(doc["anticheat"]["enabled"], ServerConfigValue::Bool(true));
        assert_eq!(doc["anticheat"]["antixray"], ServerConfigValue::Bool(false));
        assert_eq!(doc["anticheat"]["antifullbright"], ServerConfigValue::Bool(false));
        assert_eq!(doc["anticheat"]["hide_underground"], ServerConfigValue::Bool(false));
        assert_eq!(doc["anticheat"]["check_ops"], ServerConfigValue::Bool(false));
        // Commented `[server]` keys stay unset so the built-in defaults apply.
        assert!(doc["server"].is_empty());
    }

    #[test]
    fn subset_values_comments_and_multiline_arrays() {
        let (doc, warnings) = server_config_parse(
            "a = 1 # c\n[t]\ns = \"x # not comment\"\nl = 'lit'\nf = 1.5\nb = false\narr = [\n \"A\", # first\n \"B\",\n]\nn = 25_565\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(doc[""]["a"], ServerConfigValue::Int(1));
        assert_eq!(doc["t"]["s"], ServerConfigValue::Str("x # not comment".into()));
        assert_eq!(doc["t"]["l"], ServerConfigValue::Str("lit".into()));
        assert_eq!(doc["t"]["f"], ServerConfigValue::Float(1.5));
        assert_eq!(doc["t"]["b"], ServerConfigValue::Bool(false));
        assert_eq!(
            doc["t"]["arr"],
            ServerConfigValue::Array(vec![ServerConfigValue::Str("A".into()), ServerConfigValue::Str("B".into())])
        );
        assert_eq!(doc["t"]["n"], ServerConfigValue::Int(25565));
    }

    #[test]
    fn bad_lines_and_unknown_keys_warn_instead_of_failing() {
        let (doc, warnings) = server_config_parse(
            "[anticheat]\npreset = standard\nalerts = true\nspeed_limit = 3\n[oops\n",
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(doc["anticheat"]["alerts"], ServerConfigValue::Bool(true));
        let unknown = server_config_unknown_keys(&doc);
        assert_eq!(
            unknown,
            vec!["unknown key `speed_limit` in [anticheat]".to_owned()]
        );
    }

    /// The three "Create New World" choices reach the boot path as variables,
    /// from either layer: `level_type`/`generate_structures`/`bonus_chest` in
    /// `server.toml`, or the same names' `MEGU_*` variables directly.
    #[test]
    fn the_create_world_options_export_from_the_server_table() {
        let (doc, warnings) = server_config_parse(
            "[server]\nlevel_type = \"single_biome\"\ngenerate_structures = false\nbonus_chest = true\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let env: BTreeMap<&str, String> = server_config_server_env(&doc, |_| false)
            .into_iter()
            .collect();
        assert_eq!(env["MEGU_LEVEL_TYPE"], "single_biome");
        assert_eq!(env["MEGU_GENERATE_STRUCTURES"], "0");
        assert_eq!(env["MEGU_BONUS_CHEST"], "1");
        assert!(!resolve_generate_structures(
            Some(&env["MEGU_GENERATE_STRUCTURES"]),
            true
        ));
        assert!(resolve_bonus_chest(Some(&env["MEGU_BONUS_CHEST"])));
        // The higher layer still wins: an exported variable is never overwritten.
        let env: BTreeMap<&str, String> =
            server_config_server_env(&doc, |name| name == "MEGU_BONUS_CHEST")
                .into_iter()
                .collect();
        assert!(!env.contains_key("MEGU_BONUS_CHEST"));
    }

    /// `MEGU_LEVEL_TYPE` is transport only — the preset's meaning is
    /// `worldgen::resolve_overworld_generator`'s. What this layer owes is the
    /// value exactly as the create-world screen names it, whitespace apart.
    #[test]
    fn level_type_transports_the_create_world_names_verbatim() {
        for name in [
            "default",
            "flat",
            "large_biomes",
            "amplified",
            "single_biome",
        ] {
            assert_eq!(level_type_from_env(Some(name)), name);
        }
        assert_eq!(level_type_from_env(Some(" flat \n")), "flat");
        assert_eq!(level_type_from_env(Some("")), "");
        assert_eq!(level_type_from_env(None), "");
    }

    /// `generate-structures`: the environment wins over a dropped-in
    /// `server.properties`, and an unset pair keeps vanilla's default.
    #[test]
    fn generate_structures_layers_the_environment_over_the_file() {
        assert!(resolve_generate_structures(None, true));
        assert!(!resolve_generate_structures(None, false));
        assert!(
            !resolve_generate_structures(Some("false"), true),
            "an exported variable overrides the file"
        );
        assert!(resolve_generate_structures(Some("TRUE"), false));
        assert!(resolve_generate_structures(Some("1"), false));
        assert!(
            !resolve_generate_structures(Some("nonsense"), false),
            "an unreadable value falls through to the file layer"
        );
    }

    /// `bonus_chest` has no `server.properties` layer (vanilla keeps it in the
    /// world's `LevelSettings`), so unset means off.
    #[test]
    fn bonus_chest_defaults_off_and_parses_the_usual_spellings() {
        assert!(!resolve_bonus_chest(None));
        assert!(resolve_bonus_chest(Some("true")));
        assert!(resolve_bonus_chest(Some("on")));
        assert!(!resolve_bonus_chest(Some("false")));
        assert!(!resolve_bonus_chest(Some("")));
        assert!(!resolve_bonus_chest(Some("nonsense")));
    }

    #[test]
    fn environment_wins_over_server_table() {
        let (doc, _) = server_config_parse("[server]\nport = 25570\nmotd = \"hi\"\nallowlist = [\"A\", \"B\"]\n");
        let env = server_config_server_env(&doc, |name| name == "MEGU_PORT");
        assert_eq!(
            env,
            vec![
                ("MEGU_MOTD", "hi".to_owned()),
                ("MEGU_ALLOWLIST", "A,B".to_owned())
            ]
        );
    }

    #[test]
    fn server_properties_parses_vanilla_keys_and_respects_env_and_toml_precedence() {
        let props = server_properties_parse(
            "# vanilla comment\n\
             ! also a comment\n\
             server-port=25565\n\
             server-ip=\n\
             motd=A\\: escaped server\\nline two\n\
             max-players: 5\n\
             player-idle-timeout=10\n\
             op-permission-level=9\n\
             white-list=true\n\
             enforce-whitelist=false\n\
             escaped\\=key=v\n\
             unicode=\\u00e9\n\
             level-type=minecraft\\:flat\n\
             generator-settings={\"layers\":[{\"block\":\"minecraft:stone\",\"height\":9}]}\n",
        );
        assert_eq!(props["server-port"], "25565");
        assert_eq!(props["level-type"], "minecraft:flat");
        assert_eq!(props["motd"], "A: escaped server\nline two");
        assert_eq!(props["max-players"], "5");
        assert_eq!(props["escaped=key"], "v");
        assert_eq!(props["unicode"], "é");
        // Empty values parse but are never exported: Vanilla writes `server-ip=` for unset.
        assert_eq!(props["server-ip"], "");

        // `is_set` stands for "a higher layer already decided this variable":
        // the environment wins over everything, `server.toml` over the properties.
        let decided: HashSet<&str> = ["MEGU_PORT", "MEGU_MOTD"].into_iter().collect();
        let env = server_properties_env(&props, None, |name| decided.contains(name));
        let got: BTreeMap<&str, String> = env.into_iter().collect();
        assert!(!got.contains_key("MEGU_PORT")); // server.toml won
        assert!(!got.contains_key("MEGU_MOTD")); // environment won
        assert!(!got.contains_key("MEGU_BIND_ADDR")); // `server-ip=` skipped
        assert_eq!(got["MEGU_MAX_PLAYERS"], "5");
        // `level-type`/`generator-settings` land on the worldgen variables.
        assert_eq!(got["MEGU_LEVEL_TYPE"], "minecraft:flat");
        assert_eq!(
            got["MEGU_GENERATOR_SETTINGS"],
            "{\"layers\":[{\"block\":\"minecraft:stone\",\"height\":9}]}"
        );
        assert_eq!(got["MEGU_IDLE_TIMEOUT_SECS"], "600"); // minutes × 60
        assert_eq!(got["MEGU_OP_PERMISSION_LEVEL"], "4"); // clamped to 1..=4

        // `enforce-whitelist` wins over `white-list` for the shared variable.
        assert_eq!(got["MEGU_WHITELIST_ENABLED"], "false");
    }

    #[test]
    fn server_properties_env_resolves_units_and_clamps_through_the_typed_view() {
        // The boot export asks the typed accessors for the keys whose unit
        // (`player-idle-timeout`) or Vanilla clamp (`op-permission-level`) the
        // typed view already owns, so the rule exists once instead of being
        // re-derived from the raw text. The fallback a rejected parse takes must
        // agree with it for every value Vanilla can spell.
        let body = "player-idle-timeout=10\n\
                    op-permission-level=9\n\
                    allow-flight=true\n\
                    enable-command-block=true\n\
                    level-type=minecraft\\:flat\n\
                    require-resource-pack=true\n\
                    resource-pack=https://example.invalid/pack.zip\n";
        let fallback: BTreeMap<&str, String> =
            server_properties_env(&server_properties_parse(body), None, |_| false)
                .into_iter()
                .collect();
        let resolved: BTreeMap<&str, String> = server_properties_env(
            &server_properties_parse(body),
            Some(&typed(body)),
            |_| false,
        )
        .into_iter()
        .collect();
        assert_eq!(resolved["MEGU_IDLE_TIMEOUT_SECS"], "600"); // minutes × 60
        assert_eq!(resolved["MEGU_OP_PERMISSION_LEVEL"], "4"); // clamped to 1..=4
        assert_eq!(resolved["MEGU_ALLOW_FLIGHT"], "true");
        assert_eq!(resolved["MEGU_ENABLE_COMMAND_BLOCK"], "true");
        assert_eq!(resolved["MEGU_LEVEL_TYPE"], "minecraft:flat");
        assert_eq!(
            resolved["MEGU_RESOURCE_PACK_URL"],
            "https://example.invalid/pack.zip"
        );
        assert_eq!(resolved["MEGU_RESOURCE_PACK_REQUIRED"], "true");
        assert_eq!(fallback, resolved);

        // A spelling only the typed reader normalizes still reaches the same
        // boolean, and a negative idle timeout means nothing in Vanilla: both
        // paths leave the variable unexported.
        let resolved: BTreeMap<&str, String> = server_properties_env(
            &server_properties_parse("allow-flight=TRUE\n"),
            Some(&typed("allow-flight=TRUE\n")),
            |_| false,
        )
        .into_iter()
        .collect();
        assert_eq!(resolved["MEGU_ALLOW_FLIGHT"], "true");
        for env in [
            server_properties_env(
                &server_properties_parse("player-idle-timeout=-5\n"),
                None,
                |_| false,
            ),
            server_properties_env(
                &server_properties_parse("player-idle-timeout=-5\n"),
                Some(&typed("player-idle-timeout=-5\n")),
                |_| false,
            ),
        ] {
            assert!(!env.iter().any(|(name, _)| *name == "MEGU_IDLE_TIMEOUT_SECS"));
        }
    }

    #[test]
    fn missing_file_is_created_once_and_never_overwritten() {
        // Under the build tree, not /tmp.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("megu-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.toml");
        let _ = std::fs::remove_file(&path);
        let doc = server_config_read_or_create(&path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SERVER_CONFIG_DEFAULT_FILE);
        assert_eq!(doc["anticheat"]["antixray"], ServerConfigValue::Bool(false));
        std::fs::write(&path, "[anticheat]\nantixray = true\n").unwrap();
        let doc = server_config_read_or_create(&path);
        assert_eq!(doc["anticheat"]["antixray"], ServerConfigValue::Bool(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_ops_defaults_keep_pre_lane_behaviour() {
        // The generated default file resolves to exactly the knobs a loopback
        // dev server had before the ops lanes landed.
        let (doc, warnings) = server_config_parse(SERVER_CONFIG_DEFAULT_FILE);
        assert!(warnings.is_empty(), "{warnings:?}");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert_eq!(c, RuntimeOpsConfig::default());
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        assert!(!c.online_mode);
        assert!(!c.velocity_forwarding);
        assert_eq!(c.velocity_forwarding_secret(), None);
        assert_eq!(c.autosave_interval_secs, 300);
        assert!(!c.lan_broadcast);
        assert!(c.auto_load_balance);
        assert_eq!(c.target_version, "1.21.1");
        assert_eq!(c.version_pack_dir, None);
    }

    #[test]
    fn runtime_ops_reads_server_table_and_environment_wins() {
        let (doc, warnings) = server_config_parse(
            "[server]\n\
             online_mode = true\n\
             velocity_forwarding = true\n\
             velocity_forwarding_secret = \"file-secret\"\n\
             autosave_interval_secs = 60\n\
             lan_broadcast = true\n\
             auto_load_balance = false\n\
             target_version = \"26.3\"\n\
             version_pack_dir = \"packs/1214\"\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(server_config_unknown_keys(&doc).is_empty());
        let env = |name: &str| match name {
            "MEGU_ONLINE_MODE" => Some("0".to_owned()),
            "MEGU_AUTOSAVE_SECS" => Some("45".to_owned()),
            "MEGU_TARGET_VERSION" => Some("1.21.1".to_owned()),
            _ => None,
        };
        let c = RuntimeOpsConfig::from_doc(&doc, env);
        // The environment wins over the file on every knob it sets.
        assert!(!c.online_mode);
        assert_eq!(c.autosave_interval_secs, 45);
        assert_eq!(c.target_version, "1.21.1");
        // Everything else comes from the file.
        assert!(c.velocity_forwarding);
        assert_eq!(c.velocity_forwarding_secret(), Some("file-secret"));
        assert!(c.lan_broadcast);
        assert!(!c.auto_load_balance);
        assert_eq!(c.version_pack_dir.as_deref(), Some("packs/1214"));
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    fn runtime_ops_new_keys_export_through_the_env_layer() {
        // A `[server]` key with no environment override lands in the same
        // `MEGU_*` variable its env-reading consumers already watch.
        let (doc, _) = server_config_parse(
            "[server]\nonline_mode = true\ntarget_version = \"26.3\"\ntarget_mc_version = \"1.21.1\"\nversion_pack_dir = \"p\"\n",
        );
        let env = server_config_server_env(&doc, |name| name == "MEGU_ONLINE_MODE");
        let got: BTreeMap<&str, String> = env.into_iter().collect();
        assert!(!got.contains_key("MEGU_ONLINE_MODE")); // env already won
        assert_eq!(got["MEGU_TARGET_VERSION"], "26.3");
        assert_eq!(got["MEGU_MC_VERSION"], "1.21.1");
        assert_eq!(got["MEGU_VERSION_DIR"], "p");
        // And resolving the file sees the value the env layer would have set.
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert!(c.online_mode);
    }

    #[test]
    fn online_mode_maps_from_vanilla_server_properties() {
        let props = server_properties_parse("online-mode=true\nmotd=x\n");
        let env = server_properties_env(&props, None, |_| false);
        let got: BTreeMap<&str, String> = env.into_iter().collect();
        assert_eq!(got["MEGU_ONLINE_MODE"], "true");
        // A higher layer that already decided the variable keeps it.
        let env = server_properties_env(&props, None, |n| n == "MEGU_ONLINE_MODE");
        assert!(env.iter().all(|(name, _)| *name != "MEGU_ONLINE_MODE"));
    }

    #[test]
    fn runtime_ops_secret_is_redacted_in_debug_and_summary() {
        let (doc, _) = server_config_parse(
            "[server]\nvelocity_forwarding = true\nvelocity_forwarding_secret = \"hunter2\"\n",
        );
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        let debug = format!("{c:?}");
        let summary = c.summary();
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
        assert!(!summary.contains("hunter2"), "{summary}");
        assert!(summary.contains("[REDACTED]"), "{summary}");
        // The real value is still reachable through the dedicated accessor.
        assert_eq!(c.velocity_forwarding_secret(), Some("hunter2"));
    }

    #[test]
    fn runtime_ops_clamps_autosave_and_notes_bad_values() {
        let (doc, _) = server_config_parse(
            "[server]\nautosave_interval_secs = 2\nonline_mode = 7\n",
        );
        let env = |name: &str| match name {
            "MEGU_AUTOSAVE_SECS" => Some("notanum".to_owned()),
            _ => None,
        };
        let c = RuntimeOpsConfig::from_doc(&doc, env);
        // The unparsable env value falls back to the file's 2, which is then
        // clamped into the safe band.
        assert_eq!(c.autosave_interval_secs, AUTOSAVE_SECS_MIN);
        assert!(!c.online_mode);
        assert_eq!(c.notes.len(), 3, "{:?}", c.notes);
        assert!(c.notes.iter().any(|n| n.contains("unrecognized value `notanum`")));
        assert!(c.notes.iter().any(|n| n.contains("clamped")));
        assert!(c.notes.iter().any(|n| n.contains("online_mode")));
    }

    #[test]
    fn runtime_ops_autosave_upper_bound_and_huge_keep_are_bounded() {
        let (doc, _) = server_config_parse("[server]\nautosave_interval_secs = 99999999\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert_eq!(c.autosave_interval_secs, AUTOSAVE_SECS_MAX);
        assert!(c.notes.iter().any(|n| n.contains("clamped")));
    }

    #[test]
    fn runtime_ops_flags_velocity_forwarding_without_a_secret() {
        let (doc, _) = server_config_parse("[server]\nvelocity_forwarding = true\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert!(c.notes.iter().any(|n| n.contains("velocity_forwarding") && n.contains("secret")));
        let (doc, _) = server_config_parse("[server]\nvelocity_forwarding_secret = \"s\"\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert!(c.notes.iter().any(|n| n.contains("no effect")));
    }

    #[test]
    fn runtime_ops_env_bool_spellings_and_empty_env_falls_back() {
        let doc = ServerConfigDoc::new();
        let env = |name: &str| match name {
            "MEGU_ONLINE_MODE" => Some("TRUE".to_owned()),
            "MEGU_LAN_BROADCAST" => Some(" yes ".to_owned()),
            "MEGU_AUTO_LOAD_BALANCE" => Some("".to_owned()),
            _ => None,
        };
        let c = RuntimeOpsConfig::from_doc(&doc, env);
        assert!(c.online_mode);
        assert!(c.lan_broadcast);
        // An empty env var is unset, so the default still applies.
        assert!(c.auto_load_balance);
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    fn runtime_ops_target_version_accepts_both_targets_and_env_wins() {
        // `[server] target_version` accepts exactly the two first-class targets.
        for version in RUNTIME_OPS_TARGET_VERSIONS {
            let (doc, _) = server_config_parse(&format!(
                "[server]\ntarget_version = \"{version}\"\n"
            ));
            assert!(server_config_unknown_keys(&doc).is_empty());
            let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
            assert_eq!(c.target_version, *version);
            assert!(c.notes.is_empty(), "{:?}", c.notes);
        }
        // `MEGU_TARGET_VERSION` beats the file.
        let (doc, _) = server_config_parse("[server]\ntarget_version = \"26.3\"\n");
        let env = |name: &str| (name == "MEGU_TARGET_VERSION").then(|| "1.21.1".to_owned());
        let c = RuntimeOpsConfig::from_doc(&doc, env);
        assert_eq!(c.target_version, "1.21.1");
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        // The canonical pair outranks the legacy one entirely.
        let env = |name: &str| match name {
            "MEGU_TARGET_VERSION" => Some("26.3".to_owned()),
            "MEGU_MC_VERSION" => Some("1.21.1".to_owned()),
            _ => None,
        };
        let c = RuntimeOpsConfig::from_doc(&doc, env);
        assert_eq!(c.target_version, "26.3");
    }

    #[test]
    fn runtime_ops_target_version_legacy_pair_and_fail_closed() {
        // The pre-Two-Target `target_mc_version` / `MEGU_MC_VERSION` pair
        // still fills the knob when the canonical one is unset.
        let (doc, _) = server_config_parse("[server]\ntarget_mc_version = \"26.3\"\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert_eq!(c.target_version, "26.3");
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        let c = RuntimeOpsConfig::from_doc(&doc, |name| {
            (name == "MEGU_MC_VERSION").then(|| "1.21.1".to_owned())
        });
        assert_eq!(c.target_version, "1.21.1");
        // An unknown file value is noted and fails closed to the default.
        let (doc, _) = server_config_parse("[server]\ntarget_version = \"1.21.4\"\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert_eq!(c.target_version, "1.21.1");
        assert!(c
            .notes
            .iter()
            .any(|n| n.contains("1.21.4") && n.contains("not a supported release")));
        // An invalid env value falls through to a valid file layer.
        let (doc, _) = server_config_parse("[server]\ntarget_version = \"26.3\"\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |name| {
            (name == "MEGU_TARGET_VERSION").then(|| "beta".to_owned())
        });
        assert_eq!(c.target_version, "26.3");
        assert!(c.notes.iter().any(|n| n.contains("beta")));
        // Every layer invalid means the default, with one note per bad value.
        let (doc, _) = server_config_parse("[server]\ntarget_mc_version = \"snapshot-25w99a\"\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |name| {
            (name == "MEGU_MC_VERSION").then(|| "1.99".to_owned())
        });
        assert_eq!(c.target_version, "1.21.1");
        assert_eq!(
            c.notes
                .iter()
                .filter(|n| n.contains("not a supported release"))
                .count(),
            2
        );
        // A non-string file value is a note, not a crash or a guessed version.
        let (doc, _) = server_config_parse("[server]\ntarget_version = 26.3\n");
        let c = RuntimeOpsConfig::from_doc(&doc, |_| None);
        assert_eq!(c.target_version, "1.21.1");
        assert!(c.notes.iter().any(|n| n.contains("must be a string")));
    }

    // -------------------------------- Vanilla `server.properties` runtime view

    fn typed(body: &str) -> megu_server_files::properties::ServerProperties {
        megu_server_files::properties::ServerProperties::parse(body).unwrap()
    }

    #[test]
    fn vanilla_snapshot_reads_the_file_and_defaults_to_the_jar_values() {
        // A missing file resolves to `DedicatedServerProperties`' own defaults.
        let defaults = VanillaServerProperties::default();
        assert_eq!(defaults.spawn_protection, 16);
        assert!(!defaults.force_gamemode);
        assert!(defaults.allow_nether);
        assert!(defaults.spawn_monsters);
        assert!(defaults.spawn_animals);
        assert!(defaults.spawn_npcs);
        assert_eq!(defaults.function_permission_level, 2);
        assert_eq!(defaults.rate_limit, 0);
        assert_eq!(defaults.max_world_size, 29_999_984);
        assert!(!defaults.hide_online_players);
        assert!(defaults.enable_status);
        assert_eq!(defaults.entity_broadcast_range_percentage, 100);
        assert!(defaults.log_ips);
        assert!(!defaults.prevent_proxy_connections);
        assert_eq!(defaults.max_tick_time, 60_000);
        assert_eq!(defaults.max_chained_neighbor_updates, 1_000_000);
        assert!(!defaults.accepts_transfers);
        assert_eq!(
            defaults.region_file_compression,
            megu_server_files::properties::RegionFileCompression::Deflate
        );
        assert_eq!(defaults.resource_pack_id, "");
        assert_eq!(defaults.resource_pack_sha1, "");
        assert_eq!(defaults.resource_pack_prompt, "");
        assert_eq!(defaults.bug_report_link, "");
        assert_eq!(defaults.text_filtering_config, "");
        assert!(defaults.generate_structures);
        assert!(defaults.sync_chunk_writes);
        assert!(defaults.use_native_transport);
        assert!(defaults.initial_enabled_packs == ["vanilla"]);
        assert!(defaults.initial_disabled_packs.is_empty());

        // Every gate reads the file when it carries the keys.
        let props = typed(
            "spawn-protection=0\n\
             force-gamemode=true\n\
             allow-nether=false\n\
             spawn-monsters=false\n\
             spawn-animals=false\n\
             spawn-npcs=false\n\
             function-permission-level=4\n\
             rate-limit=64\n\
             max-world-size=1000\n\
             entity-broadcast-range-percentage=250\n\
             hide-online-players=true\n\
             enable-status=false\n\
             log-ips=false\n\
             prevent-proxy-connections=true\n\
             max-tick-time=-1\n\
             max-chained-neighbor-updates=5000\n\
             accepts-transfers=true\n\
             region-file-compression=lz4\n\
             resource-pack-id=0123abcd-0000-0000-0000-000000000000\n\
             resource-pack-sha1=0123456789abcdef0123456789abcdef01234567\n\
             generate-structures=false\n\
             sync-chunk-writes=false\n\
             use-native-transport=false\n",
        );
        let resolved = VanillaServerProperties::from_properties(&props);
        assert_eq!(resolved.spawn_protection, 0);
        assert!(resolved.force_gamemode);
        assert!(!resolved.allow_nether);
        assert!(!resolved.spawn_monsters);
        assert!(!resolved.spawn_animals);
        assert!(!resolved.spawn_npcs);
        assert_eq!(resolved.function_permission_level, 4);
        assert_eq!(resolved.rate_limit, 64);
        assert_eq!(resolved.max_world_size, 1000);
        assert_eq!(resolved.entity_broadcast_range_percentage, 250);
        assert!(resolved.hide_online_players);
        assert!(!resolved.enable_status);
        assert!(!resolved.log_ips);
        assert!(resolved.prevent_proxy_connections);
        assert_eq!(resolved.max_tick_time, -1);
        assert_eq!(resolved.max_chained_neighbor_updates, 5000);
        assert!(resolved.accepts_transfers);
        assert_eq!(
            resolved.region_file_compression,
            megu_server_files::properties::RegionFileCompression::Lz4
        );
        assert_eq!(
            resolved.resource_pack_id,
            "0123abcd-0000-0000-0000-000000000000"
        );
        assert_eq!(
            resolved.resource_pack_sha1,
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert!(!resolved.generate_structures);
        assert!(!resolved.sync_chunk_writes);
        assert!(!resolved.use_native_transport);
    }

    #[test]
    fn vanilla_snapshot_carries_the_typed_clamps_not_raw_file_text() {
        // The snapshot never re-validates: a file value outside Vanilla's range
        // arrives clamped, so `spawn-protection`-style consumers cannot see an
        // impossible percentage or world size.
        let resolved = VanillaServerProperties::from_properties(&typed(
            "function-permission-level=9\n\
             max-world-size=99999999\n\
             entity-broadcast-range-percentage=1\n\
             max-players=garbage\n",
        ));
        assert_eq!(resolved.function_permission_level, 4);
        assert_eq!(resolved.max_world_size, 29_999_984);
        assert_eq!(resolved.entity_broadcast_range_percentage, 10);
        // A malformed value falls back to the Vanilla default, and the typed
        // diagnostics (printed at boot) are what tells the operator.
        assert_eq!(
            typed("max-world-size=lots\n").diagnostics().len(),
            1,
            "the boot log must name the bad value"
        );
    }

    #[test]
    fn vanilla_summary_names_every_resolved_key() {
        let summary = VanillaServerProperties::default().summary();
        let pairs = VanillaServerProperties::default().key_values();
        // One entry per field, no duplicates, each one in the boot line.
        let mut keys: Vec<&str> = pairs.iter().map(|(key, _)| *key).collect();
        keys.sort_unstable();
        let unique = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), unique, "duplicate key in key_values");
        for (key, value) in &pairs {
            let needle = format!("{key}={value}");
            assert!(
                summary.contains(needle.as_str()),
                "{needle} missing in {summary}"
            );
            // Every reported key is a real Vanilla 1.21.1 key with a schema row,
            // and its resolved text parses as that row's type.
            let spec = megu_server_files::properties::vanilla_property_spec(key)
                .unwrap_or_else(|| panic!("{key} is not in the Vanilla schema"));
            match spec.kind {
                megu_server_files::properties::PropertyKind::Bool => {
                    assert!(value == "true" || value == "false", "{key}={value}")
                }
                megu_server_files::properties::PropertyKind::Int => {
                    assert!(value.parse::<i64>().is_ok(), "{key}={value}")
                }
                _ => {}
            }
        }
        assert!(summary.starts_with("vanilla properties: spawn-protection=16"));
    }

    #[test]
    fn every_vanilla_key_and_megu_key_is_recognized_but_a_typo_is_not() {
        // The new keys must not be reported as unknown: they are Vanilla keys the
        // typed view reads.
        let props = server_properties_parse(
            "spawn-protection=16\n\
             force-gamemode=false\n\
             allow-nether=true\n\
             spawn-monsters=true\n\
             spawn-animals=true\n\
             spawn-npcs=true\n\
             function-permission-level=2\n\
             rate-limit=0\n\
             max-world-size=29999984\n\
             hide-online-players=false\n\
             enable-status=true\n\
             entity-broadcast-range-percentage=100\n\
             log-ips=true\n\
             prevent-proxy-connections=false\n\
             max-tick-time=60000\n\
             accepts-transfers=false\n\
             bug-report-link=\n\
             region-file-compression=deflate\n\
             minimap-mode=fair_play\n\
             allow-cave-map=false\n",
        );
        assert!(
            server_properties_unknown_keys(&props).is_empty(),
            "{:?}",
            server_properties_unknown_keys(&props)
        );
        // A typo is still reported, so the widened schema did not swallow the
        // warning it exists to give.
        let misspelled = server_properties_parse("spawn-protecton=16\nminimapmode=fair_play\n");
        assert_eq!(
            server_properties_unknown_keys(&misspelled),
            ["unknown key `minimapmode`", "unknown key `spawn-protecton`"]
        );
    }
}

#[cfg(test)]
mod admin_wire_config_tests {
    use super::*;

    /// The listen-port default is 25565 everywhere: `server.toml` parses it,
    /// exports `MEGU_PORT` and the properties layer accepts it too.
    #[test]
    fn port_25565_is_the_default_across_layers() {
        let (doc, warnings) = server_config_parse("[server]\nport = 25565\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        let env = server_config_server_env(&doc, |_| false);
        assert!(env.contains(&("MEGU_PORT", "25565".to_owned())));
        let props = server_properties_parse("server-port=25565\n");
        let env = server_properties_env(&props, None, |_| false);
        assert!(env.contains(&("MEGU_PORT", "25565".to_owned())));
    }

    /// The boot idle policy resolves from the environment first, then
    /// `[lifecycle]`, then the built-in 300 s / no-shutdown default. A bad env
    /// value falls through to the file layer and is reported, never dropped.
    #[test]
    fn lifecycle_boot_resolution_prefers_env_then_file_then_default() {
        let (doc, warnings) = server_config_parse(
            "[lifecycle]\nidle_sleep_secs = 120\nidle_shutdown_secs = 3600\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let tables = operator_tables_from_doc(&doc);
        let lifecycle = tables.lifecycle.as_ref().expect("[lifecycle] resolved");
        assert_eq!(lifecycle.idle_sleep_secs, 120);
        assert_eq!(lifecycle.idle_shutdown_secs, Some(3600));

        let from_file = resolve_lifecycle_boot(&tables, |_| None);
        assert_eq!(from_file.idle_sleep_secs, 120);
        assert_eq!(from_file.idle_shutdown_secs, Some(3600));
        assert!(from_file.notes.is_empty(), "{:?}", from_file.notes);

        let env = |name: &str| match name {
            "MEGU_IDLE_SLEEP_SECS" => Some("42".to_owned()),
            "MEGU_IDLE_SHUTDOWN_SECS" => Some("90".to_owned()),
            _ => None,
        };
        let from_env = resolve_lifecycle_boot(&tables, env);
        assert_eq!(from_env.idle_sleep_secs, 42, "env must win over [lifecycle]");
        assert_eq!(from_env.idle_shutdown_secs, Some(90));

        let defaults = OperatorTablesConfig {
            lifecycle: None,
            remote_control: None,
        };
        let built_in = resolve_lifecycle_boot(&defaults, |_| None);
        assert_eq!(built_in.idle_sleep_secs, 300);
        assert_eq!(built_in.idle_shutdown_secs, None);

        // A partial env layer overrides only the key it names.
        let sleep_only = resolve_lifecycle_boot(&tables, |name| {
            (name == "MEGU_IDLE_SLEEP_SECS").then(|| "77".to_owned())
        });
        assert_eq!(sleep_only.idle_sleep_secs, 77);
        assert_eq!(sleep_only.idle_shutdown_secs, Some(3600));

        // Unparsable env values keep the file layer and leave a note.
        let bad = resolve_lifecycle_boot(&tables, |name| {
            (name == "MEGU_IDLE_SLEEP_SECS").then(|| "not-a-number".to_owned())
        });
        assert_eq!(bad.idle_sleep_secs, 120);
        assert_eq!(bad.notes.len(), 1, "{:?}", bad.notes);
        assert!(bad.notes[0].contains("MEGU_IDLE_SLEEP_SECS"), "{:?}", bad.notes);
    }

    #[test]
    fn server_properties_query_and_secure_profile_export_through_typed_layer() {
        let text = "server-port=25570\nenable-query=true\nquery.port=25577\nenforce-secure-profile=true\n";
        let raw = server_properties_parse(text);
        let typed = megu_server_files::properties::ServerProperties::parse(text)
            .expect("valid server.properties");
        let got: BTreeMap<&str, String> = server_properties_env(&raw, Some(&typed), |_| false)
            .into_iter()
            .collect();
        assert_eq!(got["MEGU_ENABLE_QUERY"], "true");
        assert_eq!(got["MEGU_QUERY_PORT"], "25577");
        assert_eq!(got["MEGU_ENFORCE_SECURE_PROFILE"], "true");
    }

}
