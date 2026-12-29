// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_server_net::server_config`; only the host
// `live_server_policy()` propagation hook stays wired here.
use super::*;
pub(crate) use megu_server_net::server_config::*;

/// Propagate `server.properties` fair-play keys into the live policy table at
/// boot. When a Vanilla file omits the keys, `ServerFairPlayPolicy::default()`
/// matches `LiveServerPolicy::default()` (fully permissive), keeping the pure
/// Vanilla default unchanged.
fn apply_fair_play_policy_from_properties(
    props: &megu_server_files::properties::ServerProperties,
) {
    let fp = props.fair_play_policy();
    let mut live = live_server_policy().lock_unpoison();
    live.minimap_mode = fp.minimap_mode.as_str().to_owned();
    live.allow_cave_map = fp.allow_cave_map;
    live.allow_mob_radar = fp.allow_mob_radar;
    live.player_radar_scope = fp.player_radar_scope.as_str().to_owned();
    live.allow_waypoint_teleport = fp.allow_waypoint_teleport;
}

/// Boot step, first thing in `main` while the process is still single-threaded.
pub(crate) fn server_config_boot() -> ServerConfigDoc {
    server_config_boot_with_hooks(
        apply_fair_play_policy_from_properties,
        whitelist_switch_from_config,
        apply_operator_tables,
    )
}

/// Wire the `[servers]`, `[[worlds]]`, `[lifecycle]` and `[remote_control]`
/// tables into the live registries the commands read. Problems are reported
/// like the other config warnings — a bad entry is skipped, never fatal.
pub(crate) fn apply_operator_tables(doc: &ServerConfigDoc) -> Vec<String> {
    let mut warnings = Vec::new();
    // [servers.<name>] hub directory + [servers] fallback.
    {
        let mut directory = hub_directory().lock_unpoison();
        for (table, keys) in doc {
            let Some(name) = table.strip_prefix("servers.") else {
                continue;
            };
            match (cfg_table_str(keys, "host"), cfg_table_i64(keys, "port")) {
                (Some(host), Some(port)) => {
                    if let Err(e) = directory.add_server(name, host, port.clamp(0, u16::MAX as i64) as u16)
                    {
                        warnings.push(format!("[{table}] {e}"));
                    }
                }
                _ => warnings.push(format!("[{table}] needs a `host` string and a `port` integer")),
            }
        }
        if let Some(servers) = doc.get("servers") {
            if let Some(fallback) = cfg_table_str(servers, "fallback") {
                if let Err(e) = directory.set_fallback(fallback) {
                    warnings.push(format!("[servers] {e}"));
                }
            }
        }
    }
    // [[worlds]] — each entry becomes a managed world plus its live
    // `megu:<id>` dimension registration.
    for (table, keys) in doc {
        if !table.starts_with("worlds#") {
            continue;
        }
        let Some(id) = cfg_table_str(keys, "id").map(str::to_owned) else {
            warnings.push(format!("[{table}] needs an `id` string"));
            continue;
        };
        let requested = cfg_table_str(keys, "generator").unwrap_or("overworld");
        let Some(generator) = WorldGenerator::parse(requested) else {
            warnings.push(format!(
                "[{table}] unknown generator {requested:?}; expected {WORLD_GENERATOR_USAGE}"
            ));
            continue;
        };
        let spawn: [f64; 3] = match keys.get("spawn") {
            Some(ServerConfigValue::Array(items)) if items.len() == 3 => {
                let mut out = [0.0; 3];
                let mut ok = true;
                for (i, item) in items.iter().enumerate() {
                    match item {
                        ServerConfigValue::Int(n) => out[i] = *n as f64,
                        ServerConfigValue::Float(f) => out[i] = *f,
                        _ => ok = false,
                    }
                }
                if !ok {
                    warnings.push(format!("[{table}] `spawn` entries must be numbers"));
                    continue;
                }
                out
            }
            Some(_) => {
                warnings.push(format!("[{table}] `spawn` must be `[x, y, z]`"));
                continue;
            }
            None => [0.5, 64.0, 0.5],
        };
        if let Err(e) = register_managed_world_dimension(&id, generator) {
            warnings.push(format!("[{table}] {e}"));
            continue;
        }
        let world = ManagedWorld {
            id: id.clone(),
            generator,
            // `None` keeps the decision at the owning seam (`managed_world_seed`
            // and `effective_pvp_enabled`), so a world with no explicit seed or
            // `pvp` follows the live global setting instead of a boot snapshot.
            seed: cfg_table_i64(keys, "seed").map(|v| v as u64),
            pvp: cfg_table_bool(keys, "pvp"),
            default_gamemode: cfg_table_str(keys, "gamemode")
                .and_then(WorldGameMode::parse)
                .unwrap_or(WorldGameMode::Survival),
            spawn,
        };
        if let Err(e) = managed_worlds()
            .lock_unpoison()
            .add(world)
        {
            warnings.push(format!("[{table}] {e}"));
        }
    }
    // [lifecycle] / [remote_control] — read by `server_lifecycle()` (the
    // supervisor loop's idle policy) and the remote-control boot bind.
    let tables = operator_tables_from_doc(doc);
    let remote_enabled = doc
        .get("remote_control")
        .is_some_and(|keys| cfg_table_bool(keys, "enabled").unwrap_or(false));
    if remote_enabled && tables.remote_control.is_none() {
        warnings.push(
            "[remote_control] `enabled = true` needs an `admin_token` string; \
             admin listener not started"
                .to_owned(),
        );
    }
    install_operator_tables(tables);
    warnings
}


