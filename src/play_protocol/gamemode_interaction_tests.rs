// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

#[cfg(megu_vanilla_data)]
fn read_frame(peer: &mut std::net::TcpStream) -> Option<(i64, Vec<u8>)> {
    peer.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
    let mut buf = [0u8; 8192];
    let n = peer.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    let mut body = &buf[..n];
    let _len = read_varint(&mut body)?;
    let id = read_varint(&mut body)?;
    Some((id, body.to_vec()))
}

/// `sync_world_event`'s audience is the live `clients()` list, so a
/// `client_pair` fixture only sees the level event once registered.
/// Unregisters on drop so a failed assertion cannot leak a phantom
/// listener into later tests.
#[cfg(megu_vanilla_data)]
struct ClientRegistration(std::sync::Arc<Client>);

#[cfg(megu_vanilla_data)]
impl ClientRegistration {
    fn add(me: &Arc<Client>) -> Self {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        Self(me.clone())
    }
}

#[cfg(megu_vanilla_data)]
impl std::ops::Drop for ClientRegistration {
    fn drop(&mut self) {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| !Arc::ptr_eq(client, &self.0));
    }
}

/// `Item.canAttackBlock` in creative: a creative player holding a sword,
/// trident, mace or the debug stick starts no destroy at all, while a
/// pickaxe or the bare hand still breaks. The held stack's answer is
/// `assets/item_facts_1211.json`'s `block_attack` column, so this fails
/// against the plain `gm_creative && status == 0` gate.
#[test]
fn creative_cannot_attack_block_items_start_no_destroy() {
    let _guard = world_guard();
    if !item_facts_test_ready() {
        return;
    }
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
    let (x, y, z) = (0, 70, 3);
    let stone = name_to_state("stone").unwrap();
    let previous = block_at(x, y, z);
    let now = Instant::now();
    let held_slot = held_player_menu_slot(0);
    let mut inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let default = name_to_item("stone").unwrap();
    *inventory.entry(held_slot).or_insert((default, 1, Vec::new())) = (default, 1, Vec::new());
    drop(inventory);

    let dig = |item: Option<&str>| {
        {
            let mut inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            match item {
                Some(name) => {
                    let id = name_to_item(name).expect("held item exists");
                    inventory.insert(held_slot, (id, 1, Vec::new()));
                }
                None => {
                    inventory.remove(&held_slot);
                }
            }
        }
        set_block(x, y, z, stone);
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
        let mut packet = Vec::new();
        write_varint(&mut packet, 0); // START_DESTROY_BLOCK
        write_pos(&mut packet, x, y, z);
        packet.push(1);
        write_varint(&mut packet, 1);
        play_c2s_world_interaction(&mut cx, 0x24, &packet);
        me.dig.lock().unwrap_or_else(|e| e.into_inner()).take();
        block_at(x, y, z) == stone
    };
    for blocking in [
        "diamond_sword",
        "wooden_sword",
        "netherite_sword",
        "trident",
        "mace",
        "debug_stick",
    ] {
        assert!(
            dig(Some(blocking)),
            "creative {blocking} must not break a block"
        );
    }
    for breaking in ["diamond_pickaxe", "wooden_axe", "stone_shovel"] {
        assert!(
            !dig(Some(breaking)),
            "creative {breaking} still breaks a block"
        );
    }
    assert!(!dig(None), "the bare hand still breaks a block");
    set_block(x, y, z, previous);
    me.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&held_slot);
}

/// The gate is creative-only: a survival player holding the same sword
/// still starts a normal destroy, so the survival arm of the timing model
/// is untouched.
#[test]
fn survival_sword_still_starts_a_destroy() {
    let _guard = world_guard();
    if !item_facts_test_ready() {
        return;
    }
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let (x, y, z) = (0, 70, 2);
    let stone = name_to_state("stone").unwrap();
    let previous = block_at(x, y, z);
    set_block(x, y, z, stone);
    let held_slot = held_player_menu_slot(0);
    let sword = name_to_item("diamond_sword").unwrap();
    me.inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(held_slot, (sword, 1, Vec::new()));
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
    let mut packet = Vec::new();
    write_varint(&mut packet, 0);
    write_pos(&mut packet, x, y, z);
    packet.push(1);
    write_varint(&mut packet, 1);
    play_c2s_world_interaction(&mut cx, 0x24, &packet);
    let pending = me.dig.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    *me.dig.lock().unwrap_or_else(|e| e.into_inner()) = None;
    set_block(x, y, z, previous);
    me.inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&held_slot);
    assert!(pending, "a survival sword records a pending dig");
}

