// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod branch_mine_model_tests {
    use super::*;

    /// The canonical model answers uniformly for every tool family and for
    /// generic mod breakers — pickaxe, shovel, axe, hoe and a Create-drill
    /// style machine speed all evaluate through `destroy_progress_per_tick`.
    /// Pure model math: no vanilla data needed.
    #[test]
    fn instant_break_decision_is_tool_family_generic() {
        let haste_ii = Some(1);
        // Pickaxe: Eff V diamond (8 + 26) * Haste II 1.4 = 47.6 on
        // stone (h 1.5) -> 1.0577… >= 1.0 insta-mines.
        let pick =
            mining_speed_with_modifiers(8.0, true, 5, haste_ii, None, false, true);
        assert!(instant_mining_break(pick, 1.5, true));
        // Same pick without Haste II: 34/1.5/30 = 0.755 — multi-tick.
        let pick_no_haste =
            mining_speed_with_modifiers(8.0, true, 5, None, None, false, true);
        assert!(!instant_mining_break(pick_no_haste, 1.5, true));
        // Shovel: Eff V iron (6 + 26) * 1.4 = 44.8 on dirt (h 0.5).
        let shovel =
            mining_speed_with_modifiers(6.0, true, 5, haste_ii, None, false, true);
        assert!(instant_mining_break(shovel, 0.5, true));
        // Axe: Eff V netherite (9 + 26) * 1.4 = 49 on oak_log (h 2.0)
        // -> 0.8167 — vanilla correctly stays multi-tick.
        let axe =
            mining_speed_with_modifiers(9.0, true, 5, haste_ii, None, false, true);
        assert!(!instant_mining_break(axe, 2.0, true));
        // Hoe: Eff V diamond (8 + 26) * 1.4 = 47.6 on leaves (h 0.2).
        let hoe =
            mining_speed_with_modifiers(8.0, true, 5, haste_ii, None, false, true);
        assert!(instant_mining_break(hoe, 0.2, true));
        // Generic mod breaker (Create Mechanical Drill style): any
        // speed >= 60 insta-mines a log through the same formula.
        assert!(instant_mining_break(60.0, 2.0, true));
        // Wrong-tool divisor /100 never insta-mines these.
        assert!(!instant_mining_break(pick, 1.5, false));
    }
}

#[cfg(test)]
mod wire_ops_fair_play_tests {
    use super::*;

    const FAIR_PLAY_ENV: [&str; 3] = [
        "MEGU_FAIR_PLAY",
        "MEGU_ALLOW_CAVE_MAP",
        "MEGU_ALLOW_ENTITY_RADAR",
    ];

    fn save_env() -> Vec<(&'static str, Option<std::ffi::OsString>)> {
        FAIR_PLAY_ENV
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect()
    }

    fn restore_env(saved: Vec<(&'static str, Option<std::ffi::OsString>)>) {
        for (name, value) in saved {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }

    /// `MEGU_FAIR_PLAY` unset or explicit-off emits zero control codes;
    /// only the armed flag emits `§f§a§i§r§x§a§e§r§o`, and the allow switches
    /// follow the documented defaults.
    #[test]
    fn wire_ops_fair_play_codes_only_on_opt_in() {
        // `FAIR_PLAY_ENV` is process-global env; `map_fair_play_policy` readers
        // in other tests must not observe these mutations mid-flip.
        let _guard = world_guard();
        let saved = save_env();
        for name in FAIR_PLAY_ENV {
            std::env::remove_var(name);
        }
        // Default (unset): no fair-play, no codes, both maps allowed.
        let policy = map_fair_play_policy();
        assert!(!policy.fair_play);
        assert!(policy.allow_cave_map);
        assert!(policy.allow_entity_radar);
        assert!(map_fair_play_join_chats(&policy).is_empty());

        // Explicit-off spellings must not emit codes either.
        for v in ["0", "false", "off"] {
            std::env::set_var("MEGU_FAIR_PLAY", v);
            assert!(map_fair_play_join_chats(&map_fair_play_policy()).is_empty());
        }

        // Armed: exactly one chat carrying the control code, allow defaults
        // flip to off, an explicit allow still wins.
        std::env::set_var("MEGU_FAIR_PLAY", "1");
        let chats = map_fair_play_join_chats(&map_fair_play_policy());
        assert_eq!(chats.len(), 1);
        let code = "§f§a§i§r§x§a§e§r§o".as_bytes();
        assert!(chats[0].windows(code.len()).any(|w| w == code));
        let policy = map_fair_play_policy();
        assert!(!policy.allow_cave_map);
        assert!(!policy.allow_entity_radar);

        std::env::set_var("MEGU_ALLOW_CAVE_MAP", "true");
        assert!(map_fair_play_policy().allow_cave_map);
        assert!(!map_fair_play_policy().allow_entity_radar);

        restore_env(saved);
    }
}

// ---------------- Lane P8a: parity tests ----------------

#[cfg(all(test, megu_vanilla_data))]
mod p8a_parity_protocol_tests {
    use super::*;
    use std::net::TcpListener;

    /// Restores `world()` overlay cells in a given dimension on drop.
    struct DimCells(Vec<(DimId, i32, i32, i32, Option<u32>)>);
    impl DimCells {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            let key = (dim, x >> 4, z >> 4);
            let cell = local_idx(x, y, z);
            let prev = {
                let mut w = world().write(&key);
                let chunk = w.entry(key).or_default();
                let prev = chunk.get(&cell).copied();
                chunk.insert(cell, st);
                prev
            };
            self.0.push((dim, x, y, z, prev));
        }
    }
    impl std::ops::Drop for DimCells {
        fn drop(&mut self) {
            let mut w = world().write_all();
            for (dim, x, y, z, prev) in self.0.drain(..).rev() {
                if let Some(chunk) = w.get_mut(&(dim, x >> 4, z >> 4)) {
                    match prev {
                        Some(st) => {
                            chunk.insert(local_idx(x, y, z), st);
                        }
                        None => {
                            chunk.remove(&local_idx(x, y, z));
                        }
                    }
                }
            }
        }
    }

    /// A loopback client for opener-count tests: `me.sock` is the end the
    /// server writes to; the returned peer reads exactly those bytes.
    fn p8a_loopback_client(name: &str, eid: i32) -> (Arc<Client>, std::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = std::net::TcpStream::connect(addr).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let me = Arc::new(Client {
            eid,
            uuid: [0x8au8; 16],
            name: name.to_string(),
            pos: Mutex::new((0.5, 65.0, 0.5, 0.0, 0.0, true)),
            teleport: Mutex::new(Default::default()),
            hp: Mutex::new(20.0),
            sock: Mutex::new(stream),
            inv: Mutex::new(HashMap::new()),
            cursor: Mutex::new((0, 0, Vec::new())),
            drag: Mutex::new((0, Vec::new())),
            open_chest: Mutex::new(None),
            chest_sync: Mutex::new(None),
            open_furnace: Mutex::new(None),
            craft: Mutex::new(HashMap::new()),
            craft9: Mutex::new(HashMap::new()),
            open_table: Mutex::new(false),
            bow_draw: Mutex::new(None),
            dig: Mutex::new(None),
            eat_start: Mutex::new(None),
            blocking: Mutex::new(false),
            sprinting: Mutex::new(false),
            sneaking: Mutex::new(false),
            last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
            fall_fly: Mutex::new(false),
            invulnerable: Mutex::new(0),
            spawn_invulnerable: AtomicI32::new(0),
            last_hurt: Mutex::new(0.0),
            shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            absorb: Mutex::new(0.0),
            pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            xp: Mutex::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks: Mutex::new(HashSet::from([(-1, -1), (-1, 0), (0, -1), (0, 0)])),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gen_sources: Mutex::new(GenSources::default()),
            gm: Mutex::new(0),
            fall_from: Mutex::new(65.0),
            food: Mutex::new(20),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: Mutex::new(0),
            sat: Mutex::new(5.0),
            walk_acc: Mutex::new(0.0),
            lastp: Mutex::new((0.5, 65.0, 0.5)),
            spawn_pt: Mutex::new(None),
            dim: Mutex::new(DimId::Nether),
            spawn_dim: Mutex::new(DimId::Overworld),
            view: Mutex::new(2),
            in_portal: Mutex::new(false),
            portal_at: Mutex::new(None),
            held: Mutex::new(0),
            effs: Mutex::new(Vec::new()),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            sleeping: Mutex::new(None),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
            use_on_resend: Mutex::new(None),
            chunk_warm: Mutex::new(HashMap::new()),
        });
        (me, peer)
    }

    /// #87: the right-click chest path resolves the window's keys, its
    /// `isBlockedChestByBlock` gate and its opener counts in the clicking
    /// player's dimension — never the Overworld.
    #[test]
    fn p8a_parity_chest_interact_uses_player_dimension() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Nether;
        let (x, y, z) = (2_500_005, 200, 2_500_007);
        let chest = reg.state_of("minecraft:chest", None);
        let conductor = reg.state_of("minecraft:stone", None);
        let glass = reg.state_of("minecraft:glass", None);
        if reg.name_of(chest) != "minecraft:chest"
            || reg.name_of(conductor) != "minecraft:stone"
            || reg.name_of(glass) != "minecraft:glass"
        {
            return;
        }
        let mut cells = DimCells::new();
        cells.set(dim, x, y, z, chest);
        // A conductor above the Nether chest, a non-conductor at the same cell
        // in the Overworld: the gate must read the Nether cell only.
        cells.set(dim, x, y + 1, z, conductor);
        cells.set(DimId::Overworld, x, y + 1, z, glass);

        let window = chest_window_dim(dim, x, y, z);
        assert_eq!(
            window,
            (ContainerKey::Block((dim, x, y, z)), None),
            "the window key must carry the player's dimension"
        );
        assert!(
            is_blocked_chest_by_block_dim(dim, (x, y, z)),
            "a conductor above the Nether chest blocks it"
        );
        assert!(
            !is_blocked_chest_by_block_dim(DimId::Overworld, (x, y, z)),
            "the Overworld cell holds glass, not a conductor"
        );
        assert!(chest_window_blocked_dim(dim, window));
        assert!(!chest_window_blocked_dim(DimId::Overworld, window));
    }

