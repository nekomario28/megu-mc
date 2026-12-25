// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod security_hardening_tests {
    use super::*;

    /// A `REQ1` frame on `megu:lod_v1` (the same layout
    /// `registry_tests::lod_test_req1` builds; private there, so re-made here).
    fn sec_req1(resolution: u8, cx: i32, cz: i32) -> Vec<u8> {
        let mut d = b"REQ1".to_vec();
        d.push(resolution);
        d.extend_from_slice(&cx.to_le_bytes());
        d.extend_from_slice(&cz.to_le_bytes());
        d
    }

    /// Read a VarInt length off the peer socket; `None` on timeout/EOF.
    fn sec_varint(stream: &mut TcpStream) -> Option<i64> {
        let mut buf = Vec::with_capacity(5);
        for _ in 0..5 {
            let mut b = [0u8; 1];
            std::io::Read::read_exact(stream, &mut b).ok()?;
            buf.push(b[0]);
            if b[0] & 0x80 == 0 {
                break;
            }
        }
        megu_core::varint::read_varint_i32(&buf)
            .ok()
            .map(|(v, _)| i64::from(v as u32))
    }

    /// Every `(packet id, body-after-id)` buffered on the peer socket.
    fn sec_frames(stream: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        let mut out = Vec::new();
        while let Some(len) = sec_varint(stream) {
            let mut body = vec![0u8; usize::try_from(len).ok().unwrap_or(0)];
            if std::io::Read::read_exact(stream, &mut body).is_err() {
                break;
            }
            let mut sl = &body[..];
            let Some(pid) = read_varint(&mut sl) else {
                break;
            };
            out.push((pid, sl.to_vec()));
        }
        out
    }

    /// C1 (a-d): the public-bind gate — loopback offline always passes, a
    /// public bind in offline mode fails closed, online-mode and the explicit
    /// insecure override pass.
    #[test]
    fn c1_offline_public_bind_gate() {
        // (a) loopback offline allowed — single-player/LAN flows keep working.
        for bind in ["127.0.0.1", "::1", "localhost"] {
            assert!(
                offline_public_bind_check(bind, false, false, false).is_ok(),
                "loopback {bind} must stay seamless in offline mode"
            );
        }
        // (b) public + offline + no forwarding → refused by default.
        let err = offline_public_bind_check("0.0.0.0", false, false, false)
            .expect_err("public offline bind must fail closed");
        assert!(err.contains("online"), "error must name the fix: {err}");
        assert!(
            offline_public_bind_check("192.168.1.10", false, false, false).is_err(),
            "LAN-external offline binds refuse too"
        );
        // (c) public + online-mode (or Velocity forwarding) → allowed.
        assert!(offline_public_bind_check("0.0.0.0", true, false, false).is_ok());
        assert!(offline_public_bind_check("0.0.0.0", false, true, false).is_ok());
        // (d) the explicit operator override unlocks the public offline bind.
        assert!(offline_public_bind_check("0.0.0.0", false, false, true).is_ok());
    }

    #[test]
    fn full_inventory_overflow_drop_never_overwrites_hotbar_slot_9() {
        let _world = world_guard();
        let (mut raw_client, _peer) = effect_tests::client_pair();
        raw_client.eid = 97_002;
        let client = Arc::new(raw_client);
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
        let stone = 1;
        for slot in 9..=44 {
            client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(slot, (stone, 64, Vec::new()));
        }
        let before_slot_9 = client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&9).cloned();
        let water_bucket = 909;
        let drops_before: HashSet<i32> = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|drop| drop.eid).collect();
        player_give_or_drop_dim(&client, (water_bucket, 1, Vec::new()));
        assert_eq!(
            client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&9).cloned(),
            before_slot_9,
            "a full inventory must overflow to the world, never overwrite slot 9"
        );
        let spawned = {
            let live_drops = drops().lock().unwrap_or_else(|e| e.into_inner());
            live_drops.iter().find(|drop| !drops_before.contains(&drop.eid) && drop.item == water_bucket).map(|drop| drop.eid)
        }.expect("overflow water bucket item entity");
        assert_eq!(drop_dim_of(spawned), DimId::Nether);
        drops().lock().unwrap_or_else(|e| e.into_inner()).retain(|drop| drop.eid != spawned);
        drop_dims().lock().unwrap_or_else(|e| e.into_inner()).remove(&spawned);
    }

    /// H2: a panic inside the guarded connection scope still runs the full
    /// disconnect teardown — the client leaves `clients()` and every per-EID
    /// map entry is gone, so no ghost client survives the unwind.
    #[test]
    fn h2_connection_cleanup_guard_removes_ghost_client_on_panic() {
        let _world = world_guard();
        let (mut client, _peer) = effect_tests::client_pair();
        client.eid = 97001; // unique: parallel tests share the static tables
        let me = Arc::new(client);
        let eid = me.eid;
        let login = LOGINS
            .reserve(&me.name, me.uuid)
            .expect("initial active login reserves its identity");
        assert!(
            LOGINS.reserve(&me.name, me.uuid).is_err(),
            "an active live connection still rejects a duplicate login"
        );

        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        // Seed the per-EID tables the guard is responsible for draining.
        mark_authenticated(eid);
        death_drop_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid);
        spectator_cameras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, 4711);
        combat_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, (Instant::now(), Instant::now()));
        chat_ack_offsets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, 7);
        debug_sample_subscribers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, 3);
        last_client_pongs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, 5);
        client_abilities_flying()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, true);
        reconfigure_acked()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid);
        reconfigure_pending()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid);
        beacon_menu_anchors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, (DimId::Overworld, 1, 64, -2));
        assert!(
            lod_v1_rate_take(eid, Instant::now()),
            "first request creates the bucket"
        );

        // The panic unwinds through the guard's Drop — exactly the leak the
        // audit found when a mid-loop panic skipped the teardown block.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = ConnectionCleanupGuard::new(me.clone(), "127.0.0.1:test", login);
            panic!("simulated handler panic");
        }));
        assert!(result.is_err(), "the simulated panic reached the harness");

        assert!(
            !clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|c| c.eid == eid),
            "panic teardown removed the client — no ghost client remains"
        );
        assert!(!authenticated_player(eid), "auth state cleared");
        assert!(
            !death_drop_marks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&eid)
        );
        assert!(
            !spectator_cameras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !combat_sessions()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !chat_ack_offsets()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !debug_sample_subscribers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !last_client_pongs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !client_abilities_flying()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !reconfigure_acked()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&eid)
        );
        assert!(
            !reconfigure_pending()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&eid)
        );
        assert!(
            !beacon_menu_anchors()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        );
        assert!(
            !lod_v1_shared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .buckets
                .contains_key(&eid),
            "lod_v1 rate bucket drained with the connection"
        );
        // Inventory + position snapshots are persisted, not lost.
        assert!(
            inv_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key("totem-test"),
            "disconnect saved the inventory snapshot"
        );
        assert!(
            pos_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key("totem-test"),
            "disconnect saved the position snapshot"
        );
        assert!(
            LOGINS.reserve(&me.name, me.uuid).is_ok(),
            "disconnect releases the identity reservation after saving, allowing immediate reconnect"
        );
    }

    #[test]
    fn player_info_remove_packet_encodes_count_and_uuid_bytes() {
        let uuids = [[0x11; 16], [0x22; 16]];
        let packet = player_info_remove_pkt(&uuids);
        let mut expected = vec![2];
        expected.extend_from_slice(&uuids[0]);
        expected.extend_from_slice(&uuids[1]);
        assert_eq!(packet, expected, "0x3d is VarInt count followed by UUIDs");
    }

    #[test]
    fn duplicate_login_is_rejected_while_live_and_allowed_after_disconnect_save() {
        let _world = world_guard();
        let (mut client, _peer) = effect_tests::client_pair();
        client.eid = 97003;
        client.name = "reconnect-after-save".to_owned();
        client.uuid = [0x63; 16];
        let me = Arc::new(client);
        let login = LOGINS
            .reserve(&me.name, me.uuid)
            .expect("first connection reserves identity");
        assert!(
            LOGINS.reserve(&me.name, me.uuid).is_err(),
            "a second active connection remains refused"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());

        drop(ConnectionCleanupGuard::new(
            me.clone(),
            "127.0.0.1:reconnect-test",
            login,
        ));

        assert!(
            !clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|client| client.eid == me.eid),
            "EOF cleanup unregisters the client before reconnect"
        );
        assert!(
            LOGINS.reserve(&me.name, me.uuid).is_ok(),
            "saved disconnect state allows an immediate reconnect"
        );
    }

    /// Vanilla `aea.a(Collection)`: the join-burst player-info packet carries
    /// the full six-action bitset (0x3f) and each entry's real game mode —
    /// not the hardcoded creative the old 0x1d subset sent.
    ///
    /// The entry is decoded here in `Action` **ordinal** order, the order
    /// `aea.a(vw, aea$b)` writes and `client-app/src/protocol.rs` reads, so the
    /// assertion fails against the old layout that appended the chat-session
    /// byte after the display-name byte.
    #[test]
    fn player_info_update_body_uses_full_action_set_and_entry_fields() {
        let uuid = [0x2au8; 16];
        let skin = Some(("tex-value".to_owned(), "sig".to_owned()));
        let body = player_info_update_body(&[(&uuid, "Steve", &skin, 1, true, 0)]);
        assert_eq!(body[0], 0x3f, "add|gamemode|listed|latency|name|session");
        assert_eq!(body[1], 1, "one entry");
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("Steve"), "entry carries the player name");
        assert!(
            text.contains("tex-value"),
            "entry carries the skin property"
        );
        // Walk the entry in Action ordinal order (0 add_player, 1
        // initialize_chat, 2 update_game_mode, 3 update_listed, 4
        // update_latency, 5 update_display_name) and require every payload to
        // land on the field the mask bit names.
        let mut r = &body[2..];
        assert_eq!(
            r.get(..16),
            Some(&uuid[..]),
            "ordinal 0 add_player: uuid"
        );
        r = &r[16..];
        let name_len = read_varint(&mut r).expect("name length");
        assert_eq!(name_len, 5, "name length");
        assert_eq!(&r[..5], b"Steve", "ordinal 0 add_player: name");
        r = &r[5..];
        assert_eq!(read_varint(&mut r), Some(1), "one property");
        let key_len = read_varint(&mut r).expect("property key length");
        r = &r[key_len as usize..];
        let value_len = read_varint(&mut r).expect("property value length");
        assert_eq!(&r[..value_len as usize], b"tex-value", "property value");
        r = &r[value_len as usize..];
        assert_eq!(r.first(), Some(&1u8), "property is signed");
        r = &r[1..];
        let sig_len = read_varint(&mut r).expect("signature length");
        r = &r[sig_len as usize..];
        assert_eq!(
            r.first(),
            Some(&0u8),
            "ordinal 1 initialize_chat: no session before the game mode"
        );
        r = &r[1..];
        assert_eq!(
            read_varint(&mut r),
            Some(1),
            "ordinal 2 update_game_mode: creative lands on the game-mode field"
        );
        assert_eq!(
            r.first(),
            Some(&1u8),
            "ordinal 3 update_listed: the player is listed"
        );
        r = &r[1..];
        assert_eq!(read_varint(&mut r), Some(0), "ordinal 4 update_latency");
        assert_eq!(
            r.first(),
            Some(&0u8),
            "ordinal 5 update_display_name: no override"
        );
        assert_eq!(r.len(), 1, "the entry ends after the display-name flag");
    }

    /// The same entry with a survival game mode. This is the shape that made
    /// the old order misread itself: with `chat` written last, a reader taking
    /// the vanilla ordinals saw `hasChatSession := gameMode != 0` and reported
    /// every survival player as listed.
    #[test]
    fn player_info_survival_entry_keeps_listed_and_latency_on_their_own_fields() {
        let uuid = [0x11u8; 16];
        let body = player_info_update_body(&[(&uuid, "Alex", &None, 0, true, 250)]);
        let mut r = &body[2..];
        assert_eq!(r.get(..16), Some(&uuid[..]), "uuid");
        r = &r[16..];
        let name_len = read_varint(&mut r).expect("name length");
        r = &r[name_len as usize..];
        assert_eq!(read_varint(&mut r), Some(0), "no property");
        assert_eq!(r.first(), Some(&0u8), "ordinal 1: no chat session");
        r = &r[1..];
        assert_eq!(read_varint(&mut r), Some(0), "ordinal 2: survival");
        assert_eq!(r.first(), Some(&1u8), "ordinal 3: listed");
        r = &r[1..];
        assert_eq!(read_varint(&mut r), Some(250), "ordinal 4: latency");
        assert_eq!(r.first(), Some(&0u8), "ordinal 5: no display name");
        assert_eq!(r.len(), 1, "nothing trails the display-name flag");
    }

    /// Vanilla `PlayerList.disconnectAllPlayersWithProfile`: a duplicate login
    /// kicks the live session with the translatable disconnect reason instead
    /// of refusing the new one outright.
    #[test]
    fn duplicate_login_kick_sends_translatable_disconnect() {
        let _world = world_guard();
        let (mut client, mut peer) = crate::effect_tests::client_pair();
        client.eid = 97004;
        client.name = "dupe-kick".to_owned();
        client.uuid = [0x42; 16];
        let me = Arc::new(client);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        kick_duplicate_login_sessions(&me.uuid);
        let mut buf = [0u8; 8192];
        let n = std::io::Read::read(&mut peer, &mut buf).expect("kick frame");
        let key = b"multiplayer.disconnect.duplicate_login";
        assert!(
            buf[..n].windows(key.len()).any(|w| w == key),
            "old session receives the translatable duplicate-login disconnect"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != me.eid);
    }

    /// H1 (a): a repeat REQ1 for the same `(dim, chunk, resolution)` serves the
    /// cached frame — `LOD_V1_COLUMN_SCANS` does not move — and a chunk
    /// invalidation (the same hook `bump_world_epoch_dim` fires) drops the
    /// cached frame so the next request scans again.
    #[test]
    fn h1_lod_v1_cache_hit_skips_rescan_and_invalidate_recomputes() {
        let _world = world_guard();
        let (mut client, _peer) = effect_tests::client_pair();
        client.eid = 97002;
        client.lod_v1_enabled.store(true, Ordering::Relaxed);
        // A request column no other test touches, inside the radius cap.
        let (cx, cz, res) = (37, -41, LOD_RES_COARSE);
        let key = (DimId::Overworld, cx, cz, res);
        lod_v1_forget(client.eid); // fresh rate bucket
        lod_v1_shared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames
            .remove(&key);

        let scans0 = LOD_V1_COLUMN_SCANS.load(Ordering::Relaxed);
        lod_v1_request(&client, &sec_req1(res, cx, cz));
        let scans1 = LOD_V1_COLUMN_SCANS.load(Ordering::Relaxed);
        assert_eq!(scans1, scans0 + 1, "cold request runs one column scan");
        assert!(
            lod_v1_shared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frames
                .contains_key(&key),
            "the frame is cached after the scan"
        );

        lod_v1_request(&client, &sec_req1(res, cx, cz));
        assert_eq!(
            LOD_V1_COLUMN_SCANS.load(Ordering::Relaxed),
            scans1,
            "warm request serves the cached frame without rescanning"
        );

        invalidate_lod_v1_chunk(DimId::Overworld, cx, cz);
        assert!(
            !lod_v1_shared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frames
                .contains_key(&key),
            "invalidation drops the cached frame"
        );
        lod_v1_request(&client, &sec_req1(res, cx, cz));
        assert_eq!(
            LOD_V1_COLUMN_SCANS.load(Ordering::Relaxed),
            scans1 + 1,
            "post-invalidation request scans the column again"
        );
    }

    /// H1 (b): the per-connection token bucket bursts `LOD_V1_REQ_BURST`
    /// requests then drops the rest — no extra frames ever leave the socket.
    #[test]
    fn h1_lod_v1_rate_limit_drops_burst_flood() {
        let _world = world_guard();
        let (mut client, mut peer) = effect_tests::client_pair();
        client.eid = 97003;
        client.lod_v1_enabled.store(true, Ordering::Relaxed);
        peer.set_read_timeout(Some(Duration::from_millis(150)))
            .unwrap();
        lod_v1_forget(client.eid); // fresh bucket

        // Same column every time: after the first scan the hits are cheap, so
        // the packet count measures the rate gate alone, not encode cost.
        let flood = LOD_V1_REQ_BURST + 12;
        for _ in 0..flood {
            lod_v1_request(&client, &sec_req1(LOD_RES_COARSE, 0, 0));
        }
        // Checked before the socket read (whose timeout would refill a token):
        // the next request in the same instant is refused before any scan.
        assert!(
            !lod_v1_rate_take(client.eid, Instant::now()),
            "a drained bucket refuses until tokens refill"
        );
        let frames = sec_frames(&mut peer);
        assert_eq!(
            frames.len(),
            LOD_V1_REQ_BURST as usize,
            "exactly the burst allowance reaches the socket; {} dropped",
            flood - LOD_V1_REQ_BURST
        );
    }

    /// P1: `TAG_List(TAG_End, 1 << 20)` — a list of zero-byte elements — used
    /// to spin ~1M iterations per skipped frame. The canonical
    /// `megu_core::nbt_wire` skipper rejects it immediately, while a valid
    /// empty `TAG_List(TAG_End, 0)` still skips cleanly.
    #[test]
    fn nbt_wire_skip_rejects_empty_element_list_dos() {
        // TAG_Compound { "x": TAG_List(elem=TAG_End, n=1<<20) } + TAG_End.
        let mut evil = vec![0x0a, 0x09, 0x00, 0x01, b'x', 0x00];
        evil.extend_from_slice(&1_048_576i32.to_be_bytes());
        evil.push(0x00);
        let mut p = 0usize;
        assert!(
            !nbt_wire_skip(&evil, &mut p, 0),
            "a zero-byte-element list must fail fast"
        );

        // The same shape with n = 0 is a legal empty list and skips fine.
        let mut ok = vec![0x0a, 0x09, 0x00, 0x01, b'x', 0x00];
        ok.extend_from_slice(&0i32.to_be_bytes());
        ok.push(0x00);
        let mut p = 0usize;
        assert!(nbt_wire_skip(&ok, &mut p, 0));
        assert_eq!(p, ok.len());
    }

    /// The spinning PID `budget_scale` reaches runtime: the per-tick
    /// interest-spawn cap scales with it (floored at 1 so tracking always
    /// progresses), and `live_server_budget_scale` clamps to `[0.25, 1.0]`
    /// whatever the controller stored.
    #[test]
    fn pid_budget_scale_drives_tick_budget_with_progress_floor() {
        let _guard = world_guard();
        for (stored, want) in [
            (1.0f32, 1.0f32),
            (0.5, 0.5),
            (0.25, 0.25),
            (0.1, 0.25),
            (2.0, 1.0),
        ] {
            LIVE_SERVER_BUDGET_SCALE.store(stored.to_bits(), Ordering::Relaxed);
            assert_eq!(live_server_budget_scale(), want);
        }
        LIVE_SERVER_BUDGET_SCALE.store(0.5f32.to_bits(), Ordering::Relaxed);
        assert_eq!(live_scaled_tick_budget(100, live_server_budget_scale()), 50);
        LIVE_SERVER_BUDGET_SCALE.store(0.25f32.to_bits(), Ordering::Relaxed);
        assert_eq!(live_scaled_tick_budget(100, live_server_budget_scale()), 25);
        assert_eq!(live_scaled_tick_budget(3, live_server_budget_scale()), 1);
        LIVE_SERVER_BUDGET_SCALE.store(1.0f32.to_bits(), Ordering::Relaxed);
        assert_eq!(live_scaled_tick_budget(100, live_server_budget_scale()), 100);
    }

    /// `[server] auto_load_balance` (`MEGU_AUTO_LOAD_BALANCE`) decides whether
    /// the PID factor is allowed to shed the live tick budget at all: on (and
    /// unset, the default) the burst cap follows the controller, off keeps the
    /// whole budget. The knob is read from the variable `server_config_boot`
    /// exports, so `auto_load_balance = false` in `megu.toml` actually lands.
    #[test]
    fn auto_load_balance_off_keeps_the_full_tick_budget() {
        let _guard = world_guard();
        let previous = std::env::var("MEGU_AUTO_LOAD_BALANCE").ok();
        // The controller asks for half the burst.
        LIVE_SERVER_BUDGET_SCALE.store(0.5f32.to_bits(), Ordering::Relaxed);
        std::env::set_var("MEGU_AUTO_LOAD_BALANCE", "true");
        assert!(
            live_auto_load_balance_enabled(),
            "on: the PID factor is live"
        );
        assert_eq!(live_tick_budget_scale(), 0.5);
        assert_eq!(live_scaled_tick_budget(100, live_tick_budget_scale()), 50);
        // `auto_load_balance = false`: no adaptive shedding, full budget.
        std::env::set_var("MEGU_AUTO_LOAD_BALANCE", "false");
        assert!(!live_auto_load_balance_enabled());
        assert_eq!(live_tick_budget_scale(), 1.0, "off means no shedding");
        assert_eq!(live_scaled_tick_budget(100, live_tick_budget_scale()), 100);
        // `0`, `no` and `off` are the same explicit off the boot reader takes.
        for spelling in ["0", "no", "off"] {
            std::env::set_var("MEGU_AUTO_LOAD_BALANCE", spelling);
            assert!(!live_auto_load_balance_enabled(), "{spelling} turns it off");
        }
        // Unset is the default: load balancing on, the PID factor applies.
        std::env::remove_var("MEGU_AUTO_LOAD_BALANCE");
        assert!(live_auto_load_balance_enabled());
        assert_eq!(live_scaled_tick_budget(100, live_tick_budget_scale()), 50);
        LIVE_SERVER_BUDGET_SCALE.store(1.0f32.to_bits(), Ordering::Relaxed);
        match previous {
            Some(value) => std::env::set_var("MEGU_AUTO_LOAD_BALANCE", value),
            None => std::env::remove_var("MEGU_AUTO_LOAD_BALANCE"),
        }
    }
}