/// Vanilla 1.21.1 `ServerPlayerGameMode.handleBlockBreakAction`: survival
/// `START_DESTROY_BLOCK` records the dig for the crack broadcast, and the
/// client's own `STOP_DESTROY_BLOCK` — sent once *its* `destroyProgress`
/// passes 1.0 — destroys the block. The server never re-times the dig, so a
/// FINISH that lands inside the port's tick-derived estimate still breaks
/// the block. Under the old elapsed-tick gate this pair left the block
/// standing forever, which is the "blocks never break" regression.
#[test]
#[cfg(megu_vanilla_data)]
fn survival_start_then_stop_breaks_the_block() {
    let _guard = world_guard();
    if !item_facts_test_ready() {
        return;
    }
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let (x, y, z) = (0, 70, 3);
    let stone = name_to_state("stone").unwrap();
    let previous = block_at(x, y, z);
    set_block(x, y, z, stone);
    let held_slot = held_player_menu_slot(0);
    me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
        held_slot,
        (name_to_item("diamond_pickaxe").unwrap(), 1, Vec::new()),
    );

    // START_DESTROY_BLOCK: the dig is recorded, the world is untouched.
    crate::mod_lifecycle_wire_tests::dig(&me, 0, 0, (x, y, z), 1);
    let started = me.dig.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    let after_start = block_at(x, y, z);

    // STOP_DESTROY_BLOCK on the very next packet, long before any
    // tick-derived estimate would have elapsed.
    crate::mod_lifecycle_wire_tests::dig(&me, 0, 2, (x, y, z), 2);
    let after_stop = block_at(x, y, z);
    let pending = me.dig.lock().unwrap_or_else(|e| e.into_inner()).is_some();

    set_block(x, y, z, previous);
    me.inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&held_slot);
    assert!(started, "a survival START records a pending dig");
    assert_eq!(
        after_start, stone,
        "START_DESTROY_BLOCK alone never breaks the block"
    );
    assert_ne!(
        after_stop, stone,
        "the client's STOP_DESTROY_BLOCK destroys the block"
    );
    assert!(!pending, "the break clears the pending dig record");
}

#[test]
#[cfg(megu_vanilla_data)]
fn spectator_cannot_break_blocks() {
    let _guard = world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
    let (x, y, z) = (0, 70, 1);
    let stone = name_to_state("stone").unwrap();
    let previous = block_at(x, y, z);
    set_block(x, y, z, stone);
    let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();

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
    for status in [0, 2] {
        let mut packet = Vec::new();
        write_varint(&mut packet, status);
        write_pos(&mut packet, x, y, z);
        packet.push(1);
        write_varint(&mut packet, status + 1);
        play_c2s_world_interaction(&mut cx, 0x24, &packet);
        assert!(me.dig.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    }
    finish_block_break(&me, DimId::Overworld, x, y, z, stone);
    let actual = block_at(x, y, z);
    set_block(x, y, z, previous);
    assert_eq!(actual, stone);
    assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), drops_before);
}