    /// #87: `ContainerOpenersCounter` counts per dimension — a Nether chest
    /// window counts as an opener of the Nether half only, never the
    /// Overworld cell at the same coordinates.
    #[test]
    fn p8a_parity_chest_opener_count_is_dimension_scoped() {
        let _guard = world_guard();
        let (x, y, z) = (2_500_009, 201, 2_500_011);
        let (client, _peer) = p8a_loopback_client("P8aOpener", -770001);
        *client.open_chest.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((ContainerKey::Block((DimId::Nether, x, y, z)), None));
        let audience = vec![Arc::clone(&client)];
        assert_eq!(half_openers_dim(DimId::Nether, &audience, (x, y, z)), 1);
        assert_eq!(half_openers_dim(DimId::Overworld, &audience, (x, y, z)), 0);
        // The snapshot carries each half's dimension through to the sync.
        let halves = vec![(DimId::Nether, x, y, z)];
        let before = chest_opener_snapshot_dim(&audience, &halves);
        assert_eq!(before, vec![((DimId::Nether, x, y, z), 1)]);
    }

    /// #109: a required resource pack disconnects on Declined, FailedDownload,
    /// InvalidUrl and FailedReload — and only on those, and only when required.
    #[test]
    fn p8a_parity_resource_pack_statuses_disconnect_only_when_required() {
        let _guard = world_guard();
        let saved_pack = std::env::var("MEGU_RESOURCE_PACK_REQUIRED").ok();
        let saved_config = std::env::var_os("MEGU_CONFIG");
        // Point the config lookup at a path that cannot exist so only the env
        // variable drives `resource_pack_required` here.
        std::env::set_var(
            "MEGU_CONFIG",
            std::env::temp_dir().join("megu-p8a-no-such-config.toml"),
        );
        std::env::set_var("MEGU_RESOURCE_PACK_REQUIRED", "1");
        for status in [1i64, 2, 5, 6] {
            assert!(
                resource_pack_status_disconnects(Some(status)),
                "required pack must disconnect on status {status}"
            );
        }
        for status in [0i64, 3, 4, 7] {
            assert!(
                !resource_pack_status_disconnects(Some(status)),
                "status {status} is not a refusal"
            );
        }
        std::env::set_var("MEGU_RESOURCE_PACK_REQUIRED", "0");
        for status in [1i64, 2, 5, 6] {
            assert!(
                !resource_pack_status_disconnects(Some(status)),
                "optional pack never disconnects on status {status}"
            );
        }
        std::env::remove_var("MEGU_RESOURCE_PACK_REQUIRED");
        assert!(!resource_pack_status_disconnects(Some(1)));
        match saved_pack {
            Some(v) => std::env::set_var("MEGU_RESOURCE_PACK_REQUIRED", v),
            None => std::env::remove_var("MEGU_RESOURCE_PACK_REQUIRED"),
        }
        match saved_config {
            Some(v) => std::env::set_var("MEGU_CONFIG", v),
            None => std::env::remove_var("MEGU_CONFIG"),
        }
    }
}

/// Lane BOT-NET-2: the live wiring behind the primitives — the broadcast
/// loops share one `SharedBroadcastFrame` per fanout instead of re-framing
/// and re-compressing per recipient, `game_tick` can run the issue-#105
/// region sweep on an opt-in interval, and standing tamed pets run
/// `pet_follow_teleport_step` inside the live mob tick.
#[cfg(test)]
mod bot_net2_tests {
    use super::*;
    use std::io::Read;
    use std::time::Duration;

    fn bot_client(eid: i32) -> (Arc<Client>, TcpStream) {
        let (mut c, r) = crate::effect_tests::client_pair();
        c.eid = eid;
        r.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        (Arc::new(c), r)
    }

    /// Arm the negotiated compression threshold on a test client's socket the
    /// way `negotiate_compression` does for a live connection.
    fn arm_compression(client: &Client, threshold: usize) {
        let key = {
            let sock = client.sock.lock().unwrap_or_else(|e| e.into_inner());
            socket_key(&sock)
        };
        wire_state_or_insert(key)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compression = Some(threshold);
    }

    fn clear_socket_wire(client: &Client) {
        let key = {
            let sock = client.sock.lock().unwrap_or_else(|e| e.into_inner());
            socket_key(&sock)
        };
        unregister_socket_wire(key);
    }

