// SPDX-License-Identifier: LGPL-3.0-or-later
use crate::*;

pub(super) use std::net::{Shutdown, TcpListener};

pub(super) struct RuntimeSnapshot {
    world: HashMap<DimChunkKey, HashMap<u32, u32>>,
    unified: BlockEntityStore,
    entity_containers: HashMap<EntityContainerKey, SlotMap>,
    drops: Vec<Drop>,
    mobs: MobStore,
    clients: ClientStore,
    forced: HashSet<(i32, i32)>,
    generated: generated_content::Content,
    region: RegionSets,
    world_time: u64,
    difficulty: u8,
    tick_idx: u64,
    rng: u64,
    spawn: (f64, f64, f64, f32),
    special_spawn: SpecialSpawnState,
}

impl RuntimeSnapshot {
    pub(crate) fn take() -> Self {
        // One store per statement: a guard written into the struct literal below would
        // live until the whole snapshot is built, parking every store at once.
        let world = world().take_all();
        let unified = std::mem::take(&mut *unified_block_entities().lock_unpoison());
        let entity_containers = std::mem::take(&mut *entity_containers().lock_unpoison());
        let drops = std::mem::take(&mut *drops().lock_unpoison());
        let mobs = std::mem::take(&mut *mobs().lock_unpoison());
        let clients = std::mem::take(&mut *clients().lock_unpoison());
        let forced = std::mem::take(
            &mut *forceloaded(),
        );
        let generated = std::mem::take(
            &mut *generated_content()
                .lock_unpoison(),
        );
        let region = test_region();
        let world_time = WORLD_TIME.load(Ordering::Relaxed);
        let difficulty = DIFFICULTY.load(Ordering::Relaxed);
        let tick_idx = TICK_IDX.load(Ordering::Relaxed);
        let rng = world_rng::saved_state();
        let spawn = *WORLD_SPAWN.lock_unpoison();
        let special_spawn = {
            let mut state = special_spawn_state()
                .lock_unpoison();
            let saved = std::mem::take(&mut *state);
            // `SpecialSpawnState::default()` leaves every timer at 0, so
            // the first `villager_raid` tick drains `trader_spawn_delay`
            // straight into a wandering-trader attempt. Park the
            // process-global timers out of reach for the snapshot's
            // lifetime; `drop` restores the saved state.
            state.trader_tick_delay = u32::MAX;
            state.trader_spawn_delay = u32::MAX;
            state.patrol_next = u64::MAX;
            state.insomnia_next = u64::MAX;
            saved
        };
        Self {
            world,
            unified,
            entity_containers,
            drops,
            mobs,
            clients,
            forced,
            generated,
            region,
            world_time,
            difficulty,
            tick_idx,
            rng,
            spawn,
            special_spawn,
        }
    }
}

impl std::ops::Drop for RuntimeSnapshot {
    fn drop(&mut self) {
        world().restore_all(std::mem::take(&mut self.world));
        *unified_block_entities().lock_unpoison() = std::mem::take(&mut self.unified);
        *entity_containers().lock_unpoison() = std::mem::take(&mut self.entity_containers);
        *drops().lock_unpoison() = std::mem::take(&mut self.drops);
        *mobs().lock_unpoison() = std::mem::take(&mut self.mobs);
        *clients().lock_unpoison() =
            std::mem::take(&mut self.clients);
        *forceloaded() =
            std::mem::take(&mut self.forced);
        *generated_content()
            .lock_unpoison() = std::mem::take(&mut self.generated);
        set_test_region(self.region.0.clone(), self.region.1.clone());
        WORLD_TIME.store(self.world_time, Ordering::Relaxed);
        DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
        TICK_IDX.store(self.tick_idx, Ordering::Relaxed);
        world_rng::restore(self.rng);
        *WORLD_SPAWN.lock_unpoison() = self.spawn;
        *special_spawn_state()
            .lock_unpoison() = std::mem::take(&mut self.special_spawn);
    }
}

pub(super) fn read_server_packet(s: &mut TcpStream, deadline: Instant) -> Option<(i64, Vec<u8>)> {
    let mut len = 0u64;
    let mut done = false;
    for i in 0..5 {
        let mut b = [0u8; 1];
        read_before(s, &mut b, deadline)?;
        len |= ((b[0] & 0x7f) as u64) << (7 * i);
        if b[0] & 0x80 == 0 {
            done = true;
            break;
        }
    }
    if !done || len == 0 || len > 16 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0u8; len as usize];
    read_before(s, &mut body, deadline)?;
    let mut sl = &body[..];
    let id = read_varint(&mut sl)?;
    Some((id, sl.to_vec()))
}

pub(super) fn connect_play_client(
    name: &str,
    uuid: [u8; 16],
) -> (TcpStream, std::thread::JoinHandle<()>, Arc<Client>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = std::thread::spawn(move || {
        let (srv, _) = listener.accept().unwrap();
        handle(srv);
    });
    let mut cli = TcpStream::connect(addr).unwrap();
    cli.set_nodelay(true).ok();
    cli.set_read_timeout(Some(Duration::from_secs(15))).unwrap();

    // Handshake -> Login
    let mut hs = Vec::new();
    write_varint(&mut hs, 767);
    write_str(&mut hs, "127.0.0.1");
    hs.extend_from_slice(&25565u16.to_be_bytes());
    write_varint(&mut hs, 2);
    send_packet(&mut cli, 0x00, hs).unwrap();

    // Login Start
    let mut login = Vec::new();
    write_str(&mut login, name);
    login.extend_from_slice(&uuid);
    send_packet(&mut cli, 0x00, login).unwrap();

    // Read until Login Success (0x02)
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (pid, _) = read_server_packet(&mut cli, deadline).expect("login success");
        if pid == 0x02 {
            break;
        }
    }
    send_packet(&mut cli, 0x03, vec![]).unwrap(); // Login Acknowledged

    // Config: send ClientInformation with view=2 so chunk streaming stays small,
    // then answer Select Known Packs (0x0e) and Finish Configuration (0x03).
    let mut ci = Vec::new();
    write_str(&mut ci, "en_us");
    ci.push(2); // view distance
    write_varint(&mut ci, 0); // chat mode
    ci.push(1); // chat colors
    ci.push(0x7f); // skin parts
    write_varint(&mut ci, 1); // main hand
    ci.push(0); // text filtering
    ci.push(1); // server listings
    send_packet(&mut cli, 0x00, ci).unwrap();

    loop {
        let (pid, _) = read_server_packet(&mut cli, deadline).expect("config packets");
        if pid == 0x0e {
            let mut kp = Vec::new();
            write_varint(&mut kp, 0);
            send_packet(&mut cli, 0x07, kp).unwrap();
        } else if pid == 0x03 {
            send_packet(&mut cli, 0x03, vec![]).unwrap();
            break;
        }
    }

    // Play: wait until Synchronize Player Position (0x40), then wait briefly until handle() pushes Client.
    loop {
        let (pid, body) =
            read_server_packet(&mut cli, deadline).expect("play initial position");
        if pid == 0x40 {
            send_packet(&mut cli, 0x00, body[33..].to_vec()).unwrap();
            break;
        }
    }
    // `PlayerList.placeNewPlayer` sends one window-0 SetContainerContent
    // (0x13) right after the position sync; consume it here so tests that
    // read the next packet see the answer to their own action.
    let login_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (pid, _) =
            read_server_packet(&mut cli, login_deadline).expect("login window-0 content");
        if pid == 0x13 {
            break;
        }
    }
    // Acknowledge the initial 3x3 chunk batch (`0x0c` Chunk Batch Finished
    // -> `0x08` Chunk Batch Received) so `run_play_session` does not trip
    // `chunk_ack.timed_out()` (`ACK_TIMEOUT = 15s`) while the test runs.
    loop {
        let (pid, _) =
            read_server_packet(&mut cli, deadline).expect("initial chunk batch finished");
        if pid == 0x0c {
            send_packet(&mut cli, 0x08, 9.0f32.to_be_bytes().to_vec()).unwrap();
            break;
        }
    }

    let reg_deadline = Instant::now() + Duration::from_secs(2);
    let me = loop {
        if let Some(found) = clients()
            .lock_unpoison()
            .iter()
            .find(|c| c.name == name)
            .cloned()
        {
            break found;
        }
        assert!(Instant::now() < reg_deadline, "registered play client");
        std::thread::sleep(Duration::from_millis(5));
    };
    (cli, server_handle, me)
}

pub(super) fn decode_window_items(body: &[u8], expected_len: usize) -> Vec<Stack> {
    let mut sl = body;
    let _wid = sl[0];
    sl = &sl[1..];
    let _state = read_varint(&mut sl).unwrap();
    let count = read_varint(&mut sl).unwrap() as usize;
    assert_eq!(count, expected_len);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let cnt = read_varint(&mut sl).unwrap();
        if cnt <= 0 {
            out.push((0, 0, Vec::new()));
            continue;
        }
        let item = read_varint(&mut sl).unwrap();
        let nadd = read_varint(&mut sl).unwrap();
        let nrem = read_varint(&mut sl).unwrap();
        assert_eq!(nrem, 0);
        let mut comps = Vec::new();
        for _ in 0..nadd {
            let ty = read_varint(&mut sl).unwrap();
            assert!(matches!(ty, 9 | 23), "unexpected test component {ty}");
            let start = sl;
            let pairs = read_varint(&mut sl).unwrap();
            for _ in 0..pairs {
                let _id = read_varint(&mut sl).unwrap();
                let _lvl = read_varint(&mut sl).unwrap();
            }
            let show_tip_consumed = 1usize;
            let data_len = start.len() - sl.len() + show_tip_consumed;
            sl = &sl[1..];
            comps.push((ty, start[..data_len].to_vec()));
        }
        out.push((item, cnt as u8, comps));
    }
    assert!(!sl.is_empty()); // carried item follows
    out
}

