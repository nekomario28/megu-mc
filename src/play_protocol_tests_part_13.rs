// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod w3_tests {
    use super::*;
    use std::net::TcpListener;

    fn w3_deadline() -> Instant {
        Instant::now() + Duration::from_secs(15)
    }

    /// Handshake + Login Start on a fresh loopback connection, then the raw
    /// socket; the server side is a spawned `handle` on the accepted half.
    fn w3_login_session(name: &str, uuid: [u8; 16]) -> (TcpStream, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (srv, _) = listener.accept().unwrap();
            handle(srv);
        });
        let mut cli = TcpStream::connect(addr).unwrap();
        cli.set_nodelay(true).ok();
        cli.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut hs = Vec::new();
        write_varint(&mut hs, 767);
        write_str(&mut hs, "127.0.0.1");
        hs.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut hs, 2);
        send_packet(&mut cli, 0x00, hs).unwrap();
        let mut login = Vec::new();
        write_str(&mut login, name);
        login.extend_from_slice(&uuid);
        send_packet(&mut cli, 0x00, login).unwrap();
        (cli, server)
    }

    /// `w3_login_session` continued through configuration into the play loop.
    #[cfg(megu_vanilla_data)]
    fn w3_connect(name: &str, uuid: [u8; 16]) -> (TcpStream, std::thread::JoinHandle<()>, Arc<Client>) {
        let (mut cli, server) = w3_login_session(name, uuid);
        let deadline = w3_deadline();
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("login success");
            if pid == 0x02 {
                break;
            }
        }
        send_packet(&mut cli, 0x03, vec![]).unwrap(); // Login Acknowledged
        let mut ci = Vec::new();
        write_str(&mut ci, "en_us");
        ci.push(2);
        write_varint(&mut ci, 0);
        ci.push(1);
        ci.push(0x7f);
        write_varint(&mut ci, 1);
        ci.push(0);
        ci.push(1);
        send_packet(&mut cli, 0x00, ci).unwrap();
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("config packets");
            if pid == 0x0e {
                let mut kp = Vec::new();
                write_varint(&mut kp, 0);
                send_packet(&mut cli, 0x07, kp).unwrap();
            } else if pid == 0x03 {
                send_packet(&mut cli, 0x03, vec![]).unwrap();
                break;
            }
        }
        loop {
            let (pid, body) = read_packet(&mut cli, deadline).expect("play position");
            if pid == 0x40 {
                send_packet(&mut cli, 0x00, body[33..].to_vec()).unwrap();
                break;
            }
        }
        let reg_deadline = Instant::now() + Duration::from_secs(2);
        let me = loop {
            if let Some(found) = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.name == name)
                .cloned()
            {
                break found;
            }
            assert!(Instant::now() < reg_deadline, "registered play client");
            std::thread::sleep(Duration::from_millis(5));
        };
        (cli, server, me)
    }

    /// Read until `wanted` arrives or the deadline passes; returns the payload.
    #[cfg(megu_vanilla_data)]
    fn w3_read_until(cli: &mut TcpStream, wanted: i64) -> Option<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some((pid, body)) = read_packet(cli, deadline) {
            if pid == wanted {
                return Some(body);
            }
        }
        None
    }

    /// A VarInt-counted `long[]` bitset off the wire, like `readProtocol.i` in
    /// vanilla's `FriendlyByteBuf`. `None` on truncation — a declared word
    /// count larger than the bytes left fails closed instead of panicking.
    #[cfg(megu_vanilla_data)]
    fn w3_read_bitset(b: &mut &[u8]) -> Option<Vec<u64>> {
        let count = usize::try_from(read_protocol_i32(b)?).ok()?;
        let mut words = Vec::with_capacity(count.min(b.len() / 8));
        for _ in 0..count {
            let head = b.get(..8)?;
            words.push(u64::from_be_bytes(head.try_into().ok()?));
            *b = &b[8..];
        }
        Some(words)
    }

    fn w3_test_admission(
        bans: BanRegistry,
        whitelist: WhitelistRegistry,
        max_players: usize,
    ) -> LiveAdmission {
        // The dir is a path that never exists: every stamp stays `None` and
        // `refresh` keeps the injected registries instead of reloading real
        // files. Callers mirror `whitelist.enabled` into the live enforcement
        // switch right before each injection — `refresh` re-reads the switch
        // from `live_whitelist_enforced()`, the same source `/whitelist on|off`
        // and the boot env layer drive.
        LiveAdmission {
            dir: std::path::PathBuf::from("__megu_test_no_such_dir__"),
            ops: OpsRegistry::default(),
            bans,
            whitelist,
            max_players,
            ops_stamp: None,
            whitelist_stamp: None,
            ban_players_stamp: None,
            ban_ips_stamp: None,
        }
    }

    fn w3_tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("megu-w3-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn w3_live_config_knobs_reach_the_protocol() {
        // `view-distance`/`simulation-distance`/`max-players` resolved from
        // `MEGU_*`/`server.toml`/`server.properties` all land on the same
        // atomics `apply_runtime_server_config` fills; the protocol reads
        // them live instead of its own constants.
        let _guard = world_guard();
        apply_runtime_server_config(Some(12), Some(6), Some(42), None, None, None);
        assert_eq!(live_view_distance(), 12);
        assert_eq!(live_simulation_distance(), 6);
        assert_eq!(live_max_players(), 42);
        // The login cap an admission load carries is the live knob, not a
        // re-parsed `MEGU_MAX_PLAYERS` or the hardcoded 20.
        let admission = LiveAdmission::load(std::path::Path::new("__megu_test_no_such_dir__"));
        assert_eq!(admission.max_players, 42);
        // The client's requested radius is bounded by the live server cap.
        assert_eq!(24_i32.clamp(2, live_view_distance()), 12);
        apply_runtime_server_config(None, None, None, None, None, None);
        assert_eq!(live_view_distance(), 8);
        assert_eq!(live_max_players(), 20);
    }

    #[test]
    fn w3_live_admission_refresh_tracks_whitelist_and_ban_files() {
        // `/whitelist add`, `/ban` and hand edits write the Vanilla files; the
        // next login's `refresh` sees the stamps moved and reloads — no
        // restart, no stale boot snapshot.
        let _guard = world_guard();
        let dir = w3_tmp_dir("admission");
        let check = |a: &LiveAdmission| {
            check_login_admission_verified(
                "W3Player",
                "",
                "9.9.9.9",
                0,
                20,
                &a.ops,
                &a.bans,
                &a.whitelist,
                false,
            )
        };
        // Enforcement comes from the live switch (`MEGU_WHITELIST*` at boot,
        // `/whitelist on|off` afterwards), not a flag inside whitelist.json.
        set_whitelist_enforced(true);
        let mut admission = LiveAdmission::load(&dir);
        assert_eq!(
            check(&admission),
            Err("You are not white-listed on this server!".to_owned())
        );

        let mut whitelist = WhitelistRegistry::default();
        whitelist.add("W3Player");
        whitelist.save(&dir.join(WHITELIST_FILE)).unwrap();
        admission.refresh();
        assert_eq!(check(&admission), Ok(()));

        let mut bans = BanRegistry::default();
        bans.players.push(BanEntry {
            uuid: "u".into(),
            name: "W3Player".into(),
            created: "now".into(),
            source: "test".into(),
            expires: "forever".into(),
            reason: "later ban".into(),
        });
        bans.save(&dir).unwrap();
        admission.refresh();
        assert_eq!(
            check(&admission),
            Err("You are banned from this server.\nReason: later ban".to_owned())
        );

        // `/pardon` deleting the entry is picked up the same way.
        std::fs::write(dir.join(BANNED_PLAYERS_FILE), "[]\n").unwrap();
        admission.refresh();
        assert_eq!(check(&admission), Ok(()));
        set_whitelist_enforced(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w3_allow_flight_off_kicks_a_player_hovering_80_ticks() {
        // `MEGU_ALLOW_FLIGHT`/`allow-flight=false`: a survival player airborne
        // for 80 ticks without actually falling is kicked, Vanilla's
        // `floatingTicks` rule. The fixture floats at y=300 — above any
        // generated support — with `y` frozen (the `dY >= -0.03125`
        // "not actually falling" case).
        let _guard = world_guard();
        let (client, mut peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 300.0, 0.5, 0.0, 0.0, false);
        *me.air.lock().unwrap_or_else(|e| e.into_inner()) =
            server_ticks(AIR_SUPPLY_GT) as i32;
        let cls = vec![me.clone()];
        apply_runtime_server_config(None, None, None, None, Some(false), None);
        for _ in 0..79 {
            flight_kick_tick(&cls);
        }
        assert_eq!(
            floating_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me.eid)
                .map(|entry| entry.0),
            Some(79),
            "79 airborne ticks must count but not yet kick"
        );
        flight_kick_tick(&cls);
        let (id, _) = read_packet(&mut peer, w3_deadline()).expect("disconnect frame");
        assert_eq!(id, 0x1d, "the 80th floating tick sends play Disconnect");

        // A real fall resets the counter the same way vanilla's dY test does.
        let (mut client2, _peer2) = effect_tests::client_pair();
        client2.eid = me.eid + 1;
        let me2 = Arc::new(client2);
        *me2.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 300.0, 0.5, 0.0, 0.0, false);
        *me2.air.lock().unwrap_or_else(|e| e.into_inner()) =
            server_ticks(AIR_SUPPLY_GT) as i32;
        let cls2 = vec![me2.clone()];
        flight_kick_tick(&cls2);
        *me2.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 299.0, 0.5, 0.0, 0.0, false);
        flight_kick_tick(&cls2);
        assert_eq!(
            floating_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me2.eid)
                .map(|entry| entry.0),
            Some(0),
            "dy < -0.03125 is a fall, not a hover"
        );

        // `allow-flight=true` clears every counter: the same hover is legal.
        apply_runtime_server_config(None, None, None, None, Some(true), None);
        for _ in 0..200 {
            flight_kick_tick(&cls2);
        }
        assert!(
            floating_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me2.eid)
                .is_none(),
            "allow-flight on must not even count"
        );
        apply_runtime_server_config(None, None, None, None, None, None);
        floating_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[test]
    fn w3_json_text_is_the_canonical_escaper() {
        // Chat/sign JSON components and the ops files share one escaper, so
        // `\n` and `\t` keep the Gson short forms everywhere.
        for s in ["plain", "bad\"name\n\ttab", "ctrl\u{1}\u{7f}end"] {
            assert_eq!(json_text(s), megu_core::json::quote_json_string(s));
        }
        assert_eq!(json_text("a\nb"), "\"a\\nb\"");
    }

    #[test]
    fn w3_login_admission_rejects_banned_and_full_server() {
        // `w3_connect` drives a live login through `handle`, which reads the
        // online-mode env and registers into `clients()` — all process-global.
        let _guard = world_guard();
        let banned = BanRegistry {
            players: vec![BanEntry {
                uuid: "00000000-0000-0000-0000-000000000001".into(),
                name: "Banned_Player".into(),
                created: "2024-01-01T00:00:00Z".into(),
                source: "test".into(),
                expires: "forever".into(),
                reason: "test ban".into(),
            }],
            ips: Vec::new(),
        };
        let cases: Vec<(&str, LiveAdmission, &str)> = vec![
            (
                "Banned_Player",
                w3_test_admission(banned.clone(), WhitelistRegistry::default(), 20),
                "You are banned from this server.\nReason: test ban",
            ),
            (
                "NotOnTheList",
                w3_test_admission(
                    BanRegistry::default(),
                    WhitelistRegistry {
                        enabled: true,
                        entries: Vec::new(),
                    },
                    20,
                ),
                "You are not white-listed on this server!",
            ),
            (
                "TooLate",
                w3_test_admission(BanRegistry::default(), WhitelistRegistry::default(), 0),
                "The server is full!",
            ),
        ];
        for (name, admission, reason) in cases {
            // `/whitelist on|off` semantics: the injected registry's `enabled`
            // is mirrored into the live switch `refresh` re-reads.
            set_whitelist_enforced(admission.whitelist.enabled);
            *live_admission().lock().unwrap_or_else(|e| e.into_inner()) = Some(admission);
            let (mut cli, server) = w3_login_session(name, [0xabu8; 16]);
            let (pid, body) = read_packet(&mut cli, w3_deadline()).expect("disconnect packet");
            assert_eq!(pid, 0x00, "login must be refused with 0x00 for {name}");
            let mut sl = &body[..];
            let json = {
                let n = usize::try_from(read_varint(&mut sl).unwrap()).unwrap();
                std::str::from_utf8(&sl[..n]).unwrap().to_owned()
            };
            assert!(
                reason.lines().all(|l| json.contains(l)),
                "disconnect for {name} must carry the vanilla text, got {json}"
            );
            drop(cli);
            let _ = server.join();
        }
        *live_admission().lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_whitelist_enforced(false);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w3_pvp_flag_gates_live_player_attacks() {
        // Two live play clients on loopback: with `pvp=false` the melee is
        // cancelled before damage, with `pvp=true` the same swing lands.
        let _guard = world_guard();
        let (mut atk_cli, atk_server, atk) = w3_connect("W3PvpAtk", [0x3au8; 16]);
        let (vic_cli, vic_server, vic) = w3_connect("W3PvpVic", [0x3bu8; 16]);
        vic.spawn_invulnerable.store(0, Ordering::Relaxed);
        let hp0 = *vic.hp.lock().unwrap_or_else(|e| e.into_inner());
        // Victim stands one block east of the attacker, who faces east.
        {
            let (px, py, pz, ..) = *atk.pos.lock().unwrap_or_else(|e| e.into_inner());
            *vic.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (px + 1.0, py, pz, 0.0, 0.0, true);
            let mut ap = atk.pos.lock().unwrap_or_else(|e| e.into_inner());
            ap.3 = -90.0;
        }
        let mut attack = Vec::new();
        write_varint(&mut attack, i64::from(vic.eid));
        write_varint(&mut attack, 1);
        attack.push(0); // sneaking: bool (Protocol 767 ServerboundInteractPacket)

        apply_runtime_server_config(None, None, None, Some(false), None, None);
        send_packet(&mut atk_cli, 0x16, attack.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            *vic.last_hurt.lock().unwrap_or_else(|e| e.into_inner()),
            0.0,
            "pvp=false must cancel the hit before any damage is recorded"
        );
        assert_eq!(
            *vic.invulnerable.lock().unwrap_or_else(|e| e.into_inner()),
            0,
            "a cancelled hit must not open the victim's hurt window"
        );

        apply_runtime_server_config(None, None, None, Some(true), None, None);
        send_packet(&mut atk_cli, 0x16, attack).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while *vic.last_hurt.lock().unwrap_or_else(|e| e.into_inner()) == 0.0 {
            assert!(Instant::now() < deadline, "pvp=true hit never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            *vic.hp.lock().unwrap_or_else(|e| e.into_inner()) < hp0,
            "pvp=true must let the melee reach the victim's health"
        );
        apply_runtime_server_config(None, None, None, None, None, None);
        drop(atk_cli);
        drop(vic_cli);
        let _ = atk_server.join();
        let _ = vic_server.join();
    }

    /// `pvp=false` cancels player-vs-player damage only. A swing at a mob still
    /// lands, and a mob hit on a player still lands: the gate lives in
    /// `play_c2s_use_entity_attack` / `sweep_players_for_melee`, both keyed on
    /// the target being a player, so neither mob path consults the switch.
    #[test]
    fn w3_pvp_off_leaves_player_and_mob_damage_paths_alone() {
        let _guard = world_guard();
        apply_runtime_server_config(None, None, None, Some(false), None, None);
        assert!(!live_pvp_enabled(), "pvp=false is what this test pins");
        let me = crate::animal_interaction_tests::held_client(
            941_001,
            held_player_menu_slot(0),
            name_to_item("diamond_sword").expect("diamond_sword item id"),
            1,
        );
        let cow = crate::animal_interaction_tests::test_mob(
            941_002,
            name_to_etype("cow").expect("cow entity type"),
            DimId::Overworld,
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cow.clone());
        let cow_hp = *cow.hp.lock().unwrap_or_else(|e| e.into_inner());
        play_c2s_use_entity_attack(&me, cow.eid, 0);
        assert!(
            *cow.hp.lock().unwrap_or_else(|e| e.into_inner()) < cow_hp,
            "player-vs-mob damage ignores the pvp switch"
        );

        // Mob -> player: `live_mob_melee` reaches the same hurt pipeline and
        // never asks about pvp either.
        let (victim, _sock) = effect_tests::client_pair();
        let victim = Arc::new(victim);
        let hp = *victim.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            live_mob_damage_player_typed(
                &victim,
                [0.0, 70.0, 0.0],
                4.0,
                &DamageSource::new("mob_attack").with_cause(cow.eid),
                Some(0.4),
            ),
            "a mob hit on a player still lands while pvp is off"
        );
        assert!(
            *victim.hp.lock().unwrap_or_else(|e| e.into_inner()) < hp,
            "mob-vs-player damage ignores the pvp switch"
        );

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != cow.eid);
        apply_runtime_server_config(None, None, None, None, None, None);
    }

    /// `white-list` / `enforce-whitelist` in `server.properties` reach the login
    /// gate: both exported spellings resolve, the historical `MEGU_WHITELIST`
    /// wins over the canonical `MEGU_WHITELIST_ENABLED`, and the resolved value
    /// seeds the run-time switch `LiveAdmission` enforces.
    #[test]
    fn w3_whitelist_switch_reads_both_white_list_variables() {
        let _guard = world_guard();
        let dir = w3_tmp_dir("whitelist-switch");
        let previous_legacy = std::env::var("MEGU_WHITELIST").ok();
        let previous_canonical = std::env::var("MEGU_WHITELIST_ENABLED").ok();
        std::env::remove_var("MEGU_WHITELIST");
        std::env::set_var("MEGU_WHITELIST_ENABLED", "true");
        assert_eq!(whitelist_switch_from_config(), Some(true));
        // The boot installation: the resolved value seeds the shared switch.
        apply_runtime_server_config(
            None,
            None,
            None,
            None,
            None,
            whitelist_switch_from_config(),
        );
        assert!(live_whitelist_enforced(), "white-list=true arms the gate");
        let admission = LiveAdmission::load(&dir);
        assert!(admission.whitelist.enabled);
        assert_eq!(
            check_login_admission_verified(
                "W3NotWhiteListed",
                "",
                "9.9.9.9",
                0,
                20,
                &admission.ops,
                &admission.bans,
                &admission.whitelist,
                false,
            ),
            Err("You are not white-listed on this server!".to_owned()),
            "an empty whitelist.json refuses the login"
        );

        // The historical spelling still wins when both are set.
        std::env::set_var("MEGU_WHITELIST", "false");
        assert_eq!(whitelist_switch_from_config(), Some(false));
        apply_runtime_server_config(
            None,
            None,
            None,
            None,
            None,
            whitelist_switch_from_config(),
        );
        assert!(!live_whitelist_enforced());
        let admission = LiveAdmission::load(&dir);
        assert_eq!(
            check_login_admission_verified(
                "W3NotWhiteListed",
                "",
                "9.9.9.9",
                0,
                20,
                &admission.ops,
                &admission.bans,
                &admission.whitelist,
                false,
            ),
            Ok(()),
            "white-list off lets an unlisted login through"
        );

        // Neither variable set: Vanilla's `white-list` default is off.
        std::env::remove_var("MEGU_WHITELIST");
        std::env::remove_var("MEGU_WHITELIST_ENABLED");
        assert_eq!(whitelist_switch_from_config(), None);
        // A value the strict reader cannot parse is reported by the boot layer
        // (`RuntimeOpsConfig`/properties diagnostics) and never arms the gate.
        std::env::set_var("MEGU_WHITELIST_ENABLED", "maybe");
        assert_eq!(whitelist_switch_from_config(), None);

        std::env::remove_var("MEGU_WHITELIST_ENABLED");
        for (name, value) in [
            ("MEGU_WHITELIST", previous_legacy),
            ("MEGU_WHITELIST_ENABLED", previous_canonical),
        ] {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        set_whitelist_enforced(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w3_vehicle_move_0x1e_and_dismount_0x26_and_stats_0x09_live() {
        let _guard = world_guard();
        let (mut cli, server, me) = w3_connect("W3Rider", [0x77u8; 16]);
        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let boat_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        let boat = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: boat_eid,
            uuid: [0x55u8; 16],
            etype: name_to_etype("boat").unwrap(),
            pos: Mutex::new((px + 1.0, py, pz, 0.0, 0.0)),
            hp: Mutex::new(1.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
            vel: Mutex::new([0.0; 3]),
        });
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(boat.clone());
        me.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(boat_eid);

        // 0x16 interact -> mounted, 0x5f broadcast reaches the tracker.
        let mut interact = Vec::new();
        write_varint(&mut interact, i64::from(boat_eid));
        write_varint(&mut interact, 0);
        write_varint(&mut interact, 0);
        interact.push(0);
        send_packet(&mut cli, 0x16, interact).unwrap();
        let body = w3_read_until(&mut cli, 0x5f).expect("set passengers on mount");
        let rest = &body[..];
        assert_eq!(
            decode_set_passengers(rest),
            Some((boat_eid, vec![me.eid])),
            "mount must broadcast the rider on the vehicle"
        );
        assert_eq!(vehicle_of(me.eid), Some(boat_eid));

        // 0x1e MoveVehicle: a small on-land step is accepted, moves the boat,
        // re-seats the rider and echoes a 0x70 teleport to the trackers.
        let mut mv = Vec::new();
        mv.extend_from_slice(&(px + 1.05f64).to_be_bytes());
        mv.extend_from_slice(&(py).to_be_bytes());
        mv.extend_from_slice(&(pz).to_be_bytes());
        mv.extend_from_slice(&0f32.to_be_bytes());
        mv.extend_from_slice(&0f32.to_be_bytes());
        send_packet(&mut cli, 0x1e, mv).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while boat.pos.lock().unwrap_or_else(|e| e.into_inner()).0 <= px + 1.0 + 1.0e-9 {
            assert!(Instant::now() < deadline, "boat never moved");
            std::thread::sleep(Duration::from_millis(2));
        }
        let seat = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (seat.0 - (px + 1.05)).abs() < 1.0e-6,
            "rider must be re-seated onto the moved vehicle, got {seat:?}"
        );

        // 0x26 PlayerInput with the unmount bit dismounts and re-broadcasts
        // the now-empty passenger list; the rider is re-positioned by teleport.
        let mut input = Vec::new();
        input.extend_from_slice(&0f32.to_be_bytes());
        input.extend_from_slice(&0f32.to_be_bytes());
        input.push(0x02);
        send_packet(&mut cli, 0x26, input).unwrap();
        let body = w3_read_until(&mut cli, 0x5f).expect("set passengers on dismount");
        let rest = &body[..];
        assert_eq!(
            decode_set_passengers(rest),
            Some((boat_eid, Vec::new())),
            "dismount must broadcast an empty passenger list"
        );
        assert_eq!(vehicle_of(me.eid), None);

        // 0x09 action 1 (Request Stats) -> 0x04 AwardStats with the live book.
        stat_increment(&me, StatCategory::Mined, 1, 7);
        let mut req = Vec::new();
        write_varint(&mut req, 1);
        send_packet(&mut cli, 0x09, req).unwrap();
        let body = w3_read_until(&mut cli, 0x04).expect("award stats reply");
        let mut rest = &body[..];
        let stats = decode_award_stats(&mut rest).expect("valid award stats");
        assert_eq!(stats.get(StatCategory::Mined, 1), 7);

        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != boat_eid);
        drop(cli);
        let _ = server.join();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w3_tall_custom_dim_over_64_sections_encodes_multiword_light_mask() {
        // The dimension registry is process-global: resetting and registering
        // beside `bughunt_net_dim_wire_ids_*` (which takes both locks) made
        // `parse_dimension_id` see a torn registry.
        let _world_guard = world_guard();
        let _gen_guard = worldgen::lock_gen_for_tests();
        // 1024-block-tall custom dimension: 64 block sections + the 2
        // light-only guard sections = 66 light sections -> a 2-word bitset.
        worldgen::reset_dimension_registry();
        let sources = vec![worldgen::DatapackDimensionSource::Entries(vec![
            (
                "data/w3/dimension_type/tall_type.json".to_string(),
                r##"{
                    "ultrawarm": false, "natural": false, "coordinate_scale": 1.0,
                    "has_skylight": false, "has_ceiling": false, "ambient_light": 0.0,
                    "piglin_safe": false, "bed_works": false,
                    "respawn_anchor_works": false, "has_raids": false,
                    "logical_height": 1024, "min_y": 0, "height": 1024,
                    "infiniburn": "#minecraft:infiniburn_overworld",
                    "effects": "minecraft:overworld",
                    "monster_spawn_light_level": 0,
                    "monster_spawn_block_light_limit": 0
                }"##
                .to_string(),
            ),
            (
                "data/w3/dimension/tall.json".to_string(),
                r#"{"type": "w3:tall_type", "generator": {"type": "minecraft:debug"}}"#
                    .to_string(),
            ),
        ])];
        assert_eq!(
            worldgen::register_datapack_dimensions(&sources, |_| Some(1)).unwrap(),
            1
        );
        let tall = DimId::parse_dimension_id("w3:tall").expect("custom dimension resolves");
        assert_eq!(tall.light_sections(), 66);
        assert_eq!(tall.light_mask_longs(), vec![u64::MAX, 0b11]);

        // The chunk-join writer: the sky half is empty for a no-skylight dim;
        // the block half carries the full 2-word masks rather than a single
        // saturated u64.
        let reg = breg().expect("block registry");
        let stone = reg.state_of("minecraft:stone", None);
        let before = block_at_dim(tall, 0, 1023, 0);
        set_block_dim(tall, 0, 1023, 0, stone);
        let gen = GenSources::new();
        let mut p = Vec::new();
        write_light_arrays(&mut p, 0, 0, tall, &gen);
        set_block_dim(tall, 0, 1023, 0, before);
        let mut light = &p[..];
        let sky_mask = w3_read_bitset(&mut light).expect("sky mask bitset");
        let block_mask = w3_read_bitset(&mut light).expect("block mask bitset");
        let sky_empty = w3_read_bitset(&mut light).expect("sky empty bitset");
        let block_empty = w3_read_bitset(&mut light).expect("block empty bitset");
        assert!(sky_mask.is_empty() && sky_empty.is_empty());
        // Sections above the top-block window are intentionally omitted from
        // both masks. Vanilla 1.21.1 materializes through one section above the
        // highest non-air block section (`+2` in `light_window_sections`): with
        // the edited block at y=1023 the materialized window reaches all 66
        // light sections (bits 0..66 -> `[u64::MAX, 0b11]`), exercising the
        // second bitset word.
        let cover: Vec<u64> = (0..tall.light_mask_longs().len())
            .map(|i| {
                block_mask.get(i).copied().unwrap_or(0)
                    | block_empty.get(i).copied().unwrap_or(0)
            })
            .collect();
        assert_eq!(
            cover,
            vec![u64::MAX, 0b11],
            "every materialized light section must sit in mask or empty through bit 65"
        );

        // The update writer over a synthetic 130-section payload: the lit
        // section lands in bit 65 (word 2), proving multi-word placement.
        let mut sections = vec![[0u8; 2048]; 130];
        sections[129][0] = 1;
        let wire = block_light_update((0, 0), &sections);
        let mut light = &wire[2..]; // skip the two cx/cz varints
        let sky_mask = w3_read_bitset(&mut light).expect("sky mask bitset");
        let block_mask = w3_read_bitset(&mut light).expect("block mask bitset");
        let sky_empty = w3_read_bitset(&mut light).expect("sky empty bitset");
        let block_empty = w3_read_bitset(&mut light).expect("block empty bitset");
        assert!(sky_mask.is_empty() && sky_empty.is_empty());
        assert_eq!(block_mask, vec![0, 0, 0b10]);
        assert_eq!(block_empty, vec![u64::MAX, u64::MAX, 0b01]);
        assert_eq!(read_protocol_i32(&mut light), Some(0), "no sky arrays");
        assert_eq!(
            read_protocol_i32(&mut light),
            Some(1),
            "exactly one block-light array may follow"
        );

        // The same encode through the lane update path produces the same
        // 2-word empty coverage for the 66-section dim.
        let packet = update_light_packet_lane(tall, 0, 0, &gen, None);
        let mut light = &packet[2..];
        let _sky = w3_read_bitset(&mut light).expect("sky mask bitset");
        let _block = w3_read_bitset(&mut light).expect("block mask bitset");
        let _sky_empty = w3_read_bitset(&mut light).expect("sky empty bitset");
        let block_empty = w3_read_bitset(&mut light).expect("block empty bitset");
        assert_eq!(block_empty, tall.light_mask_longs());

        worldgen::reset_dimension_registry();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn bughunt_net_look_packet_0x1c_rejects_non_finite_angles() {
        let _guard = world_guard();
        let (mut cli, server, me) = w3_connect("BugHuntLook", [0x66u8; 16]);
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 71.0, 0.5, 10.0, 20.0, true);
        let look = |yaw: f32, pitch: f32| {
            let mut b = Vec::new();
            b.extend_from_slice(&yaw.to_be_bytes());
            b.extend_from_slice(&pitch.to_be_bytes());
            b.push(1);
            b
        };
        // NaN and both infinities in either angle must not reach `pos`.
        for (yaw, pitch) in [
            (f32::NAN, 0.0),
            (0.0, f32::NAN),
            (f32::INFINITY, 0.0),
            (0.0, f32::NEG_INFINITY),
        ] {
            send_packet(&mut cli, 0x1c, look(yaw, pitch)).unwrap();
            std::thread::sleep(Duration::from_millis(80));
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!((p.3, p.4), (10.0, 20.0), "non-finite look {yaw}/{pitch} applied");
        }
        // A finite look still lands, proving the packet path executed.
        send_packet(&mut cli, 0x1c, look(90.0, -15.0)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            if p.3 == 90.0 && p.4 == -15.0 {
                break;
            }
            assert!(Instant::now() < deadline, "finite look never applied");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(cli);
        let _ = server.join();
    }

    /// Mid-play `start_configuration` (`0x69`): marking the connection's eid
    /// pending runs the whole vanilla re-entry — `0x69`, the play-phase
    /// `0x0c` ack, a fresh configuration replay (`0x0e` → `0x07`, finish →
    /// `0x03`), then the respawn+teleport rejoin lane.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn w3_mid_play_start_configuration_replays_config_and_rejoins() {
        let _guard = world_guard();
        let (mut cli, server, me) = w3_connect("W3Reconfig", [0x58u8; 16]);
        reconfigure_pending()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.eid);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("start_configuration frame");
            if pid == 0x69 {
                break;
            }
        }
        send_packet(&mut cli, 0x0c, vec![]).unwrap();
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("config replay frames");
            if pid == 0x0e {
                let mut kp = Vec::new();
                write_varint(&mut kp, 0);
                send_packet(&mut cli, 0x07, kp).unwrap();
            } else if pid == 0x03 {
                send_packet(&mut cli, 0x03, vec![]).unwrap();
                break;
            }
        }
        let mut respawned = false;
        loop {
            let (pid, body) = read_packet(&mut cli, deadline).expect("rejoin frames");
            match pid {
                0x47 => respawned = true,
                0x40 => {
                    send_packet(&mut cli, 0x00, body[33..].to_vec()).unwrap();
                    assert!(respawned, "the teleport confirm follows the respawn");
                    break;
                }
                _ => continue,
            }
        }
        assert!(
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|c| c.eid == me.eid),
            "rejoined client is back on the online list"
        );
        drop(cli);
        let _ = server.join();
    }

    #[test]
    fn bughunt_net_dim_wire_ids_skip_custom_dimension_slots() {
        let _world_guard = world_guard();
        let _gen_guard = worldgen::lock_gen_for_tests();
        worldgen::reset_dimension_registry();
        let sources = vec![worldgen::DatapackDimensionSource::Entries(vec![
            (
                "data/bhn/dimension_type/bhn_type.json".to_string(),
                r##"{
                    "ultrawarm": false, "natural": false, "coordinate_scale": 1.0,
                    "has_skylight": false, "has_ceiling": false, "ambient_light": 0.0,
                    "piglin_safe": false, "bed_works": false,
                    "respawn_anchor_works": false, "has_raids": false,
                    "logical_height": 256, "min_y": 0, "height": 256,
                    "infiniburn": "#minecraft:infiniburn_overworld",
                    "effects": "minecraft:overworld",
                    "monster_spawn_light_level": 0,
                    "monster_spawn_block_light_limit": 0
                }"##
                .to_string(),
            ),
            (
                "data/bhn/dimension/net_dim.json".to_string(),
                r#"{"type": "bhn:bhn_type", "generator": {"type": "minecraft:debug"}}"#
                    .to_string(),
            ),
        ])];
        assert_eq!(
            worldgen::register_datapack_dimensions(&sources, |_| Some(1)).unwrap(),
            1
        );
        let custom = DimId::parse_dimension_id("bhn:net_dim").expect("custom dimension resolves");
        assert!(custom.index() >= 3, "custom slot follows the vanilla three");
        // A registry whose entry names include the custom dimension id used to
        // index `ids[dim.index()]` past the end of the three-slot table.
        let entries: Vec<(&str, &[u8])> = vec![
            ("minecraft:overworld", &[]),
            ("minecraft:the_nether", &[]),
            ("minecraft:the_end", &[]),
            ("bhn:net_dim", &[]),
        ];
        assert_eq!(
            dim_wire_ids_from_entries(entries),
            Some([0, 1, 2]),
            "vanilla wire ids must still resolve with a custom slot present"
        );
        worldgen::reset_dimension_registry();
    }
}