#[cfg(test)]
mod play_protocol_drag_paint_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    /// Every item unit the client holds: cursor stack plus all inventory cells.
    fn held_units(client: &Client) -> u64 {
        let cur = client.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
        u64::from(cur.1) + inv.values().map(|st| u64::from(st.1)).sum::<u64>()
    }

    /// P0-2 regression: right-drag (click-mode 5, buttons 4/5/6) paints exactly
    /// one item per slot. A single item on the cursor dragged across 7 slots
    /// (one repeated) must neither panic nor wrap `cur.1` — the item lands in
    /// the first painted slot only and the cursor empties.
    #[test]
    fn right_drag_single_item_over_many_slots_never_underflows() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _peer) = client_pair();
        let dirt = name_to_item("dirt").unwrap();
        *client.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (dirt, 1, Vec::new());

        drag_paint_click(&client, 9, 4); // right-drag start (slot not painted)
        for wsl in [9i16, 10, 11, 12, 13, 14, 15, 10] {
            drag_paint_click(&client, wsl, 5); // painted slots; 10 repeats
        }
        drag_paint_click(&client, 15, 6); // right-drag end

        let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut painted: Vec<(i16, u8)> = inv
            .iter()
            .filter(|(_, st)| st.1 > 0)
            .map(|(&k, st)| (k, st.1))
            .collect();
        painted.sort_unstable();
        assert_eq!(
            painted,
            vec![(9, 1)],
            "only the first painted slot receives the single item"
        );
        drop(inv);
        let cur = client.cursor.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            *cur,
            (0, 0, Vec::new()),
            "cursor empties — no u8 wrap to 255, no phantom stack"
        );
        drop(cur);
        assert_eq!(held_units(&client), 1, "total item count conserved");
    }

    /// Painted slots dedup: a slot the drag crosses twice counts once, so
    /// right-drag's one-per-slot budget and left-drag's even split both divide
    /// across UNIQUE slots only.
    #[test]
    fn drag_paint_dedups_repeated_window_slots() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _peer) = client_pair();
        let dirt = name_to_item("dirt").unwrap();

        // Right-drag 3 items over [9, 10, 9]: unique slots 9 and 10 take one
        // each; without dedup slot 9 would be painted twice and take two.
        *client.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (dirt, 3, Vec::new());
        drag_paint_click(&client, 9, 4);
        for wsl in [9i16, 10, 9] {
            drag_paint_click(&client, wsl, 5);
        }
        drag_paint_click(&client, 9, 6);
        {
            let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&9).map(|st| st.1), Some(1), "slot 9 painted once");
            assert_eq!(inv.get(&10).map(|st| st.1), Some(1), "slot 10 painted once");
        }
        assert_eq!(
            client.cursor.lock().unwrap_or_else(|e| e.into_inner()).1,
            1,
            "the third item stays on the cursor"
        );
        assert_eq!(held_units(&client), 3, "right-drag conserves every unit");

        // Left-drag 4 items over [20, 21, 20]: two unique slots -> 2 each.
        let (client, _peer) = client_pair();
        *client.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (dirt, 4, Vec::new());
        drag_paint_click(&client, 20, 0);
        for wsl in [20i16, 21, 20] {
            drag_paint_click(&client, wsl, 1);
        }
        drag_paint_click(&client, 20, 2);
        {
            let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&20).map(|st| st.1), Some(2), "slot 20 gets the even share");
            assert_eq!(inv.get(&21).map(|st| st.1), Some(2), "slot 21 gets the even share");
        }
        assert_eq!(
            client.cursor.lock().unwrap_or_else(|e| e.into_inner()).1,
            0,
            "left-drag empties the cursor exactly"
        );
        assert_eq!(held_units(&client), 4, "every painted unit accounted for");
    }
}