/// The break seam fans the broken block's own `GameEvent` out to a sculk
/// sensor, and the fire family carries vanilla's `1009` extinguish level
/// event beside `2001`.
#[test]
#[cfg(megu_vanilla_data)]
fn a_broken_fire_block_vibes_block_destroy_beside_the_extinguish_event() {
    let _guard = world_guard();
    let Some(reg) = breg() else { return };
    let dim = DimId::Overworld;
    let fire = reg.state_of("minecraft:fire", None);
    let sensor = reg.state_of("minecraft:sculk_sensor", None);
    let air = reg.state_of("minecraft:air", None);
    let (bx, by, bz) = (9_470_000, 140, 9_470_000);
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    let old_rs =
        std::mem::take(&mut *live_redstone().lock().unwrap_or_else(|e| e.into_inner()));
    set_block_dim(dim, bx + 1, by, bz, sensor);
    set_block_dim(dim, bx, by, bz, fire);
    finish_block_break(&me, dim, bx, by, bz, fire);
    let destroyed = block_at_dim(dim, bx, by, bz);
    let frequency = sculk_sensor_frequencies()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(dim, bx + 1, by, bz))
        .copied();
    set_block_dim(dim, bx + 1, by, bz, air);
    set_block_dim(dim, bx, by, bz, air);
    *live_redstone().lock().unwrap_or_else(|e| e.into_inner()) = old_rs;
    assert_eq!(destroyed, air, "the fire block must be gone");
    assert_eq!(
        frequency,
        Some(12),
        "a broken block vibes block_destroy at frequency 12"
    );
    // The extinguish event vanilla sends with it: `levelEvent(1009)` is an
    // i32 event, a block pos, an i32 datum and the local-event flag.
    let packet = level_event_packet(1009, bx, by, bz, 0, false);
    assert_eq!(packet.get(..4), Some(&1009i32.to_be_bytes()[..]));
    assert_eq!(packet.len(), 4 + 8 + 4 + 1);
    assert_eq!(packet.last().copied(), Some(0), "1009 is a local event");
}

#[test]
fn gamemode_abilities_follow_the_wire_flags() {
    for (mode, flags) in [(0, 0x00), (1, 0x0d), (2, 0x00), (3, 0x07)] {
        assert_eq!(abilities_for_gamemode(mode), (flags, 0.05, 0.1));
        assert_eq!(player_abilities_payload(mode, false)[0], flags);
        assert_eq!(player_abilities_payload(mode, true)[0], if mode == 1 { 0x0f } else { flags });
    }
    for level in 0..=5 {
        assert_eq!(permission_event(42, level), [0, 0, 0, 42, 24 + level.min(4)]);
    }
}

#[test]
fn sneaking_skips_block_use_only_if_either_hand_has_an_item() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let (me, _peer) = crate::effect_tests::client_pair();
    let stack = (name_to_item("stone").unwrap(), 1, Vec::new());
    assert!(!skip_block_use(&me, 0));
    *me.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
    assert!(!skip_block_use(&me, 0));
    for slot in [36, OFFHAND_MENU_SLOT] {
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(slot, stack.clone());
        assert!(skip_block_use(&me, 0));
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&slot);
    }
    assert!(!skip_block_use(&me, 0));
}