pub(super) fn wait_packet(rx: &mut TcpStream, target_id: i64) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (pid, body) = read_server_packet(rx, deadline)
            .unwrap_or_else(|| panic!("expected server packet 0x{target_id:02x}"));
        if pid == target_id {
            return body;
        }
        if pid == 0x0c {
            let _ = send_packet(rx, 0x08, 9.0f32.to_be_bytes().to_vec());
        } else if pid == 0x26 {
            let _ = send_packet(rx, 0x18, body);
        }
    }
}

/// What one player got away with, per exploit, under one anti-cheat preset.
#[derive(Debug)]
pub(super) struct AcOutcome {
    first_place_consumed: bool,
    second_place_with_empty_hand: bool,
    placed_into_stone: bool,
    air_placed: bool,
    teleport_accepted: bool,
    nofall_hp: f32,
}

pub(super) fn ac_place(sock: &mut TcpStream, pos: BlockPos, face: i64, seq: i64) {
    let mut pkt = Vec::new();
    write_varint(&mut pkt, 0);
    write_pos(&mut pkt, pos.0, pos.1, pos.2);
    write_varint(&mut pkt, face);
    pkt.extend_from_slice(&0.5f32.to_be_bytes());
    pkt.extend_from_slice(&1.0f32.to_be_bytes());
    pkt.extend_from_slice(&0.5f32.to_be_bytes());
    pkt.push(0);
    write_varint(&mut pkt, seq);
    send_packet(sock, 0x38, pkt).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (pid, body) = read_server_packet(sock, deadline).expect("block ack");
        if pid == 0x05 && read_varint(&mut &body[..]) == Some(seq) {
            return;
        }
    }
}

pub(super) fn ac_move(sock: &mut TcpStream, (x, y, z): (f64, f64, f64), ground: bool) {
    TICK.fetch_add(1, Ordering::Relaxed);
    let mut b = Vec::new();
    b.extend_from_slice(&x.to_be_bytes());
    b.extend_from_slice(&y.to_be_bytes());
    b.extend_from_slice(&z.to_be_bytes());
    b.push(ground as u8);
    send_packet(sock, 0x1a, b).unwrap();
    std::thread::sleep(Duration::from_millis(60));
}

/// Confirm a pending server teleport (a setback), if one arrives.
pub(super) fn ac_confirm_teleport(sock: &mut TcpStream) -> bool {
    let deadline = Instant::now() + Duration::from_millis(800);
    while let Some((pid, body)) = read_server_packet(sock, deadline) {
        if pid == 0x40 && body.len() > 33 {
            let id = read_varint(&mut &body[33..]).unwrap();
            let mut c = Vec::new();
            write_varint(&mut c, id);
            send_packet(sock, 0x00, c).unwrap();
            std::thread::sleep(Duration::from_millis(60));
            return true;
        }
    }
    false
}

pub(super) fn ac_floor() {
    let stone = name_to_state("stone").unwrap();
    for x in -2..=3 {
        for z in -2..=3 {
            set_block(x, 69, z, stone);
            set_block(x, 70, z, stone);
            for y in 71..=74 {
                set_block(x, y, z, 0);
            }
        }
    }
}