#[cfg(test)]
mod gap_s2c_18_tests {
    use super::*;

    #[test]
    fn gap_s2c_18_set_title_text_component() {
        let nbt = text_component_nbt("Hello");
        let (id, payload) = encode_play_set_title_text(&nbt);
        assert_eq!(id, 0x65);
        assert_eq!(payload, nbt);
    }

    #[test]
    fn gap_s2c_18_set_subtitle_text_component() {
        let nbt = text_component_nbt("Sub");
        let (id, payload) = encode_play_set_subtitle_text(&nbt);
        assert_eq!(id, 0x63);
        assert_eq!(payload, nbt);
    }

    #[test]
    fn gap_s2c_18_set_titles_animation_three_i32() {
        let (id, payload) = encode_play_set_titles_animation(10, 70, 20);
        assert_eq!(id, 0x66);
        assert_eq!(payload, vec![0, 0, 0, 10, 0, 0, 0, 70, 0, 0, 0, 20]);
    }

    #[test]
    fn gap_s2c_18_start_configuration_empty() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        assert_eq!(encode_play_start_configuration(), (0x69, Vec::new()));
    }

    #[test]
    fn gap_s2c_18_level_chunk_with_light_tuple() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // The encoder owns the block-entity splice + light cull on top of the
        // assembled lane payload; with no live entities and a payload too
        // short to carry the light suffix both transforms pass through and
        // the 0x27 id is what `cached_chunk_frame` frames.
        let (id, payload) =
            encode_play_level_chunk_with_light(vec![1, 2, 3], Vec::new(), DimId::Overworld);
        assert_eq!(id, 0x27);
        assert_eq!(payload, vec![1, 2, 3]);
    }

    #[test]
    fn gap_s2c_18_chunks_biomes_layout() {
        let data = [9u8, 8, 7];
        let (id, payload) = encode_play_chunks_biomes(&[(1, 2, &data)]);
        assert_eq!(id, 0x0e);
        // count=1, packed chunk pos (z<<32)|x big-endian, len varint, bytes.
        assert_eq!(payload, vec![1, 0, 0, 0, 2, 0, 0, 0, 1, 3, 9, 8, 7]);
    }

    /// The `/fillbiome` override is encoded against the dense vanilla biome
    /// registry, so the cell only *changes* the encoding in a checkout that
    /// carries the base pack (`datapacks/vanilla`). The container layout itself
    /// is registry-independent and is pinned in both.
    #[test]
    fn gap_s2c_18_chunk_biome_data_applies_override() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dim = DimId::Overworld;
        let qy = dim.min_y() >> 2;
        let mut overrides = HashMap::new();
        overrides.insert((0, qy, 0), "minecraft:deep_dark".to_owned());
        let with = chunk_biome_data(dim, 0, 0, &overrides);
        let without = chunk_biome_data(dim, 0, 0, &HashMap::new());
        assert!(!with.is_empty(), "every section carries a biome container");
        if !crate::worldgen::BIOME64.ids().is_empty() {
            assert_ne!(with, without, "the /fillbiome cell changes the encoding");
        }
    }

    #[test]
    fn gap_s2c_18_cookie_request_layout() {
        let (id, payload) = encode_play_cookie_request("minecraft:k");
        assert_eq!(id, 0x16);
        let mut want = vec![11];
        want.extend_from_slice(b"minecraft:k");
        assert_eq!(payload, want);
    }

    #[test]
    fn gap_s2c_18_delete_chat_signature_and_index() {
        let signature = [9u8; 256];
        let (id, payload) =
            encode_play_delete_chat(PlayChatDeletion::Signature(&signature)).unwrap();
        assert_eq!(id, 0x1c);
        let mut want = vec![0u8];
        want.extend_from_slice(&signature);
        assert_eq!(payload, want);
        let (_, payload) = encode_play_delete_chat(PlayChatDeletion::Indexed(5)).unwrap();
        assert_eq!(payload, vec![6]);
    }

    #[test]
    fn gap_s2c_18_horse_screen_open_layout() {
        let (id, payload) = encode_play_horse_screen_open(5, 2, 42);
        assert_eq!(id, 0x23);
        assert_eq!(payload, vec![5, 2, 0, 0, 0, 42]);
    }

    #[test]
    fn gap_s2c_18_map_item_data_layout() {
        // Map 7, scale 1, unlocked, an empty decoration list, no patch.
        let (id, payload) = encode_play_map_item_data(7, 1, false, Some(&[]), None).unwrap();
        assert_eq!(id, 0x2c);
        assert_eq!(payload, vec![7, 1, 0, 1, 0, 0]);
        // Locked map with one icon and a 2x2 patch.
        let icon = PlayMapIcon {
            kind: 1,
            x: -4,
            z: 3,
            direction: 5,
            name_nbt: None,
        };
        let patch = PlayMapPatch {
            columns: 2,
            rows: 2,
            x: 0,
            y: 0,
            colors: &[1, 2, 3, 4],
        };
        let (_, payload) =
            encode_play_map_item_data(7, 2, true, Some(&[icon]), Some(&patch)).unwrap();
        assert_eq!(
            payload,
            vec![7, 2, 1, 1, 1, 1, 0xfc, 3, 5, 0, 2, 2, 0, 0, 4, 1, 2, 3, 4]
        );
        assert!(encode_play_map_item_data(-1, 0, false, None, None).is_none());
    }

    #[test]
    fn gap_s2c_18_player_look_at_layout() {
        let (id, payload) =
            encode_play_player_look_at(1, (1.5, 64.0, -2.5), Some((99, 0))).unwrap();
        assert_eq!(id, 0x3f);
        let mut want = vec![1];
        for c in [1.5f64, 64.0, -2.5] {
            want.extend_from_slice(&c.to_be_bytes());
        }
        want.extend_from_slice(&[1, 99, 0]);
        assert_eq!(payload, want);
        // Anchor ids above 1 are not on the 767 wire enum -> fail closed.
        assert!(encode_play_player_look_at(2, (0.0, 0.0, 0.0), None).is_none());
        assert!(encode_play_player_look_at(1, (0.0, 0.0, 0.0), Some((1, 2))).is_none());
    }

    #[test]
    fn gap_s2c_18_resource_pack_pop_uuid() {
        let (id, payload) = encode_play_resource_pack_pop(Some([7u8; 16]));
        assert_eq!(id, 0x45);
        let mut want = vec![1u8];
        want.extend_from_slice(&[7u8; 16]);
        assert_eq!(payload, want);
        assert_eq!(encode_play_resource_pack_pop(None).1, vec![0]);
    }

    #[test]
    fn gap_s2c_18_sound_entity_layout() {
        let (id, payload) = encode_play_sound_entity(
            PlaySound::Custom {
                identifier: "minecraft:entity.sheep.shear",
                fixed_range: None,
            },
            6,
            42,
            1.0,
            1.0,
            7,
        )
        .unwrap();
        assert_eq!(id, 0x67);
        let mut want = vec![0u8];
        let name = b"minecraft:entity.sheep.shear";
        want.push(name.len() as u8);
        want.extend_from_slice(name);
        want.push(0); // no fixed range
        want.extend_from_slice(&[6, 42]); // source, entity varints
        want.extend_from_slice(&1.0f32.to_be_bytes());
        want.extend_from_slice(&1.0f32.to_be_bytes());
        want.extend_from_slice(&7i64.to_be_bytes());
        assert_eq!(payload, want);
    }

    #[test]
    fn gap_s2c_18_store_cookie_layout() {
        let (id, payload) = encode_play_store_cookie("k", b"pv").unwrap();
        assert_eq!(id, 0x6b);
        assert_eq!(payload, vec![1, b'k', 2, b'p', b'v']);
        assert!(encode_play_store_cookie("k", &[0u8; 5121]).is_none());
    }

    #[test]
    fn gap_s2c_18_update_tags_layout() {
        let tags = [PlayTag {
            name: "minecraft:logs",
            entries: &[1, 2],
        }];
        let registries = [PlayTagRegistry {
            name: "minecraft:block",
            tags: &tags,
        }];
        let (id, payload) = encode_play_update_tags(&registries);
        assert_eq!(id, 0x78);
        let mut want = vec![1, 15];
        want.extend_from_slice(b"minecraft:block");
        want.push(1); // tag count
        want.push(14);
        want.extend_from_slice(b"minecraft:logs");
        want.extend_from_slice(&[2, 1, 2]); // entry count + two member ids
        assert_eq!(payload, want);
    }

    #[test]
    fn gap_s2c_18_update_tags_tag_resolvers() {
        assert_eq!(tag_item_wire_id("minecraft:stone"), Some(1));
        assert_eq!(tag_item_wire_id("minecraft:not_a_real_item"), None);
        // `plains` is a base-pack biome: with no `datapacks/vanilla` the registry
        // is empty and every biome is registered dynamically, so there is no
        // dense slot 39 to answer.
        if !crate::worldgen::BIOME64.ids().is_empty() {
            assert_eq!(tag_biome_wire_id("minecraft:plains"), Some(39));
            assert_eq!(tag_biome_wire_id("minecraft:not_a_biome"), None);
        }
        assert_eq!(tag_fluid_wire_id("minecraft:water"), Some(2));
        assert_eq!(tag_fluid_wire_id("minecraft:lava"), Some(4));
        assert_eq!(tag_fluid_wire_id("minecraft:not_a_fluid"), None);
        assert_eq!(tag_etype_wire_id("minecraft:zombie"), name_to_etype("minecraft:zombie").map(|v| v as i32));
    }

    #[test]
    fn gap_s2c_18_set_projectile_power_layout() {
        let (id, payload) = encode_play_set_projectile_power(42, 0.1);
        assert_eq!(id, 0x79);
        let mut want = vec![42];
        want.extend_from_slice(&0.1f64.to_be_bytes());
        assert_eq!(payload, want);
    }

    #[test]
    fn gap_s2c_18_custom_report_details_layout() {
        let (id, payload) =
            encode_play_custom_report_details(&[("abuse_type", "spam"), ("id", "42")]);
        assert_eq!(id, 0x7a);
        let mut want = vec![2, 10];
        want.extend_from_slice(b"abuse_type");
        want.push(4);
        want.extend_from_slice(b"spam");
        want.push(2);
        want.extend_from_slice(b"id");
        want.push(2);
        want.extend_from_slice(b"42");
        assert_eq!(payload, want);
    }

    #[test]
    fn gap_s2c_18_custom_chat_completions_layout() {
        let (id, payload) = encode_play_custom_chat_completions(0, &["Steve".to_string(), "Alex".to_string()]);
        assert_eq!(id, 0x18);
        assert_eq!(payload, vec![0, 2, 5, b'S', b't', b'e', b'v', b'e', 4, b'A', b'l', b'e', b'x']);
        let (id, payload) = encode_play_custom_chat_completions(1, &["Steve".to_string()]);
        assert_eq!(id, 0x18);
        assert_eq!(payload, vec![1, 1, 5, b'S', b't', b'e', b'v', b'e']);
    }

    #[test]
    fn gap_s2c_18_update_tags_decode_merge_round_trip() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // One registry, one tag, members [1, 2].
        let mut body = Vec::new();
        write_varint(&mut body, 1);
        write_str(&mut body, "minecraft:block");
        write_varint(&mut body, 1);
        write_str(&mut body, "minecraft:mineable/axe");
        write_varint(&mut body, 2);
        write_varint(&mut body, 1);
        write_varint(&mut body, 2);
        let decoded = update_tags_wire_decode(&body).expect("valid update_tags body");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].0, "minecraft:block");
        assert_eq!(decoded[0].1, vec![("minecraft:mineable/axe".to_string(), vec![1, 2])]);
        let merged = merge_update_tags_baseline(
            decoded,
            vec![(
                "minecraft:block".to_string(),
                vec![
                    ("minecraft:mineable/axe".to_string(), vec![2, 3]),
                    ("minecraft:custom".to_string(), vec![9]),
                ],
            )],
        );
        // Same-tag members union without duplicates; new tags append.
        assert_eq!(
            merged[0].1,
            vec![
                ("minecraft:mineable/axe".to_string(), vec![1, 2, 3]),
                ("minecraft:custom".to_string(), vec![9]),
            ]
        );
    }

    #[test]
    fn gap_s2c_18_config_tags_merge_reaches_the_captured_update_tags() {
        let _guard = world_guard();
        let Some(mut config) = captured_config_packets() else {
            return; // the blob is absent in data-less builds
        };
        // Seed a datapack tag the capture cannot already carry.
        let sentinel = "megu_test:sentinel_tag";
        {
            let mut registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
            registry
                .tags
                .entry("block".to_string())
                .or_default()
                .insert(sentinel.to_string(), vec!["minecraft:stone".to_string()]);
        }
        config_tags_merge(&mut config);
        datapack_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tags
            .get_mut("block")
            .map(|m| m.remove(sentinel));
        let merged_packet = config
            .iter()
            .find(|(id, _)| *id == 0x0d)
            .map(|(_, p)| p.clone())
            .expect("captured update_tags packet");
        let mut body = &merged_packet[..];
        assert_eq!(read_varint(&mut body), Some(0x0d));
        let merged = update_tags_wire_decode(body).expect("merged update_tags decodes");
        let has_sentinel = merged
            .iter()
            .any(|(_, tags)| tags.iter().any(|(tag, _)| tag == sentinel));
        assert!(has_sentinel, "datapack tag merged into the config update_tags");
    }

    #[test]
    fn gap_s2c_18_server_links_layout() {
        let nbt = text_component_nbt("Website");
        let (id, payload) = encode_play_server_links(&[
            (PlayServerLinkLabel::BuiltIn(1), "https://example.com"),
            (PlayServerLinkLabel::Custom(&nbt), "https://example.org"),
        ]);
        assert_eq!(id, 0x7b);
        let mut want = vec![2, 1, 1, 19];
        want.extend_from_slice(b"https://example.com");
        want.push(0);
        want.extend_from_slice(&nbt);
        want.push(19);
        want.extend_from_slice(b"https://example.org");
        assert_eq!(payload, want);
    }
}