#[cfg(test)]
mod fix_tame_rejoin_tests {
    use super::*;
    #[cfg(megu_vanilla_data)]
    use std::net::TcpListener;

    #[cfg(megu_vanilla_data)]
    fn fx_deadline() -> Instant {
        Instant::now() + Duration::from_secs(15)
    }

    /// Handshake + Login Start on a fresh loopback connection, then the raw
    /// socket; the server side is a spawned `handle` on the accepted half.
    #[cfg(megu_vanilla_data)]
    fn fx_login_session(name: &str, uuid: [u8; 16]) -> (TcpStream, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (srv, _) = listener.accept().unwrap();
            handle(srv);
        });
        let mut cli = TcpStream::connect(addr).unwrap();
        cli.set_nodelay(true).ok();
        cli.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut hs = Vec::new();
        write_varint(&mut hs, 767);
        write_str(&mut hs, "127.0.0.1");
        hs.extend_from_slice(&25565u16.to_be_bytes());
        write_varint(&mut hs, 2);
        send_packet(&mut cli, 0x00, hs).unwrap();
        let mut login = Vec::new();
        write_str(&mut login, name);
        login.extend_from_slice(&uuid);
        send_packet(&mut cli, 0x00, login).unwrap();
        (cli, server)
    }

    /// `fx_login_session` through configuration into the play loop, also
    /// capturing the 0x54 SetChunkCacheCenter body sent right after Join Game.
    #[cfg(megu_vanilla_data)]
    fn fx_connect(
        name: &str,
        uuid: [u8; 16],
    ) -> (TcpStream, std::thread::JoinHandle<()>, Arc<Client>, Vec<u8>) {
        let (mut cli, server) = fx_login_session(name, uuid);
        let deadline = fx_deadline();
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("login success");
            if pid == 0x02 {
                break;
            }
        }
        send_packet(&mut cli, 0x03, vec![]).unwrap();
        let mut ci = Vec::new();
        write_str(&mut ci, "en_us");
        ci.push(2);
        write_varint(&mut ci, 0);
        ci.push(1);
        ci.push(0x7f);
        write_varint(&mut ci, 1);
        ci.push(0);
        ci.push(1);
        send_packet(&mut cli, 0x00, ci).unwrap();
        loop {
            let (pid, _) = read_packet(&mut cli, deadline).expect("config packets");
            if pid == 0x0e {
                let mut kp = Vec::new();
                write_varint(&mut kp, 0);
                send_packet(&mut cli, 0x07, kp).unwrap();
            } else if pid == 0x03 {
                send_packet(&mut cli, 0x03, vec![]).unwrap();
                break;
            }
        }
        let mut center = Vec::new();
        loop {
            let (pid, body) = read_packet(&mut cli, deadline).expect("play position");
            if pid == 0x54 {
                center = body.clone();
            }
            if pid == 0x40 {
                send_packet(&mut cli, 0x00, body[33..].to_vec()).unwrap();
            }
            if !center.is_empty() {
                break;
            }
        }
        let reg_deadline = Instant::now() + Duration::from_secs(2);
        let me = loop {
            if let Some(found) = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.name == name)
                .cloned()
            {
                break found;
            }
            assert!(Instant::now() < reg_deadline, "registered play client");
            std::thread::sleep(Duration::from_millis(5));
        };
        (cli, server, me, center)
    }

    /// The offline-mode UUID `login_identity` derives from the player name —
    /// the key `saved_players` is read under on rejoin.
    #[cfg(megu_vanilla_data)]
    fn fx_offline_uuid(name: &str) -> [u8; 16] {
        let mut uuid = generation_math::md5(format!("OfflinePlayer:{name}").as_bytes());
        uuid[6] = (uuid[6] & 0x0f) | 0x30;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        uuid
    }

    #[cfg(megu_vanilla_data)]
    fn fx_save(uuid: [u8; 16], position: DimPosRot) {
        saved_players()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                uuid,
                PlayerSave {
                    position,
                    inventory: HashMap::new(),
                    ender_chest: HashMap::new(),
                    held: 0,
                    health: 20.0,
                    absorption: 0.0,
                    food: 20,
                    saturation: 5.0,
                    exhaustion: 0.0,
                    xp_level: 0,
                    xp_progress: 0.0,
                    xp_total: 0,
                    gamemode: 0,
                    effects: Vec::new(),
                    respawn: None,
                },
            );
    }

    pub(crate) fn fx_spawn_mob(etype: i64, pos: (f64, f64, f64)) -> Arc<Mob> {
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        let mob = Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [0x77u8; 16],
            etype,
            pos: Mutex::new((pos.0, pos.1, pos.2, 0.0, 0.0)),
            hp: Mutex::new(8.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
            vel: Mutex::new([0.0; 3]),
        });
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, LiveMobState::new(etype));
        mob
    }

    fn fx_pet(eid: i32) -> Option<(Option<[u8; 16]>, bool, f32, u8)> {
        let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
        match &states.get(&eid)?.behavior {
            Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) => {
                Some((pet.owner, pet.sitting, pet.hp, pet.collar_color))
            }
            _ => None,
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fix_tame_rejoin_chunk_cache_center_uses_saved_position() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let uuid = fx_offline_uuid("FarRejoin");
        fx_save(uuid, (DimId::Overworld, 1000.5, 70.0, -640.2, 0.0, 0.0));
        let (cli, server, _me, center) = fx_connect("FarRejoin", uuid);
        assert!(!center.is_empty(), "0x54 SetChunkCacheCenter must arrive");
        let mut sl = &center[..];
        // Chunk coords are i32 varints; a negative reads back zero-extended.
        let cx = read_varint(&mut sl).unwrap() as i32;
        let cz = read_varint(&mut sl).unwrap() as i32;
        assert_eq!(
            (cx, cz),
            (62, -41),
            "rejoin at (1000.5, -640.2) must center chunk (62, -41), not (0, 0)"
        );
        drop(cli);
        let _ = server.join();
        saved_players()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&uuid);
    }

    /// `PlayerList.placeNewPlayer` announces the spawn (or saved) chunk with
    /// `0x54` before the first chunk frame, and `enter_play_wire` adopts that
    /// centre. The initial delivery pass for the same chunk, and any later pass
    /// for a centre the client already holds, therefore emit nothing — only a
    /// genuinely new chunk reaches the wire, exactly as `ChunkMap.move` sends
    /// `ClientboundSetChunkCacheCenterPacket` once per section change.
    #[test]
    fn chunk_cache_center_is_announced_once_per_chunk() {
        // Touches process-global socket state; serialized on the world guard.
        let _guard = crate::world_guard();
        let (client, mut peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        // A rejoin at (1000.5, -640.2) centres chunk (62, -41) — the centre the
        // join burst's `0x54` spelled out, and the window the initial stream
        // reported.
        let window = initial_chunk_window(1000.5, -640.2, 10);
        assert_eq!(window.center, (62, -41));
        let mut delivery = connection_limits::ChunkDelivery::default();
        delivery.note_window(window);
        client.enter_play_wire(None, delivery);
        let mut sock = ChunkSock::Locked(&client.sock);
        // Already on the wire, twice over: both passes are silent.
        assert!(announce_chunk_cache_center(&mut sock, window.center));
        assert!(announce_chunk_cache_center(&mut sock, window.center));
        // A real move announces the new centre once; its repeat is silent.
        assert!(announce_chunk_cache_center(&mut sock, (63, -41)));
        assert!(announce_chunk_cache_center(&mut sock, (63, -41)));
        let mut frames = Vec::new();
        while let Some(frame) = read_packet(&mut peer, Instant::now() + Duration::from_millis(200)) {
            frames.push(frame);
        }
        let mut expected = Vec::new();
        write_varint(&mut expected, 63);
        write_varint(&mut expected, -41);
        assert_eq!(
            frames,
            vec![(0x54, expected)],
            "one centre change, one 0x54 — no consecutive duplicate for (cx, cz)"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fix_tame_rejoin_disconnect_clears_spectator_camera() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (cli, server, me, _center) = fx_connect("SpecCam", [0x66u8; 16]);
        {
            let mut cams = spectator_cameras().lock().unwrap_or_else(|e| e.into_inner());
            cams.insert(me.eid, 31337);
            cams.insert(42424, me.eid);
        }
        drop(cli);
        let _ = server.join();
        {
            let cams = spectator_cameras().lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                !cams.contains_key(&me.eid),
                "a leaver's own camera entry must drop on disconnect"
            );
            assert!(
                !cams.values().any(|target| *target == me.eid),
                "no spectator camera may keep targeting the leaver"
            );
        }
        spectator_cameras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&42424);
    }

    #[test]
    fn fix_tame_rejoin_wolf_tame_sit_dye_stranger_rejected() {
                // Mutates shared entity registries; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let (mut owner, _os) = effect_tests::client_pair();
        owner.uuid = [0x11u8; 16];
        let (mut stranger, _ss) = effect_tests::client_pair();
        stranger.uuid = [0x22u8; 16];
        let wolf = fx_spawn_mob(122, (10.0, 70.0, 10.0));
        for c in [&owner, &stranger] {
            c.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(wolf.eid);
        }
        // A fed bone is eaten every try, tame or not (survival consumption).
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (961, 8, Vec::new()));
        live_mob_interact(&owner, wolf.eid, 36);
        assert_eq!(
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|stack| stack.1),
            Some(7),
            "a bone fed to an untamed wolf is consumed"
        );
        let mut tamed = false;
        for _ in 0..60 {
            // A tame leaves the wolf sitting; check before clicking so an
            // owner-click does not toggle it right back off.
            if fx_pet(wolf.eid).and_then(|p| p.0).is_some() {
                tamed = true;
                break;
            }
            if owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .is_none()
            {
                owner
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(36, (961, 8, Vec::new()));
            }
            live_mob_interact(&owner, wolf.eid, 36);
        }
        tamed |= fx_pet(wolf.eid).and_then(|p| p.0).is_some();
        assert!(tamed, "bones tame the wolf within the deterministic rolls");
        let (pet_owner, sitting, hp, collar) = fx_pet(wolf.eid).expect("wolf pet state");
        assert_eq!(pet_owner, Some(owner.uuid));
        assert!(sitting, "a freshly tamed wolf sits");
        assert_eq!(hp, 40.0, "a tamed wolf's max health is 40");
        assert_eq!(*wolf.hp.lock().unwrap_or_else(|e| e.into_inner()), 40.0);
        assert_eq!(collar, 14);

        // Strangers cannot sit or dye someone else's pet.
        stranger
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (955, 1, Vec::new()));
        assert!(!pet_collar_or_parrot_interact(&stranger, wolf.eid, 36));
        assert!(!live_mob_interact(&stranger, wolf.eid, 36));
        assert_eq!(fx_pet(wolf.eid).map(|p| p.3), Some(14));
        assert_eq!(fx_pet(wolf.eid).map(|p| p.1), Some(true));

        // Owner empty hand toggles sitting.
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&36);
        assert!(live_mob_interact(&owner, wolf.eid, 36));
        assert_eq!(fx_pet(wolf.eid).map(|p| p.1), Some(false));
        assert!(live_mob_interact(&owner, wolf.eid, 36));
        assert_eq!(fx_pet(wolf.eid).map(|p| p.1), Some(true));

        // Owner dye colors the collar and consumes one dye in survival.
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (955, 1, Vec::new()));
        assert!(pet_collar_or_parrot_interact(&owner, wolf.eid, 36));
        assert_eq!(fx_pet(wolf.eid).map(|p| p.3), Some(11));
        assert!(
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .is_none(),
            "the dye used on the collar is consumed"
        );

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != wolf.eid);
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&wolf.eid);
    }

    #[test]
    fn fix_tame_rejoin_parrot_seed_tame_and_owner_sit() {
                // Mutates shared entity registries; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let (mut owner, _os) = effect_tests::client_pair();
        owner.uuid = [0x33u8; 16];
        let (mut stranger, _ss) = effect_tests::client_pair();
        stranger.uuid = [0x44u8; 16];
        let parrot = fx_spawn_mob(75, (10.0, 70.0, 10.0));
        for c in [&owner, &stranger] {
            c.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(parrot.eid);
        }
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (853, 8, Vec::new()));
        assert!(pet_collar_or_parrot_interact(&owner, parrot.eid, 36));
        assert_eq!(
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|stack| stack.1),
            Some(7),
            "a seed fed to an untamed parrot is consumed"
        );
        let parrot_pet = |eid: i32| -> Option<(Option<[u8; 16]>, bool)> {
            live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&eid)
                .and_then(|state| match &state.behavior {
                    Some(MobBehaviorState::Parrot(pet)) => Some((pet.owner, pet.sitting)),
                    _ => None,
                })
        };
        let mut tamed = false;
        for _ in 0..500 {
            // Stop on the tame: once it is owned by this player the next click
            // is a sit toggle, not a feed.
            if parrot_pet(parrot.eid).is_some_and(|(owner, _)| owner.is_some()) {
                tamed = true;
                break;
            }
            if owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .is_none()
            {
                owner
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(36, (853, 8, Vec::new()));
            }
            pet_collar_or_parrot_interact(&owner, parrot.eid, 36);
        }
        assert!(tamed, "seeds tame the parrot within the 1-in-10 rolls");
        assert_eq!(parrot_pet(parrot.eid), Some((Some(owner.uuid), false)));

        // Strangers cannot toggle the parrot; the owner can. `Parrot.mobInteract`
        // does not sit a parrot when the tame lands (`TamableAnimal.tame` only
        // sets the tame flag), so the first owner click after taming is what
        // orders it to sit and the second lifts the order again.
        assert!(!pet_collar_or_parrot_interact(&stranger, parrot.eid, 36));
        assert!(pet_collar_or_parrot_interact(&owner, parrot.eid, 36));
        assert_eq!(parrot_pet(parrot.eid), Some((Some(owner.uuid), true)));
        assert!(pet_collar_or_parrot_interact(&owner, parrot.eid, 36));
        assert_eq!(parrot_pet(parrot.eid), Some((Some(owner.uuid), false)));

        let _ = remove_live_mob(parrot.eid);
    }

    #[test]
    fn fix_tame_rejoin_pet_follow_teleports_only_to_safe_floor() {
        let owner = (0.0, 64.0, 0.0);
        let floor = |_: DimId, _x: i32, y: i32, _z: i32| y == 63;
        // Standing and 13 blocks out: teleport to the first safe floor scan hit.
        assert_eq!(
            pet_follow_teleport_step(DimId::Overworld, owner, (13.0, 64.0, 0.0), false, floor),
            Some((-2.5, 64.0, -2.5))
        );
        // Sitting pets never teleport.
        assert_eq!(
            pet_follow_teleport_step(DimId::Overworld, owner, (13.0, 64.0, 0.0), true, floor),
            None
        );
        // Within the 12-block leash there is nothing to do.
        assert_eq!(
            pet_follow_teleport_step(DimId::Overworld, owner, (8.0, 64.0, 8.0), false, floor),
            None
        );
        // Exactly 12 blocks is still in range (144.0 is not > 144.0).
        assert_eq!(
            pet_follow_teleport_step(DimId::Overworld, owner, (12.0, 64.0, 0.0), false, floor),
            None
        );
        // No safe floor anywhere near the owner: no teleport.
        assert_eq!(
            pet_follow_teleport_step(
                DimId::Overworld,
                owner,
                (13.0, 64.0, 0.0),
                false,
                |_: DimId, _x: i32, _y: i32, _z: i32| false
            ),
            None
        );
    }

    /// Drop every per-entity record these tests create for `eid`.
    fn fx_forget_mob(eid: i32) {
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != eid);
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        mob_last_hurt_amount()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        mob_equipment()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        wolf_body_armor()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
    }

    /// Every member of the pinned jar's `#minecraft:parrot_food` tag feeds a
    /// wild parrot through the live interaction path — including
    /// `pitcher_pod`, the 1.20.5+ pod the old registry-id table missed.
    #[test]
    fn fix_tame_parrot_eats_every_parrot_food_tag_member() {
        let _guard = world_guard();
        for food in [
            "wheat_seeds",
            "melon_seeds",
            "pumpkin_seeds",
            "beetroot_seeds",
            "torchflower_seeds",
            "pitcher_pod",
        ] {
            assert!(
                ParrotState::is_parrot_food(food),
                "{food} is a `#minecraft:parrot_food` member"
            );
            let item = name_to_item(food).unwrap_or_else(|| panic!("no item id for {food}"));
            let (mut owner, _os) = effect_tests::client_pair();
            owner.uuid = [0x61u8; 16];
            let parrot = fx_spawn_mob(75, (10.0, 70.0, 10.0));
            owner
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(parrot.eid);
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(36, (item, 4, Vec::new()));
            assert!(
                pet_collar_or_parrot_interact(&owner, parrot.eid, 36),
                "{food} is accepted by a wild parrot"
            );
            assert_eq!(
                owner
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&36)
                    .map(|stack| stack.1),
                Some(3),
                "{food} is eaten one at a time"
            );
            fx_forget_mob(parrot.eid);
        }
    }

    /// `Parrot.mobInteract`'s cookie branch: one cookie is eaten, the poison
    /// lands, and the `Float.MAX_VALUE` `playerAttack` hit kills the parrot
    /// through the live interaction path.
    #[test]
    fn fix_tame_parrot_cookie_kills_through_the_interact_path() {
        let _guard = world_guard();
        let (mut owner, _os) = effect_tests::client_pair();
        owner.uuid = [0x62u8; 16];
        let parrot = fx_spawn_mob(75, (10.0, 70.0, 10.0));
        owner
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(parrot.eid);
        let cookie = name_to_item("cookie").expect("cookie item id");
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (cookie, 3, Vec::new()));
        assert!(pet_collar_or_parrot_interact(&owner, parrot.eid, 36));
        assert!(
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|m| m.eid != parrot.eid),
            "a cookie kills the parrot"
        );
        assert_eq!(
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|stack| stack.1),
            Some(2),
            "the cookie is eaten before the poison"
        );
        let poisoned = mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&parrot.eid)
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row.id == name_to_effect("poison").unwrap() && row.left > 0)
            });
        assert!(poisoned, "the cookie applies 900 ticks of poison");
        fx_forget_mob(parrot.eid);
    }

    /// `Wolf.mobInteract` puts a `wolf_armor` stack in `EquipmentSlot.BODY`, and
    /// `Wolf.actuallyHurt` then eats the live melee hit with that stack: the
    /// wolf's health never moves, the stack pays `Mth.ceil(amount)` durability,
    /// and the hit that breaks it empties the slot.
    #[test]
    fn fix_tame_wolf_armor_absorbs_live_melee_and_breaks() {
        let _guard = world_guard();
        let (mut owner, _os) = effect_tests::client_pair();
        owner.uuid = [0x63u8; 16];
        let owner = Arc::new(owner);
        let wolf = fx_spawn_mob(122, (10.0, 70.0, 10.0));
        *wolf.hp.lock().unwrap_or_else(|e| e.into_inner()) = 40.0;
        owner
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(wolf.eid);
        {
            let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = states
                .entry(wolf.eid)
                .or_insert_with(|| LiveMobState::new(122));
            if let Some(MobBehaviorState::Wolf(pet)) = &mut state.behavior {
                pet.owner = Some(owner.uuid);
            }
        }
        let armor = name_to_item("wolf_armor").expect("wolf_armor item id");
        owner
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (armor, 1, Vec::new()));
        assert!(
            pet_collar_or_parrot_interact(&owner, wolf.eid, 36),
            "a wolf_armor stack goes into the body slot"
        );
        assert!(
            owner
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .is_none(),
            "the armor stack is consumed into the body slot"
        );
        assert!(
            wolf_body_armor()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&wolf.eid),
            "the body slot holds the wolf armor"
        );

        // A live melee hit: the armor absorbs it and the wolf keeps its health.
        play_c2s_use_entity_attack(&owner, wolf.eid, 0);
        assert_eq!(
            *wolf.hp.lock().unwrap_or_else(|e| e.into_inner()),
            40.0,
            "the body armor eats the melee hit"
        );
        let worn = wolf_body_armor()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&wolf.eid)
            .cloned()
            .expect("still worn");
        let wear = comp_varint(&worn.2, COMP_DAMAGE).unwrap_or(0);
        assert!(wear > 0, "the absorbed hit costs the armor durability");

        // Inside the ten-tick hurt window a second hit is refused outright, so
        // it cannot bill the armor a second time.
        play_c2s_use_entity_attack(&owner, wolf.eid, 0);
        assert_eq!(
            comp_varint(
                &wolf_body_armor()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&wolf.eid)
                    .cloned()
                    .expect("still worn")
                    .2,
                COMP_DAMAGE
            )
            .unwrap_or(0),
            wear,
            "the hurt window throttles the second hit"
        );

        // One point short of breaking: the next landed hit spends the stack and
        // clears the body slot.
        *wolf.last_hurt_tick.lock().unwrap_or_else(|e| e.into_inner()) = None;
        mob_last_hurt_amount()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&wolf.eid);
        {
            let mut worn = wolf_body_armor().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(stack) = worn.get_mut(&wolf.eid) {
                comp_set_varint(
                    &mut stack.2,
                    COMP_DAMAGE,
                    i64::from(AI_WOLF_ARMOR_MAX_DURABILITY) - 1,
                );
            }
        }
        play_c2s_use_entity_attack(&owner, wolf.eid, 0);
        assert!(
            !wolf_body_armor()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&wolf.eid),
            "the hit that breaks the armor empties the body slot"
        );
        assert_eq!(
            *wolf.hp.lock().unwrap_or_else(|e| e.into_inner()),
            40.0,
            "the wolf still takes no health damage"
        );
        fx_forget_mob(wolf.eid);
    }

    /// `LivingEntity.tick`'s water sensitivity: an enderman standing in water
    /// takes `1.0` `drown` damage per hurt window, and none once it is dry.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn fix_tame_enderman_water_hazard_runs_in_the_live_tick() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let enderman = fx_spawn_mob(33, (10.0, 70.0, 10.0));
        *enderman.hp.lock().unwrap_or_else(|e| e.into_inner()) = 40.0;
        set_block_dim(
            DimId::Overworld,
            10,
            70,
            10,
            reg.state_of("minecraft:water", None),
        );
        living_water_sensitivity_tick();
        let wet = *enderman.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (40.0 - wet - 1.0).abs() < 1e-6,
            "water deals the vanilla 1.0 drown tick (hp {wet})"
        );
        // The same hurt window refuses the repeated 1.0 tick.
        living_water_sensitivity_tick();
        assert_eq!(
            *enderman.hp.lock().unwrap_or_else(|e| e.into_inner()),
            wet,
            "the ten-tick hurt window throttles the drown tick"
        );
        // Dry again: no hazard at all.
        set_block_dim(DimId::Overworld, 10, 70, 10, 0);
        *enderman.last_hurt_tick.lock().unwrap_or_else(|e| e.into_inner()) = None;
        living_water_sensitivity_tick();
        assert_eq!(
            *enderman.hp.lock().unwrap_or_else(|e| e.into_inner()),
            wet,
            "a dry enderman takes no water damage"
        );
        fx_forget_mob(enderman.eid);
    }

    /// `AbstractWindCharge.onHitEntity` in the live step: the entity the charge
    /// meets takes the 1.0 direct hit and the charge bursts, while a wither
    /// inside its armor window shrugs the wind charge off.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn fix_tame_wind_charge_pays_its_direct_hit_and_spares_the_armored_wither() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let cow = fx_spawn_mob(22, (10.5, 70.0, 10.5));
        *cow.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        // Inside the 2.4-block burst reach of a `WindCharge` (power 1.2 * 2).
        let wither = fx_spawn_mob(119, (11.5, 70.0, 11.5));
        let charge = fx_spawn_mob(117, (10.5, 70.5, 10.5));
        wind_charge_projectile_step();
        assert!(
            *cow.hp.lock().unwrap_or_else(|e| e.into_inner()) < 10.0,
            "the charge pays its direct hit on the cow"
        );
        assert_eq!(
            *charge.hp.lock().unwrap_or_else(|e| e.into_inner()),
            0.0,
            "the charge bursts on the first entity it meets"
        );
        let wither_pos = *wither.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            (wither_pos.0, wither_pos.1, wither_pos.2),
            (11.5, 70.0, 11.5),
            "the armored wither ignores a wind charge"
        );
        for eid in [cow.eid, wither.eid, charge.eid] {
            fx_forget_mob(eid);
        }
    }
}