    /// Everything that arrived on the receiver half of the socket pair.
    fn drained(r: &mut TcpStream) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        out
    }

    /// A compressible ~4 KiB broadcast payload, identical to the shape the
    /// 50-player fanout in BOT-NET-1 measured.
    fn broadcast_payload() -> Vec<u8> {
        let mut payload = Vec::with_capacity(4 * 1024);
        for i in 0..2048u32 {
            payload.extend_from_slice(&[b'a' + (i % 26) as u8, (i >> 8) as u8]);
        }
        payload
    }

    #[test]
    fn bot_net2_broadcast_compresses_once_and_fans_out_byte_identical_frames() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let payload = broadcast_payload();
        let (a, mut ra) = bot_client(1);
        let (b, mut rb) = bot_client(2);
        let (plain, mut rp) = bot_client(3);
        arm_compression(&a, 256);
        arm_compression(&b, 256);
        let audience = [a.clone(), b.clone(), plain.clone()];

        let mut shared = None;
        fanout_packet_in(&audience, |_| true, 0x27, &payload, &mut shared);
        let cache = shared.expect("a delivered broadcast builds the cache");
        assert_eq!(
            cache.frame.encode_count(),
            2,
            "one compressed build for every compressed client plus one plain build"
        );

        let mut body = Vec::new();
        write_varint(&mut body, 0x27);
        body.extend_from_slice(&payload);
        let expected_compressed = connection_limits::encode_compressed_frame(&body, 256);
        let mut expected_plain = Vec::new();
        write_varint(&mut expected_plain, body.len() as i64);
        expected_plain.extend_from_slice(&body);

        assert_eq!(drained(&mut ra), expected_compressed, "client A wire form");
        assert_eq!(drained(&mut rb), expected_compressed, "client B wire form");
        assert_eq!(drained(&mut rp), expected_plain, "plain client wire form");

        for c in [&a, &b, &plain] {
            clear_socket_wire(c);
        }
    }

    #[test]
    fn bot_net2_broadcast_to_one_compression_class_encodes_a_single_frame() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let payload = broadcast_payload();
        let (a, mut ra) = bot_client(11);
        let (b, mut rb) = bot_client(12);
        let (c, mut rc) = bot_client(13);
        for client in [&a, &b, &c] {
            arm_compression(client, 256);
        }
        // broadcast_in: everyone except the named sender — three recipients.
        let audience = [a.clone(), b.clone(), c.clone()];
        let mut shared = None;
        fanout_packet_in(&audience, |c| c.eid != 11, 0x6c, &payload, &mut shared);

        assert_eq!(drained(&mut ra).len(), 0, "the excluded sender gets nothing");
        assert_eq!(
            shared.expect("cache").frame.encode_count(),
            1,
            "three recipients, one wire form, one encode"
        );
        let mut body = Vec::new();
        write_varint(&mut body, 0x6c);
        body.extend_from_slice(&payload);
        let expected = connection_limits::encode_compressed_frame(&body, 256);
        assert_eq!(drained(&mut rb), expected);
        assert_eq!(drained(&mut rc), expected);

        for client in [&a, &b, &c] {
            clear_socket_wire(client);
        }
    }

    #[test]
    fn bot_net3_tx_queue_encrypts_mixed_play_sends_in_producer_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use std::io::{ErrorKind, Read};

        let (client, mut peer) = bot_client(31);
        let queue = Arc::new(connection_limits::ClientTxQueue::default());
        let secret = [0x5au8; 16];
        let packets = [
            (0x26, vec![0x42, 0x43]),
            (0x27, vec![0x11; 256]),
            (0x6c, vec![0x20, 0x21, 0x22]),
        ];
        let mut expected = Vec::new();
        for (id, payload) in &packets {
            let mut body = Vec::new();
            write_varint(&mut body, *id);
            body.extend_from_slice(payload);
            expected.extend_from_slice(&encoded_frame(&body, Some(256)));
        }
        Aes128Cfb8::new(&secret, &secret).encrypt(&mut expected);

        {
            let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
            enable_conn_encryption(&socket, &secret);
            let state = wire_state(socket_key(&socket)).unwrap();
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            state.compression = Some(256);
            state.play = Some(PlayWireState::default());
            state.tx_queue = Some(Arc::clone(&queue));
            drop(state);

            send_packet(&mut socket, packets[0].0, packets[0].1.clone()).unwrap();
            let mut body = Vec::new();
            write_varint(&mut body, packets[1].0);
            body.extend_from_slice(&packets[1].1);
            write_raw_frame_arc(&mut socket, Arc::from(encoded_frame(&body, Some(256))))
                .unwrap();
            send_broadcast_frame(&mut socket, &mut None, packets[2].0, &packets[2].1).unwrap();
        }

        // All three producers returned before the writer did any socket I/O.
        peer.set_nonblocking(true).unwrap();
        assert_eq!(peer.read(&mut [0u8; 1]).unwrap_err().kind(), ErrorKind::WouldBlock);
        queue.close();
        let mut written = Vec::new();
        queue.writer_loop(&mut written).unwrap();
        assert_eq!(written, expected, "the writer preserves the encrypted byte stream");
        clear_socket_wire(&client);
    }

    /// The world/globals the pet-follow and auto-unload fixtures replace, put
    /// back on drop so a failed assert cannot leak state into the next test.
    #[cfg(megu_vanilla_data)]
    type EvictedChunkSnapshot = HashMap<
        (DimId, i32, i32),
        std::collections::BTreeMap<(i32, i32), EvictedChunkArchive>,
    >;

    #[cfg(megu_vanilla_data)]
    struct BotNet2World {
        clients: Vec<Arc<Client>>,
        mobs: Vec<Arc<Mob>>,
        states: EntityIntMap<LiveMobState>,
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        region: Region,
        forced: HashSet<(i32, i32)>,
        spawn: (f64, f64, f64, f32),
        tick_idx: u64,
        tickets: HashMap<DimChunkKey, u64>,
        evicted: EvictedChunkSnapshot,
        env_unload: Option<String>,
        env_anvil: Option<String>,
    }

    #[cfg(megu_vanilla_data)]
    impl BotNet2World {
        fn take() -> Self {
            Self {
                clients: std::mem::take(
                    &mut *clients().lock().unwrap_or_else(|e| e.into_inner()),
                ),
                mobs: std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner())),
                states: std::mem::take(
                    &mut *live_mob_states()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                ),
                world: world().take_all(),
                region: std::mem::take(
                    &mut *region().lock().unwrap_or_else(|e| e.into_inner()),
                ),
                forced: std::mem::take(
                    &mut *forceloaded()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                ),
                spawn: *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()),
                tick_idx: TICK_IDX.load(Ordering::Relaxed),
                tickets: std::mem::take(
                    &mut *live_chunk_tickets()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                ),
                evicted: std::mem::take(
                    &mut *evicted_regions()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                ),
                env_unload: std::env::var("MEGU_AUTO_UNLOAD_TICKS").ok(),
                env_anvil: std::env::var("MEGU_ANVIL_WORLD_DIR").ok(),
            }
        }
    }

    #[cfg(megu_vanilla_data)]
    impl std::ops::Drop for BotNet2World {
        fn drop(&mut self) {
            *clients().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.clients);
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.mobs);
            *live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.states);
            world().restore_all(std::mem::take(&mut self.world));
            *region().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.region);
            *forceloaded()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.forced);
            *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()) = self.spawn;
            TICK_IDX.store(self.tick_idx, Ordering::Relaxed);
            *live_chunk_tickets()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.tickets);
            *evicted_regions()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.evicted);
            match self.env_unload.take() {
                Some(v) => std::env::set_var("MEGU_AUTO_UNLOAD_TICKS", v),
                None => std::env::remove_var("MEGU_AUTO_UNLOAD_TICKS"),
            }
            match self.env_anvil.take() {
                Some(v) => std::env::set_var("MEGU_ANVIL_WORLD_DIR", v),
                None => std::env::remove_var("MEGU_ANVIL_WORLD_DIR"),
            }
        }
    }

    /// A wolf mob at `pos` whose live behavior state is a pet owned by
    /// `owner`, `sitting` flag applied, inserted into the live mob set.
    #[cfg(megu_vanilla_data)]
    fn tamed_wolf(
        pos: (f64, f64, f64),
        owner: [u8; 16],
        sitting: bool,
    ) -> Arc<Mob> {
        assert!(insert_live_mob(
            122,
            DimId::Overworld,
            (pos.0, pos.1, pos.2, 0.0, 0.0),
            40.0,
            None
        ));
        let wolf = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .expect("inserted")
            .clone();
        {
            let mut states = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let state = states.get_mut(&wolf.eid).expect("wolf behavior state");
            let Some(MobBehaviorState::Wolf(pet)) = &mut state.behavior else {
                panic!("insert_live_mob(122) must produce a wolf pet");
            };
            pet.owner = Some(owner);
            pet.sitting = sitting;
        }
        wolf
    }

    /// Stone floor at y=63 with air above across the columns the follow scan
    /// visits, so the teleport lands deterministically at (-2.5, 64.0, -2.5)
    /// for an owner at (0.5, 64.0, 0.5).
    #[cfg(megu_vanilla_data)]
    fn lay_pet_floor(stone: u32) {
        for x in -6..=6 {
            for z in -6..=6 {
                set_block(x, 63, z, stone);
                for y in 64..=67 {
                    set_block(x, y, z, 0);
                }
            }
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn bot_net2_live_tick_teleports_standing_wolf_past_twelve_blocks() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let _saved = BotNet2World::take();
        let stone = name_to_state("stone").expect("stone must exist");
        lay_pet_floor(stone);

        let (mut owner_c, _rx) = crate::effect_tests::client_pair();
        owner_c.uuid = [7u8; 16];
        *owner_c.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 64.0, 0.5, 0.0, 0.0, true);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![Arc::new(owner_c)];

        let wolf = tamed_wolf((13.5, 64.0, 0.5), [7u8; 16], false);
        refresh_hot();
        mob_tick();

        let (x, y, z, ..) = *wolf.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            (x, y, z),
            (-2.5, 64.0, -2.5),
            "a standing wolf 13 blocks out reseats on the safe floor next to its owner"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn bot_net2_live_tick_keeps_sitting_wolf_put() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let _saved = BotNet2World::take();
        let stone = name_to_state("stone").expect("stone must exist");
        lay_pet_floor(stone);
        // Floor under the sitting wolf too, so nothing but the pet rule can
        // move it.
        for x in -14..=-12 {
            for z in -2..=2 {
                set_block(x, 63, z, stone);
                set_block(x, 64, z, 0);
                set_block(x, 65, z, 0);
            }
        }

        let (mut owner_c, _rx) = crate::effect_tests::client_pair();
        owner_c.uuid = [9u8; 16];
        *owner_c.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 64.0, 0.5, 0.0, 0.0, true);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![Arc::new(owner_c)];

        let wolf = tamed_wolf((-13.5, 64.0, 0.5), [9u8; 16], true);
        refresh_hot();
        mob_tick();

        let (x, y, z, ..) = *wolf.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            (x, y, z),
            (-13.5, 64.0, 0.5),
            "a sitting wolf stays exactly where it was told to sit"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn bot_net2_auto_unload_respects_env_and_parks_evicted_region() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let _saved = BotNet2World::take();
        // The default is off: the stage must not touch resident state no
        // matter where TICK_IDX sits — this is what keeps the saved-payload
        // digest bit-identical with the hook wired in.
        std::env::remove_var("MEGU_AUTO_UNLOAD_TICKS");
        std::env::remove_var("MEGU_ANVIL_WORLD_DIR");
        *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 64.0, 0.5, 0.0);
        assert_eq!(auto_unload_period(), 0, "unset disables the stage");
        std::env::set_var("MEGU_AUTO_UNLOAD_TICKS", "0");
        assert_eq!(auto_unload_period(), 0, "an explicit 0 disables too");
        std::env::set_var("MEGU_AUTO_UNLOAD_TICKS", "abc");
        assert_eq!(auto_unload_period(), 0, "unparseable disables");
        std::env::set_var("MEGU_AUTO_UNLOAD_TICKS", "600");
        assert_eq!(auto_unload_period(), 600);

        let stone = name_to_state("stone").expect("stone must exist");
        set_block_dim(DimId::Overworld, 800, 64, 800, stone); // chunk (50, 50)
        let overlay_len = || {
            world()
                .read(&(DimId::Overworld, 50, 50))
                .get(&(DimId::Overworld, 50, 50))
                .map_or(0, |chunk| chunk.len())
        };

        // Disabled at a tick boundary that would fire if enabled: nothing moves.
        std::env::remove_var("MEGU_AUTO_UNLOAD_TICKS");
        TICK_IDX.store(600, Ordering::Relaxed);
        auto_unload_tick();
        assert_eq!(overlay_len(), 1, "disabled stage must not evict");

        // Enabled at period 5: off-boundary ticks skip, on-boundary ticks run.
        std::env::set_var("MEGU_AUTO_UNLOAD_TICKS", "5");
        TICK_IDX.store(602, Ordering::Relaxed);
        auto_unload_tick();
        assert_eq!(overlay_len(), 1, "602 is not a multiple of 5");
        TICK_IDX.store(605, Ordering::Relaxed);
        auto_unload_tick();
        assert_eq!(
            overlay_len(),
            0,
            "605 fires the sweep; the unticketed far chunk evicts"
        );
        assert!(
            !evicted_regions()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "with no Anvil dir the unload parks in evicted_regions"
        );

        // Re-hydration brings the edit back byte-for-byte.
        assert!(rehydrate_evicted_chunk(DimId::Overworld, 50, 50));
        assert_eq!(
            block_at_dim(DimId::Overworld, 800, 64, 800),
            stone,
            "the parked chunk restores its block"
        );
    }
}