#[cfg(test)]
mod interest_sync_tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[cfg(megu_vanilla_data)]
    fn materializations() -> usize {
        SPAWN_DESCRIPTOR_MATERIALIZATIONS.with(|count| count.get())
    }

    #[cfg(megu_vanilla_data)]
    fn typed_entity(dim: DimId, eid: i32, x: f64, z: f64) -> TrackedSpawn {
        TrackedSpawn {
            dim,
            range: 4,
            eid,
            x,
            z,
            cx: spatial_chunk_coord(x),
            cz: spatial_chunk_coord(z),
            spawn: SpawnDescriptor::Typed {
                eid,
                etype: 4,
                x,
                y: 70.0,
                z,
            },
        }
    }

    fn tracked_client() -> (Arc<Client>, std::net::TcpStream) {
        let (client, peer) = effect_tests::client_pair();
        let client = Arc::new(client);
        client.enter_play_wire(None, Default::default());
        client
            .chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((1, 0));
        (client, peer)
    }

    /// One `SpawnDescriptor::Player` row as `interest_tick` builds it: the
    /// shared chunk-cell fields plus the live `Arc<Client>` the broadcast rule
    /// reads the target's mode from.
    fn player_entity(dim: DimId, target: &Arc<Client>, x: f64, z: f64) -> TrackedSpawn {
        TrackedSpawn {
            dim,
            range: 4,
            eid: target.eid,
            x,
            z,
            cx: spatial_chunk_coord(x),
            cz: spatial_chunk_coord(z),
            spawn: SpawnDescriptor::Player(target.clone()),
        }
    }

    /// A live client on its own entity id, with its play wire armed like
    /// [`tracked_client`] so a spawn it receives can be read back.
    fn peer_client(eid: i32) -> (Arc<Client>, std::net::TcpStream) {
        let (client, peer) = effect_tests::client_pair_with_eid(eid);
        let client = Arc::new(client);
        client.enter_play_wire(None, Default::default());
        (client, peer)
    }

    /// P0-2: vanilla `ServerPlayer.broadcastToPlayer(ServerPlayer)`
    /// (`aqv.a(aqv)`) hides a spectator from every non-spectator viewer and
    /// shows them to a spectator. Pre-fix, every player spawned for every
    /// in-range player, so a spectator was rendered by survival clients.
    #[test]
    fn a_spectator_reaches_only_spectators() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();

        let (viewer, mut viewer_peer) = tracked_client();
        let (watcher, _watcher_peer) = peer_client(991_337);
        *watcher.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        let entities = [player_entity(DimId::Overworld, &watcher, 16.0, 0.0)];

        play_wire_test_support::sync_entity_interest(&viewer, &entities);
        assert!(
            !viewer
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&watcher.eid),
            "a survival viewer must not track a spectator"
        );
        assert_eq!(
            read_packet(&mut viewer_peer, Instant::now()),
            None,
            "no spawn may reach the survival viewer"
        );

        // The same row for a spectating viewer: vanilla's
        // `this.getCamera() == this` arm accepts another spectator whose
        // camera is itself.
        *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        play_wire_test_support::sync_entity_interest(&viewer, &entities);
        assert!(
            viewer
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&watcher.eid),
            "a spectator viewer must see another spectator"
        );
    }

    /// P0-2: switching into spectator must despawn the player from every
    /// tracked set, not only on the next rejoin. Vanilla answers the same way —
    /// the next broadcast skips the entity, so `ServerEntity` sends the
    /// `0x42` removal for it.
    #[test]
    fn a_player_who_enters_spectator_despawns_from_a_survival_viewer() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();

        let (viewer, mut viewer_peer) = tracked_client();
        let (watcher, _watcher_peer) = peer_client(991_338);
        let entities = [player_entity(DimId::Overworld, &watcher, 16.0, 0.0)];
        play_wire_test_support::sync_entity_interest(&viewer, &entities);
        assert!(
            viewer
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&watcher.eid),
            "two survival players track each other"
        );
        // Drain the spawn burst (spawn + equipment, bundled) so the removal
        // assertion below reads the frame that actually matters.
        let drain_until = Instant::now() + Duration::from_millis(200);
        assert!(read_packet(&mut viewer_peer, drain_until).is_some());
        while read_packet(&mut viewer_peer, drain_until).is_some() {}

        *watcher.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        play_wire_test_support::sync_entity_interest(&viewer, &entities);
        assert!(
            !viewer
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&watcher.eid),
            "the spectator leaves the survival viewer's tracked set"
        );
        let (id, payload) = read_packet(&mut viewer_peer, deadline()).expect("one removal frame");
        assert_eq!(id, 0x42);
        let mut body = payload.as_slice();
        assert_eq!(read_varint(&mut body), Some(1));
        assert_eq!(read_varint(&mut body), Some(i64::from(watcher.eid)));
        assert!(body.is_empty());
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn steady_state_tracking_materializes_no_spawn_packets() {
        let (client, mut peer) = tracked_client();
        let entities = [typed_entity(DimId::Overworld, 77, 16.0, 0.0)];
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(77, 4, 16.0, 70.0, 0.0)))
        );
        assert!(client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&77));
        let built = materializations();
        assert_eq!(built, 1, "the entering entity materializes once");

        play_wire_test_support::sync_entity_interest(&client, &entities);
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            materializations(),
            built,
            "steady-state ticks must not materialize spawn packets"
        );
        assert_eq!(read_packet(&mut peer, Instant::now()), None);
        assert!(client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&77));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn departing_entity_emits_exactly_one_despawn() {
        let (client, mut peer) = tracked_client();
        let entities = [typed_entity(DimId::Overworld, 77, 16.0, 0.0)];
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(77, 4, 16.0, 70.0, 0.0)))
        );

        let gone: [TrackedSpawn; 0] = [];
        play_wire_test_support::sync_entity_interest(&client, &gone);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x42, vec![1, 77]))
        );
        assert!(!client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&77));
        assert_eq!(read_packet(&mut peer, Instant::now()), None);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn chunk_gap_prefilter_keeps_boundary_entities_in_range() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, mut peer) = tracked_client();
        // The player stands at the far corner of chunk (0,0) while the entity
        // sits in chunk (2,1): two cells over and one over, yet only ~16
        // blocks away — well inside the 32-block view. The integer chunk-gap
        // rejection must not drop it.
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (15.9, 70.0, 15.9, 0.0, 0.0, true);
        client
            .chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        client
            .chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((2, 1));
        let entities = [typed_entity(DimId::Overworld, 77, 32.1, 16.1)];
        play_wire_test_support::sync_entity_interest(&client, &entities);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(77, 4, 32.1, 70.0, 16.1))),
            "an entity across touching chunk cells stays trackable"
        );
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn dimension_switch_despawns_and_retracks_in_the_new_dimension() {
        let (client, mut peer) = tracked_client();
        let overworld = [typed_entity(DimId::Overworld, 77, 16.0, 0.0)];
        play_wire_test_support::sync_entity_interest(&client, &overworld);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(77, 4, 16.0, 70.0, 0.0)))
        );

        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
        play_wire_test_support::sync_entity_interest(&client, &overworld);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x42, vec![1, 77])),
            "leaving the dimension must despawn the old-world entity"
        );
        assert!(!client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&77));

        let nether = [typed_entity(DimId::Nether, 77, 16.0, 0.0)];
        play_wire_test_support::sync_entity_interest(&client, &nether);
        assert_eq!(
            read_packet(&mut peer, deadline()),
            Some((0x01, spawn_typed_pkt(77, 4, 16.0, 70.0, 0.0))),
            "the same entity id re-tracks cleanly in the new dimension"
        );
        assert!(client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&77));
    }
}