pub(super) fn ac_exploit_run(name: &str, uuid: [u8; 16], preset: AcPreset) -> AcOutcome {
    ac_test_set_player_preset(name, preset);
    ac_floor();
    let stone = name_to_state("stone").unwrap();
    let (mut sock, server_thread, me) = connect_play_client(name, uuid);
    me.gm.set(0);
    {
        let mut inv = me.inv_guard();
        inv.insert(36, (name_to_item("stone").unwrap(), 1, Vec::new()));
        // Two placements share the dirt stack (into stone, then into air);
        // a successful place consumes one, so the stack needs two.
        inv.insert(37, (name_to_item("dirt").unwrap(), 2, Vec::new()));
    }
    *me.pos_guard() = (0.5, 71.0, 0.5, 0.0, 0.0, true);
    // Infinite blocks: a one-item stack placed twice.
    ac_place(&mut sock, (1, 70, 0), 1, 1);
    assert_eq!(
        block_at(1, 71, 0),
        stone,
        "{name}: an honest placement must succeed"
    );
    let first_place_consumed = me
        .inv_guard()
        .get(&36)
        .is_none();
    ac_place(&mut sock, (1, 71, 0), 1, 2);
    let second_place_with_empty_hand = block_at(1, 72, 0) == stone;
    // Placing into a solid block, then against nothing.
    send_packet(&mut sock, 0x2f, 1i16.to_be_bytes().to_vec()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    ac_place(&mut sock, (2, 69, 0), 1, 3);
    let placed_into_stone = block_at(2, 70, 0) != stone;
    ac_place(&mut sock, (-1, 72, 0), 1, 4);
    let air_placed = block_at(-1, 73, 0) != 0;
    // A one-packet teleport.
    ac_move(&mut sock, (0.5, 71.0, 0.5), true);
    ac_move(&mut sock, (9000.5, 71.0, -9000.5), true);
    let teleport_accepted = me.pos_guard().0 > 100.0;
    if teleport_accepted {
        ac_move(&mut sock, (0.5, 71.0, 0.5), true);
    } else {
        assert!(
            ac_confirm_teleport(&mut sock),
            "{name}: a setback teleport must be sent"
        );
    }
    // NoFall: fall 29 blocks while claiming to stand on the ground.
    // Expire the 60-tick login spawn-invulnerability window so vanilla fall
    // damage reaches the player immediately.
    me.spawn_invulnerable.store(0, Ordering::Relaxed);
    *me.hp_guard() = 20.0;
    *me.pos_guard() = (0.5, 100.0, 0.5, 0.0, 0.0, true);
    *me.fall_from_guard() = 100.0;
    let mut y = 100.0;
    while y > 71.0 {
        y = (y - 3.0f64).max(71.0);
        ac_move(&mut sock, (0.5, y, 0.5), true);
    }
    std::thread::sleep(Duration::from_millis(100));
    let nofall_hp = *me.hp_guard();
    let _ = sock.shutdown(Shutdown::Both);
    drop(sock);
    let _ = server_thread.join();
    AcOutcome {
        first_place_consumed,
        second_place_with_empty_hand,
        placed_into_stone,
        air_placed,
        teleport_accepted,
        nofall_hp,
    }
}

/// Moves 2 blocks per packet (~33 blocks/s): fine with movement_speed 0.4 and Speed II,
/// pulled back without them.
pub(super) fn ac_speed_run(name: &str, uuid: [u8; 16], boosted: bool) -> (u64, f64) {
    ac_test_set_player_preset(name, AcPreset::Standard);
    ac_floor();
    let (mut sock, server_thread, me) = connect_play_client(name, uuid);
    me.gm.set(0);
    if boosted {
        attrs()
            .entry_or_default(&format!("p:{name}"))
            .insert("generic.movement_speed".into(), 0.4);
        me.effs.lock_unpoison().push(Eff {
            id: 0,
            amp: 1,
            left: 1_000_000,
        });
    }
    *me.pos_guard() = (0.5, 71.0, 0.5, 0.0, 0.0, true);
    for i in 0..80 {
        let x = if i % 2 == 0 { 2.5 } else { 0.5 };
        ac_move(&mut sock, (x, 71.0, 0.5), true);
    }
    let flags = ac_flag_count(me.eid, AcCheckId::Movement);
    let vl = ac_violation_level(me.eid, AcCheckId::Movement);
    attrs()
        .remove(&format!("p:{name}"));
    let _ = sock.shutdown(Shutdown::Both);
    drop(sock);
    let _ = server_thread.join();
    (flags, vl)
}

pub(super) struct PassiveSpawnGlobals {
    attempt: u64,
    seed: u64,
    mob_spawning: u8,
}

impl PassiveSpawnGlobals {
    fn take() -> Self {
        Self {
            attempt: SPAWN_ATTEMPT.swap(0, Ordering::Relaxed),
            seed: WORLD_SEED.swap(4242, Ordering::Relaxed),
            mob_spawning: GR_MOB_SPAWNING.swap(1, Ordering::Relaxed),
        }
    }
}

impl std::ops::Drop for PassiveSpawnGlobals {
    fn drop(&mut self) {
        SPAWN_ATTEMPT.store(self.attempt, Ordering::Relaxed);
        WORLD_SEED.store(self.seed, Ordering::Relaxed);
        GR_MOB_SPAWNING.store(self.mob_spawning, Ordering::Relaxed);
    }
}

pub(super) fn passive_test_column(x: i32, z: i32, ground: u32, canopy: Option<u32>) -> i32 {
    let top = surface_y(x, z).floor() as i32;
    let ground_y = top - 6;
    for y in ground_y + 1..top {
        set_block(x, y, z, 0);
    }
    set_block(x, ground_y, z, ground);
    if let Some(canopy) = canopy {
        set_block(x, top - 1, z, canopy);
    }
    ground_y + 1
}

/// A spawner in the shape worldgen writes, with `Delay` armed for one tick and,
/// optionally, the fixed `SpawnData.entity.Pos` an edited spawner carries.
pub(super) fn armed_spawner(entity_id: &str, fixed: Option<[f64; 3]>) -> crate::nbt::Tag {
    let mut tag = generated_content::spawner_nbt_for((0, 0, 0), entity_id);
    if let crate::nbt::Tag::Compound(fields) = &mut tag {
        fields.insert(
            crate::nbt::NbtString::text("Delay"),
            crate::nbt::Tag::Short(0),
        );
        if let Some(pos) = fixed {
            if let Some(crate::nbt::Tag::Compound(data)) =
                fields.get_mut(&crate::nbt::NbtString::text("SpawnData"))
            {
                if let Some(crate::nbt::Tag::Compound(entity)) =
                    data.get_mut(&crate::nbt::NbtString::text("entity"))
                {
                    entity.insert(
                        crate::nbt::NbtString::text("Pos"),
                        crate::nbt::Tag::List(
                            6,
                            pos.map(|v| crate::nbt::Tag::Double(v.to_bits())).to_vec(),
                        ),
                    );
                }
            }
        }
    }
    tag
}

/// A sealed 3x3x2 chamber whose cells are `x, z in 1..=3` and `y in 40..=41`.
/// The dungeon, mineshaft and stronghold spawners all rely on the darkness
/// check, and in a world whose columns are otherwise open to the sky a spawner
/// is only dark inside a closed room: walls, floor and ceiling, so no skylight
/// can spill in sideways either. The interior is 3 wide and 3 deep because a
/// spider is 1.4 by 1.4.
pub(super) fn seal_chamber(stone: u32) {
    for x in 0..=4 {
        for z in 0..=4 {
            set_block(x, 39, z, stone);
            set_block(x, 42, z, stone);
        }
    }
    for y in 40..=41 {
        for k in 0..=4 {
            set_block(0, y, k, stone);
            set_block(4, y, k, stone);
            set_block(k, y, 0, stone);
            set_block(k, y, 4, stone);
        }
    }
}

/// The chamber's middle cell: a fixed spawn position inside the sealed room.
pub(super) const SPAWNER_CELL: (i32, i32, i32) = (0, 40, 0);

pub(super) const CHAMBER_SPAWN: [f64; 3] = [2.5, 40.0, 2.5];

/// Six neighbours inside the spawner's `SpawnRange`, all outside the chamber so
/// no candidate position shares their boxes.
pub(super) const NEIGHBOUR_CELLS: [[f64; 3]; 6] = [

    [-3.5, 40.0, -3.5],
    [-1.5, 40.0, -3.5],
    [-3.5, 40.0, 3.5],
    [-1.5, 40.0, 3.5],
    [-3.5, 40.0, 0.5],
    [-1.5, 40.0, 0.5],
];

/// Replace the live spawner set with one armed spawner and tick the real
/// runtime (`spawner_tick`, not `spawner::tick` against a stub world).
pub(super) fn tick_one_spawner(dim: DimId, origin: (i32, i32, i32), tag: crate::nbt::Tag) {
    mobs().lock_unpoison().clear();
    {
        let mut gen = generated_content()
            .lock_unpoison();
        gen.spawners.clear();
        gen.spawners.insert((dim, origin), tag);
    }
    spawner_tick();
}

#[test]
fn cart_deferred_loot_window_click_persistence_and_break_over_packets() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    // The harness connects through `handle()` directly, so nothing ran the
    // boot-path datapack scan: mount the vanilla pack for the enchantment
    // registries the mineshaft table's `enchant_randomly` resolves through.
    crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 70.0, 1.5, 180.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    // Stage a seeded ChestMinecart (seed 1 has enchanted_book fire_aspect 1 at slot 7).
    materialize_generation_payloads(vec![(
        (0, 70, 0),
        crate::generation_payload::GenerationPayload::ChestMinecart { loot_seed: 1 },
    )]);
    let (cart_eid, cart_uuid) = {
        let gen = generated_content()
            .lock_unpoison();
        assert_eq!(gen.carts.len(), 1);
        assert!(gen.carts[0].has_loot_table());
        assert!(gen.carts[0].data.get("Items").is_none());
        (gen.carts[0].eid, gen.carts[0].uuid().unwrap())
    };
    assert!(!entity_containers()
        .lock_unpoison()
        .contains_key(&EntityContainerKey::Cart(cart_uuid)));

    // Save before any interaction: cart keeps LootTable and no Items.
    let pre_open_dir = std::env::temp_dir().join(format!("megu-cart-pre-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pre_open_dir);
    save_world_in(&pre_open_dir).unwrap();
    let _ = std::fs::remove_dir_all(&pre_open_dir);

    // Connect real client via handle() and set survival mode.
    let (mut sock, server_thread, me) = connect_play_client("CartTester", [9u8; 16]);
    me.gm.set(0);

    // Open the cart via 0x16 interact (mouse=0).
    let mut interact = Vec::new();
    write_varint(&mut interact, cart_eid as i64);
    write_varint(&mut interact, 0);
    write_varint(&mut interact, 0);
    interact.push(0);
    send_packet(&mut sock, 0x16, interact).unwrap();

    let open_pkt = wait_packet(&mut sock, 0x33);
    let mut op = &open_pkt[..];
    assert_eq!(read_varint(&mut op), Some(1));
    assert_eq!(read_varint(&mut op), Some(2));
    let items_pkt = wait_packet(&mut sock, 0x13);
    let slots = decode_window_items(&items_pkt, 27 + 36);

    let expected_entries = crate::chest_loot::abandoned_mineshaft(1);
    let book_entry = expected_entries
        .iter()
        .find(|e| e.item == "minecraft:enchanted_book")
        .expect("seed 1 produces enchanted book");
    for entry in &expected_entries {
        let st = &slots[entry.slot as usize];
        assert_eq!(st.0, name_to_item(&entry.item).unwrap());
        assert_eq!(st.1, entry.count);
        if let Some((ename, lvl)) = &entry.enchantment {
            assert_eq!(
                comp_get(&st.2, COMP_STORED_ENCHANTMENTS),
                Some(
                    enchantments_data(&[(enchant_id(ename).unwrap(), i64::from(*lvl))], true)
                        .as_slice()
                )
            );
        }
    }
    {
        let gen = generated_content()
            .lock_unpoison();
        assert!(!gen.carts[0].has_loot_table());
        assert!(gen.carts[0].data.get("Items").is_none());
    }

    // Shift-click (mode 1) the enchanted book out of the cart into player inventory.
    let mut click = vec![1u8];
    write_varint(&mut click, 0);
    click.extend_from_slice(&book_entry.slot.to_be_bytes());
    click.push(0);
    write_varint(&mut click, 1);
    write_varint(&mut click, 0);
    click.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
    send_packet(&mut sock, 0x0e, click).unwrap();

    let slot_update = wait_packet(&mut sock, 0x15);
    assert_eq!(
        slot_read_wire(&slot_update[2..]),
        Some((book_entry.slot, (0, 0, Vec::new())))
    );
    assert!(me
        .inv_guard()
        .values()
        .any(|st| {
            st.0 == name_to_item("enchanted_book").unwrap()
                && comp_get(&st.2, COMP_STORED_ENCHANTMENTS).is_some()
        }));

    // Close window via 0x0f.
    send_packet(&mut sock, 0x0f, vec![1u8]).unwrap();
    let wait_close = Instant::now() + Duration::from_secs(2);
    while me
        .menus.lock_unpoison().open_chest.is_some()
    {
        assert!(
            Instant::now() < wait_close,
            "open_chest did not clear on 0x0f"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // Save, clear, reload: mutated cart inventory persists without re-rolling.
    let mid_save_dir = std::env::temp_dir().join(format!("megu-cart-mid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mid_save_dir);
    save_world_in(&mid_save_dir).unwrap();
    let expected_after_take = entity_containers()
        .lock_unpoison()
        .get(&EntityContainerKey::Cart(cart_uuid))
        .cloned()
        .unwrap();
    assert!(!expected_after_take.contains_key(&book_entry.slot));

    entity_containers().lock_unpoison().clear();
    generated_content()
        .lock_unpoison()
        .carts
        .clear();
    load_world_in(&mid_save_dir).unwrap();
    let _ = std::fs::remove_dir_all(&mid_save_dir);
    let reloaded_eid = {
        let gen = generated_content()
            .lock_unpoison();
        assert_eq!(gen.carts.len(), 1);
        assert!(!gen.carts[0].has_loot_table());
        assert!(gen.carts[0].data.get("Items").is_none());
        gen.carts[0].eid
    };
    assert_eq!(
        entity_containers()
            .lock_unpoison()
            .get(&EntityContainerKey::Cart(cart_uuid)),
        Some(&expected_after_take)
    );

    // Reopen reloaded cart via 0x16 -> still has no slot 7 enchanted book.
    let mut reopen = Vec::new();
    write_varint(&mut reopen, reloaded_eid as i64);
    write_varint(&mut reopen, 0);
    write_varint(&mut reopen, 0);
    reopen.push(0);
    send_packet(&mut sock, 0x16, reopen).unwrap();
    let _ = wait_packet(&mut sock, 0x33);
    let reopened_items = decode_window_items(&wait_packet(&mut sock, 0x13), 27 + 36);
    assert_eq!(reopened_items[book_entry.slot as usize], (0, 0, Vec::new()));

    // Empty the cart completely -> save -> reload -> remains empty and does not re-roll.
    entity_containers()
        .lock_unpoison()
        .get_mut(&EntityContainerKey::Cart(cart_uuid))
        .unwrap()
        .clear();
    let empty_save_dir = std::env::temp_dir().join(format!("megu-cart-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty_save_dir);
    save_world_in(&empty_save_dir).unwrap();
    entity_containers().lock_unpoison().clear();
    generated_content()
        .lock_unpoison()
        .carts
        .clear();
    load_world_in(&empty_save_dir).unwrap();
    let _ = std::fs::remove_dir_all(&empty_save_dir);
    let empty_reloaded_eid = {
        let gen = generated_content()
            .lock_unpoison();
        assert!(!gen.carts[0].has_loot_table());
        gen.carts[0].eid
    };
    assert!(entity_containers()
        .lock_unpoison()
        .get(&EntityContainerKey::Cart(cart_uuid))
        .is_some_and(SlotMap::is_empty));

    // Put a diamond inside, open it, and break the cart in survival (0x16 mouse=1).
    let diamond = name_to_item("diamond").unwrap();
    entity_containers()
        .lock_unpoison()
        .get_mut(&EntityContainerKey::Cart(cart_uuid))
        .unwrap()
        .insert(0, (diamond, 2, Vec::new()));
    let mut open_again = Vec::new();
    write_varint(&mut open_again, empty_reloaded_eid as i64);
    write_varint(&mut open_again, 0);
    write_varint(&mut open_again, 0);
    open_again.push(0);
    send_packet(&mut sock, 0x16, open_again).unwrap();
    let _ = wait_packet(&mut sock, 0x33);
    let _ = wait_packet(&mut sock, 0x13);

    // Register cart as seen so 0x42 destroy reaches this client.
    me.seen
        .lock_unpoison()
        .insert(empty_reloaded_eid);
    let mut attack = Vec::new();
    write_varint(&mut attack, empty_reloaded_eid as i64);
    write_varint(&mut attack, 1);
    attack.push(0);
    send_packet(&mut sock, 0x16, attack).unwrap();

    let close_pkt = wait_packet(&mut sock, 0x12);
    assert_eq!(close_pkt, vec![1u8]);
    let destroy_pkt = wait_packet(&mut sock, 0x42);
    let mut dp = &destroy_pkt[..];
    assert_eq!(read_varint(&mut dp), Some(1));
    assert_eq!(read_varint(&mut dp), Some(empty_reloaded_eid as i64));

    assert!(generated_content()
        .lock_unpoison()
        .carts
        .is_empty());
    assert!(!entity_containers()
        .lock_unpoison()
        .contains_key(&EntityContainerKey::Cart(cart_uuid)));
    assert!(me
        .menus.lock_unpoison().open_chest.is_none());
    let dropped: Vec<(i64, u8)> = drops()
        .lock_unpoison()
        .iter()
        .map(|d| (d.item, d.cnt))
        .collect();
    assert!(dropped.contains(&(name_to_item("chest_minecart").unwrap(), 1)));
    assert!(dropped.contains(&(diamond, 2)));

    // Unopened seeded cart broken in survival spills loot + chest_minecart.
    drops().lock_unpoison().clear();
    materialize_generation_payloads(vec![(
        (0, 70, 0),
        crate::generation_payload::GenerationPayload::ChestMinecart { loot_seed: 3 },
    )]);
    let unopened_eid = generated_content()
        .lock_unpoison()
        .carts[0]
        .eid;
    let mut attack_unopened = Vec::new();
    write_varint(&mut attack_unopened, unopened_eid as i64);
    write_varint(&mut attack_unopened, 1);
    attack_unopened.push(0);
    send_packet(&mut sock, 0x16, attack_unopened).unwrap();
    let wait_drop = Instant::now() + Duration::from_secs(2);
    while !generated_content()
        .lock_unpoison()
        .carts
        .is_empty()
    {
        assert!(Instant::now() < wait_drop);
        std::thread::sleep(Duration::from_millis(5));
    }
    let has_book = drops().lock_unpoison().iter().any(|d| {
        d.item == name_to_item("enchanted_book").unwrap()
            && comp_get(&d.comps, COMP_STORED_ENCHANTMENTS).is_some()
    });
    assert!(
        has_book,
        "breaking an unopened seeded cart in survival must spill rolled loot"
    );

    let _ = sock.shutdown(Shutdown::Both);
    drop(sock);
    let _ = server_thread.join();
}

#[test]
fn anticheat_live_standard_blocks_exploits_and_off_allows_them() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 71.0, 0.5, 0.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();
    let off = ac_exploit_run("AcOff", [0x41u8; 16], AcPreset::Off);
    println!("ACLIVE off: {off:?}");
    let standard = ac_exploit_run("AcStandard", [0x42u8; 16], AcPreset::Standard);
    println!("ACLIVE standard: {standard:?}");
    assert!(
        off.first_place_consumed && !off.second_place_with_empty_hand,
        "{off:?}"
    );
    assert!(
        off.placed_into_stone && off.air_placed && off.teleport_accepted,
        "{off:?}"
    );
    assert_eq!(off.nofall_hp, 20.0, "{off:?}");
    assert!(
        standard.first_place_consumed && !standard.second_place_with_empty_hand,
        "{standard:?}"
    );
    assert!(
        !standard.placed_into_stone && !standard.air_placed,
        "{standard:?}"
    );
    assert!(!standard.teleport_accepted, "{standard:?}");
    assert!(standard.nofall_hp < 20.0, "{standard:?}");
}

#[test]
fn anticheat_live_speed_attribute_and_potion_are_not_flagged() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 71.0, 0.5, 0.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();
    let boosted = ac_speed_run("AcBoosted", [0x43u8; 16], true);
    let plain = ac_speed_run("AcPlain", [0x44u8; 16], false);
    println!("ACLIVE speed: boosted (flags, vl) = {boosted:?}, plain = {plain:?}");
    assert_eq!(boosted.0, 0, "attribute + potion speed must not be flagged");
    assert!(plain.0 > 0, "the same speed without them must be");
}

#[test]
fn anticheat_live_creative_spectator_and_ops_are_exempt_with_survival_grace() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 71.0, 0.5, 0.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();
    ac_floor();
    let x_of = |me: &Arc<Client>| me.pos_guard().0;

    ac_test_set_player_preset("AcBuilder", AcPreset::Standard);
    let (mut sock, server_thread, me) = connect_play_client("AcBuilder", [0x45u8; 16]);
    me.gm.set(1);
    *me.pos_guard() = (0.5, 71.0, 0.5, 0.0, 0.0, true);
    me.inv_guard()
        .insert(36, (name_to_item("dirt").unwrap(), 1, Vec::new()));
    // Creative: a 40-block flight in one packet and an air-placement are fine.
    ac_move(&mut sock, (40.5, 90.0, 0.5), false);
    assert_eq!(x_of(&me), 40.5, "creative flight must not be pulled back");
    assert_eq!(ac_exemption(&me), Some("creative"));
    ac_move(&mut sock, (0.5, 71.0, 0.5), true);
    ac_place(&mut sock, (-1, 72, 0), 1, 1);
    assert_ne!(block_at(-1, 73, 0), 0, "creative may place against air");
    // Spectator: same.
    me.gm.set(3);
    ac_move(&mut sock, (30.5, 60.0, 0.5), false);
    assert_eq!(x_of(&me), 30.5, "spectator flight must not be pulled back");
    // Back to survival mid-air: the landing is graced...
    me.gm.set(0);
    ac_move(&mut sock, (20.5, 71.0, 0.5), true);
    assert_eq!(ac_exemption(&me), Some("game mode change"));
    assert_eq!(
        x_of(&me),
        20.5,
        "the move right after leaving spectator is graced"
    );
    // ...and once the grace runs out survival is checked again.
    std::thread::sleep(Duration::from_millis(3200));
    assert_eq!(ac_exemption(&me), None);
    ac_move(&mut sock, (9000.5, 71.0, 0.5), true);
    assert_eq!(
        x_of(&me),
        20.5,
        "survival teleport must be pulled back after the grace"
    );
    assert!(ac_confirm_teleport(&mut sock));
    assert_eq!(ac_flag_count(me.eid, AcCheckId::Movement), 1);
    let _ = sock.shutdown(Shutdown::Both);
    drop(sock);
    let _ = server_thread.join();

    // An operator in survival is trusted (check_ops defaults to false).
    ac_test_set_player_preset("AcOperator", AcPreset::Standard);
    std::env::set_var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS", "1");
    let (mut sock, server_thread, me) = connect_play_client("AcOperator", [0x46u8; 16]);
    me.gm.set(0);
    *me.pos_guard() = (0.5, 71.0, 0.5, 0.0, 0.0, true);
    ac_move(&mut sock, (9000.5, 71.0, 0.5), true);
    let op_x = x_of(&me);
    let reason = ac_exemption(&me);
    std::env::remove_var("MEGU_ALLOW_PLAYER_ADMIN_COMMANDS");
    assert_eq!(reason, Some("operator"));
    assert_eq!(op_x, 9000.5, "an operator's move is not checked");
    ac_move(&mut sock, (0.5, 71.0, 0.5), true);
    let _ = sock.shutdown(Shutdown::Both);
    drop(sock);
    let _ = server_thread.join();
}

#[test]
fn chest_contract_live_tcp_blocked_broadcast_and_reach() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 70.0, 0.5, 0.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let chest_st = name_to_state("chest").unwrap();
    let stone_st = name_to_state("stone").unwrap();
    let ender_st = name_to_state("ender_chest").unwrap();
    let barrel_st = name_to_state("barrel").unwrap();

    let blocked_single: BlockPos = (2, 70, 0);
    set_block(
        blocked_single.0,
        blocked_single.1,
        blocked_single.2,
        chest_st,
    );
    set_block(
        blocked_single.0,
        blocked_single.1 + 1,
        blocked_single.2,
        stone_st,
    );

    let blocked_left: BlockPos = (2, 70, 3);
    let blocked_right: BlockPos = (3, 70, 3);
    set_block(blocked_left.0, blocked_left.1, blocked_left.2, chest_st);
    set_block(
        blocked_right.0,
        blocked_right.1,
        blocked_right.2,
        chest_placement_state("minecraft:chest", blocked_right, 0.0, false, 1),
    );
    set_block(blocked_left.0, blocked_left.1 + 1, blocked_left.2, stone_st);

    let blocked_ender: BlockPos = (2, 70, 6);
    set_block(blocked_ender.0, blocked_ender.1, blocked_ender.2, ender_st);
    set_block(
        blocked_ender.0,
        blocked_ender.1 + 1,
        blocked_ender.2,
        stone_st,
    );

    let barrel: BlockPos = (2, 70, 9);
    set_block(barrel.0, barrel.1, barrel.2, barrel_st);
    set_block(barrel.0, barrel.1 + 1, barrel.2, stone_st);

    let open_left: BlockPos = (4, 70, 0);
    let open_right: BlockPos = (5, 70, 0);
    set_block(open_left.0, open_left.1, open_left.2, chest_st);
    set_block(
        open_right.0,
        open_right.1,
        open_right.2,
        chest_placement_state("minecraft:chest", open_right, 0.0, false, 1),
    );
    assert_eq!(
        chest_window(open_left.0, open_left.1, open_left.2),
        (
            ContainerKey::ow(open_right),
            Some(ContainerKey::ow(open_left))
        )
    );

    materialize_generation_payloads(vec![(
        (0, 70, 2),
        crate::generation_payload::GenerationPayload::ChestMinecart { loot_seed: 2 },
    )]);
    set_block(0, 71, 2, stone_st);
    let cart_eid = generated_content()
        .lock_unpoison()
        .carts[0]
        .eid;

    let (mut sock_a, th_a, alice) = connect_play_client("Alice", [0x11u8; 16]);
    let (mut sock_b, th_b, bob) = connect_play_client("Bob", [0x22u8; 16]);
    alice.gm.set(0);
    bob.gm.set(0);

    let use_until_ack =
        |sock: &mut TcpStream, pos: BlockPos, seq: i64| -> Vec<(i64, Vec<u8>)> {
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0); // main hand
            write_pos(&mut pkt, pos.0, pos.1, pos.2);
            write_varint(&mut pkt, 1); // UP face
            pkt.extend_from_slice(&0.5f32.to_be_bytes());
            pkt.extend_from_slice(&1.0f32.to_be_bytes());
            pkt.extend_from_slice(&0.5f32.to_be_bytes());
            pkt.push(0);
            write_varint(&mut pkt, seq);
            send_packet(sock, 0x38, pkt).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut seen = Vec::new();
            loop {
                let (pid, body) =
                    read_server_packet(sock, deadline).expect("expected 0x05 ack");
                if pid == 0x05 {
                    let mut sl = &body[..];
                    if read_varint(&mut sl) == Some(seq) {
                        return seen;
                    }
                }
                seen.push((pid, body));
            }
        };

    // 1. Blocked single, blocked double (via left or right), and blocked ender chest refuse open.
    *alice.pos_guard() = (2.5, 70.0, 1.5, 0.0, 0.0, true);
    for (idx, pos) in [blocked_single, blocked_left, blocked_right, blocked_ender]
        .into_iter()
        .enumerate()
    {
        if pos == blocked_ender {
            *alice.pos_guard() =
                (2.5, 70.0, 5.5, 0.0, 0.0, true);
        }
        let pkts = use_until_ack(&mut sock_a, pos, 100 + idx as i64);
        assert!(
            !pkts
                .iter()
                .any(|(pid, _)| matches!(*pid, 0x33 | 0x13 | 0x08)),
            "blocked container at {pos:?} must not open or emit blockEvent"
        );
        assert!(alice
            .menus.lock_unpoison().open_chest.is_none());
    }

    // 2. Barrel and minecart chest under stone still open normally.
    *alice.pos_guard() = (2.5, 70.0, 8.5, 0.0, 0.0, true);
    let barrel_pkts = use_until_ack(&mut sock_a, barrel, 200);
    assert!(
        barrel_pkts.iter().any(|(pid, _)| *pid == 0x33),
        "barrel under stone must still open"
    );
    assert!(alice
        .menus.lock_unpoison().open_chest.is_some());
    send_packet(&mut sock_a, 0x0f, vec![1u8]).unwrap();
    let wait_close = Instant::now() + Duration::from_secs(2);
    while alice
        .menus.lock_unpoison().open_chest.is_some()
    {
        assert!(Instant::now() < wait_close);
        std::thread::sleep(Duration::from_millis(5));
    }

    *alice.pos_guard() = (0.5, 70.0, 2.5, 0.0, 0.0, true);
    let mut cart_open = Vec::new();
    write_varint(&mut cart_open, cart_eid as i64);
    write_varint(&mut cart_open, 0);
    write_varint(&mut cart_open, 0);
    cart_open.push(0);
    send_packet(&mut sock_a, 0x16, cart_open).unwrap();
    let _ = wait_packet(&mut sock_a, 0x33);
    let _ = wait_packet(&mut sock_a, 0x13);
    *alice.pos_guard() = (0.5, 70.0, 10.5, 0.0, 0.0, true);
    game_tick(|_, tick| tick());
    assert_eq!(wait_packet(&mut sock_a, 0x12), vec![1u8]);
    assert!(alice
        .menus.lock_unpoison().open_chest.is_none());

    // 3. Alice & Bob open the unblocked double chest -> Alice clicks -> Bob gets 0x15 on tick.
    *alice.pos_guard() = (4.5, 70.0, 1.5, 0.0, 0.0, true);
    *bob.pos_guard() = (4.5, 70.0, 1.5, 0.0, 0.0, true);
    let open_a = use_until_ack(&mut sock_a, open_left, 301);
    assert!(open_a.iter().any(|(pid, _)| *pid == 0x33));
    let open_b = use_until_ack(&mut sock_b, open_right, 302);
    assert!(open_b.iter().any(|(pid, _)| *pid == 0x33));

    let diamond = name_to_item("diamond").unwrap();
    alice
        .inv_guard()
        .insert(9, (diamond, 1, Vec::new()));
    let mut click1 = vec![1u8];
    write_varint(&mut click1, 0);
    click1.extend_from_slice(&54i16.to_be_bytes()); // inv slot 9 in 54-slot chest
    click1.push(0);
    write_varint(&mut click1, 0);
    write_varint(&mut click1, 0);
    click1.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
    send_packet(&mut sock_a, 0x0e, click1).unwrap();
    // A click echoes twice: the changed slot, then the carried stack. Drain
    // both so the next read sees click2's slot echo, not click1's cursor echo.
    let _ = wait_packet(&mut sock_a, 0x15);
    let _ = wait_packet(&mut sock_a, 0x15);

    let mut click2 = vec![1u8];
    write_varint(&mut click2, 0);
    click2.extend_from_slice(&30i16.to_be_bytes()); // left half slot 3 (27 + 3)
    click2.push(0);
    write_varint(&mut click2, 0);
    write_varint(&mut click2, 0);
    click2.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
    send_packet(&mut sock_a, 0x0e, click2).unwrap();
    let alice_echo = wait_packet(&mut sock_a, 0x15);
    assert_eq!(
        slot_read_wire(&alice_echo[2..]),
        Some((30, (diamond, 1, Vec::new())))
    );

    game_tick(|_, tick| tick());
    let bob_sync = wait_packet(&mut sock_b, 0x15);
    let mut sl = &bob_sync[1..];
    let st_id = read_varint(&mut sl).unwrap();
    assert!(st_id >= 1);
    assert_eq!(slot_read_wire(sl), Some((30, (diamond, 1, Vec::new()))));

    // 4. Alice walks out of reach -> game_tick closes her window (0x12) and drops 0x08 to 1.
    *alice.pos_guard() = (15.0, 70.0, 0.5, 0.0, 0.0, true);
    game_tick(|_, tick| tick());
    assert_eq!(wait_packet(&mut sock_a, 0x12), vec![1u8]);
    assert!(alice
        .menus.lock_unpoison().open_chest.is_none());

    let mut dropped_counts = Vec::new();
    for _ in 0..2 {
        let ev = wait_packet(&mut sock_b, 0x08);
        let pos = play_wire_test_support::read_pos(&ev[..8]);
        dropped_counts.push((pos, ev[8], ev[9]));
    }
    assert!(dropped_counts.contains(&(open_right, 1, 1)));
    assert!(dropped_counts.contains(&(open_left, 1, 1)));

    let _ = sock_a.shutdown(Shutdown::Both);
    let _ = sock_b.shutdown(Shutdown::Both);
    drop(sock_a);
    drop(sock_b);
    let _ = th_a.join();
    let _ = th_b.join();
}

#[test]
fn chest_contract_3d_live_tcp_lazy_loot_barrel_ender_and_waterlogged() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    *WORLD_SPAWN.lock_unpoison() = (0.5, 70.0, 0.5, 0.0);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let reg = crate::block_registry::breg().expect("block registry");
    let chest_st = name_to_state("chest").unwrap();
    let barrel_closed = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:barrel", None), "facing", "east"),
        "open",
        "false",
    );
    let barrel_open = reg.with_prop(barrel_closed, "open", "true");
    let ender_st = name_to_state("ender_chest").unwrap();
    let ender_id = i64::from(reg.block_id_of(ender_st).unwrap());

    let loot_chest: BlockPos = (2, 70, 0);
    let barrel_pos: BlockPos = (2, 70, 3);
    let ender_pos: BlockPos = (2, 70, 6);
    set_block(loot_chest.0, loot_chest.1, loot_chest.2, chest_st);
    set_block(barrel_pos.0, barrel_pos.1, barrel_pos.2, barrel_closed);
    set_block(ender_pos.0, ender_pos.1, ender_pos.2, ender_st);

    materialize_generation_payloads(vec![
        (
            loot_chest,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: "minecraft:chests/abandoned_mineshaft".to_owned(),
                loot_seed: Some(77777),
                record: None,
            },
        ),
        (
            (0, 70, 2),
            crate::generation_payload::GenerationPayload::ChestMinecart { loot_seed: 9 },
        ),
    ]);
    let cart_eid = generated_content()
        .lock_unpoison()
        .carts[0]
        .eid;

    let (mut sock_a, th_a, alice) = connect_play_client("Alice", [0x11u8; 16]);
    let (mut sock_b, th_b, bob) = connect_play_client("Bob", [0x22u8; 16]);

    let use_until_ack =
        |sock: &mut TcpStream, pos: BlockPos, seq: i64| -> Vec<(i64, Vec<u8>)> {
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0);
            write_pos(&mut pkt, pos.0, pos.1, pos.2);
            write_varint(&mut pkt, 1);
            pkt.extend_from_slice(&0.5f32.to_be_bytes());
            pkt.extend_from_slice(&1.0f32.to_be_bytes());
            pkt.extend_from_slice(&0.5f32.to_be_bytes());
            pkt.push(0);
            write_varint(&mut pkt, seq);
            send_packet(sock, 0x38, pkt).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut seen = Vec::new();
            loop {
                let (pid, body) =
                    read_server_packet(sock, deadline).expect("expected 0x05 ack");
                if pid == 0x05 {
                    let mut sl = &body[..];
                    if read_varint(&mut sl) == Some(seq) {
                        return seen;
                    }
                }
                seen.push((pid, body));
            }
        };

    // 1. Spectator cannot open or trigger lazy LootTable materialization; survival unpacks once.
    alice.gm.set(3);
    *alice.pos_guard() = (2.5, 70.0, 1.5, 0.0, 0.0, true);
    let spec_pkts = use_until_ack(&mut sock_a, loot_chest, 1);
    assert!(
        !spec_pkts.iter().any(|(pid, _)| matches!(*pid, 0x33 | 0x13)),
        "spectator must not open unopened loot chest"
    );
    assert!(unified_block_entities()
        .lock_unpoison()
        .has_pending_loot(ow_block(loot_chest)));
    assert!(unified_block_entities()
        .lock_unpoison()
        .container_items(ow_block(loot_chest))
        .is_none());

    alice.gm.set(0);
    let surv_pkts = use_until_ack(&mut sock_a, loot_chest, 2);
    assert!(surv_pkts.iter().any(|(pid, _)| *pid == 0x33));
    assert!(!unified_block_entities()
        .lock_unpoison()
        .has_pending_loot(ow_block(loot_chest)));
    assert_eq!(
        unified_block_entities()
            .lock_unpoison()
            .container_items(ow_block(loot_chest))
            .cloned(),
        Some(roll_cart_loot(77777))
    );
    send_packet(&mut sock_a, 0x0f, vec![1u8]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while alice
        .menus.lock_unpoison().open_chest.is_some()
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }

    // 2. Barrel 0x38 open/close toggles open=true/false via 0x09 on Bob, never 0x08.
    *alice.pos_guard() = (2.5, 70.0, 4.5, 0.0, 0.0, true);
    *bob.pos_guard() = (2.5, 70.0, 4.5, 0.0, 0.0, true);
    let _ = use_until_ack(&mut sock_a, barrel_pos, 3);
    let mut bob_open_upd = Vec::new();
    for _ in 0..8 {
        let body = wait_packet(&mut sock_b, 0x09);
        let mut sl = &body[8..];
        let st = read_varint(&mut sl).unwrap() as u32;
        bob_open_upd.push((play_wire_test_support::read_pos(&body[..8]), st));
        if bob_open_upd.contains(&(barrel_pos, barrel_open)) {
            break;
        }
    }
    assert!(bob_open_upd.contains(&(barrel_pos, barrel_open)));
    send_packet(&mut sock_a, 0x0f, vec![1u8]).unwrap();
    let mut bob_close_upd = Vec::new();
    for _ in 0..8 {
        let body = wait_packet(&mut sock_b, 0x09);
        let mut sl = &body[8..];
        let st = read_varint(&mut sl).unwrap() as u32;
        bob_close_upd.push((play_wire_test_support::read_pos(&body[..8]), st));
        if bob_close_upd.contains(&(barrel_pos, barrel_closed)) {
            break;
        }
    }
    assert!(bob_close_upd.contains(&(barrel_pos, barrel_closed)));

    // 3. Ender chest 0x38 open emits 0x08 (action=1, count=1), and break closes with 0x12.
    let emerald = name_to_item("emerald").unwrap();
    entity_containers()
        .lock_unpoison()
        .entry(EntityContainerKey::EnderChest(alice.uuid))
        .or_default()
        .insert(0, (emerald, 2, Vec::new()));
    *alice.pos_guard() = (2.5, 70.0, 7.5, 0.0, 0.0, true);
    let _ = use_until_ack(&mut sock_a, ender_pos, 4);
    let ev = wait_packet(&mut sock_b, 0x08);
    assert_eq!(play_wire_test_support::read_pos(&ev[..8]), ender_pos);
    assert_eq!((ev[8], ev[9]), (1, 1));
    let mut ev_sl = &ev[10..];
    assert_eq!(read_varint(&mut ev_sl), Some(ender_id));

    set_block(ender_pos.0, ender_pos.1, ender_pos.2, 0);
    assert_eq!(wait_packet(&mut sock_a, 0x12), vec![1u8]);
    assert!(alice
        .menus.lock_unpoison().open_chest.is_none());
    assert_eq!(
        entity_containers()
            .lock_unpoison()
            .get(&EntityContainerKey::EnderChest(alice.uuid))
            .and_then(|m| m.get(&0))
            .map(|s| (s.0, s.1)),
        Some((emerald, 2))
    );

    // 4. MinecartChest 0x16 opens 0x33+0x13 without emitting any 0x08 lid event.
    *alice.pos_guard() = (0.5, 70.0, 2.5, 0.0, 0.0, true);
    let mut cart_open = Vec::new();
    write_varint(&mut cart_open, cart_eid as i64);
    write_varint(&mut cart_open, 0);
    write_varint(&mut cart_open, 0);
    cart_open.push(0);
    send_packet(&mut sock_a, 0x16, cart_open).unwrap();
    let _ = wait_packet(&mut sock_a, 0x33);
    let _ = wait_packet(&mut sock_a, 0x13);

    let _ = sock_a.shutdown(Shutdown::Both);
    let _ = sock_b.shutdown(Shutdown::Both);
    drop(sock_a);
    drop(sock_b);
    let _ = th_a.join();
    let _ = th_b.join();
}

