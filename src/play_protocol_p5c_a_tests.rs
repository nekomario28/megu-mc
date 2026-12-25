// SPDX-License-Identifier: LGPL-3.0-or-later

    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn sign_text_strips_formatting_and_controls_but_preserves_unicode() {
        assert_eq!(play_vanilla_test_support::sanitize_sign_line("§4red"), "red");
        assert_eq!(play_vanilla_test_support::sanitize_sign_line("a\nb\x07c\u{0085}d"), "abcd");
        assert_eq!(play_vanilla_test_support::sanitize_sign_line("Hello 世界 🌸"), "Hello 世界 🌸");
        assert_eq!(play_vanilla_test_support::sanitize_sign_line("a§qb"), "aqb");
    }

    /// The crack timeline stays on simulated server ticks even when the wall
    /// clock stalls: a stage is `dig_required_ticks(seconds, fraction)` of the
    /// pending dig's age, and the full duration is the last stage.
    #[test]
    fn dig_required_ticks_are_derived_from_server_tick_time() {
        assert_eq!(dig_required_ticks(1.0, 1.0), 20);
        assert_eq!(dig_required_ticks(0.51, 1.0), 11);
        assert_eq!(dig_required_ticks(0.0, 1.0), 0);
    }

    #[test]
    fn block_entity_client_nbt_omits_private_fields_on_wire() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut fields = BlockEntityNbtFields::new();
        for key in ["LootTable", "LootTableSeed", "server_data", "Items", "front_text"] {
            block_entity_put(&mut fields, key, block_entity_string("value"));
        }
        let bytes = crate::nbt::write_network_nbt(&Tag::Compound(block_entity_client_fields(fields)))
            .expect("block entity NBT serializes");
        let mut input = bytes.as_slice();
        let Tag::Compound(sent) = crate::nbt::read_network_nbt(&mut input).unwrap() else {
            panic!("must decode compound");
        };
        assert!(input.is_empty());
        for key in ["LootTable", "LootTableSeed", "server_data", "Items"] {
            assert!(!sent.contains_key(&NbtString::text(key)), "{key} was sent");
        }
        assert!(sent.contains_key(&NbtString::text("front_text")));
    }

    #[test]
    fn block_entity_chunk_skips_buried_but_sends_exposed_entity() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (x, y, z) = (128, 90, 128);
        let mut cells = Cells::new();
        cells.set(x, y, z, reg.state_of("minecraft:jukebox", None));
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            cells.set(x + dx, y + dy, z + dz, reg.state_of("minecraft:stone", None));
        }
        assert!(block_entity_fully_buried(DimId::Overworld, x, y, z));
        assert!(live_chunk_block_entities(DimId::Overworld, x >> 4, z >> 4)
            .iter().all(|entry| entry.0 != (x, y, z)));

        cells.set(x + 1, y, z, reg.state_of("minecraft:air", None));
        assert!(!block_entity_fully_buried(DimId::Overworld, x, y, z));
        assert!(live_chunk_block_entities(DimId::Overworld, x >> 4, z >> 4)
            .iter().any(|entry| entry.0 == (x, y, z)));
    }

    /// Restores every `world()` cell a fixture wrote, in reverse order.
    struct Cells(Vec<(i32, i32, i32, u32)>);
    impl Cells {
        fn new() -> Self {
            Cells(Vec::new())
        }
        fn set(&mut self, x: i32, y: i32, z: i32, st: u32) {
            self.0.push((x, y, z, block_at(x, y, z)));
            set_block(x, y, z, st);
        }
        fn record(&mut self, x: i32, y: i32, z: i32) {
            self.0.push((x, y, z, block_at(x, y, z)));
        }
    }
    impl std::ops::Drop for Cells {
        fn drop(&mut self) {
            for (x, y, z, st) in self.0.drain(..).rev() {
                set_block(x, y, z, st);
            }
        }
    }

    /// Restores the gamerules a test touched, on every exit path.
    struct Rules(Vec<(&'static str, i32)>);
    impl Rules {
        fn take(names: &[&'static str]) -> Self {
            let rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            let taken = names
                .iter()
                .map(|name| (*name, rules.get(name).copied().unwrap_or(-1)))
                .collect::<Vec<_>>();
            Rules(taken)
        }
        fn set(&self, name: &'static str, value: i32) {
            command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert(name, value);
        }
    }
    impl std::ops::Drop for Rules {
        fn drop(&mut self) {
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            for (name, value) in self.0.drain(..) {
                rules.insert(name, value);
            }
        }
    }

    /// A loopback client for wire-path tests: `me.sock` is the end the server
    /// writes to; the returned peer reads exactly those bytes.
    fn loopback_client(name: &str, eid: i32) -> (Arc<Client>, std::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = std::net::TcpStream::connect(addr).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let mut uuid = [0x5cu8; 16];
        uuid[..4].copy_from_slice(&eid.to_be_bytes());
        let me = Arc::new(Client {
            eid,
            uuid,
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

    /// Removes the test client from the live list and restores `DIFFICULTY`.
    struct LiveCleanup {
        eid: i32,
        difficulty: u8,
    }
    impl std::ops::Drop for LiveCleanup {
        fn drop(&mut self) {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|c| c.eid != self.eid);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
        }
    }

    /// Read one framed server packet from the client peer, or None on timeout.
    fn read_frame(peer: &mut std::net::TcpStream) -> Option<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut buf = [0u8; 4096];
        let n = peer.read(&mut buf).ok()?;
        let mut body = &buf[..n];
        let _len = read_varint(&mut body)?;
        let id = read_varint(&mut body)?;
        Some((id, body.to_vec()))
    }

    #[test]
    fn p5c_live_random_tick_dim_dispatches_p2_plants() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _rules = Rules::take(&["doVinesSpread"]);
        let reg = crate::block_registry::breg().unwrap();
        let (cactus, sapling, kelp, vine) = (
            reg.state_of("minecraft:cactus", None),
            reg.state_of("minecraft:bamboo_sapling", None),
            reg.state_of("minecraft:kelp", None),
            reg.state_of("minecraft:vine", None),
        );
        if reg.name_of(cactus) != "minecraft:cactus"
            || reg.name_of(sapling) != "minecraft:bamboo_sapling"
            || reg.name_of(kelp) != "minecraft:kelp"
            || reg.name_of(vine) != "minecraft:vine"
        {
            return;
        }
        let mut cells = Cells::new();

        // Cactus at age 15 grows a fresh segment through the live dispatch —
        // no roll involved.
        cells.set(0, 199, 0, reg.state_of("minecraft:sand", None));
        cells.set(0, 200, 0, reg.with_prop(cactus, "age", "15"));
        cells.record(0, 201, 0);
        on_random_tick_dim(reg, DimId::Overworld, 0, 200, 0);
        assert_eq!(
            reg.name_of(block_at(0, 201, 0)),
            "minecraft:cactus",
            "on_random_tick_dim must reach cactus_random_tick"
        );

        // The bamboo_sapling arm must outrank the `_sapling` suffix arm: the
        // sapling becomes a bamboo stalk, not a tree-grow tick.
        cells.set(4, 199, 0, reg.state_of("minecraft:dirt", None));
        cells.set(4, 200, 0, sapling);
        let mut stalk = false;
        for _ in 0..64 {
            on_random_tick_dim(reg, DimId::Overworld, 4, 200, 0);
            if reg.name_of(block_at(4, 200, 0)) == "minecraft:bamboo" {
                stalk = true;
                break;
            }
        }
        assert!(stalk, "on_random_tick_dim must reach bamboo_random_tick");

        // Kelp head under a water source grows into the water cell.
        cells.set(8, 200, 0, reg.with_prop(kelp, "age", "5"));
        cells.set(8, 201, 0, reg.state_of("minecraft:water", None));
        on_random_tick_dim(reg, DimId::Overworld, 8, 200, 0);
        assert_eq!(
            reg.name_of(block_at(8, 201, 0)),
            "minecraft:kelp",
            "on_random_tick_dim must reach kelp_random_tick"
        );
        assert_eq!(reg.name_of(block_at(8, 200, 0)), "minecraft:kelp_plant");

        // doVinesSpread=true: a hanging vine spreads down on the one-in-four
        // roll — 64 dispatch passes make the roll effectively certain.
        _rules.set("doVinesSpread", 1);
        cells.set(12, 200, 0, vine);
        cells.record(12, 199, 0);
        let mut spread = false;
        for _ in 0..64 {
            on_random_tick_dim(reg, DimId::Overworld, 12, 200, 0);
            if reg.name_of(block_at(12, 199, 0)) == "minecraft:vine" {
                spread = true;
                break;
            }
        }
        assert!(spread, "on_random_tick_dim must reach vine_random_tick");
    }

    #[test]
    fn p5c_live_player_equipment_wire_round_trip() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        crate::test_support::require_vanilla_data();
        let (me, _peer) = loopback_client("GearCheck", 42001);
        let (sword, shield, boots, pants, chest, helm) = (
            name_to_item("iron_sword").unwrap(),
            name_to_item("shield").unwrap(),
            name_to_item("iron_boots").unwrap(),
            name_to_item("iron_leggings").unwrap(),
            name_to_item("iron_chestplate").unwrap(),
            name_to_item("iron_helmet").unwrap(),
        );
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.insert(36, (sword, 1, Vec::new())); // selected hotbar
            inv.insert(45, (shield, 1, Vec::new())); // offhand
            inv.insert(5, (helm, 1, Vec::new()));
            inv.insert(6, (chest, 1, Vec::new()));
            inv.insert(7, (pants, 1, Vec::new()));
            inv.insert(8, (boots, 1, Vec::new()));
        }
        let eq = player_equipment(&me);
        let packet = player_equipment_packet(&me).expect("six worn slots encode a packet");
        let (eid, entries) = decode_set_equipment(&packet).expect("decodes");
        assert_eq!(eid, me.eid);
        let by_slot: HashMap<u8, Stack> = entries.into_iter().collect();
        assert_eq!(by_slot.len(), 6, "mainhand+offhand+4 armor on the wire");
        assert_eq!(by_slot[&0].0, sword);
        assert_eq!(by_slot[&1].0, shield);
        assert_eq!(by_slot[&2].0, boots);
        assert_eq!(by_slot[&3].0, pants);
        assert_eq!(by_slot[&4].0, chest);
        assert_eq!(by_slot[&5].0, helm);
        assert_eq!(eq.slots[EquipmentSlot::MainHand as usize].0, sword);

        // The diff encoder emits only changed slots — and an emptied slot
        // still rides the wire, which is how trackers see a piece come off.
        let mut after = EntityEquipment { slots: eq.slots.clone() };
        after.slots[EquipmentSlot::Head as usize] = (0, 0, Vec::new());
        let packet = encode_set_equipment_changes(me.eid, &eq, &after).expect("one change");
        let (eid, entries) = decode_set_equipment(&packet).expect("decodes");
        assert_eq!(eid, me.eid);
        assert_eq!(entries, vec![(5u8, (0, 0, Vec::new()))]);
        assert!(encode_set_equipment_changes(me.eid, &after, &after).is_none());
    }

    #[test]
    fn p5c_live_teleport_confirmation_tracks_current_id() {
        // #123: only the id of the currently-sent teleport unblocks movement;
        // a stale or mismatched confirmation is ignored.
        let mut sync = connection_limits::TeleportSync::default();
        assert!(sync.movement_allowed());
        let first = sync.begin();
        let second = sync.begin();
        assert_ne!(first, second);
        assert!(sync.preparing(second));
        sync.publish((0.5, 65.0, 0.5), 1);
        assert_eq!(
            sync.confirm(first),
            connection_limits::TeleportConfirm::Ignored
        );
        assert!(
            !sync.movement_allowed(),
            "a stale teleport id must not unblock movement"
        );
        assert_eq!(
            sync.confirm(second + 1),
            connection_limits::TeleportConfirm::Ignored,
            "a wrong id must not confirm"
        );
        assert!(!sync.movement_allowed());
        assert_eq!(
            sync.confirm(second),
            connection_limits::TeleportConfirm::Accepted
        );
        assert!(sync.movement_allowed(), "the current sent id confirms");
    }

    // ---------- vanilla move validation, driven through the real frames ----------

    /// `ServerboundMovePlayerPacket.PosRot` (0x1b): three doubles, two floats,
    /// then the on-ground flag.
    fn move_pos_rot(x: f64, y: f64, z: f64, yaw: f32, pitch: f32, ground: bool) -> Vec<u8> {
        let mut b = Vec::with_capacity(33);
        for v in [x, y, z] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        for v in [yaw, pitch] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        b.push(u8::from(ground));
        b
    }

    /// Drive one Play frame through the real handler with a fresh
    /// per-connection session context.
    fn dispatch_frame(me: &Arc<Client>, pid: i64, body: &[u8]) -> PlayPacketControl {
        let now = Instant::now();
        let mut retry_chunks = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut keepalive_sent_at = None;
        // The session loop hands the handler the connection's own view
        // distance, so the test does the same.
        let mut view = *me.view.lock().unwrap_or_else(|e| e.into_inner());
        let mut held_slot = 0i16;
        let mut chat_throttle = connection_limits::ChatThrottle::new(now);
        let mut move_guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me,
            retry_chunks: &mut retry_chunks,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut keepalive_sent_at,
            view: &mut view,
            held_slot: &mut held_slot,
            chat_throttle: &mut chat_throttle,
            move_guard: &mut move_guard,
        };
        match pid {
            0x00 => play_c2s_teleport_confirm(&mut cx, body),
            0x1a | 0x1b => play_c2s_player_movement(&mut cx, pid, body),
            0x1e => play_c2s_move_vehicle(&mut cx, body),
            other => panic!("unscripted frame 0x{other:x}"),
        }
    }

    /// Everything the server has written to the peer so far. The short read
    /// timeout makes "nothing was sent" a cheap assertion.
    fn drain_frames(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut pending = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = peer.read(&mut buf) {
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n]);
        }
        let mut out = Vec::new();
        let mut s = &pending[..];
        while !s.is_empty() {
            let Some(len) = read_varint(&mut s) else { break };
            let Ok(len) = usize::try_from(len) else {
                break;
            };
            if s.len() < len {
                break;
            }
            let mut frame = &s[..len];
            s = &s[len..];
            if let Some(id) = read_varint(&mut frame) {
                out.push((id, frame.to_vec()));
            }
        }
        out
    }

    /// `ClientboundPlayerPositionPacket`: three doubles, two floats, the
    /// relative-flags byte, then the VarInt teleport id.
    #[allow(clippy::type_complexity)]
    fn decode_player_position(body: &[u8]) -> Option<((f64, f64, f64), (f32, f32), u8, i64)> {
        let mut s = body;
        let mut d = [0f64; 3];
        for v in &mut d {
            *v = f64::from_be_bytes(s.get(..8)?.try_into().ok()?);
            s = &s[8..];
        }
        let mut f = [0f32; 2];
        for v in &mut f {
            *v = f32::from_be_bytes(s.get(..4)?.try_into().ok()?);
            s = &s[4..];
        }
        let relatives = *s.first()?;
        s = &s[1..];
        let id = read_varint(&mut s)?;
        s.is_empty().then_some(((d[0], d[1], d[2]), (f[0], f[1]), relatives, id))
    }

    /// The translation key inside a Disconnect (0x1d) reason component.
    fn disconnect_key(body: &[u8]) -> Option<String> {
        let mut s = body;
        let tag = crate::nbt::read_network_nbt(&mut s).ok()?;
        tag.get("translate")
            .and_then(nbt::Tag::string)
            .and_then(|k| k.to_utf8().ok())
    }

    #[test]
    fn p5c_live_teleport_confirm_without_an_awaited_position_disconnects() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `handleAcceptTeleportPacket`: an id that matches `awaitingTeleport`
        // (0 on a fresh connection) with no awaited position behind it is a
        // protocol break, and vanilla answers it with this translation key.
        let (me, mut peer) = loopback_client("TeleportAck", 42410);
        assert!(
            me.teleport
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .movement_allowed(),
            "a fresh connection has no outstanding teleport"
        );
        let mut body = Vec::new();
        write_varint(&mut body, 0);
        assert!(matches!(
            dispatch_frame(&me, 0x00, &body),
            PlayPacketControl::Break
        ));
        let (id, reason) = read_frame(&mut peer).expect("disconnect frame");
        assert_eq!(id, 0x1d, "play Disconnect");
        assert_eq!(
            disconnect_key(&reason),
            Some("multiplayer.disconnect.invalid_player_movement".to_string()),
            "vanilla sends the translation key, not a literal"
        );
    }

    #[test]
    fn p5c_live_an_unconfirmed_teleport_is_resent_after_twenty_ticks() {
                // Writes process-global tick state shared with every live test.
        let _guard = crate::world_guard();
// `updateAwaitingTeleport`: while the client has not confirmed, every
        // movement frame is thrown away, and once more than twenty ticks have
        // passed since the send the same transform goes out again under a
        // fresh id. Without the retry a lost confirm froze the player.
        let (me, mut peer) = loopback_client("TeleportRetry", 42412);
        let saved_tick = TICK.load(Ordering::Relaxed);
        let at = (8.5, 80.0, 8.5);
        let first = {
            let mut sync = me.teleport.lock().unwrap_or_else(|e| e.into_inner());
            let id = sync.begin();
            sync.publish(at, i64::try_from(saved_tick).unwrap_or(i64::MAX));
            id
        };
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (at.0, at.1, at.2, 30.0, -5.0, true);
        let body = move_pos_rot(at.0, at.1, at.2, 30.0, -5.0, true);

        // Inside the window the frame is dropped and nothing goes out.
        TICK.store(saved_tick + 20, Ordering::Relaxed);
        assert!(matches!(
            dispatch_frame(&me, 0x1b, &body),
            PlayPacketControl::Skip
        ));
        assert!(
            drain_frames(&mut peer).is_empty(),
            "no retry inside the twenty-tick window"
        );
        assert!(
            !me.teleport
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .movement_allowed(),
            "a discarded frame never confirms the teleport"
        );

        // Past it, the awaited transform is re-sent with a fresh id.
        TICK.store(saved_tick + 21, Ordering::Relaxed);
        assert!(matches!(
            dispatch_frame(&me, 0x1b, &body),
            PlayPacketControl::Skip
        ));
        let frames = drain_frames(&mut peer);
        let retries: Vec<&(i64, Vec<u8>)> = frames.iter().filter(|(id, _)| *id == 0x40).collect();
        assert_eq!(retries.len(), 1, "exactly one retry frame");
        let (pos, rot, relatives, resent) =
            decode_player_position(&retries[0].1).expect("vanilla player-position layout");
        assert_eq!(pos, at, "the retry targets the awaited position");
        assert_eq!(rot, (30.0, -5.0), "with the player's own rotation");
        assert_eq!(relatives, 0, "no relative flags");
        assert_ne!(resent, i64::from(first), "and a fresh teleport id");
        TICK.store(saved_tick, Ordering::Relaxed);
    }

    #[test]
    fn p5c_live_a_vehicle_frame_with_non_finite_coordinates_disconnects() {
        // `handleMoveVehicle` -> `containsInvalidValues`: a vehicle frame that
        // is not finite is a protocol break with its own translation key.
        let (me, mut peer) = loopback_client("BadVehicle", 42414);
        let mut body = Vec::with_capacity(32);
        for v in [0.5f64, f64::NAN, 0.5] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        for v in [0.0f32, 0.0] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        assert!(matches!(
            dispatch_frame(&me, 0x1e, &body),
            PlayPacketControl::Break
        ));
        let (id, reason) = read_frame(&mut peer).expect("disconnect frame");
        assert_eq!(id, 0x1d, "play Disconnect");
        assert_eq!(
            disconnect_key(&reason),
            Some("multiplayer.disconnect.invalid_vehicle_movement".to_string()),
        );
    }

    #[test]
    fn p5c_live_a_passenger_frame_keeps_the_seat_position() {
        // Vanilla `handleMovePlayer`: a passenger's position is owned by
        // `Entity.positionRider`, so the frame only turns the head — and is
        // never measured against the foot allowance, however far the seat has
        // travelled from where the packet claims to be.
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("VanillaRider", 42413);
        // A one-chunk window whose whole 3x3 ring this client already holds, so
        // the frame's chunk pump finds nothing to stream and the assertion
        // measures the seat rule alone.
        *me.view.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        {
            let mut sent = me.chunks.lock().unwrap_or_else(|e| e.into_inner());
            for cx in -1..=1 {
                for cz in -1..=1 {
                    sent.insert((cx, cz));
                }
            }
        }
        let seat = (8.5, 80.35, 8.5);
        let boat = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.registry
                .register_vehicle(boat, VehicleKind::Boat, [seat.0, 80.0, seat.2]);
            live.registry.mount(boat, me.eid).expect("one free seat");
        }
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (seat.0, seat.1, seat.2, 0.0, 0.0, true);
        let claim = (seat.0 + 3.0, seat.1, seat.2 - 2.0);
        let body = move_pos_rot(claim.0, claim.1, claim.2, 90.0, 12.0, false);
        assert!(matches!(
            dispatch_frame(&me, 0x1b, &body),
            PlayPacketControl::Handled
        ));
        let corrections: Vec<i64> = drain_frames(&mut peer)
            .into_iter()
            .filter(|(id, _)| *id == 0x40)
            .map(|(id, _)| id)
            .collect();
        assert!(
            corrections.is_empty(),
            "a passenger must never be corrected for following its seat"
        );
        assert_eq!(
            *me.pos.lock().unwrap_or_else(|e| e.into_inner()),
            (seat.0, seat.1, seat.2, 90.0, 12.0, true),
            "the seat owns the position; the packet owns the look"
        );
        live_mount_forget(me.eid);
    }

    #[test]
    fn p5c_live_difficulty_op_gate_and_broadcast() {
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("OpCheck", 42002);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());

        // #131: hasPermission(2) — a non-operator is refused before the
        // difficulty ever changes; a level-4 operator is let through.
        assert!(!player_is_admin(&me.name), "default players are not operators");
        OPERATORS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.name.to_ascii_lowercase());
        assert!(player_is_admin(&me.name));
        OPERATORS.lock().unwrap_or_else(|e| e.into_inner()).remove(&me.name.to_ascii_lowercase());

        set_difficulty(0);
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 0);
        let (id, body) = read_frame(&mut peer).expect("0x0b broadcast lands");
        assert_eq!(id, 0x0b);
        assert_eq!(body, vec![0u8, 0u8], "difficulty 0, unlocked");
        set_difficulty(5);
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 0, "out of range refused");
    }

    #[test]
    fn p5c_live_end_and_nether_furnaces_tick() {
        let _guard = world_guard();
        let input = name_to_item("raw_iron").unwrap();
        let coal = name_to_item("coal").unwrap();
        test_region_warm_insert((0, 0));
        furnaces().lock().unwrap_or_else(|e| e.into_inner()).clear();
        for dim in [DimId::Nether, DimId::End] {
            furnaces().lock().unwrap_or_else(|e| e.into_inner()).insert(
                (dim, 0, 70, 0),
                Furnace {
                    input: (input, 1, Vec::new()),
                    fuel: (coal, 1, Vec::new()),
                    output: (0, 0, Vec::new()),
                    burn_left: 0,
                    lit_duration: 0,
                    cook_total: 0,
                    progress: 0,
                    dirty: false,
                    xp: 0.0,
                    recipe_cache: CachedLookup::default(),
                    fuel_cache: CachedLookup::default(),
                },
            );
            wake_furnace_at(dim, 0, 70, 0);
        }
        furnace_tick();
        let guard = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        for dim in [DimId::Nether, DimId::End] {
            let furnace = guard
                .get(&(dim, 0, 70, 0))
                .unwrap_or_else(|| panic!("{dim:?} furnace must keep its key"));
            assert_eq!(furnace.progress, 1, "{dim:?} furnace must tick");
        }
        drop(guard);
        furnaces().lock().unwrap_or_else(|e| e.into_inner()).clear();
        furnace_due_queue()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        test_region_warm_remove(&(0, 0));
    }

    impl AdventureTarget {
        fn state_only(state: u32) -> Self {
            Self { state, pos: None }
        }
    }

    #[test]
    fn p5c_live_adventure_can_break_and_place_on_predicates() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        if reg.name_of(stone) != "minecraft:stone" || reg.name_of(dirt) != "minecraft:dirt" {
            return;
        }
        let stone_id = reg.block_id_of(stone).unwrap();
        // predicates = 1 entry: holder-set { stone }, no properties, no NBT.
        let mut data = Vec::new();
        write_varint(&mut data, 1);
        data.push(1); // blocks present
        write_varint(&mut data, 1);
        write_varint(&mut data, i64::from(stone_id));
        data.push(0); // no property matchers
        data.push(0); // no NBT
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![
            (COMP_CAN_BREAK, data.clone()),
            (COMP_CAN_PLACE_ON, data),
        ]);
        assert!(adventure_stack_allows(
            reg,
            AdventureTarget::state_only(stone),
            &held,
            COMP_CAN_BREAK
        ));
        assert!(!adventure_stack_allows(
            reg,
            AdventureTarget::state_only(dirt),
            &held,
            COMP_CAN_BREAK
        ));
        assert!(adventure_stack_allows(
            reg,
            AdventureTarget::state_only(stone),
            &held,
            COMP_CAN_PLACE_ON
        ));
        assert!(!adventure_stack_allows(
            reg,
            AdventureTarget::state_only(dirt),
            &held,
            COMP_CAN_PLACE_ON
        ));

        // A stack without the component allows nothing; one unconstrained
        // predicate allows every block.
        let bare: Stack = (held.0, 1, Vec::new());
        assert!(!adventure_stack_allows(
            reg,
            AdventureTarget::state_only(stone),
            &bare,
            COMP_CAN_BREAK
        ));
        let mut open = Vec::new();
        write_varint(&mut open, 1);
        open.extend_from_slice(&[0, 0, 0]);
        let any: Stack = (held.0, 1, vec![(COMP_CAN_BREAK, open)]);
        assert!(adventure_stack_allows(
            reg,
            AdventureTarget::state_only(stone),
            &any,
            COMP_CAN_BREAK
        ));
        assert!(adventure_stack_allows(
            reg,
            AdventureTarget::state_only(dirt),
            &any,
            COMP_CAN_BREAK
        ));
    }


    /// A `can_break`/`can_place_on` component body with one `BlockPredicate`:
    /// `block_id`, an optional property-matcher list and an optional NBT clause.
    /// Byte order is `AdventureModePredicate`'s own (VarInt predicate count,
    /// then per predicate: holder-set, property matchers, NBT).
    fn adventure_component(
        block_id: i64,
        properties: &[(&str, &str, &str)],
        nbt: Option<&nbt::Tag>,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        write_varint(&mut data, 1); // one predicate
        data.push(1); // holder set present
        write_varint(&mut data, 1);
        write_varint(&mut data, block_id);
        if properties.is_empty() {
            data.push(0);
        } else {
            data.push(1);
            write_varint(&mut data, properties.len() as i64);
            for (name, min, max) in properties {
                write_str(&mut data, name);
                data.push(1); // range arm
                write_str(&mut data, min);
                write_str(&mut data, max);
            }
        }
        match nbt {
            Some(tag) => {
                data.push(1);
                data.extend(nbt::write_network_nbt(tag).expect("compound NBT body"));
            }
            None => data.push(0),
        }
        data
    }

    fn sign_entity_nbt(is_waxed: i8) -> nbt::Tag {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(nbt::NbtString::text("is_waxed"), nbt::Tag::Byte(is_waxed));
        nbt::Tag::Compound(fields)
    }

    /// P1-4: `BlockPredicate.nbt` is tested against the block entity rather
    /// than failing the whole component closed. Pre-fix, a present NBT clause
    /// returned `Err(())`, so a pack whose predicate *matched* was denied.
    #[test]
    fn p1_4_adventure_nbt_clause_matches_the_block_entity() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();

        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let sign = reg.state_of("minecraft:oak_sign", None);
        if reg.name_of(sign) != "minecraft:oak_sign" {
            return;
        }
        let block_id = i64::from(reg.block_id_of(sign).unwrap());
        let mut cells = Cells::new();
        cells.set(6, 100, 0, sign);
        let target = AdventureTarget::at(sign, DimId::Overworld, 6, 100, 0);
        // The same writer `/execute if block … {nbt}` and `/data get block` read.
        let stored = execute_block_data(DimId::Overworld, (6, 100, 0))
            .expect("the sign's block entity has NBT");
        assert!(matches!(stored, nbt::Tag::Compound(_)));

        let matching = adventure_component(block_id, &[], Some(&sign_entity_nbt(0)));
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            matching,
        )]);
        assert!(
            adventure_stack_allows(reg, target, &held, COMP_CAN_BREAK),
            "an NBT clause that matches the block entity must allow the break"
        );

        let mismatched = adventure_component(block_id, &[], Some(&sign_entity_nbt(1)));
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            mismatched,
        )]);
        assert!(
            !adventure_stack_allows(reg, target, &held, COMP_CAN_BREAK),
            "an NBT clause that disagrees with the block entity must deny"
        );

        // No cell to read the block entity from: the clause denies, and the
        // deny is traced instead of vanishing.
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            adventure_component(block_id, &[], Some(&sign_entity_nbt(0))),
        )]);
        assert!(
            !adventure_stack_allows(
                reg,
                AdventureTarget::state_only(sign),
                &held,
                COMP_CAN_BREAK
            ),
            "an NBT clause with no block-entity position must fail closed"
        );
    }

    /// P1-5: a `PropertyMatcher` range compares by the property's declared
    /// order (`EnumProperty` ordinals, `BooleanProperty` false < true), not by
    /// the lexicographic order of the value names. Both arms below invert under
    /// the old string comparison.
    #[test]
    fn p1_5_adventure_property_range_uses_the_declared_order() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();

        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let stairs = reg.state_of("minecraft:oak_stairs", None);
        if reg.name_of(stairs) != "minecraft:oak_stairs" {
            return;
        }
        let block_id = i64::from(reg.block_id_of(stairs).unwrap());
        // `half` is declared `top, bottom`, so `top..bottom` is the whole range
        // and a bottom stair is inside it. "bottom" >= "top" is false.
        let bottom = reg.with_prop(stairs, "half", "bottom");
        let reversed = adventure_component(block_id, &[("half", "top", "bottom")], None);
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            reversed,
        )]);
        assert!(
            adventure_stack_allows(
                reg,
                AdventureTarget::state_only(bottom),
                &held,
                COMP_CAN_BREAK
            ),
            "half=top..bottom covers the declared order, bottom included"
        );

        // `facing` is declared `north, south, west, east`, so `east..west` is
        // empty: east follows west. "east" <= "west" is true.
        let east = reg.with_prop(stairs, "facing", "east");
        let empty = adventure_component(block_id, &[("facing", "east", "west")], None);
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            empty,
        )]);
        assert!(
            !adventure_stack_allows(
                reg,
                AdventureTarget::state_only(east),
                &held,
                COMP_CAN_BREAK
            ),
            "facing=east..west is empty in declaration order"
        );

        // The same range with the declared order (`west..east`) matches west.
        let west = reg.with_prop(stairs, "facing", "west");
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            adventure_component(block_id, &[("facing", "west", "east")], None),
        )]);
        assert!(
            adventure_stack_allows(
                reg,
                AdventureTarget::state_only(west),
                &held,
                COMP_CAN_BREAK
            ),
            "facing=west..east covers west in declaration order"
        );

        // `waterlogged` is a boolean: `false < true` is the value's own order,
        // which the declaration order (`true` first) would invert.
        let dry = reg.with_prop(stairs, "waterlogged", "false");
        let held: Stack = (name_to_item("diamond_pickaxe").unwrap(), 1, vec![(
            COMP_CAN_BREAK,
            adventure_component(block_id, &[("waterlogged", "false", "true")], None),
        )]);
        assert!(
            adventure_stack_allows(reg, AdventureTarget::state_only(dry), &held, COMP_CAN_BREAK),
            "waterlogged=false..true is the whole boolean range"
        );
    }

    #[test]
    fn p5c_live_trapdoor_wooden_toggles_iron_stays_put() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let oak = reg.state_of("minecraft:oak_trapdoor", None);
        let iron = reg.state_of("minecraft:iron_trapdoor", None);
        if reg.name_of(oak) != "minecraft:oak_trapdoor"
            || reg.name_of(iron) != "minecraft:iron_trapdoor"
        {
            return;
        }
        let mut cells = Cells::new();

        cells.set(0, 100, 0, oak);
        let before = reg.get_prop(block_at(0, 100, 0), "open");
        assert!(
            try_toggle_trapdoor(DimId::Overworld, 0, 100, 0),
            "wooden trapdoor must answer a right-click"
        );
        let after = reg.get_prop(block_at(0, 100, 0), "open");
        assert_ne!(before, after, "the open property must flip");
        assert!(try_toggle_trapdoor(DimId::Overworld, 0, 100, 0));
        assert_eq!(reg.get_prop(block_at(0, 100, 0), "open"), before);

        cells.set(4, 100, 0, iron);
        let iron_before = block_at(4, 100, 0);
        assert!(
            !try_toggle_trapdoor(DimId::Overworld, 4, 100, 0),
            "iron trapdoor is redstone-only"
        );
        assert_eq!(block_at(4, 100, 0), iron_before);
    }

    #[test]
    fn p5c_live_light_edits_coalesce_to_one_batch_entry() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let glow = reg.state_of("minecraft:glowstone", None);
        if reg.name_of(glow) != "minecraft:glowstone" {
            return;
        }
        pending_light_edits().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let pos = Position { x: 5, y: 70, z: 5 };
        // Two edits to the same cell inside one tick collapse into a single
        // queued entry carrying the first old and the last new — the drain
        // then feeds ONE edit_batch per dimension.
        note_light_edit(DimId::Overworld, pos, glow, 0);
        note_light_edit(DimId::Overworld, pos, 0, glow);
        let edits = pending_light_edits().lock().unwrap_or_else(|e| e.into_inner());
        let per_dim = edits.get(&DimId::Overworld).expect("queued");
        assert_eq!(per_dim.len(), 1, "same-cell edits coalesce");
        let (old, new) = per_dim.get(&pos).copied().unwrap();
        drop(edits);
        assert_eq!(old, light_properties(reg, glow));
        assert_eq!(new, light_properties(reg, glow));
        pending_light_edits().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    #[test]
    fn p5c_pick_item_suitable_hotbar_slot_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dirt = name_to_item("dirt").unwrap();
        let mut inv = HashMap::new();
        // Held slot itself empty -> stays put.
        assert_eq!(suitable_hotbar_slot(&inv, 3), 3);
        // Occupied held -> next empty scanning forward.
        inv.insert(39i16, (dirt, 1, Vec::new())); // hotbar 3
        assert_eq!(suitable_hotbar_slot(&inv, 3), 4);
        // Scan wraps: held 8 and hotbar 0 taken -> hotbar 1.
        let mut inv = HashMap::new();
        inv.insert(44i16, (dirt, 1, Vec::new()));
        inv.insert(36i16, (dirt, 1, Vec::new()));
        assert_eq!(suitable_hotbar_slot(&inv, 8), 1);
        // Full plain hotbar -> the held slot itself.
        let mut inv = HashMap::new();
        for i in 0..9i16 {
            inv.insert(held_player_menu_slot(i), (dirt, 1, Vec::new()));
        }
        assert_eq!(suitable_hotbar_slot(&inv, 4), 4);
        // Full hotbar with the first candidate enchanted -> first
        // unenchanted slot wins over the held fallback.
        let ench = enchantments_data(&[(17, 3)], true);
        inv.insert(36i16, (dirt, 1, vec![(COMP_ENCHANTMENTS, ench)]));
        assert_eq!(suitable_hotbar_slot(&inv, 0), 1);
        // Every slot enchanted -> held.
        for i in 0..9i16 {
            inv.insert(
                held_player_menu_slot(i),
                (
                    dirt,
                    1,
                    vec![(COMP_ENCHANTMENTS, enchantments_data(&[(17, 3)], true))],
                ),
            );
        }
        assert_eq!(suitable_hotbar_slot(&inv, 0), 0);
    }

    /// `read_frame` assumes one packet per `read()`; TCP coalesces the
    /// back-to-back resyncs `pick_item`/`use_sign_item` emit, so tests that
    /// assert on several frames in a row need a buffered reader.
    struct FrameReader<'a> {
        stream: &'a mut std::net::TcpStream,
        buf: Vec<u8>,
    }
    impl<'a> FrameReader<'a> {
        fn new(stream: &'a mut std::net::TcpStream) -> Self {
            Self {
                stream,
                buf: Vec::new(),
            }
        }
        /// Next `(packet id, body)`; `None` on a 5s read timeout.
        fn next(&mut self) -> Option<(i64, Vec<u8>)> {
            loop {
                if let Some((used, id, body)) = parse_wire_frame(&self.buf) {
                    self.buf.drain(..used);
                    return Some((id, body));
                }
                let mut tmp = [0u8; 8192];
                self.stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .ok()?;
                let n = self.stream.read(&mut tmp).ok()?;
                if n == 0 {
                    return None;
                }
                self.buf.extend_from_slice(&tmp[..n]);
            }
        }
    }
    /// One length-prefixed frame out of `buf`: returns
    /// `(consumed bytes, packet id, body)` when a whole frame is present.
    fn parse_wire_frame(buf: &[u8]) -> Option<(usize, i64, Vec<u8>)> {
        let mut rest = buf;
        let len = usize::try_from(read_varint(&mut rest)?).ok()?;
        if rest.len() < len {
            return None;
        }
        let mut frame = &rest[..len];
        let id = read_varint(&mut frame)?;
        let consumed = buf.len() - rest.len() + len;
        Some((consumed, id, frame.to_vec()))
    }

    /// Decode the stack half of a `-2`-window `0x15` body:
    /// `[0xFE][varint stateId][i16 slot][slot_wire stack]`.
    fn pick_slot_wire(body: &[u8]) -> (i16, Stack) {
        assert_eq!(body[0], 0xFE, "pick-item resync uses the -2 window");
        let mut v = body[2..4].to_vec();
        v.extend_from_slice(&body[4..]);
        slot_read_wire(&v).expect("set-slot body parses")
    }

    #[test]
    fn p5c_live_pick_item_swaps_main_into_hotbar() {
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("PickSwap", 42010);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        let dirt = name_to_item("dirt").unwrap();
        // items index 20 == menu slot 20 (main inventory); hotbar is empty.
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(20, (dirt, 7, Vec::new()));
        let mut held = 0i16;
        pick_item(&me, &mut held, 20);
        assert_eq!(held, 0, "empty hotbar keeps the held slot");
        {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&36), Some(&(dirt, 7, Vec::new())));
            assert!(
                inv.get(&20).is_none_or(|st| st.1 == 0),
                "main slot was swapped out"
            );
        }
        let mut fr = FrameReader::new(&mut peer);
        let (id1, b1) = fr.next().expect("hotbar set slot");
        assert_eq!(id1, 0x15);
        let (s1, st1) = pick_slot_wire(&b1);
        assert_eq!(s1, 0, "hotbar resync uses the items index");
        assert_eq!(st1, (dirt, 7, Vec::new()));
        let (id2, b2) = fr.next().expect("main set slot");
        assert_eq!(id2, 0x15);
        let (s2, st2) = pick_slot_wire(&b2);
        assert_eq!(s2, 20);
        assert_eq!(st2, (0, 0, Vec::new()));
        let (id3, b3) = fr.next().expect("carried item");
        assert_eq!(id3, 0x53);
        assert_eq!(b3, vec![0u8]);
    }

    #[test]
    fn p5c_live_pick_item_full_hotbar_swaps_held() {
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("PickFull", 42011);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        let dirt = name_to_item("dirt").unwrap();
        let stone = 1;
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            for i in 0..9i16 {
                inv.insert(held_player_menu_slot(i), (dirt, 1, Vec::new()));
            }
            inv.insert(15, (stone, 4, Vec::new()));
        }
        let mut held = 2i16;
        pick_item(&me, &mut held, 15);
        assert_eq!(held, 2, "full plain hotbar falls back to held");
        {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&38), Some(&(stone, 4, Vec::new())));
            assert_eq!(inv.get(&15), Some(&(dirt, 1, Vec::new())));
        }
        let mut fr = FrameReader::new(&mut peer);
        let (id1, b1) = fr.next().expect("hotbar set slot");
        assert_eq!(id1, 0x15);
        let (s1, _) = pick_slot_wire(&b1);
        assert_eq!(s1, 2);
        let (id2, _) = fr.next().expect("main set slot");
        assert_eq!(id2, 0x15);
        let (id3, b3) = fr.next().expect("carried item");
        assert_eq!(id3, 0x53);
        assert_eq!(b3, vec![2u8]);
    }

    #[test]
    fn p5c_live_pick_item_hotbar_select_and_fail_closed() {
        let _guard = world_guard();
        let (me, mut peer) = loopback_client("PickHot", 42012);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        let mut held = 1i16;
        pick_item(&me, &mut held, 6);
        assert_eq!(held, 6);
        assert_eq!(*me.held.lock().unwrap_or_else(|e| e.into_inner()), 6);
        let mut fr = FrameReader::new(&mut peer);
        let (id, body) = fr.next().expect("carried item only");
        assert_eq!(id, 0x53);
        assert_eq!(body, vec![6u8]);
        // Out-of-range and malformed slots are dropped before any mutation.
        for bad in [-1i64, 36, 100, i64::MAX] {
            pick_item(&me, &mut held, bad);
        }
        assert_eq!(held, 6);
        assert!(me.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert!(fr.next().is_none(), "no resync for bad slots");
    }

    /// The anonymous-NBT root of a `0x07` sign block-entity body.
    fn sign_update_tag(body: &[u8]) -> crate::nbt::Tag {
        let mut rest = &body[8..];
        read_varint(&mut rest).expect("block entity type");
        crate::nbt::read_network_nbt(&mut rest).expect("sign nbt")
    }
    fn sign_side<'a>(tag: &'a crate::nbt::Tag, name: &str) -> &'a crate::nbt::Tag {
        tag.get(name).expect("sign side compound")
    }
    fn nbt_str(tag: &crate::nbt::Tag) -> String {
        tag.string()
            .expect("nbt string")
            .to_utf8()
            .expect("utf8")
    }
    fn nbt_byte(tag: &crate::nbt::Tag) -> i8 {
        match tag {
            crate::nbt::Tag::Byte(v) => *v,
            other => panic!("expected byte, got {other:?}"),
        }
    }

    fn assert_sign_slot(fr: &mut FrameReader<'_>, slot: i16, expected: &Stack) {
        let (id, body) = fr.next().expect("sign hand slot resync");
        assert_eq!(id, 0x15);
        let mut payload = body.as_slice();
        assert_eq!(payload[0], 0, "player inventory window");
        payload = &payload[1..];
        assert!(read_varint(&mut payload).expect("inventory state id") > 0);
        assert_eq!(slot_read_wire(payload), Some((slot, expected.clone())));
    }

    #[test]
    fn p5c_live_sign_dye_glow_ink_wax_and_waxed_edit() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let sign = reg.state_of("minecraft:oak_sign", None);
        assert!(is_sign_block_state(sign));
        let (sx, sy, sz) = (12, 70, 12);
        set_block_dim(DimId::Overworld, sx, sy, sz, sign);
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (DimId::Overworld, sx, sy, sz, 1),
                ["hi".to_string(), String::new(), String::new(), String::new()],
            );
        let (me, mut peer) = loopback_client("SignDye", 42013);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        // South of the sign -> the front side for rotation=0.
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (12.5, 71.0, 14.5, 0.0, 0.0, true);
        let held_slot = 2;
        let inv_slot = 38;
        let mut fr = FrameReader::new(&mut peer);
        let give = |item, count| {
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(inv_slot, (item, count, Vec::new()));
        };
        let empty = (0, 0, Vec::new());
        // red_dye recolors the faced side and consumes one in survival.
        let red = name_to_item("red_dye").unwrap();
        give(red, 2);
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 1));
        let remaining = (red, 1, Vec::new());
        assert_eq!(
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&inv_slot),
            Some(&remaining)
        );
        assert_sign_slot(&mut fr, inv_slot, &remaining);
        assert_eq!(sign_meta_at(DimId::Overworld, sx, sy, sz).front.color, "red");
        let (id, body) = fr.next().expect("0x07 after dye");
        assert_eq!(id, 0x07);
        let tag = sign_update_tag(&body);
        let front = sign_side(&tag, "front_text");
        assert_eq!(nbt_str(front.get("color").unwrap()), "red");
        assert_eq!(nbt_byte(front.get("has_glowing_text").unwrap()), 0);
        assert_eq!(nbt_byte(tag.get("is_waxed").unwrap()), 0);
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x05));

        // glow_ink_sac toggles glow on; ink_sac toggles it back off.
        give(942, 1);
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 2));
        assert_sign_slot(&mut fr, inv_slot, &empty);
        assert!(sign_meta_at(DimId::Overworld, sx, sy, sz).front.has_glowing_text);
        let (id, body) = fr.next().expect("0x07 after glow ink");
        assert_eq!(id, 0x07);
        let tag = sign_update_tag(&body);
        assert_eq!(
            nbt_byte(sign_side(&tag, "front_text").get("has_glowing_text").unwrap()),
            1
        );
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x05));

        give(941, 1);
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 3));
        assert_sign_slot(&mut fr, inv_slot, &empty);
        assert!(!sign_meta_at(DimId::Overworld, sx, sy, sz).front.has_glowing_text);
        let (id, body) = fr.next().expect("0x07 after ink sac");
        assert_eq!(id, 0x07);
        let tag = sign_update_tag(&body);
        assert_eq!(
            nbt_byte(sign_side(&tag, "front_text").get("has_glowing_text").unwrap()),
            0
        );
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x05));

        // Re-apply glow, then honeycomb waxes the whole sign.
        give(942, 1);
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 4));
        assert_sign_slot(&mut fr, inv_slot, &empty);
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x07));
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x05));
        give(1221, 1);
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 5));
        assert_sign_slot(&mut fr, inv_slot, &empty);
        assert!(!me.inv.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&inv_slot));
        assert!(sign_meta_at(DimId::Overworld, sx, sy, sz).is_waxed);
        let (id, body) = fr.next().expect("0x07 after wax");
        assert_eq!(id, 0x07);
        let tag = sign_update_tag(&body);
        assert_eq!(nbt_byte(tag.get("is_waxed").unwrap()), 1);
        assert_eq!(fr.next().map(|(id, _)| id), Some(0x05));

        // Waxed: any item is consumed as the interact-fail no-op — sound and
        // ack, never a 0x07 and never the editor.
        give(955, 1); // blue_dye
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, held_slot, 6));
        let (id1, _) = fr.next().expect("waxed sound");
        assert_eq!(id1, 0x68);
        let (id2, _) = fr.next().expect("waxed ack");
        assert_eq!(id2, 0x05);
        // The gate the 0x35 handler applies before storing edits.
        assert!(sign_meta_at(DimId::Overworld, sx, sy, sz).is_waxed);

        // Cleanup: no sign state may leak into other tests.
        set_block_dim(DimId::Overworld, sx, sy, sz, 0);
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz, 1));
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz));
    }

    #[test]
    fn p5c_sign_item_noop_cases_fall_through() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let sign = reg.state_of("minecraft:oak_sign", None);
        if !is_sign_block_state(sign) {
            return;
        }
        let (sx, sy, sz) = (12, 70, 13);
        set_block_dim(DimId::Overworld, sx, sy, sz, sign);
        // No text on either side: dye and ink sacs cannot apply (vanilla
        // canApplyToSign needs a message) -> editor path, returns false.
        let (me, _peer) = loopback_client("SignEmpty", 42014);
        let _cleanup = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (12.5, 71.0, 15.5, 0.0, 0.0, true);
        let red = name_to_item("red_dye").unwrap();
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (red, 1, Vec::new()));
        assert!(!use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 1));
        // A non-applicator item also falls through.
        let dirt = name_to_item("dirt").unwrap();
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (dirt, 1, Vec::new()));
        assert!(!use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 2));
        // With text present, re-dyeing the same color is a no-op -> false.
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (DimId::Overworld, sx, sy, sz, 1),
                ["hi".to_string(), String::new(), String::new(), String::new()],
            );
        let red = name_to_item("red_dye").unwrap();
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (red, 1, Vec::new()));
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 3));
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (red, 1, Vec::new()));
        assert!(!use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 4));
        set_block_dim(DimId::Overworld, sx, sy, sz, 0);
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz, 1));
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz));
    }

    /// One `SignText` side in the shape `sign_entity_pkt` writes it: four JSON
    /// component strings plus the dye and glow fields, so a test payload and the
    /// wire body are the same encoding.
    fn sign_payload_side(lines: [&str; 4], color: &str, glow: bool) -> Tag {
        block_entity_compound([
            ("color", block_entity_string(color)),
            ("has_glowing_text", Tag::Byte(i8::from(glow))),
            (
                "messages",
                block_entity_list(
                    8,
                    lines
                        .iter()
                        .map(|line| block_entity_string(&json_text(line)))
                        .collect(),
                ),
            ),
        ])
    }

    /// Restores the cells, the sign text and the sign meta one placement touches,
    /// so a failing assertion cannot leak sign state into another test.
    struct SignPlaceScratch {
        dim: DimId,
        cells: Vec<((i32, i32, i32), u32)>,
        signs: Vec<SignKey>,
        meta: Vec<(i32, i32, i32)>,
    }

    impl SignPlaceScratch {
        fn new(dim: DimId) -> Self {
            Self {
                dim,
                cells: Vec::new(),
                signs: Vec::new(),
                meta: Vec::new(),
            }
        }

        fn cell(&mut self, pos: (i32, i32, i32)) {
            self.cells
                .push((pos, block_at_dim(self.dim, pos.0, pos.1, pos.2)));
        }

        fn sign(&mut self, pos: (i32, i32, i32)) {
            for side in [0u8, 1] {
                self.signs.push((self.dim, pos.0, pos.1, pos.2, side));
            }
            self.meta.push(pos);
        }
    }

    impl std::ops::Drop for SignPlaceScratch {
        fn drop(&mut self) {
            for &(pos, state) in self.cells.iter().rev() {
                set_block_dim(self.dim, pos.0, pos.1, pos.2, state);
            }
            {
                let mut store = signs().lock().unwrap_or_else(|e| e.into_inner());
                for key in &self.signs {
                    store.remove(key);
                }
            }
            {
                let mut store = sign_meta().lock().unwrap_or_else(|e| e.into_inner());
                for pos in &self.meta {
                    store.remove(&(self.dim, pos.0, pos.1, pos.2));
                }
            }
        }
    }

    /// `SignItem` is a `BlockItem`: vanilla places through `BlockItem.place`, whose
    /// `updateCustomBlockEntityTag` half applies the stack's
    /// `minecraft:block_entity_data` to the new block entity — that is how a
    /// ctrl-picked or `/give`d signed sign keeps its text. The sign arm wrote the
    /// blockstate and returned before any component applicator, so the text died
    /// with the item.
    #[test]
    fn p5c_placed_sign_keeps_its_block_entity_data_text() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        if crate::block_registry::block_entity_facts().is_none() {
            return;
        }
        let dim = DimId::Overworld;
        let floor = (0, 70, 1);
        let target = (0, 71, 1);
        let mut scratch = SignPlaceScratch::new(dim);
        scratch.cell(floor);
        scratch.cell(target);
        scratch.sign(target);
        set_block_dim(
            dim,
            floor.0,
            floor.1,
            floor.2,
            name_to_state("stone").expect("stone state"),
        );
        set_block_dim(dim, target.0, target.1, target.2, 0);
        let tag = block_entity_compound([
            ("id", block_entity_string("minecraft:sign")),
            (
                "front_text",
                sign_payload_side(["Front", "", "", ""], "red", true),
            ),
            (
                "back_text",
                sign_payload_side(["", "Back", "", ""], "blue", false),
            ),
            ("is_waxed", Tag::Byte(1)),
        ]);
        let payload = crate::nbt::write_network_nbt(&tag).expect("network NBT");
        let item = name_to_item("oak_sign").expect("oak_sign item");
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            held_player_menu_slot(0),
            (item, 1, vec![(COMP_BLOCK_ENTITY_DATA, payload)]),
        );
        super::mod_lifecycle_wire_tests::use_on(&me, 0, floor, 1);
        let reg = crate::block_registry::breg().expect("registry");
        assert_eq!(
            reg.name_of(block_at_dim(dim, target.0, target.1, target.2)),
            "minecraft:oak_sign",
            "the sign arm must still place the block"
        );
        let (front, back) = sign_lines_at(dim, target.0, target.1, target.2);
        assert_eq!(front[0], "Front");
        assert_eq!(back[1], "Back", "the back side keeps its own line");
        assert!(front[1..].iter().all(|line| line.is_empty()));
        assert!(back[..1]
            .iter()
            .chain(&back[2..])
            .all(|line| line.is_empty()));
        let meta = sign_meta_at(dim, target.0, target.1, target.2);
        assert_eq!(meta.front.color, "red");
        assert!(meta.front.has_glowing_text);
        assert_eq!(meta.back.color, "blue");
        assert!(!meta.back.has_glowing_text);
        assert!(meta.is_waxed, "is_waxed must ride along with the text");
        // The `0x07` body a client renders from carries the same text.
        let pkt = sign_entity_pkt(dim, target.0, target.1, target.2);
        let update = sign_update_tag(&pkt);
        let messages = block_entity_entries(sign_side(&update, "front_text"), "messages");
        assert_eq!(nbt_str(&messages[0]), json_text("Front"));
        assert_eq!(
            nbt_byte(
                sign_side(&update, "back_text")
                    .get("has_glowing_text")
                    .expect("glow flag")
            ),
            0
        );
    }

    /// The generic payload seam the placement applicator, the chunk-load re-home
    /// and the structure/mod block-entity restore all share —
    /// `restore_live_block_entity` — must route a sign payload to `signs()`. A sign
    /// owns no `LiveBlockEntity` variant, so the family check answered `false` and
    /// dropped the text. (`/setblock`'s NBT attach and `/data merge block` gate on
    /// `live_block_entity_id`/`live_block_entity_snapshot` before they ever reach
    /// this seam, so a sign still has no payload source on those two commands.)
    #[test]
    fn p5c_sign_block_entity_payload_restores_through_the_generic_seam() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        if crate::block_registry::block_entity_facts().is_none() {
            return;
        }
        let reg = crate::block_registry::breg().expect("registry");
        let dim = DimId::Overworld;
        let pos = (24, 70, 24);
        let key = (dim, pos.0, pos.1, pos.2);
        let mut scratch = SignPlaceScratch::new(dim);
        scratch.cell(pos);
        scratch.sign(pos);
        set_block_dim(
            dim,
            pos.0,
            pos.1,
            pos.2,
            reg.state_of("minecraft:oak_sign", None),
        );
        let tag = block_entity_compound([
            ("id", block_entity_string("minecraft:sign")),
            (
                "front_text",
                sign_payload_side(["Seam", "", "", ""], "black", false),
            ),
        ]);
        assert!(
            restore_live_block_entity(key, &tag),
            "a sign payload must apply, not fall through the family check"
        );
        assert_eq!(sign_lines_at(dim, pos.0, pos.1, pos.2).0[0], "Seam");
        // Vanilla `BlockEntityType.isValid` is per block entity type: a
        // hanging-sign payload may not render on a standing sign.
        let wrong = block_entity_compound([
            ("id", block_entity_string("minecraft:hanging_sign")),
            (
                "front_text",
                sign_payload_side(["Wrong", "", "", ""], "red", true),
            ),
        ]);
        assert!(!restore_live_block_entity(key, &wrong));
        assert_eq!(
            sign_lines_at(dim, pos.0, pos.1, pos.2).0[0],
            "Seam",
            "a refused payload must not touch the stored text"
        );
        // A payload that clears a side clears it, and leaves no empty record for
        // the save to persist.
        let cleared = block_entity_compound([
            ("id", block_entity_string("minecraft:sign")),
            (
                "front_text",
                sign_payload_side(["", "", "", ""], "black", false),
            ),
        ]);
        assert!(restore_live_block_entity(key, &cleared));
        assert!(sign_lines_at(dim, pos.0, pos.1, pos.2)
            .0
            .iter()
            .all(|line| line.is_empty()));
        assert!(!signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(dim, pos.0, pos.1, pos.2, 1)));
    }

    #[test]
    fn sign_applicators_respect_adventure_spectator_and_creative_modes() {
        let _guard = world_guard();
        let (sx, sy, sz) = (18, 72, 18);
        // Standing oak_sign rotation=0 state id is 4302 (inside 4302..=4589).
        set_block_dim(DimId::Overworld, sx, sy, sz, 4302);
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (DimId::Overworld, sx, sy, sz, 1),
                ["hi".to_string(), String::new(), String::new(), String::new()],
            );
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz));
        let (me, mut peer) = loopback_client("sign_gm_check", 920_101);
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (18.5, 72.0, 20.5, 0.0, 0.0, true);

        // Set each applicator up to change the sign if the mode guard is removed.
        let red = name_to_item("red_dye").expect("red dye");
        for gm in [2u8, 3u8] {
            *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = gm;
            for item in [red, 942, 941, 1221] {
                let glowing = item == 941;
                sign_meta_update(DimId::Overworld, sx, sy, sz, |meta| {
                    meta.front.has_glowing_text = glowing;
                });
                me.inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(36, (item, 3, Vec::new()));
                assert!(
                    !use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 1),
                    "gm={gm} must not apply item {item} to sign"
                );
                assert_eq!(
                    me.inv
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&36)
                        .map(|&(id, count, _)| (id, count)),
                    Some((item, 3))
                );
                let meta = sign_meta_at(DimId::Overworld, sx, sy, sz);
                assert_eq!(meta.front.color, "black");
                assert_eq!(meta.front.has_glowing_text, glowing);
                assert!(!meta.is_waxed);
            }
        }

        // Creative (gm=1) applies honeycomb without consuming the stack.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (1221, 2, Vec::new()));
        assert!(use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 2));
        assert!(sign_meta_at(DimId::Overworld, sx, sy, sz).is_waxed);
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .map(|&(id, count, _)| (id, count)),
            Some((1221, 2))
        );
        assert_eq!(FrameReader::new(&mut peer).next(), Some((0x05, ack(2))));

        // Spectator (gm=3) cannot even trigger the waxed-sign fail interaction.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        assert!(!use_sign_item(&me, DimId::Overworld, sx, sy, sz, 0, 3));

        set_block_dim(DimId::Overworld, sx, sy, sz, 0);
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz, 1));
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(DimId::Overworld, sx, sy, sz));
    }

    /// A `custom_name` component payload: an NBT string of `len` bytes.
    fn creative_name_payload(len: usize) -> Vec<u8> {
        let mut payload = vec![8u8]; // NBT string tag
        payload.extend_from_slice(&(len as u16).to_be_bytes());
        payload.extend(std::iter::repeat_n(b'a', len));
        payload
    }

    /// A `0x32`-shaped wire body: stack `count=1 item=stone` carrying
    /// `components` `(type, payload)` pairs as added components.
    fn creative_wire(slot: i16, components: &[(i64, Vec<u8>)]) -> Vec<u8> {
        let mut wire = slot.to_be_bytes().to_vec();
        write_varint(&mut wire, 1); // count
        write_varint(&mut wire, 1); // item: stone
        write_varint(&mut wire, components.len() as i64);
        write_varint(&mut wire, 0); // removed components
        for (ty, payload) in components {
            write_varint(&mut wire, *ty);
            wire.extend_from_slice(payload);
        }
        wire
    }

    #[test]
    fn p5c_creative_slot_component_bomb_guard() {
        // >8 KiB of component payload parses fine structurally but must be
        // refused before it can be stored or re-broadcast.
        let wire = creative_wire(5, &[(5, creative_name_payload(9000))]);
        let (slot, st) = slot_read_wire(&wire).expect("oversized stack still parses");
        assert_eq!(slot, 5);
        assert!(slot_component_wire_bytes(&st) > SLOT_COMPONENT_WIRE_LIMIT);
        assert!(!creative_slot_acceptable(&st));
        // The bound is on the summed payloads: two ~5 KiB components also
        // exceed it even though each alone would pass.
        let wire = creative_wire(
            5,
            &[(5, creative_name_payload(5000)), (5, creative_name_payload(5000))],
        );
        let (_, st) = slot_read_wire(&wire).expect("two-component stack parses");
        assert!(!creative_slot_acceptable(&st));
        // Valid components round-trip byte-identically through the slot wire.
        let wire = creative_wire(5, &[(5, creative_name_payload(100))]);
        let (_, st) = slot_read_wire(&wire).expect("valid stack parses");
        assert!(creative_slot_acceptable(&st));
        let mut back = 5i16.to_be_bytes().to_vec();
        back.extend_from_slice(&slot_wire(&st));
        let (_, rt) = slot_read_wire(&back).expect("roundtrip parses");
        assert_eq!(rt, st, "component payload bytes are preserved");
    }
    // ---------- Lane W1: proofs the built evaluators run through the live loop ----------

    /// Protocol-767 C2S `0x06` body: string, timestamp, salt, optional
    /// signature, last-seen count and the three-byte acknowledged bit set.
    fn w1_chat_body(message: &str, signed: bool) -> Vec<u8> {
        let mut b = Vec::new();
        write_str(&mut b, message);
        b.extend_from_slice(&1i64.to_be_bytes());
        b.extend_from_slice(&2i64.to_be_bytes());
        if signed {
            b.push(1);
            b.extend_from_slice(&[7u8; 256]);
        } else {
            b.push(0);
        }
        write_varint(&mut b, 0i64);
        b.extend_from_slice(&[0u8; 3]);
        b
    }

    #[test]
    fn w1_live_wire_signed_chat_relays_0x39_and_unsigned_as_disguised() {
        let _guard = world_guard();
        let (sender, _sender_peer) = loopback_client("w1sender", 0x7101);
        let (recv, mut recv_peer) = loopback_client("w1recv", 0x7102);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(sender.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(recv.clone());
        let _c1 = LiveCleanup {
            eid: sender.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let _c2 = LiveCleanup {
            eid: recv.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let mut throttle = connection_limits::ChatThrottle::new(Instant::now());
        // A signed envelope relays as protocol-767 Player Chat; the wire
        // client only sees the packet id, which pins the `0x39` path.
        live_chat_message(&sender, &w1_chat_body("w1 signed", true), &mut throttle)
            .expect("signed envelope must pass admission");
        let (id, _) = read_frame(&mut recv_peer).expect("receiver must get a chat frame");
        assert_eq!(id, S2C_PLAYER_CHAT_767, "signed chat must relay as 0x39");
        // Offline mode allows the unsigned envelope through; it relays as the
        // protocol-767 `0x1e` Disguised Chat, which carries no signature state
        // and so needs no session on the receiving side.
        live_chat_message(&sender, &w1_chat_body("w1 plain", false), &mut throttle)
            .expect("unsigned offline envelope must pass admission");
        let (id, _) = read_frame(&mut recv_peer).expect("receiver must get a chat frame");
        assert_eq!(id, 0x1e, "unsigned chat relays as 0x1e");
    }

    #[test]
    fn w1_slash_chat_message_is_relayed_as_chat() {
        let _guard = world_guard();
        let (sender, _sender_peer) = loopback_client("slash_sender", 0x7191);
        let (receiver, mut receiver_peer) = loopback_client("slash_receiver", 0x7192);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(sender.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(receiver.clone());
        let _sender_cleanup = LiveCleanup {
            eid: sender.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let _receiver_cleanup = LiveCleanup {
            eid: receiver.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let mut throttle = connection_limits::ChatThrottle::new(Instant::now());
        live_chat_message(&sender, &w1_chat_body("/not_a_command", false), &mut throttle)
            .expect("slash-prefixed chat must pass admission");
        let (id, body) = read_frame(&mut receiver_peer).expect("receiver must get a chat frame");
        assert_eq!(id, 0x1e, "slash-prefixed text must be disguised chat for a session-less recipient");
        assert!(body.windows(b"/not_a_command".len()).any(|part| part == b"/not_a_command"));
    }

    #[test]
    fn w1_live_wire_vehicle_tick_moves_railed_and_ridden() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (me, _peer) = loopback_client("w1rider", 0x7201);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let _clean = LiveCleanup {
            eid: me.eid,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        let mut cells = Cells::new();

        // A minecart on a powered rail: the `vehicles` game_tick phase must
        // run the wm_minecart evaluators against its live state.
        let rail = reg.with_prop(
            reg.with_prop(
                reg.state_of("minecraft:powered_rail", None),
                "powered",
                "true",
            ),
            "shape",
            "east_west",
        );
        cells.set(2, 64, 8, rail);
        cells.set(3, 64, 8, reg.state_of("minecraft:stone", None));
        assert!(insert_live_mob(
            69,
            DimId::Overworld,
            (2.5, 64.0, 8.5, 0.0, 0.0),
            6.0,
            None
        ));
        let cart_eid = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        w1_vehicle_phys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cart_eid, W1VehiclePhys {
                vel: [0.1, 0.0, 0.0],
                ..W1VehiclePhys::default()
            });

        // A boat afloat with a mounted, paddling driver.
        cells.set(6, 64, 8, reg.state_of("minecraft:water", None));
        assert!(insert_live_mob(
            10,
            DimId::Overworld,
            (6.5, 64.6, 8.5, 0.0, 0.0),
            6.0,
            None
        ));
        let boat_eid = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        assert!(try_mount_vehicle(&me, boat_eid, held_player_menu_slot(0)));
        {
            let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            live.paddling.insert(
                boat_eid,
                PaddleBoatPacket {
                    left: true,
                    right: true,
                },
            );
            live.steering.insert(
                boat_eid,
                PlayerInputPacket {
                    sideways: 0.0,
                    forward: 1.0,
                    jump: false,
                    unmount: false,
                },
            );
        }

        game_tick(|name, tick| {
            if matches!(name, "hot_regions" | "vehicles") {
                tick();
            }
        });
        let cart = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == cart_eid)
            .unwrap()
            .clone();
        let cart_pos = *cart.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (cart_pos.0 - 2.5).abs() > 0.001,
            "minecart on a live powered rail must move (pos = {cart_pos:?})"
        );
        assert!(
            w1_vehicle_phys().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&cart_eid),
            "vehicle tick must register physics state for the cart"
        );
        let boat = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == boat_eid)
            .unwrap()
            .clone();
        let boat_pos = *boat.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (boat_pos.0 - 6.5).abs() > 0.001 || (boat_pos.2 - 8.5).abs() > 0.001,
            "paddled boat must move (pos = {boat_pos:?})"
        );
        player_dismount(&me, false);
        remove_live_mob(cart_eid);
        remove_live_mob(boat_eid);
        live_mount_forget(boat_eid);
        live_mount_forget(cart_eid);
    }

    #[test]
    fn w1_live_wire_hostile_mob_ai_dispatches_in_mob_tick() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _clean = LiveCleanup {
            eid: 0x7301,
            difficulty: DIFFICULTY.load(Ordering::Relaxed),
        };
        DIFFICULTY.store(3, Ordering::Relaxed);
        let (me, _peer) = loopback_client("w1prey", 0x7301);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(me.clone());
        let arrows0 = arrows().lock().unwrap_or_else(|e| e.into_inner()).len();

        // One member of every family `MobBehaviorState::for_etype` lacks:
        // pillager 80, phantom 76, evoker 35, guardian 50.
        let before: HashSet<i32> = mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|m| m.eid).collect();
        for (etype, pos) in [
            (80i64, (8.5, 65.0, 0.5, 0.0f32, 0.0f32)),
            (76, (4.5, 72.0, 0.5, 0.0, 0.0)),
            (35, (10.5, 65.0, 0.5, 0.0, 0.0)),
            (50, (-6.5, 65.0, 0.5, 0.0, 0.0)),
        ] {
            assert!(insert_live_mob(etype, DimId::Overworld, pos, 200.0, None));
        }
        let eids: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|m| !before.contains(&m.eid))
            .map(|m| m.eid)
            .collect();
        assert_eq!(eids.len(), 4);
        let phantom_eid = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.etype == 76 && eids.contains(&m.eid))
            .unwrap()
            .eid;

        game_tick(|name, tick| {
            if name == "hot_regions" {
                tick();
            }
        });
        for _ in 0..40 {
            game_tick(|name, tick| {
                if name == "mobs" {
                    tick();
                }
            });
        }

        let states = w1_live_mob_ai().lock().unwrap_or_else(|e| e.into_inner());
        for &eid in &eids {
            assert!(
                states.contains_key(&eid),
                "mob eid {eid} must reach the specialized dispatch"
            );
        }
        drop(states);
        assert!(
            arrows().lock().unwrap_or_else(|e| e.into_inner()).len() > arrows0,
            "pillager must fire a live arrow from inside mob_tick"
        );
        let phantom = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == phantom_eid)
            .unwrap()
            .clone();
        let p = *phantom.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (p.0 - 4.5).abs() > 0.001 || (p.1 - 72.0).abs() > 0.001 || (p.2 - 0.5).abs() > 0.001,
            "phantom behavior must own its live motion (pos = {p:?})"
        );
        for eid in eids {
            w1_live_mob_ai().lock().unwrap_or_else(|e| e.into_inner()).remove(&eid);
            remove_live_mob(eid);
        }
    }