#[cfg(all(test, feature = "mod-suite"))]
mod aeronautics_portal_transfer_tests {
    use super::*;

    #[cfg(feature = "create-offload")]
    fn transfer_test_frames() -> (NetherPortalFrame, NetherPortalFrame) {
        (
            NetherPortalFrame {
                axis_x: true,
                min_x: 0,
                min_y: 65,
                min_z: 0,
                max_x: 1,
                max_y: 67,
                max_z: 0,
            },
            NetherPortalFrame {
                axis_x: true,
                min_x: 8,
                min_y: 68,
                min_z: 8,
                max_x: 9,
                max_y: 70,
                max_z: 8,
            },
        )
    }

    #[cfg(feature = "create-offload")]
    struct PortalTransferCleanup {
        eid: i32,
        gate_id: u64,
    }

    #[cfg(feature = "create-offload")]
    impl std::ops::Drop for PortalTransferCleanup {
        fn drop(&mut self) {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|client| client.eid != self.eid);
            aeronautics_bridge_remove_portal_gate(self.gate_id);
            aeronautics_portal_endpoint_gates()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            if let Ok(mut bridge) = aeronautics_bridge().lock() {
                bridge.passengers.remove(&self.eid);
                bridge
                    .pending_passenger_transfers
                    .retain(|transfer| transfer.player_eid != self.eid);
            }
        }
    }

    /// A drained rider-eye crossing uses the production dimension-switch seam:
    /// the player lands in `target_dim` at the mapped eye position with the
    /// ship attachment still present. Nothing in the commit passes through
    /// `player_dismount` or the vanilla mount teardown.
    #[cfg(feature = "create-offload")]
    #[test]
    fn drained_airship_portal_transfer_moves_rider_without_unmounting() {
        let _guard = crate::world_guard();
        let eid = 991_771;
        let ship_id = 77;
        let (source_frame, target_frame) = transfer_test_frames();
        register_aeronautics_portal_gate_pair(
            DimId::Overworld,
            source_frame,
            DimId::Nether,
            target_frame,
        );
        let gate_id = aeronautics_portal_gate_id(
            DimId::Overworld,
            source_frame,
            DimId::Nether,
            target_frame,
        );
        assert!(
            aeronautics_bridge_portal_links_encoded().is_some(),
            "the confirmed pair registered in the bridge"
        );
        let _cleanup = PortalTransferCleanup { eid, gate_id };
        let (me, _peer) = parity_58_c2s_tests::p58_client("portal_rider", eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        {
            let mut bridge = aeronautics_bridge().lock().unwrap_or_else(|e| e.into_inner());
            bridge.passengers.insert(eid, (ship_id, [0.0, 1.0, 0.0]));
            bridge.pending_passenger_transfers.clear();
            bridge.pending_passenger_transfers.push(AirshipPassengerPortalTransfer {
                player_eid: eid,
                ship_id,
                gate_id,
                target_dim: DimId::Nether.raw() as i32,
                target_eye: [9.0, 71.62, 8.5],
                target_forward: [0.0, 0.0, 1.0],
                reverse: false,
            });
        }

        assert_eq!(aeronautics_portal_transfer_tick(), 1);
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::Nether
        );
        let pos = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((pos.0, pos.2), (9.0, 8.5));
        assert!(
            (pos.1 - 70.0).abs() < 1.0e-6,
            "target_eye minus the live eye height lands at feet y=70, got {}",
            pos.1
        );
        assert_eq!((pos.3, pos.4), (0.0, 0.0));
        let mounted = aeronautics_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .passengers
            .get(&eid)
            .copied();
        assert_eq!(
            mounted,
            Some((ship_id, [0.0, 1.0, 0.0])),
            "the bridge attachment is preserved rather than unmounted"
        );
    }

    /// With no queued eye crossing the production drain is exact zero work:
    /// no client is switched, moved, or otherwise touched.
    #[cfg(feature = "create-offload")]
    #[test]
    fn non_portal_tick_is_zero_work() {
        let _guard = crate::world_guard();
        let eid = 991_772;
        let (me, _peer) = parity_58_c2s_tests::p58_client("portal_idle", eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        aeronautics_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_passenger_transfers
            .clear();
        let before_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let before_pos = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(aeronautics_portal_transfer_tick(), 0);
        assert_eq!(aeronautics_portal_straddle_tick(), 0);
        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            before_dim
        );
        assert_eq!(
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()),
            before_pos
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != eid);
    }
}