#[test]
fn passive_spawn_ground_search_finds_grass_beneath_oak_leaves() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    let reg = breg().expect("block registry should be initialized");
    let grass = name_to_state("grass_block").unwrap();
    let oak_leaves = name_to_state("oak_leaves").unwrap();
    let spawn_y = passive_test_column(0, 0, grass, Some(oak_leaves));

    assert_eq!(
        find_passive_ground_y(reg, 0, 0),
        Some(spawn_y),
        "ground search should pass the oak-leaf canopy and find the grass block"
    );
    assert_eq!(
        reg.name_of(block_at(0, spawn_y - 1, 0)),
        "minecraft:grass_block"
    );
}

#[test]
fn passive_spawn_sweeps_invalid_columns_and_stops_at_creature_cap() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    let _globals = PassiveSpawnGlobals::take();
    WORLD_TIME.store(6_000, Ordering::Relaxed);
    DIFFICULTY.store(2, Ordering::Relaxed);

    let reg = breg().expect("block registry should be initialized");
    let grass = name_to_state("grass_block").unwrap();
    let sand = name_to_state("sand").unwrap();
    let water = name_to_state("water").unwrap();
    let oak_leaves = name_to_state("oak_leaves").unwrap();
    let tick = 0;
    let player_x = 0.5;
    let player_z = 0.5;
    let candidates: Vec<(i32, i32)> = (0..PASSIVE_SPAWN_CANDIDATE_OFFSETS.len())
        .map(|index| passive_spawn_candidate(player_x, player_z, tick, 0, index))
        .collect();

    let valid_index = candidates
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, &(x, z))| {
            let top = surface_y(x, z).floor() as i32;
            let biome =
                worldgen::with_gen_dim(DimId::Overworld, |g| g.biome_name_at(x, top - 5, z))
                    .flatten()
                    .unwrap_or_else(|| "minecraft:plains".to_string());
            let has_farm_animal = feature::spawners_for(&biome, "creature")
                .unwrap_or_default()
                .iter()
                .any(|entry| {
                    matches!(
                        entry.kind.as_str(),
                        "minecraft:sheep"
                            | "minecraft:cow"
                            | "minecraft:pig"
                            | "minecraft:chicken"
                    )
                });
            has_farm_animal.then_some(index)
        })
        .expect("at least one candidate biome should have a farm-animal spawner");

    let (first_x, first_z) = candidates[0];
    let first_spawn_y = passive_test_column(first_x, first_z, sand, None);
    set_block(first_x, first_spawn_y, first_z, water);
    assert_eq!(
        find_passive_ground_y(reg, first_x, first_z),
        None,
        "the first candidate's water cell must be rejected"
    );

    for &(x, z) in candidates.iter().take(valid_index).skip(1) {
        passive_test_column(x, z, sand, None);
    }

    let (valid_x, valid_z) = candidates[valid_index];
    for dx in -2..=2 {
        for dz in -2..=2 {
            passive_test_column(valid_x + dx, valid_z + dz, grass, Some(oak_leaves));
        }
    }
    let valid_spawn_y = find_passive_ground_y(reg, valid_x, valid_z)
        .expect("the later candidate should expose grass beneath its canopy");
    assert!(
        live_light_at(
            &client_snapshot(),
            DimId::Overworld,
            valid_x,
            valid_spawn_y,
            valid_z
        ) > 8,
        "daytime sky light should permit an outdoor grass spawn under a sparse leaf canopy"
    );

    let (client, _receiver) = effect_tests::client_pair();
    *client.pos_guard() =
        (player_x, 64.0, player_z, 0.0, 0.0, true);
    client.gm.set(0);
    clients()
        .lock_unpoison()
        .push(Arc::new(client));
    for &(x, z) in &candidates {
        for dx in -2..=2 {
            for dz in -2..=2 {
                forceloaded()
                    .insert(((x + dx) >> 4, (z + dz) >> 4));
            }
        }
    }
    refresh_hot();

    let players = live_spawn_anchors(&client_snapshot(), DimId::Overworld);
    let spawn_chunks = live_spawn_chunks(&players);
    let cap = MobCategory::Creature.global_cap(spawn_chunks.len() as u32) as usize;
    assert!(cap > 0, "the fixture should have a non-zero creature cap");
    let filler = new_live_mob(
        name_to_etype("cow").unwrap(),
        DimId::Overworld,
        (player_x, 64.0, player_z, 0.0, 0.0),
        10.0,
        None,
    );
    mobs()
        .lock_unpoison()
        .extend((0..cap - 1).map(|_| filler.clone()));
    assert_eq!(
        live_category_count(DimId::Overworld, MobCategory::Creature),
        cap - 1
    );

    spawn_passive_natural(tick);

    assert_eq!(
        live_category_count(DimId::Overworld, MobCategory::Creature),
        cap,
        "the successful candidate should add one creature and never exceed the cap"
    );
    let newly_spawned = mobs()
        .lock_unpoison()
        .iter()
        .filter(|mob| !Arc::ptr_eq(mob, &filler))
        .count();
    assert_eq!(newly_spawned, 1, "only one creature fits below the cap");
}