#[cfg(test)]
mod server_config_host_policy_tests {
    use super::*;

    #[test]
    fn server_properties_fair_play_policy_propagates_to_live_policy() {
        let _guard = crate::test_support::global_world_test_guard();
        let saved = live_server_policy().lock_unpoison().clone();

        let vanilla = megu_server_files::properties::ServerProperties::parse("server-port=25565\n")
            .expect("vanilla server.properties");
        apply_fair_play_policy_from_properties(&vanilla);
        {
            let live = live_server_policy().lock_unpoison();
            assert_eq!(live.minimap_mode, "unrestricted");
            assert!(live.allow_cave_map);
            assert!(live.allow_mob_radar);
            assert_eq!(live.player_radar_scope, "all");
            assert!(live.allow_waypoint_teleport);
        }

        let restricted = megu_server_files::properties::ServerProperties::parse(
            "minimap-mode=fair_play\nallow-cave-map=false\nallow-mob-radar=false\nplayer-radar-scope=party_only\nallow-waypoint-teleport=false\n",
        )
        .expect("restricted server.properties");
        apply_fair_play_policy_from_properties(&restricted);
        {
            let live = live_server_policy().lock_unpoison();
            assert_eq!(live.minimap_mode, "fair_play");
            assert!(!live.allow_cave_map);
            assert!(!live.allow_mob_radar);
            assert_eq!(live.player_radar_scope, "party_only");
            assert!(!live.allow_waypoint_teleport);
        }

        *live_server_policy().lock_unpoison() = saved;
    }

    #[test]
    fn default_server_config_matches_ac_config_default() {
        let (doc, warnings) = server_config_parse(SERVER_CONFIG_DEFAULT_FILE);
        assert!(warnings.is_empty(), "{warnings:?}");
        let c = AcConfig::from_doc(&doc, |_| None);
        assert_eq!(c, AcConfig::default());
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn operator_tables_parse_without_unknown_key_warnings() {
        let _guard = crate::test_support::global_world_test_guard();
        let text = r#"
[servers]
fallback = "lobby"

[servers.lobby]
host = "127.0.0.1"
port = 25566

[servers.game]
host = "10.0.0.5"
port = 25567

[[worlds]]
id = "farm"
generator = "flat"
seed = 424242
pvp = false
gamemode = "creative"
spawn = [0.5, 64.0, 8.5]

[[worlds]]
id = "voidlab"
generator = "void"

[lifecycle]
idle_sleep_secs = 120
idle_shutdown_secs = 3600

[remote_control]
enabled = true
bind_addr = "127.0.0.1:25575"
admin_token = "secret"
"#;
        let (doc, warnings) = server_config_parse(text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(doc.contains_key("servers"));
        assert!(doc.contains_key("servers.lobby"));
        assert!(doc.contains_key("servers.game"));
        assert!(doc.contains_key("worlds#0"));
        assert!(doc.contains_key("worlds#1"));
        assert_eq!(doc["worlds#0"]["id"], ServerConfigValue::Str("farm".to_owned()));
        assert_eq!(doc["worlds#1"]["generator"], ServerConfigValue::Str("void".to_owned()));
        assert!(server_config_unknown_keys(&doc).is_empty());

        let notes = apply_operator_tables(&doc);
        assert!(notes.is_empty(), "{notes:?}");
        let directory = hub_directory().lock_unpoison();
        assert_eq!(directory.resolve("lobby"), Some(("127.0.0.1", 25566)));
        assert_eq!(
            directory.fallback().map(|(n, h, p)| (n.to_owned(), h.to_owned(), p)),
            Some(("lobby".to_owned(), "127.0.0.1".to_owned(), 25566))
        );
        drop(directory);
        let worlds = managed_worlds().lock_unpoison();
        let farm = worlds.get("farm").expect("farm world applied");
        assert_eq!(farm.spawn, [0.5, 64.0, 8.5]);
        assert_eq!(farm.seed, Some(424_242));
        assert_eq!(farm.pvp, Some(false));
        assert_eq!(farm.default_gamemode, WorldGameMode::Creative);
        let voidlab = worlds.get("voidlab").expect("voidlab world applied");
        assert_eq!(voidlab.seed, None);
        assert_eq!(voidlab.pvp, None);
        drop(worlds);
        assert!(DimId::parse_dimension_id("megu:farm").is_some());
        assert!(DimId::parse_dimension_id("megu:voidlab").is_some());

        let tables = operator_tables();
        let lifecycle = tables.lifecycle.as_ref().expect("[lifecycle] resolved");
        assert_eq!(lifecycle.idle_sleep_secs, 120);
        assert_eq!(lifecycle.idle_shutdown_secs, Some(3600));
        let rc = tables.remote_control.as_ref().expect("enabled [remote_control] resolves");
        assert_eq!(rc.bind_addr, "127.0.0.1:25575");
        assert_eq!(rc.admin_token, "secret");

        let mut directory = hub_directory().lock_unpoison();
        directory.remove_server("lobby");
        directory.remove_server("game");
        drop(directory);
        let mut worlds = managed_worlds().lock_unpoison();
        worlds.remove("farm");
        worlds.remove("voidlab");
    }
}