/// `World.breakBlock` -> `levelEvent(null, 2001, pos,
/// Block.getRawIdFromState(state))`: the confirmed break emits the level
/// event the client turns into the `SoundType.break` sound and the debris
/// lattice — the server only carries the destroyed state's id on packet
/// 0x28, and the event is local (`globalEvent=false`).
#[test]
#[cfg(megu_vanilla_data)]
fn block_break_emits_the_2001_level_event_with_the_state_id() {
    crate::test_support::require_vanilla_data();
    let _guard = world_guard();
    if !crate::block_sound_facts_tests::block_sound_facts_test_ready() {
        return;
    }
    let (me, mut peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let (x, y, z) = (2, 70, 4);
    // Stand next to the cell so the 64-block `sync_local_world_event` ring
    // reaches this client.
    *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
        (x as f64 + 1.5, y as f64, z as f64 + 0.5, 0.0, 0.0, true);
    let stone = name_to_state("stone").unwrap();
    set_block(x, y, z, stone);
    // Register only for the break: the local ring still fans out over
    // `clients()`, and the setup write above must not leak frames into
    // the read loop.
    let _registered = ClientRegistration::add(&me);
    finish_block_break(&me, DimId::Overworld, x, y, z, stone);
    let mut found = None;
    while let Some((id, body)) = read_frame(&mut peer) {
        if id == 0x28 && body.len() >= 17 {
            let event = i32::from_be_bytes(body[0..4].try_into().unwrap());
            if event == 2001 {
                found = Some(body);
                break;
            }
        }
    }
    let body = found.expect("a 2001 level event rides the wire");
    assert_eq!(&body[0..4], &2001i32.to_be_bytes());
    // `write_pos`: x/z in bits 38..64 / 12..38, y in the low 12.
    let packed = i64::from_be_bytes(body[4..12].try_into().unwrap());
    assert_eq!((packed >> 38) & 0x3ffffff, (x as i64) & 0x3ffffff);
    assert_eq!((packed >> 12) & 0x3ffffff, (z as i64) & 0x3ffffff);
    assert_eq!(packed & 0xfff, (y as i64) & 0xfff);
    let data = i32::from_be_bytes(body[12..16].try_into().unwrap());
    assert_eq!(data, stone as i32, "data is the destroyed state id");
    assert_eq!(body.len(), 17, "trailing byte is the globalEvent flag");
}

/// `level_event_packet` is the fixed-width `ClientboundLevelEventPacket`
/// body — i32 event, packed BlockPos i64, i32 data, bool global — the
/// shape `sync_world_event` emits for every world event.
#[test]
fn level_event_packet_writes_the_fixed_width_body() {
    let p = level_event_packet(2001, 5, -3, 7, 12345, true);
    assert_eq!(&p[0..4], &2001i32.to_be_bytes());
    let packed = i64::from_be_bytes(p[4..12].try_into().unwrap());
    assert_eq!((packed >> 38) & 0x3ffffff, 5);
    assert_eq!((packed >> 12) & 0x3ffffff, 7);
    assert_eq!(packed & 0xfff, (-3i64) & 0xfff);
    assert_eq!(&p[12..16], &12345i32.to_be_bytes());
    assert_eq!(p[16], 1);
    assert_eq!(level_event_packet(1000, 0, 0, 0, 0, false).len(), 17);
}

/// `ServerLevel.globalLevelEvent` vs `ServerLevel.levelEvent`: the
/// `globalSoundEvents` gamerule owns the *global* half only. Switched on,
/// [`sync_world_event`] (`1023` wither spawn, `1028` dragon death, `1038`
/// end portal) sends `globalEvent=true` to every player, while
/// [`sync_local_world_event`] — `2001` break, `2013` mace smash, `1505` bone
/// meal, the block-entity events — keeps `globalEvent=false` on the
/// 64-block ring. Switched off, both ride the local ring.
#[test]
#[cfg(megu_vanilla_data)]
fn local_level_events_never_set_the_global_flag() {
    // Touches process-global server state; serialized on the world guard.
    let _guard = world_guard();
    let (me, mut peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    let (x, y, z) = (2, 70, 4);
    // Close enough for the 64-block ring in both branches.
    *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
        (x as f64 + 1.5, y as f64, z as f64 + 0.5, 0.0, 0.0, true);
    let _registered = ClientRegistration::add(&me);
    let previous_rule = command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("globalSoundEvents", 1);
    sync_world_event(DimId::Overworld, x, y, z, 1023, 0);
    sync_local_world_event(DimId::Overworld, x, y, z, 2001, 7, -1);
    // The rule off: both events ride the local ring.
    command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("globalSoundEvents", 0);
    sync_world_event(DimId::Overworld, x, y, z, 1023, 0);
    sync_local_world_event(DimId::Overworld, x, y, z, 2001, 7, -1);
    // Restore the rule before any assertion can unwind: a failing test must
    // not leave the gamerule switched for the tests that follow it.
    {
        let mut rules = command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = match previous_rule {
            Some(value) => rules.insert("globalSoundEvents", value),
            None => rules.remove("globalSoundEvents"),
        };
    }
    peer.set_read_timeout(Some(Duration::from_millis(200))).ok();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = peer.read(&mut buf) {
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if raw.len() >= 4 * 19 {
            break;
        }
    }
    let mut events = Vec::new();
    let mut cursor = raw.as_slice();
    while !cursor.is_empty() {
        let len = read_varint(&mut cursor).expect("packet length varint") as usize;
        assert!(cursor.len() >= len, "truncated frame in test stream");
        let mut frame = &cursor[..len];
        cursor = &cursor[len..];
        let id = read_varint(&mut frame).expect("packet id varint");
        assert_eq!(id, 0x28, "only level events are expected, got {id:#x}");
        assert_eq!(frame.len(), 17, "level event body is fixed width");
        events.push((
            i32::from_be_bytes(frame[0..4].try_into().unwrap()),
            frame[16],
        ));
    }
    assert_eq!(
        events,
        vec![(1023, 1), (2001, 0), (1023, 0), (2001, 0)],
        "a local level event never sets globalEvent, whatever the rule says"
    );
}