#[test]
fn spawner_runtime_tick_light_cap_break_and_persistence() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    if crate::test_support::isolated_world_test() {
        return;
    }
let _guard = world_guard();

    let _snap = RuntimeSnapshot::take();
    DIFFICULTY.store(2, Ordering::Relaxed);
    WORLD_TIME.store(6000, Ordering::Relaxed);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    // Carve an enclosed underground stone chamber well below surface terrain height (y >= 8)
    // so sky_light is 0 inside while block_light stays 0 until a torch is placed.
    let stone = name_to_state("stone").unwrap();
    for x in -6i32..=6 {
        for z in -6i32..=6 {
            for y in -22..=-17 {
                let wall = x.abs() == 6 || z.abs() == 6 || y == -22 || y == -17;
                set_block(x, y, z, if wall { stone } else { 0 });
            }
        }
    }
    let spawner_state = name_to_state("spawner").unwrap();
    set_block(0, -20, 0, spawner_state);
    let mut sp_nbt = generated_content::spawner_nbt((0, -20, 0));
    if let crate::nbt::Tag::Compound(ref mut f) = sp_nbt {
        f.insert(
            crate::nbt::NbtString::text("Delay"),
            crate::nbt::Tag::Short(2),
        );
    }
    generated_content()
        .lock_unpoison()
        .spawners
        .insert((DimId::Overworld, (0, -20, 0)), sp_nbt);

    let (client, mut receiver) = effect_tests::client_pair();
    *client.pos_guard() = (6.5, -20.0, 0.5, 0.0, 0.0, true);
    client.gm.set(0);
    let client = Arc::new(client);
    clients()
        .lock_unpoison()
        .push(client.clone());

    // Delay 2 -> 1 -> 0 -> fire on 3rd tick
    game_tick(|_, tick| tick());
    assert_eq!(
        generated_content()
            .lock_unpoison()
            .spawners[&(DimId::Overworld, (0, -20, 0))]
            .get("Delay")
            .and_then(|t| match t {
                crate::nbt::Tag::Short(v) => Some(*v),
                _ => None,
            }),
        Some(1)
    );
    assert!(mobs().lock_unpoison().is_empty());

    game_tick(|_, tick| tick());
    assert_eq!(
        generated_content()
            .lock_unpoison()
            .spawners[&(DimId::Overworld, (0, -20, 0))]
            .get("Delay")
            .and_then(|t| match t {
                crate::nbt::Tag::Short(v) => Some(*v),
                _ => None,
            }),
        Some(0)
    );

    let cave_spider = name_to_etype("cave_spider").unwrap();
    let mut spawned = false;
    for _ in 0..8 {
        if let crate::nbt::Tag::Compound(ref mut f) = generated_content()
            .lock_unpoison()
            .spawners
            .get_mut(&(DimId::Overworld, (0, -20, 0)))
            .unwrap()
        {
            if !spawned {
                f.insert(
                    crate::nbt::NbtString::text("Delay"),
                    crate::nbt::Tag::Short(0),
                );
            }
        }
        game_tick(|_, tick| tick());
        if mobs()
            .lock_unpoison()
            .iter()
            .any(|m| m.etype == cave_spider)
        {
            spawned = true;
            break;
        }
    }
    assert!(
        spawned,
        "spawner in dark enclosed chamber should insert cave_spider"
    );
    let spider_hp = mobs()
        .lock_unpoison()
        .iter()
        .find(|m| m.etype == cave_spider)
        .map(|m| *m.hp.lock_unpoison())
        .unwrap();
    assert_eq!(spider_hp, 12.0);
    let reset_delay = generated_content()
        .lock_unpoison()
        .spawners[&(DimId::Overworld, (0, -20, 0))]
        .get("Delay")
        .and_then(|t| match t {
            crate::nbt::Tag::Short(v) => Some(*v),
            _ => None,
        })
        .unwrap();
    assert!(
        (200..=800).contains(&reset_delay),
        "unexpected reset Delay={reset_delay}"
    );

    // Check world event 2004 packet sent to nearby player.
    let _ = client
        .sock
        .lock_unpoison()
        .shutdown(Shutdown::Write);
    let mut got_2004 = false;
    while let Some((pid, body)) =
        read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
    {
        if pid == 0x28
            && body.len() >= 4
            && i32::from_be_bytes(body[..4].try_into().unwrap()) == 2004
        {
            got_2004 = true;
            break;
        }
    }
    assert!(
        got_2004,
        "spawner spawn should broadcast 0x28 world event 2004"
    );

    // Save/load preserves mutated Delay and spawned cave spiders.
    let saved_dir = std::env::temp_dir().join(format!("megu-spawner-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&saved_dir);
    save_world_in(&saved_dir).unwrap();
    let spider_count_before = mobs()
        .lock_unpoison()
        .iter()
        .filter(|m| m.etype == cave_spider)
        .count();
    mobs().lock_unpoison().clear();
    generated_content()
        .lock_unpoison()
        .spawners
        .clear();
    load_world_in(&saved_dir).unwrap();
    let _ = std::fs::remove_dir_all(&saved_dir);
    assert_eq!(
        generated_content()
            .lock_unpoison()
            .spawners[&(DimId::Overworld, (0, -20, 0))]
            .get("Delay")
            .and_then(|t| match t {
                crate::nbt::Tag::Short(v) => Some(*v),
                _ => None,
            }),
        Some(reset_delay)
    );
    assert_eq!(
        mobs()
            .lock_unpoison()
            .iter()
            .filter(|m| m.etype == cave_spider)
            .count(),
        spider_count_before
    );

    // Torch light blocks spawning and keeps Delay == 0.
    mobs().lock_unpoison().clear();
    let torch = name_to_state("torch").unwrap();
    set_block(0, -19, 0, torch);
    if let crate::nbt::Tag::Compound(ref mut f) = generated_content()
        .lock_unpoison()
        .spawners
        .get_mut(&(DimId::Overworld, (0, -20, 0)))
        .unwrap()
    {
        f.insert(
            crate::nbt::NbtString::text("Delay"),
            crate::nbt::Tag::Short(0),
        );
    }
    spawner_tick();
    assert!(
        mobs().lock_unpoison().is_empty(),
        "torch light must suppress cave spider spawn"
    );
    assert_eq!(
        generated_content()
            .lock_unpoison()
            .spawners[&(DimId::Overworld, (0, -20, 0))]
            .get("Delay")
            .and_then(|t| match t {
                crate::nbt::Tag::Short(v) => Some(*v),
                _ => None,
            }),
        Some(0)
    );
    set_block(0, -19, 0, 0);

    // MaxNearbyEntities=6 cap prevents spawning above 6 and resets Delay.
    for i in 0..6 {
        mobs()
            .lock_unpoison()
            .push(Arc::new(Mob {
                dim: DimId::Overworld,
                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                uuid: [i as u8 + 10; 16],
                etype: cave_spider,
                pos: Mutex::new((0.5, -20.0, 0.5, 0.0, 0.0)),
                hp: Mutex::new(12.0),
                hurt: Mutex::new(MobHurt { last_hit: Instant::now(), hurt_at: Instant::now(), last_hurt_tick: None }),
                vel: Mutex::new([0.0; 3]),
                fuse: std::sync::atomic::AtomicI32::new(0),
                fire_ticks: std::sync::atomic::AtomicI32::new(0),
                love: std::sync::atomic::AtomicI32::new(0),
                air: std::sync::atomic::AtomicI32::new(60),
            }));
    }
    if let crate::nbt::Tag::Compound(ref mut f) = generated_content()
        .lock_unpoison()
        .spawners
        .get_mut(&(DimId::Overworld, (0, -20, 0)))
        .unwrap()
    {
        f.insert(
            crate::nbt::NbtString::text("Delay"),
            crate::nbt::Tag::Short(0),
        );
    }
    spawner_tick();
    assert_eq!(mobs().lock_unpoison().len(), 6);
    let cap_delay = generated_content()
        .lock_unpoison()
        .spawners[&(DimId::Overworld, (0, -20, 0))]
        .get("Delay")
        .and_then(|t| match t {
            crate::nbt::Tag::Short(v) => Some(*v),
            _ => None,
        })
        .unwrap();
    assert!((200..=800).contains(&cap_delay));

    // Breaking the spawner block removes its owned NBT entry.
    set_block(0, -20, 0, 0);
    assert!(!generated_content()
        .lock_unpoison()
        .spawners
        .contains_key(&(DimId::Overworld, (0, -20, 0))));
}

#[test]
fn cart_runtime_tick_motion_collision_comparator_tracker_and_persistence() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let reg = crate::block_registry::breg().unwrap();
    let stone = name_to_state("stone").unwrap();
    for x in -2..=10 {
        for z in -2..=2 {
            set_block(x, 69, z, stone);
        }
    }
    let powered_east = reg
        .checked_state(
            "minecraft:powered_rail",
            &[
                ("powered".into(), "true".into()),
                ("shape".into(), "east_west".into()),
            ],
        )
        .unwrap();
    let rail_east = reg
        .checked_state("minecraft:rail", &[("shape".into(), "east_west".into())])
        .unwrap();
    set_block(-1, 70, 0, stone); // conductor behind powered rail
    set_block(0, 69, 0, reg.state_of("minecraft:redstone_block", None));
    set_block(0, 70, 0, powered_east);
    for x in 1..=6 {
        set_block(x, 70, 0, rail_east);
    }

    materialize_generation_payloads(vec![(
        (0, 70, 0),
        crate::generation_payload::GenerationPayload::ChestMinecart { loot_seed: 1 },
    )]);
    let cart_eid = {
        let mut gen = generated_content()
            .lock_unpoison();
        gen.carts[0].set_pos([0.5, 70.0625, 0.5]);
        gen.carts[0].eid
    };

    let (client, mut receiver) = effect_tests::client_pair();
    *client.pos_guard() = (2.0, 70.0, 0.5, 0.0, 0.0, true);
    client
        .chunks_state.lock_unpoison().chunks.insert((0, 0));
    let client = Arc::new(client);
    clients()
        .lock_unpoison()
        .push(client.clone());

    // Interest pass sends spawn packet; 2 game_ticks advance powered cart (tick 1 boosts vel=0.02, tick 2 moves east) and broadcast 0x70 + 0x5a.
    interest_tick();
    game_tick(|_, tick| tick());
    game_tick(|_, tick| tick());
    let (pos1, vel1) = {
        let gen = generated_content()
            .lock_unpoison();
        (gen.carts[0].pos().unwrap(), gen.carts[0].motion())
    };
    assert!(
        pos1[0] > 0.5 && vel1[0] > 0.0,
        "powered rail with conductor must launch cart east: pos={pos1:?} vel={vel1:?}"
    );

    let _ = client
        .sock
        .lock_unpoison()
        .shutdown(Shutdown::Write);
    let mut saw_spawn = false;
    let mut saw_teleport = false;
    let mut saw_velocity = false;
    while let Some((pid, body)) =
        read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
    {
        if pid == 0x01 && !body.is_empty() {
            saw_spawn = true;
        } else if pid == 0x70 && read_varint(&mut &body[..]) == Some(cart_eid as i64) {
            saw_teleport = true;
        } else if pid == 0x5a && read_varint(&mut &body[..]) == Some(cart_eid as i64) {
            saw_velocity = true;
        }
    }
    assert!(
        saw_spawn && saw_teleport && saw_velocity,
        "tracker packets missing: spawn={saw_spawn} tp={saw_teleport} vel={saw_velocity}"
    );

    // Save/load preserves updated Pos and Motion, and spawn packet reflects motion.
    let saved_dir = std::env::temp_dir().join(format!("megu-cart-motion-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&saved_dir);
    save_world_in(&saved_dir).unwrap();
    generated_content()
        .lock_unpoison()
        .carts
        .clear();
    load_world_in(&saved_dir).unwrap();
    let _ = std::fs::remove_dir_all(&saved_dir);
    let reloaded = generated_content()
        .lock_unpoison()
        .carts[0]
        .clone();
    assert_eq!(reloaded.pos().unwrap(), pos1);
    assert_eq!(reloaded.motion(), vel1);
    let spawn_bytes = spawn_generated_cart(&reloaded).unwrap();
    assert_eq!(
        &spawn_bytes[spawn_bytes.len() - 6..spawn_bytes.len() - 4],
        &((vel1[0].clamp(-3.9, 3.9) * 8000.0) as i16).to_be_bytes()
    );

    // Comparator drag: empty unpacked cart (signal=0, drag=0.995) vs pending (drag=0.98) vs full unpacked (signal=15, drag=0.98).
    let uuid_a = [0x11u8; 16];
    let uuid_b = [0x22u8; 16];
    let uuid_c = [0x33u8; 16];
    {
        let stone_item = name_to_item("stone").unwrap();
        let mut full_slots = SlotMap::default();
        for s in 0..27i16 {
            full_slots.insert(s, (stone_item, 64, Vec::new()));
        }
        entity_containers()
            .lock_unpoison()
            .insert(EntityContainerKey::Cart(uuid_c), full_slots);

        let mut gen = generated_content()
            .lock_unpoison();
        gen.carts.clear();
        let mut pending = generated_content::Cart::new(1001, uuid_a, (2, 70, 0), 1);
        pending.set_pos([2.5, 70.0625, 0.5]);
        pending.set_motion([0.3, 0.0, 0.0]);
        let mut unpacked_empty = generated_content::Cart::new(1002, uuid_b, (4, 70, 0), 1);
        unpacked_empty.take_loot();
        unpacked_empty.set_pos([4.5, 70.0625, 0.5]);
        unpacked_empty.set_motion([0.3, 0.0, 0.0]);
        let mut unpacked_full = generated_content::Cart::new(1003, uuid_c, (3, 70, 0), 1);
        unpacked_full.take_loot();
        unpacked_full.set_pos([3.5, 70.0625, 0.5]);
        unpacked_full.set_motion([0.3, 0.0, 0.0]);
        gen.carts.push(pending);
        gen.carts.push(unpacked_empty);
        gen.carts.push(unpacked_full);
    }
    cart_tick();
    let (v_pending, v_empty, v_full) = {
        let gen = generated_content()
            .lock_unpoison();
        (
            gen.carts[0].motion()[0],
            gen.carts[1].motion()[0],
            gen.carts[2].motion()[0],
        )
    };
    assert!(
        v_empty > v_pending,
        "empty unpacked cart should preserve more speed ({v_empty} vs {v_pending})"
    );
    assert!(
        v_empty > v_full,
        "empty unpacked cart should outrun full unpacked cart ({v_empty} vs {v_full})"
    );
    assert!(
        (v_full - v_pending).abs() < 1e-9,
        "full unpacked cart (signal=15) matches pending drag ({v_full} vs {v_pending})"
    );

    // Obstacle collision stops cart along track.
    set_block(5, 70, 0, stone);
    {
        let mut gen = generated_content()
            .lock_unpoison();
        gen.carts.truncate(1);
        gen.carts[0].set_pos([4.45, 70.0625, 0.5]);
        gen.carts[0].set_motion([0.3, 0.0, 0.0]);
    }
    cart_tick();
    let (obs_pos, obs_vel) = {
        let gen = generated_content()
            .lock_unpoison();
        (gen.carts[0].pos().unwrap(), gen.carts[0].motion())
    };
    assert!(
        obs_pos[0] <= 4.5101 && obs_vel[0] == 0.0,
        "obstacle should halt cart: pos={obs_pos:?} vel={obs_vel:?}"
    );

    // Off-rail gravity & ground slowdown.
    {
        let mut gen = generated_content()
            .lock_unpoison();
        gen.carts[0].set_pos([0.5, 70.05, 2.5]);
        gen.carts[0].set_motion([0.2, 0.0, 0.0]);
        gen.carts[0].set_on_ground(false);
    }
    cart_tick();
    cart_tick();
    cart_tick();
    let off = generated_content()
        .lock_unpoison()
        .carts[0]
        .clone();
    assert!(
        off.on_ground(),
        "cart falling onto stone floor should set OnGround=true"
    );
    assert!(
        off.motion()[0] <= 0.11,
        "ground slowdown should damp horizontal motion: {:?}",
        off.motion()
    );
}

#[test]
fn generated_brushable_payload_is_live_and_not_container_loot() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    let pos = (23, 70, -9);
    materialize_generation_payloads_for_dim(
        DimId::End,
        vec![(pos, crate::generation_payload::GenerationPayload::Brushable {
            loot_table: "minecraft:archaeology/ocean_ruin_cold".to_owned(),
            loot_seed: Some(77),
        })],
    );
    assert_eq!(
        generated_brushable_loot_table(DimId::End, pos).as_deref(),
        Some("minecraft:archaeology/ocean_ruin_cold")
    );
    assert!(unified_block_entities().lock_unpoison()
        .container_items((DimId::End, pos.0, pos.1, pos.2)).is_none());
    assert!(!unified_block_entities().lock_unpoison()
        .has_pending_loot((DimId::End, pos.0, pos.1, pos.2)));
}