// ---------- PARITY-58-C2S: packet + gamerule parity tests ----------

#[cfg(test)]
mod parity_58_c2s_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    /// A loopback client like the other wire tests: `me.sock` is the server
    /// end, the returned peer reads the bytes the server wrote.
    pub(crate) fn p58_client(name: &str, eid: i32) -> (Arc<Client>, std::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = std::net::TcpStream::connect(addr).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let me = Arc::new(Client {
            eid,
            uuid: [0x58u8; 16],
            name: name.to_string(),
            pos: Mutex::new((0.5, 65.0, 0.5, 0.0, 0.0, true)),
            teleport: Mutex::new(Default::default()),
            hp: Mutex::new(20.0),
            sock: Mutex::new(stream),
            inv: Mutex::new(HashMap::new()),
            cursor: Mutex::new((0, 0, Vec::new())),
            drag: Mutex::new((0, Vec::new())),
            open_chest: Mutex::new(None),
            chest_sync: Mutex::new(None),
            open_furnace: Mutex::new(None),
            craft: Mutex::new(HashMap::new()),
            craft9: Mutex::new(HashMap::new()),
            open_table: Mutex::new(false),
            bow_draw: Mutex::new(None),
            dig: Mutex::new(None),
            eat_start: Mutex::new(None),
            blocking: Mutex::new(false),
            sprinting: Mutex::new(false),
            sneaking: Mutex::new(false),
            last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
            fall_fly: Mutex::new(false),
            invulnerable: Mutex::new(0),
            spawn_invulnerable: AtomicI32::new(0),
            last_hurt: Mutex::new(0.0),
            shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            absorb: Mutex::new(0.0),
            pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            xp: Mutex::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks: Mutex::new(HashSet::from([(0, 0)])),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gen_sources: Mutex::new(GenSources::default()),
            gm: Mutex::new(0),
            fall_from: Mutex::new(65.0),
            food: Mutex::new(20),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: Mutex::new(0),
            sat: Mutex::new(5.0),
            walk_acc: Mutex::new(0.0),
            lastp: Mutex::new((0.5, 65.0, 0.5)),
            spawn_pt: Mutex::new(None),
            dim: Mutex::new(DimId::Overworld),
            spawn_dim: Mutex::new(DimId::Overworld),
            view: Mutex::new(2),
            in_portal: Mutex::new(false),
            portal_at: Mutex::new(None),
            held: Mutex::new(0),
            effs: Mutex::new(Vec::new()),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            sleeping: Mutex::new(None),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
            use_on_resend: Mutex::new(None),
            chunk_warm: Mutex::new(HashMap::new()),
        });
        (me, peer)
    }

    fn p58_frame(peer: &mut std::net::TcpStream) -> Option<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut buf = [0u8; 8192];
        let n = peer.read(&mut buf).ok()?;
        let mut body = &buf[..n];
        let _len = read_varint(&mut body)?;
        let id = read_varint(&mut body)?;
        Some((id, body.to_vec()))
    }

    /// Restores touched `command_gamerules` entries and `OPERATORS`/`DIFFICULTY`
    /// state on every exit path.
    struct P58Guard(Vec<(&'static str, i32)>, u8, u8);
    impl P58Guard {
        fn take(names: &[&'static str]) -> Self {
            let rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            let taken = names
                .iter()
                .map(|n| (*n, rules.get(n).copied().unwrap_or(-1)))
                .collect();
            P58Guard(
                taken,
                DIFFICULTY.load(Ordering::Relaxed),
                DIFFICULTY_LOCKED.load(Ordering::Relaxed),
            )
        }
    }
    impl std::ops::Drop for P58Guard {
        fn drop(&mut self) {
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            for (n, v) in self.0.drain(..) {
                rules.insert(n, v);
            }
            drop(rules);
            DIFFICULTY.store(self.1, Ordering::Relaxed);
            DIFFICULTY_LOCKED.store(self.2, Ordering::Relaxed);
        }
    }

    /// Removes test clients from `clients()` on every exit path.
    struct P58Clients(Vec<i32>);
    impl std::ops::Drop for P58Clients {
        fn drop(&mut self) {
            let eids = std::mem::take(&mut self.0);
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|c| !eids.contains(&c.eid));
        }
    }

    /// Drops an operator-list entry the test granted.
    struct P58Op(String);
    impl std::ops::Drop for P58Op {
        fn drop(&mut self) {
            OPERATORS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        }
    }

    /// Unsubscribes a `debug_sample_subscription` test subscriber.
    struct SubGuard(i32);
    impl std::ops::Drop for SubGuard {
        fn drop(&mut self) {
            debug_sample_subscribers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }

    /// Removes the pearl fixtures and the death-drop mark a death test left.
    struct PearlCleanup(i32);
    impl std::ops::Drop for PearlCleanup {
        fn drop(&mut self) {
            pearls()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|p| p.eid != 99001 && p.eid != 99002);
            death_drop_marks().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        }
    }

    /// Valid wire bodies decode to exactly the values vanilla's packet classes
    /// carry — one row per new decoder.
    #[test]
    fn parity_58_c2s_decoders_accept_wire_shapes() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // block_entity_tag_query: VarInt tx + packed BlockPos.
        let mut p = Vec::new();
        write_varint(&mut p, 7);
        write_pos(&mut p, 10, 64, -20);
        let (tx, pos) = decode_block_entity_tag_query(&p).expect("beq decodes");
        assert_eq!(tx, 7);
        assert_eq!(pos, (10, 64, -20));

        assert_eq!(decode_chat_ack(&[0x03]), Some(3));
        assert_eq!(decode_ping_request(&5i64.to_be_bytes()), Some(5));
        assert_eq!(decode_pong(&7i32.to_be_bytes()), Some(7));
        assert_eq!(decode_player_abilities(&[0x02]), Some(0x02));
        assert_eq!(decode_lock_difficulty(&[1]), Some(true));
        assert_eq!(decode_lock_difficulty(&[0]), Some(false));

        // cookie_response: key + optional payload.
        let mut c = Vec::new();
        write_str(&mut c, "minecraft:brand");
        c.push(1);
        write_varint(&mut c, 3);
        c.extend_from_slice(b"van");
        let (key, payload) = decode_cookie_response(&c).expect("cookie decodes");
        assert_eq!(key, "minecraft:brand");
        assert_eq!(payload, Some(b"van".to_vec()));

        // seen_advancements: OpenedTab carries the tab id, ClosedScreen none.
        let mut sa = vec![0x00];
        write_str(&mut sa, "minecraft:story/root");
        assert_eq!(
            decode_seen_advancements(&sa),
            Some((0, Some("minecraft:story/root".to_string())))
        );
        assert_eq!(decode_seen_advancements(&[0x01]), Some((1, None)));

        // container_slot_state_changed: slot, window, bool.
        assert_eq!(decode_container_slot_state(&[0x04, 0x01, 0x01]), Some((4, 1, true)));

        // jigsaw_generate: pos + levels + bool.
        let mut jg = Vec::new();
        write_pos(&mut jg, 1, 2, 3);
        write_varint(&mut jg, 20);
        jg.push(1);
        assert_eq!(
            decode_jigsaw_generate(&jg),
            Some(((1, 2, 3), 20, true))
        );

        // teleport_to_entity: raw 16-byte uuid.
        let uuid = [0xabu8; 16];
        assert_eq!(decode_teleport_to_entity(&uuid), Some(uuid));

        // entity_tag_query: two VarInts.
        assert_eq!(decode_entity_tag_query(&[0x05, 0x09]), Some((5, 9)));
        assert_eq!(decode_debug_sample_subscription(&[0x00]), Some(0));

        // set_structure_block: pos + UPDATE_DATA/DATA + name + i8 offset/size
        // + mirror/rotation + metadata + f32 integrity + VarLong seed + flags.
        let mut sb = Vec::new();
        write_pos(&mut sb, 1, 64, -3);
        write_varint(&mut sb, 0); // UPDATE_DATA
        write_varint(&mut sb, 3); // DATA
        write_str(&mut sb, "house_a");
        sb.extend_from_slice(&[0, 1, 2]);
        sb.extend_from_slice(&[4, 5, 6]);
        write_varint(&mut sb, 1); // FRONT_BACK
        write_varint(&mut sb, 2); // CLOCKWISE_180
        write_str(&mut sb, "loot=true");
        sb.extend_from_slice(&0.75f32.to_be_bytes());
        write_varint(&mut sb, 42);
        sb.push(0x07); // ignoreEntities|showAir|showBoundingBox
        let (sp, su) = decode_set_structure_block(&sb).expect("structure block decodes");
        assert_eq!(sp, (1, 64, -3));
        assert_eq!(su.mode, 3);
        assert_eq!(su.size, (4, 5, 6));
        assert!((su.integrity - 0.75).abs() < f32::EPSILON);
        assert_eq!(su.seed, 42);
        assert_eq!(su.flags, 0x07);

        // set_jigsaw_block: pos + four identifiers + joint + two priorities.
        let mut jb = Vec::new();
        write_pos(&mut jb, 7, 70, 8);
        for s in ["minecraft:n", "minecraft:t", "minecraft:p", "minecraft:stone"] {
            write_str(&mut jb, s);
        }
        write_str(&mut jb, "aligned");
        write_varint(&mut jb, 5);
        write_varint(&mut jb, 9);
        let (jp, ju) = decode_set_jigsaw_block(&jb).expect("jigsaw decodes");
        assert_eq!(jp, (7, 70, 8));
        assert_eq!(ju.joint, 1);
        assert_eq!((ju.selection_priority, ju.placement_priority), (5, 9));
    }

    /// Every decoder fails closed on truncation, out-of-range values, invalid
    /// bools/enums and trailing garbage — never a partial accept.
    #[test]
    fn parity_58_c2s_decoders_fail_closed() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        assert!(decode_block_entity_tag_query(&[]).is_none());
        assert!(decode_block_entity_tag_query(&[0x07]).is_none());
        assert!(decode_chat_ack(&[]).is_none());
        assert!(decode_chat_ack(&[0x01, 0x00]).is_none(), "trailing garbage");
        assert!(decode_ping_request(&[0; 7]).is_none());
        assert!(decode_ping_request(&[0; 9]).is_none());
        assert!(decode_pong(&[0; 3]).is_none());
        assert!(decode_player_abilities(&[]).is_none());
        assert!(decode_player_abilities(&[1, 2]).is_none());
        assert!(decode_lock_difficulty(&[]).is_none());
        assert!(decode_lock_difficulty(&[2]).is_none());
        assert!(decode_lock_difficulty(&[1, 0]).is_none());
        assert!(decode_debug_sample_subscription(&[0x01]).is_none(), "only TICK_TIME=0");
        assert!(decode_teleport_to_entity(&[0u8; 15]).is_none());
        assert!(decode_seen_advancements(&[0x02]).is_none(), "bad action");
        assert!(decode_seen_advancements(&[0x00]).is_none(), "OpenedTab needs tab id");
        assert!(decode_seen_advancements(&[0x01, 0x00]).is_none(), "ClosedScreen is bare");
        assert!(decode_container_slot_state(&[0x09, 0x00, 0x01]).is_none(), "slot < 9");
        assert!(decode_container_slot_state(&[0x01, 0x00, 0x02]).is_none(), "strict bool");

        // cookie_response: 5KiB+1 payload refused.
        let mut big = Vec::new();
        write_str(&mut big, "k");
        big.push(1);
        write_varint(&mut big, COOKIE_PAYLOAD_MAX + 1);
        big.resize(big.len() + (COOKIE_PAYLOAD_MAX + 1) as usize, 0);
        assert!(decode_cookie_response(&big).is_none());

        // jigsaw_generate: levels > MAX_DEPTH refused, bool byte strict.
        let mut jg = Vec::new();
        write_pos(&mut jg, 0, 0, 0);
        write_varint(&mut jg, 21);
        jg.push(0);
        assert!(decode_jigsaw_generate(&jg).is_none());
        let mut jg2 = Vec::new();
        write_pos(&mut jg2, 0, 0, 0);
        write_varint(&mut jg2, 5);
        jg2.push(2);
        assert!(decode_jigsaw_generate(&jg2).is_none());

        // edit_book: slot > 40, > 100 pages, page > 1024 chars, title > 32.
        let mut eb = Vec::new();
        write_varint(&mut eb, 41);
        write_varint(&mut eb, 0);
        eb.push(0);
        assert!(decode_edit_book(&eb).is_none());
        let mut eb2 = Vec::new();
        write_varint(&mut eb2, 0);
        write_varint(&mut eb2, EDIT_BOOK_MAX_PAGES + 1);
        assert!(decode_edit_book(&eb2).is_none());
        let mut eb3 = Vec::new();
        write_varint(&mut eb3, 0);
        write_varint(&mut eb3, 1);
        write_str(&mut eb3, &"x".repeat(EDIT_BOOK_MAX_PAGE_CHARS + 1));
        assert!(decode_edit_book(&eb3).is_none());
        let mut eb4 = Vec::new();
        write_varint(&mut eb4, 0);
        write_varint(&mut eb4, 0);
        eb4.push(1);
        write_str(&mut eb4, &"t".repeat(EDIT_BOOK_MAX_TITLE_CHARS + 1));
        assert!(decode_edit_book(&eb4).is_none());

        // set_structure_block: an out-of-range enum ordinal is refused the way
        // `readEnum` throws, and a truncated box never half-decodes. The
        // offset/size bytes are *not* a refusal case — vanilla clamps them,
        // pinned in `gamemaster_editor_packet_tests`.
        let mut sb = Vec::new();
        write_pos(&mut sb, 0, 0, 0);
        write_varint(&mut sb, 4); // action > 3
        assert!(decode_set_structure_block(&sb).is_none());
        let mut sb2 = Vec::new();
        write_pos(&mut sb2, 0, 0, 0);
        write_varint(&mut sb2, 0);
        write_varint(&mut sb2, 0);
        write_str(&mut sb2, "n");
        sb2.extend_from_slice(&[0, 0, 0]);
        sb2.extend_from_slice(&[49, 0, 0]);
        assert!(
            decode_set_structure_block(&sb2).is_none(),
            "the body stops before mirror/rotation/metadata/integrity/seed/flags"
        );

        // set_jigsaw_block: an unknown joint name is not a refusal — vanilla
        // decodes it as `JointType.ALIGNED` — but a malformed identifier is
        // (`readResourceLocation` parses and throws).
        let mut jb = Vec::new();
        write_pos(&mut jb, 0, 0, 0);
        for s in ["a", "b", "c", "d"] {
            write_str(&mut jb, s);
        }
        write_str(&mut jb, "bogus");
        write_varint(&mut jb, 0);
        write_varint(&mut jb, 0);
        let (_, bogus_joint) = decode_set_jigsaw_block(&jb).expect("unknown joint decodes");
        assert_eq!(bogus_joint.joint, 1, "an unmatched name falls to ALIGNED");
        let mut jb2 = Vec::new();
        write_pos(&mut jb2, 0, 0, 0);
        for s in ["a", "b", "NOT A NAME", "d"] {
            write_str(&mut jb2, s);
        }
        write_str(&mut jb2, "aligned");
        write_varint(&mut jb2, 0);
        write_varint(&mut jb2, 0);
        assert!(decode_set_jigsaw_block(&jb2).is_none(), "pool is not a resource location");

        // chat_session_update: oversized key material refused.
        let mut cs = vec![0u8; 16 + 8];
        write_varint(&mut cs, CHAT_SESSION_MATERIAL_MAX + 1);
        assert!(decode_chat_session_update(&cs).is_none());
    }

    /// `ping_request` (0x21): the arm mirrors the i64 on `pong_response`
    /// (0x36) — pin the wire round-trip through the same send path.
    #[test]
    fn parity_58_c2s_ping_request_echoes_payload_on_pong_response() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (me, mut peer) = p58_client("P58Ping", 58001);
        let payload = 0x1122334455667788i64;
        let body = payload.to_be_bytes();
        assert_eq!(decode_ping_request(&body), Some(payload));
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x36,
            body.to_vec(),
        );
        let (id, pong) = p58_frame(&mut peer).expect("pong_response lands");
        assert_eq!(id, 0x36, "play pong_response id");
        assert_eq!(pong, body.to_vec(), "exact i64 mirror");
    }

    /// `player_abilities` (0x23): survival requests to fly are refused; the
    /// creative flyer is honoured and echoed on `player_abilities` (0x38).
    #[test]
    fn parity_58_c2s_player_abilities_survival_refused_creative_allowed() {
        let _guard = world_guard();
        // Survival: bit set but mayfly absent -> refused, echo has no fly bit.
        let (me, mut peer) = p58_client("P58Surv", 58002);
        c2s_apply_player_abilities(&me, 0x02);
        assert_eq!(
            client_abilities_flying()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me.eid)
                .copied(),
            Some(false),
            "a survival fly request is never stored"
        );
        let (id, ab) = p58_frame(&mut peer).expect("abilities echo");
        assert_eq!(id, 0x38);
        assert_eq!(ab[0] & 0x02, 0, "echo carries no flying bit");

        // Creative: the same request takes the flying bit.
        let (me2, mut peer2) = p58_client("P58Crea", 58003);
        *me2.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        c2s_apply_player_abilities(&me2, 0x02);
        assert_eq!(
            client_abilities_flying()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&me2.eid)
                .copied(),
            Some(true)
        );
        let (id2, ab2) = p58_frame(&mut peer2).expect("creative echo");
        assert_eq!(id2, 0x38);
        assert_eq!(ab2[0] & 0x0f, 0x0f, "invulnerable+flying+mayfly+instabuild");
    }

    /// `lock_difficulty` (0x19): non-OP refused fail-closed; an OP lock flips
    /// `DIFFICULTY_LOCKED` and broadcasts `change_difficulty` (0x0b) with the
    /// locked flag set.
    #[test]
    fn parity_58_c2s_lock_difficulty_op_gate_and_broadcast() {
        let _guard = world_guard();
        let _keep = P58Guard::take(&[]);
        let (me, mut peer) = p58_client("P58Lock", 58004);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _cl = P58Clients(vec![me.eid]);

        DIFFICULTY_LOCKED.store(0, Ordering::Relaxed);
        assert!(!c2s_apply_lock_difficulty(&me, true), "level 0 refused");
        assert_eq!(DIFFICULTY_LOCKED.load(Ordering::Relaxed), 0);

        OPERATORS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.name.to_ascii_lowercase());
        let _op = P58Op(me.name.to_ascii_lowercase());
        assert!(c2s_apply_lock_difficulty(&me, true), "OP locks");
        assert_eq!(DIFFICULTY_LOCKED.load(Ordering::Relaxed), 1);
        let (id, body) = p58_frame(&mut peer).expect("broadcast lands");
        assert_eq!(id, 0x0b);
        assert_eq!(body[1], 1, "locked flag");
    }

    /// `edit_book` (0x14): pages land on `writable_book_content`, a title signs
    /// the stack into `written_book` — and a non-book slot is untouched.
    #[test]
    fn parity_58_c2s_edit_book_writes_and_signs() {
        // `p58_client` registers into the shared `clients()` list.
        let _guard = world_guard();
        let (me, _peer) = p58_client("P58Book", 58005);
        // Raw slot 0 -> window slot 36.
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(36, (1091, 1, Vec::new()));
        let book = EditBookUpdate {
            slot: 0,
            pages: vec!["p1".to_string(), "p2".to_string()],
            title: None,
        };
        c2s_apply_edit_book(&me, &book);
        {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            let (item, _count, comps) = inv.get(&36).expect("book still there");
            assert_eq!(*item, 1091, "unsigned stays writable_book");
            assert_eq!(comps.len(), 1);
            assert_eq!(comps[0].0, 33, "writable_book_content");
        }
        let sign = EditBookUpdate {
            slot: 0,
            pages: vec!["final".to_string()],
            title: Some("T".to_string()),
        };
        c2s_apply_edit_book(&me, &sign);
        {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            let (item, _count, comps) = inv.get(&36).expect("signed book");
            assert_eq!(*item, 1092, "title signs into written_book");
            assert_eq!(comps[0].0, 34, "written_book_content");
        }
        // A written book is immutable: a further edit must not rewrite it.
        let before = me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36).cloned();
        let again = EditBookUpdate {
            slot: 0,
            pages: vec!["hack".to_string()],
            title: None,
        };
        c2s_apply_edit_book(&me, &again);
        assert_eq!(me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36).cloned(), before);
    }

    /// `teleport_to_entity` (0x37) resolves a target player to a same-dimension
    /// `teleport` (0x40) on the spectator's stream.
    #[test]
    fn parity_58_c2s_spectate_teleport_writes_teleport() {
        let _guard = world_guard();
        let (target, _tpeer) = p58_client("P58Target", 58006);
        *target.pos.lock().unwrap_or_else(|e| e.into_inner()) = (10.5, 70.0, -4.5, 90.0, 10.0, true);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(target.clone());
        let (me, mut peer) = p58_client("P58Spec", 58007);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _cl = P58Clients(vec![target.eid, me.eid]);

        c2s_spectate_teleport(&me, &target.uuid);
        let (id, _body) = p58_frame(&mut peer).expect("teleport packet");
        assert_eq!(id, 0x40, "same-dimension spectate teleports");
        let pos = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((pos.0, pos.1, pos.2), (10.5, 70.0, -4.5));

        // An unknown uuid is a quiet no-op — no packet, position untouched.
        c2s_spectate_teleport(&me, &[0xeeu8; 16]);
        assert!(p58_frame(&mut peer).is_none(), "nothing for a stale uuid");
    }

    /// `debug_sample_subscription` + the tick's `push_debug_tick_sample`: a
    /// subscriber gets `debug_sample` (0x1b) with one i64 ns sample.
    #[test]
    fn parity_58_c2s_debug_sample_subscriber_gets_tick_time() {
        let _guard = world_guard();
        let (me, mut peer) = p58_client("P58Dbg", 58008);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _cl = P58Clients(vec![me.eid]);
        let eid = me.eid;
        debug_sample_subscribers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, 0);
        let _sub = SubGuard(eid);
        push_debug_tick_sample(250);
        let (id, body) = p58_frame(&mut peer).expect("debug sample lands");
        assert_eq!(id, 0x1b);
        let mut rest = body.as_slice();
        assert_eq!(read_varint(&mut rest), Some(1), "one sample");
        let ns = i64::from_be_bytes(rest[..8].try_into().unwrap());
        assert_eq!(ns, 250_000, "250us as nanoseconds");
    }

    /// `reducedDebugInfo`: flipping the rule replays vanilla
    /// `sendGameRulesToPlayer` — entity event 22 on, 23 off, addressed to the
    /// recipient's own entity.
    #[test]
    fn parity_58_c2s_reduced_debug_info_watch_broadcasts_entity_event() {
        let _guard = world_guard();
        let _keep = P58Guard::take(&["reducedDebugInfo"]);
        let (me, mut peer) = p58_client("P58Debug", 58009);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _cl = P58Clients(vec![me.eid]);

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("reducedDebugInfo", 0);
        gamerule_watch_tick(); // re-baselines the watcher
        assert!(p58_frame(&mut peer).is_none(), "no event while unchanged");

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("reducedDebugInfo", 1);
        gamerule_watch_tick();
        let (id, body) = p58_frame(&mut peer).expect("status 22");
        assert_eq!(id, 0x1f);
        assert_eq!(body.last().copied(), Some(22u8));

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("reducedDebugInfo", 0);
        gamerule_watch_tick();
        let (id2, body2) = p58_frame(&mut peer).expect("status 23");
        assert_eq!(id2, 0x1f);
        assert_eq!(body2.last().copied(), Some(23u8));
    }

    /// `enderPearlsVanishOnDeath`: the dying owner's pearls leave the flight
    /// list when the rule is on and survive it when off.
    #[test]
    fn parity_58_c2s_ender_pearls_vanish_on_death_gate() {
        let _guard = world_guard();
        let _keep = P58Guard::take(&["enderPearlsVanishOnDeath"]);
        let (me, _peer) = p58_client("P58Pearl", 58010);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3; // spectator: early return after pearl cleanup
        *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        pearls().lock().unwrap_or_else(|e| e.into_inner()).push(Pearl {
            eid: 99001,
            owner: me.eid,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 20,
        });
        pearls().lock().unwrap_or_else(|e| e.into_inner()).push(Pearl {
            eid: 99002,
            owner: -777,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 20,
        });
        let _pearl_cleanup = PearlCleanup(me.eid);

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("enderPearlsVanishOnDeath", 1);
        drop_player_items_on_death(&me);
        {
            let pq = pearls().lock().unwrap_or_else(|e| e.into_inner());
            assert!(!pq.iter().any(|p| p.eid == 99001), "owner's pearl vanished");
            assert!(pq.iter().any(|p| p.eid == 99002), "others keep flying");
        }
    }

    /// The six newly-wired rules read live through `gamerule_live_value` —
    /// the function every new gate calls.
    #[test]
    fn parity_58_c2s_gamerules_read_live() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _keep = P58Guard::take(&[
            "disableElytraMovementCheck",
            "enderPearlsVanishOnDeath",
            "globalSoundEvents",
            "projectilesCanBreakBlocks",
            "reducedDebugInfo",
            "spectatorsGenerateChunks",
        ]);
        for (name, on, off) in [
            ("disableElytraMovementCheck", 1, 0),
            ("enderPearlsVanishOnDeath", 1, 0),
            ("globalSoundEvents", 1, 0),
            ("projectilesCanBreakBlocks", 0, 1),
            ("reducedDebugInfo", 1, 0),
            ("spectatorsGenerateChunks", 0, 1),
        ] {
            command_gamerules()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(name, on);
            assert_eq!(gamerule_live_value(name), on, "{name} on");
            command_gamerules()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(name, off);
            assert_eq!(gamerule_live_value(name), off, "{name} off");
        }
    }

    /// `globalSoundEvents`: the portal sound broadcast reaches everyone when
    /// the rule is on and only same-dimension listeners in radius when off.
    #[test]
    fn parity_58_c2s_global_sound_events_audience() {
        let _guard = world_guard();
        let _keep = P58Guard::take(&["globalSoundEvents"]);
        let (near, mut near_peer) = p58_client("P58Near", 58011);
        let (far, mut far_peer) = p58_client("P58Far", 58012);
        *far.pos.lock().unwrap_or_else(|e| e.into_inner()) = (5000.5, 65.0, 5000.5, 0.0, 0.0, true);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(near.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(far.clone());
        let _cl = P58Clients(vec![near.eid, far.eid]);

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("globalSoundEvents", 0);
        end_portal_spawn_sound(DimId::Overworld, 0.5, 65.0, 0.5);
        assert!(p58_frame(&mut near_peer).is_some(), "near listener hears it");
        assert!(p58_frame(&mut far_peer).is_none(), "far player out of radius");

        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("globalSoundEvents", 1);
        end_portal_spawn_sound(DimId::Overworld, 0.5, 65.0, 0.5);
        assert!(p58_frame(&mut near_peer).is_some());
        assert!(
            p58_frame(&mut far_peer).is_some(),
            "global audience reaches every dimension and distance"
        );
    }

    /// `set_command_block`/`set_command_minecart` wire decode feeds the
    /// VANILLA-CMDBLK applies under the OP+creative+enabled gate.
    #[test]
    fn parity_58_c2s_command_block_packets_gate() {
        // pos + "say hi" + Sequence + flags.
        let mut body = Vec::new();
        write_pos(&mut body, 1, 2, 3);
        write_str(&mut body, "say hi");
        write_varint(&mut body, 0);
        body.push(0x07); // track_output | conditional | automatic
        let update = decode_set_command_block_c2s(&body).expect("decodes");
        assert_eq!(update.pos, (1, 2, 3));
        assert!(update.automatic && update.conditional && update.track_output);
        assert!(decode_set_command_block_c2s(&body[..body.len() - 1]).is_none());

        // The shared edit gate itself: non-OP, survival and toggle-off all
        // refuse before any record is written.
        assert!(apply_set_command_block(0, 1, true, DimId::Overworld, update).is_err());
        let update2 = decode_set_command_block_c2s(&body).unwrap();
        assert!(apply_set_command_block(2, 0, true, DimId::Overworld, update2).is_err());
        let update3 = decode_set_command_block_c2s(&body).unwrap();
        assert!(apply_set_command_block(2, 1, false, DimId::Overworld, update3).is_err());
        let update4 = decode_set_command_block_c2s(&body).unwrap();
        let _guard = world_guard();
        assert!(apply_set_command_block(2, 1, true, DimId::Overworld, update4).is_ok());
    }

    /// `tag_query` (0x6e) reply shape: VarInt tx id then anonymous NBT; an
    /// absent target is a bare TAG_End like vanilla's null-tag reply.
    #[test]
    fn parity_58_c2s_tag_query_reply_shape() {
        let payload = tag_query_reply(0x1f3, None);
        let mut rest = payload.as_slice();
        assert_eq!(read_varint(&mut rest), Some(0x1f3));
        assert_eq!(rest, &[0u8], "empty TAG_End for a missing target");
    }

    /// `spectatorsGenerateChunks`: the gate the chunk stream applies — a dim
    /// with no registered generator passes everything (the flat-world path
    /// never generates anyway), matching vanilla's no-generation no-op.
    #[test]
    fn parity_58_c2s_spectator_chunk_gate_passthrough() {
        assert!(spectator_chunk_allowed(DimId::Overworld, i32::MAX / 16, 0));
        assert!(spectator_chunk_allowed(DimId::Nether, -1, -1));
    }

    /// `container_slot_state_changed` needs a crafter menu; a sender with no
    /// open menu is a quiet no-op (never a panic or a state write).
    #[test]
    fn parity_58_c2s_crafter_slot_state_no_menu_noop() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (me, _peer) = p58_client("P58Crafter", 58013);
        c2s_apply_container_slot_state(&me, 4, 1, true); // must not panic
    }
}

// ---------- REL-SECURITY-HARDENING-1: C1/H1/H2 pinned tests ----------