#[cfg(test)]
mod admin_wire_play_tests {
    use super::*;

    /// A C2S `CustomPayload` on `megu:subworld_helm_v1` decodes the 29-byte
    /// `SubWorldHelmInput` and is consumed; every other channel falls through.
    #[cfg(feature = "create-offload")]
    #[test]
    fn helm_custom_payload_dispatches_to_the_bridge() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _peer) = parity_58_c2s_tests::p58_client("helm_tester", 991001);
        let mut body = Vec::new();
        write_varint(&mut body, i64::from("megu:subworld_helm_v1".len() as i32));
        body.extend_from_slice(b"megu:subworld_helm_v1");
        // A disassemble=0 frame for a subworld that does not exist still lands
        // on the bridge — the handler consumes it and reports the error.
        let input = SubWorldHelmInput {
            subworld_id: 7,
            throttle: 0.5,
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            buoyancy_delta: 0.0,
            disassemble: false,
        };
        let mut packet = body.clone();
        packet.extend_from_slice(&input.encode().unwrap());
        assert!(aeronautics_helm_payload_c2s(&client, &packet));

        // Malformed frames on the channel are consumed too — they never fall
        // through to the generic mod-payload handler.
        let mut bad = body.clone();
        bad.extend_from_slice(&[0u8; 4]);
        assert!(aeronautics_helm_payload_c2s(&client, &bad));

        // A different channel is not touched.
        let mut other = Vec::new();
        write_varint(&mut other, i64::from("minecraft:brand".len() as i32));
        other.extend_from_slice(b"minecraft:brand");
        assert!(!aeronautics_helm_payload_c2s(&client, &other));
        // A non-varint-leading body is not a custom payload frame.
        assert!(!aeronautics_helm_payload_c2s(&client, &[0xff, 0xff]));
    }

    /// `villager_raid_interact_mob` through `utility_mob_interact`: an iron
    /// ingot repairs the golem +25 HP (cap 100) and the held stack shrinks.
    #[test]
    fn utility_mob_interact_repairs_iron_golem() {
        let _guard = world_guard();
        let etype = name_to_etype("iron_golem").expect("iron_golem in registry");
        let mob = fix_tame_rejoin_tests::fx_spawn_mob(etype, (0.5, 65.0, 0.5));
        *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        let (me, _peer) = parity_58_c2s_tests::p58_client("aw_golem", 991002);
        let ingot = name_to_item("iron_ingot").expect("iron_ingot");
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (ingot, 2, Vec::new()));

        assert!(utility_mob_interact(&me, mob.eid, 36));
        let hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!((hp - 35.0).abs() < 1e-6, "hp {hp}");
        let left = me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36).cloned();
        assert_eq!(left.map(|st| st.1), Some(1), "one ingot consumed");

        // A full-health golem takes no repair — the click is not consumed.
        *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 100.0;
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (ingot, 1, Vec::new()));
        assert!(!utility_mob_interact(&me, mob.eid, 36));

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != mob.eid);
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&mob.eid);
    }

    /// `spawnRadius`: the gamerule feeds `spawn_radius_blocks` live, and the
    /// scatter helper never leaves the radius square.
    #[test]
    fn spawn_radius_scatter_obeys_the_live_gamerule() {
        let _guard = world_guard();
        let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
        let previous = rules.insert("spawnRadius", 6);
        drop(rules);

        assert_eq!(spawn_radius_blocks(), 6);
        let cells: Vec<_> = spawn_scatter_offsets(spawn_radius_blocks(), 3).collect();
        assert_eq!(cells.len(), 13 * 13);
        for (dx, dz) in cells {
            assert!(dx.abs() <= 6 && dz.abs() <= 6, "offset {dx} {dz}");
        }

        let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
        match previous {
            Some(v) => rules.insert("spawnRadius", v),
            None => rules.remove("spawnRadius"),
        };
    }
}

#[cfg(test)]
mod vanilla_death_message_tests {
    use super::*;

    /// The PvP melee death site formats through
    /// `format_vanilla_death_message` with `player_attack`: bare killer name
    /// gives the `slain by` line, a custom-named held item picks the `using`
    /// variant — vanilla 1.21.1 `death.attack.player[.item]`.
    #[test]
    fn pvp_death_message_uses_vanilla_player_attack_patterns() {
        let f = format_vanilla_death_message;
        assert_eq!(
            f("Steve", "player_attack", Some("Alex"), None),
            "Steve was slain by Alex"
        );
        assert_eq!(
            f("Steve", "player_attack", Some("Alex"), Some("Excalibur")),
            "Steve was slain by Alex using Excalibur"
        );
        assert_eq!(f("Steve", "player_attack", None, None), "Steve was slain");
    }
}

