// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_part_04.rs ===

/// Scale a per-tick work budget by the server PID load-shed factor
/// (`live_server_budget_scale`, `1.0` when `mod-suite` is off). The `.max(1)`
/// floor keeps at least one unit flowing so streaming and interest tracking
/// always make forward progress even at the 0.25 shed floor; a scale `>= 1.0`
/// or an empty budget is a no-op.
fn live_scaled_tick_budget(base: usize, scale: f32) -> usize {
    if base == 0 || scale >= 1.0 {
        return base;
    }
    ((base as f64 * f64::from(scale)).ceil() as usize).clamp(1, base)
}

/// `[server] auto_load_balance` (`MEGU_AUTO_LOAD_BALANCE`, on unless an
/// operator turns it off): whether the PID load-shed factor may cut the live
/// per-tick budgets at all. `server_config_boot` exports the file value into
/// the variable and `RuntimeOpsConfig` resolves the same knob into its ops line,
/// so one owner parses it — this only reads the exported value back, the way
/// `MEGU_MAX_CONN_PER_IP` and `MEGU_RESOURCE_PACK_REQUIRED` are read where they
/// are enforced.
///
/// Unset (no `[server]` key, no variable) keeps Vanilla-free default behaviour:
/// load balancing on. A set but unreadable value is a boot note from
/// `RuntimeOpsConfig`, not a silent `false` here.
fn live_auto_load_balance_enabled() -> bool {
    std::env::var("MEGU_AUTO_LOAD_BALANCE")
        .ok()
        .as_deref()
        .and_then(ops_bool_str)
        .unwrap_or(true)
}

/// The scale the live per-tick budgets read: the PID factor
/// (`live_server_budget_scale`) while `[server] auto_load_balance` is on, the
/// full budget (`1.0`) when an operator turned adaptive shedding off. A server
/// that opted out keeps its complete interest-burst and streaming budget even
/// when the controller would shed.
fn live_tick_budget_scale() -> f32 {
    if live_auto_load_balance_enabled() {
        live_server_budget_scale()
    } else {
        1.0
    }
}

/// `ServerPlayer.broadcastToPlayer(ServerPlayer)` (`aqv.a(aqv)`, protocol 767):
///
/// ```text
/// if (other.isSpectator()) return this.getCamera() == this;
/// return !this.isSpectator() && super.broadcastToPlayer(other);
/// ```
///
/// `this` is the player this spawn describes and `other` the viewer. A
/// non-spectator viewer therefore never tracks a spectator, and a spectator
/// viewer tracks a player only while that player's camera is itself — the
/// same `camera` field `/spectate` moves, which this server keeps in
/// `spectator_cameras`. `super.broadcastToPlayer` (the `Entity` default) only
/// answers `!isRemoved()`; the rows here are live players, so it is `true`.
fn player_broadcast_to_player(viewer: &Client, target: &Client) -> bool {
    if viewer.is_spectator() {
        // Only a spectating player can have a camera redirect, so the check
        // is scoped to them: a stale entry for a player who left spectator
        // must not hide them from the spectators watching.
        return !(target.is_spectator()
            && spectator_cameras()
                .get(&target.eid)
                .is_some_and(|camera| *camera != target.eid));
    }
    !target.is_spectator()
}

fn interest_entity_eligible(
    client: &Client,
    entity: &TrackedSpawn,
    dim: DimId,
    player: (f64, f64),
    player_chunk: (i32, i32),
    view: i32,
) -> bool {
    if entity.eid == client.eid || entity.dim != dim {
        return false;
    }
    // Vanilla's per-entity `broadcastToPlayer` gate. Every tracked set reads it
    // — this sweep's spawns and `0x42` removals, and `pair_chunk_entities` —
    // so a player who switches into spectator leaves the viewers that may no
    // longer see them on the next sweep instead of only on a rejoin.
    if let SpawnDescriptor::Player(target) = &entity.spawn {
        if !player_broadcast_to_player(client, target) {
            return false;
        }
    }
    // Integer chunk-gap rejection before the float distance check: two chunk
    // cells `d` apart leave at least `16 * max(0, d - 1)` blocks between them
    // on that axis, so an entity whose cells are more than `reach` effective
    // chunk-gaps away can never satisfy `entity_in_tracking_range`.
    let reach = i128::from(entity.range.min(view as u32));
    let gx = (i128::from(entity.cx) - i128::from(player_chunk.0)).abs() - 1;
    let gz = (i128::from(entity.cz) - i128::from(player_chunk.1)).abs() - 1;
    let gx = gx.max(0);
    let gz = gz.max(0);
    if gx * gx + gz * gz > reach * reach {
        return false;
    }
    entity_in_tracking_range(player, (entity.x, entity.z), entity.range, view)
}

fn sync_entity_interest_indexed(
    client: &Client,
    entities: &[TrackedSpawn],
    index: &InterestChunkIndex,
) {
    INTEREST_SYNC_SCRATCH.with(|cell| {
        sync_entity_interest_indexed_inner(client, entities, index, &mut cell.borrow_mut())
    });
}

fn sync_entity_interest_indexed_inner(
    client: &Client,
    entities: &[TrackedSpawn],
    index: &InterestChunkIndex,
    scratch: &mut InterestSyncScratch,
) {
    scratch.eligible.clear();
    scratch.removed.clear();
    scratch.added.clear();
    let mut seen = client.seen.lock_unpoison();
    if entities.is_empty() {
        if seen.is_empty() {
            return;
        }
        scratch.removed.extend(seen.iter().copied());
        scratch.removed.sort_unstable();
        let Ok(mut socket) = client.sock.lock() else {
            return;
        };
        if send_packet(&mut socket, 0x42, remove_entities_payload(scratch.removed.as_slice()))
            .is_err()
        {
            return;
        }
        for &eid in &scratch.removed {
            seen.remove(&eid);
        }
        return;
    }
    let chunks = client.chunks_guard();
    if chunks.is_empty() {
        if seen.is_empty() {
            return;
        }
        scratch.removed.extend(seen.iter().copied());
        scratch.removed.sort_unstable();
        let Ok(mut socket) = client.sock.lock() else {
            return;
        };
        if send_packet(&mut socket, 0x42, remove_entities_payload(scratch.removed.as_slice()))
            .is_err()
        {
            return;
        }
        for &eid in &scratch.removed {
            seen.remove(&eid);
        }
        return;
    }
    let (dim, px, _, pz, _, _) = client_dim_pos(client);
    let view = client.view.get();
    let player_chunk = (spatial_chunk_coord(px), spatial_chunk_coord(pz));
    let entity_chunks = index.ranges.len();
    let client_chunks = chunks.len();
    if client_chunks <= entity_chunks {
        for &(cx, cz) in chunks.iter() {
            if let Some(&(start, end)) = index.ranges.get(&(dim, cx, cz)) {
                for &entity_index in &index.order[start..end] {
                    let entity = &entities[entity_index];
                    if interest_entity_eligible(
                        client,
                        entity,
                        dim,
                        (px, pz),
                        player_chunk,
                        view,
                    ) {
                        scratch.eligible.push((entity.eid, entity_index));
                    }
                }
            }
        }
    } else {
        for (&(entity_dim, cx, cz), &(start, end)) in index.ranges.iter() {
            if entity_dim != dim || !chunks.contains(&(cx, cz)) {
                continue;
            }
            for &entity_index in &index.order[start..end] {
                let entity = &entities[entity_index];
                if interest_entity_eligible(
                    client,
                    entity,
                    dim,
                    (px, pz),
                    player_chunk,
                    view,
                ) {
                    scratch.eligible.push((entity.eid, entity_index));
                }
            }
        }
    }
    scratch
        .eligible
        .sort_unstable_by_key(|&(eid, _)| eid);
    for &eid in seen.iter() {
        if scratch
            .eligible
            .binary_search_by_key(&eid, |&(entity_eid, _)| entity_eid)
            .is_err()
        {
            scratch.removed.push(eid);
        }
    }
    scratch.removed.sort_unstable();
    for &(eid, entity_index) in &scratch.eligible {
        if !seen.contains(&eid) {
            scratch.added.push((eid, entity_index));
        }
    }
    // PID load shedding: under CPU pressure each client ingests only a
    // fraction of the new-entity burst per tick. The deferred spawns stay
    // unseen, so they re-enter `added` on the next tick — the cap throttles
    // wire work without dropping tracking state. `live_tick_budget_scale` is
    // `1.0` while `[server] auto_load_balance` is off, so an operator who
    // opted out keeps the whole burst.
    let add_cap = live_scaled_tick_budget(scratch.added.len(), live_tick_budget_scale());
    scratch.added.truncate(add_cap);
    if scratch.added.is_empty() && scratch.removed.is_empty() {
        return;
    }
    let Ok(mut socket) = client.sock.lock() else {
        return;
    };
    if !scratch.removed.is_empty() {
        if send_packet(&mut socket, 0x42, remove_entities_payload(scratch.removed.as_slice()))
            .is_err()
        {
            return;
        }
        for &eid in &scratch.removed {
            seen.remove(&eid);
        }
    }
    for &(eid, entity_index) in &scratch.added {
        // vanilla `ServerEntity.sendPairingData` wraps an entity's spawn
        // group (spawn + data + equipment) in a bundle so the client applies
        // the burst atomically.
        let packets = entities[entity_index].spawn.packets();
        let bundled = packets.len() > 1;
        if bundled
            && send_packet(&mut socket, 0x00, encode_play_bundle_delimiter().1).is_err()
        {
            return;
        }
        for (id, body) in packets {
            if id == 0x01 {
                with_play_wire(&socket, |play| play.remember_spawn(&body));
            }
            if send_packet(&mut socket, id, body).is_err() {
                return;
            }
        }
        if bundled
            && send_packet(&mut socket, 0x00, encode_play_bundle_delimiter().1).is_err()
        {
            return;
        }
        seen.insert(eid);
    }
}

fn remove_entities_payload(entities: &[i32]) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, entities.len() as i64);
    for &eid in entities {
        write_varint(&mut p, i64::from(eid));
    }
    p
}

/// The dimension-scoped chunk audience: a client only receives a block delta if it is in the
/// same dimension AND holds that column. Two players standing at the same `(cx, cz)` in
/// different dimensions must never see each other's edits.
fn broadcast_chunk_dim<F: Fn(&Client) -> (i64, Vec<u8>)>(dim: DimId, cx: i32, cz: i32, mk: F) {
    broadcast_chunk_dim_in(dim, &client_snapshot(), cx, cz, mk)
}
fn broadcast_chunk_dim_in<F: Fn(&Client) -> (i64, Vec<u8>)>(
    dim: DimId,
    audience: &[Arc<Client>],
    cx: i32,
    cz: i32,
    mk: F,
) {
    let mut shared = None;
    for client in audience {
        // Cheap dimension reject before the chunk/socket locks; the post-lock
        // check below still guards a mid-broadcast dimension switch.
        if *client.dim_guard() != dim {
            continue;
        }
        // Stream and unload take the chunk lock before the socket. Keep the
        // audience check in that order so a delta cannot follow an unload.
        let chunks = client.chunks_guard();
        if !chunks.contains(&(cx, cz)) {
            continue;
        }
        let Ok(mut socket) = client.sock.lock() else {
            continue;
        };
        if *client.dim_guard() != dim {
            continue;
        }
        let (id, packet) = mk(client);
        if send_broadcast_frame(&mut socket, &mut shared, id, &packet).is_err() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}
fn broadcast_chunk_dim_packet(dim: DimId, cx: i32, cz: i32, id: i64, packet: &[u8]) {
    let audience = client_snapshot();
    let mut shared = None;
    for client in audience {
        if *client.dim_guard() != dim {
            continue;
        }
        let chunks = client.chunks_guard();
        if !chunks.contains(&(cx, cz)) {
            continue;
        }
        let Ok(mut socket) = client.sock.lock() else {
            continue;
        };
        if *client.dim_guard() != dim {
            continue;
        }
        if send_broadcast_frame(&mut socket, &mut shared, id, packet).is_err() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}
fn broadcast_seen_destroy(eid: i32) {
    let p = remove_entities_payload(&[eid]);
    broadcast_seen_packet(eid, 0x42, &p);
}
// LOCK ORDER: these helpers acquire clients() internally — never call
// while holding clients().lock() (self-deadlock; hit twice: v1.56
// save_world drops(), v1.76 /effect). Collect targets under the lock,
// release, then broadcast.
fn broadcast_seen<F: Fn(&Client) -> (i64, Vec<u8>)>(eid: i32, mk: F) {
    broadcast_seen_ex(eid, 0, mk)
}
fn broadcast_seen_ex<F: Fn(&Client) -> (i64, Vec<u8>)>(eid: i32, excl: i32, mk: F) {
    broadcast_seen_ex_in(&client_snapshot(), eid, excl, mk)
}
fn broadcast_seen_ex_in<F: Fn(&Client) -> (i64, Vec<u8>)>(
    audience: &[Arc<Client>],
    eid: i32,
    excl: i32,
    mk: F,
) {
    let mut shared = None;
    for client in audience.iter().filter(|c| c.eid != excl) {
        // Serialize updates with the tracking sweep's spawn and remove packets.
        let seen = client.seen.lock_unpoison();
        if seen.contains(&eid) {
            let (id, packet) = mk(client);
            if let Ok(mut socket) = client.sock.lock() {
                let _ = send_broadcast_frame(&mut socket, &mut shared, id, &packet);
            }
        }
    }
}

/// Position-scoped broadcast: vanilla `PlayerList.broadcast(except, x, y, z,
/// radius, dimension, packet)` reaches only same-dimension players strictly
/// inside `radius` of the effect. The radius is read from the packet itself
/// (`connection_limits::broadcast_radius`), so a packet id with no vanilla
/// range contract — chat, weather, player-info — is refused rather than sent
/// to the whole list; this is for sounds, particles and explosions only.
fn broadcast_near<F: Fn(&Client) -> (i64, Vec<u8>)>(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    me_eid: i32,
    mk: F,
) {
    broadcast_near_in(dim, &client_snapshot(), x, y, z, me_eid, mk)
}
fn broadcast_near_in<F: Fn(&Client) -> (i64, Vec<u8>)>(
    dim: DimId,
    audience: &[Arc<Client>],
    x: f64,
    y: f64,
    z: f64,
    me_eid: i32,
    mk: F,
) {
    let mut shared = None;
    for client in audience.iter().filter(|c| c.eid != me_eid) {
        if *client.dim_guard() != dim {
            continue;
        }
        let (id, packet) = mk(client);
        let Some(radius) = connection_limits::broadcast_radius(id, &packet) else {
            continue;
        };
        let (px, py, pz, ..) = *client.pos_guard();
        if !connection_limits::within_broadcast_range(px, py, pz, x, y, z, radius) {
            continue;
        }
        if let Ok(mut socket) = client.sock.lock() {
            let _ = send_broadcast_frame(&mut socket, &mut shared, id, &packet);
        }
    }
}

fn broadcast_near_packet(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    me_eid: i32,
    id: i64,
    packet: &[u8],
) {
    let audience = client_snapshot();
    let Some(radius) = connection_limits::broadcast_radius(id, packet) else {
        return;
    };
    let mut shared = None;
    for client in audience.iter().filter(|c| c.eid != me_eid) {
        if *client.dim_guard() != dim {
            continue;
        }
        let (px, py, pz, ..) = *client.pos_guard();
        if !connection_limits::within_broadcast_range(px, py, pz, x, y, z, radius) {
            continue;
        }
        if let Ok(mut socket) = client.sock.lock() {
            let _ = send_broadcast_frame(&mut socket, &mut shared, id, packet);
        }
    }
}

// broadcast helpers return (packet_id, payload)

fn spawn_typed_pkt(eid: i32, etype: i64, x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&[0u8; 16]);
    write_varint(&mut p, etype);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&[0u8; 3]);
    write_varint(&mut p, 0);
    p.extend_from_slice(&[0u8; 6]);
    p
}

fn read_varint_at(b: &[u8], p: usize) -> (i64, usize) {
    let Some((v, n)) = b.get(p..).and_then(|s| megu_core::varint::read_varlong_i64(s).ok()) else {
        eprintln!("[proto] read_varint_at: malformed varint at {p} (len {})", b.len()); return (0, b.len());
    }; (v, p + n)
}

fn velocity_pkt(eid: i32, vx: i16, vy: i16, vz: i16) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&vx.to_be_bytes());
    p.extend_from_slice(&vy.to_be_bytes());
    p.extend_from_slice(&vz.to_be_bytes());
    p
}

/// Decode the carried stack a container-click packet claims to hold. The tail
/// after the click mode is `changedSlots` (varint-sized map of slot -> stack)
/// followed by the carried `ItemStack`. Map entries embed full stacks whose
/// boundaries need the component-aware decoder, so a non-empty map yields
/// `None` and callers fall back to a conservative rule.
fn click_carried_stack(tail: &[u8]) -> Option<Stack> {
    let mut p = tail;
    if read_protocol_i32(&mut p)? != 0 {
        return None;
    }
    let mut buf = vec![0u8, 0u8];
    buf.extend_from_slice(p);
    slot_read_wire(&buf).map(|(_, st)| st)
}

fn inventory_swap_slot(button: i8) -> Option<i16> {
    if button == 40 {
        return Some(OFFHAND_MENU_SLOT);
    }
    let hotbar = megu_core::slot_coords::HotbarSlot::try_from(u8::try_from(button).ok()?).ok()?;
    Some(i16::from(player_menu_hotbar_slot(hotbar).index()))
}

/// Vanilla 1.21.1 `Item.Properties.craftRemainder` — exactly five mappings,
/// verified against the 1.21.1 `Items` bootstrap: the three drinkable buckets
/// return a plain `bucket`, and `honey_bottle`/`dragon_breath` return a
/// `glass_bottle`. Mob buckets and `powder_snow_bucket` carry no remainder.
///
/// A datapack or mod row that replaces the consumed item answers before this
/// table (`live_mod_crafting_remainder`, one relaxed gate load when nothing is
/// registered), so an unmodded server resolves exactly these five rows.
fn crafting_remainder(item: i64) -> Option<Stack> {
    if let Some(LiveCraftRemainder::Replace(replacement)) = live_mod_crafting_remainder(item) {
        return Some((replacement, 1, Vec::new()));
    }
    match item_to_name(item)? {
        "water_bucket" | "lava_bucket" | "milk_bucket" => {
            Some((cached_item_id!("bucket")?, 1, Vec::new()))
        }
        "honey_bottle" | "dragon_breath" => {
            Some((cached_item_id!("glass_bottle")?, 1, Vec::new()))
        }
        _ => None,
    }
}

/// What one consumed crafting-grid stack leaves behind, mod lane first: a
/// `Replace` row is a fresh stack of another item, a `Damage` row keeps the
/// input and spends one durability point (removing it when that point breaks
/// it), and no row falls through to the vanilla table.
///
/// The mod lane is asked once: a `Damage` row is the answer only this entry
/// point can apply, because it needs the stack's own components.
fn crafting_remainder_stack(stack: &Stack) -> Option<Stack> {
    match live_mod_crafting_remainder(stack.0) {
        Some(LiveCraftRemainder::Replace(replacement)) => Some((replacement, 1, Vec::new())),
        Some(LiveCraftRemainder::Damage) => {
            let damage = comp_varint(&stack.2, COMP_DAMAGE).unwrap_or(0) + 1;
            let max_damage = comp_varint(&stack.2, COMP_MAX_DAMAGE);
            if max_damage.is_some_and(|max| damage >= max) {
                return None;
            }
            let mut comps = stack.2.clone();
            comp_set_varint(&mut comps, COMP_DAMAGE, damage);
            Some((stack.0, 1, comps))
        }
        None => crafting_remainder(stack.0),
    }
}



// === Consolidated from play_protocol_part_05.rs ===

fn consume_crafting_grid(
    grid: &mut SlotMap,
    slots: std::ops::RangeInclusive<i16>,
) -> Vec<Stack> {
    let mut overflow = Vec::new();
    for slot in slots {
        let Some((item, count, comps)) = grid.get(&slot).cloned() else {
            continue;
        };
        if count == 0 {
            continue;
        }
        let remainder = crafting_remainder_stack(&(item, count, comps.clone()));
        if count == 1 {
            if let Some(remainder) = remainder {
                grid.insert(slot, remainder);
            } else {
                grid.remove(&slot);
            }
        } else {
            grid.insert(slot, (item, count - 1, comps));
            if let Some(remainder) = remainder {
                // `ResultSlot.onTake`: a remainder identical to the stack left
                // in the slot merges into it; anything else joins the
                // inventory through the caller's `Inventory.add` path.
                let left = grid.get(&slot).cloned().unwrap_or_default();
                if left.1 > 0 && left.0 == remainder.0 && left.2 == remainder.2 {
                    grid.insert(slot, (remainder.0, remainder.1 + left.1, remainder.2));
                } else {
                    overflow.push(remainder);
                }
            }
        }
    }
    overflow
}

fn return_crafting_grid_to_inventory(
    inv: &mut SlotMap,
    grid: &mut SlotMap,
) -> Vec<Stack> {
    let mut overflow = Vec::new();
    for stack in std::mem::take(grid).into_values() {
        let remainder = move_to_slots(inv, 9..=44, stack);
        if remainder.1 > 0 {
            overflow.push(remainder);
        }
    }
    overflow
}

/// `doClick`'s QUICK_MOVE retry on a craft result: `quickMoveStack` moves the
/// result into the player slots in reverse (hotbar first — vanilla
/// `moveItemStackTo(9, 45, true)` / `(10, 46, true)`), consumes one recipe on
/// a successful move, drops what did not fit (`player.drop(rem, false)`), and
/// repeats while the slot's new result is the same item as the copy taken
/// before the move. `selected` is the hotbar index `Inventory.add` merges
/// remainders toward first. Returns the stacks that must drop.
fn quick_move_crafting_result_with_takes(
    inv: &mut SlotMap,
    grid: &mut SlotMap,
    slots: std::ops::RangeInclusive<i16>,
    result: fn(&SlotMap) -> Option<Stack>,
    selected: i16,
) -> (Vec<Stack>, Vec<(i64, u8)>) {
    let mut drops = Vec::new();
    let mut takes = Vec::new();
    let mut previous = None;
    while let Some(output) = result(grid) {
        // `ItemStack.isSameItem` between consecutive results: a changed result
        // item ends the retry, matching the doClick while-condition.
        if previous.is_some_and(|item| item != output.0) {
            break;
        }
        previous = Some(output.0);
        let item = output.0;
        let count = output.1;
        let rem = move_to_slots(inv, (9..=44).rev(), output);
        if rem.1 == count {
            // `moveItemStackTo` moved nothing: `quickMoveStack` returns EMPTY
            // and the result slot keeps its stack.
            break;
        }
        takes.push((item, count));
        if rem.1 > 0 {
            drops.push(rem);
        }
        for mut remainder in consume_crafting_grid(grid, slots.clone()) {
            pickup_into_inventory(inv, selected, false, &mut remainder);
            if remainder.1 > 0 {
                drops.push(remainder);
            }
        }
    }
    (drops, takes)
}

/// Hurt Animation (`0x24`): entity id + the hurt direction yaw vanilla computes
/// in `ServerPlayer.indicateDamage` (`getHurtDir`).
fn hurt_anim_yaw(eid: i32, yaw: f32) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&yaw.to_be_bytes());
    p
}

/// Entity Event (`0x1f`): i32 entity id + i8 status. Status 3 is the death
/// event vanilla broadcasts from `LivingEntity.die`.
fn entity_event_pkt(eid: i32, status: i8) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&eid.to_be_bytes());
    p.push(status as u8);
    p
}

/// Vanilla `LivingEntity.knockback(0.4, dx, dz)` (`btn.p` offsets 0..18) plus
/// optional `Player.attack` extra knockback (`cmx.e` offsets 510..545) from
/// Knockback enchantment / sprint-hits, reduced to `SetEntityMotion` shorts.
/// `pp`/`vp` are attacker/victim `(x, y, z, yaw, pitch, on_ground)`.
/// Both impulses scale by `1.0 - knockback_resistance` and bail when `<= 0`.
fn vanilla_knockback_with_resist(
    vp: &(f64, f64, f64, f32, f32, bool),
    pp: &(f64, f64, f64, f32, f32, bool),
    extra_strength: f64,
    kb_resist: f64,
) -> (i16, i16, i16) {
    let resist_scale = (1.0 - kb_resist.clamp(0.0, 1.0)).max(0.0);
    let base_strength = 0.4f64 * resist_scale;
    if base_strength <= 0.0 {
        return (0, 0, 0);
    }
    let (mut dx, mut dz) = (pp.0 - vp.0, pp.2 - vp.2);
    if dx * dx + dz * dz < 1e-10 {
        // Vanilla rerolls a random direction here; a deterministic zero keeps
        // the packet stable for the degenerate same-position case.
        dx = 0.0;
        dz = 0.0;
    } else {
        let len = (dx * dx + dz * dz).sqrt();
        dx /= len;
        dz /= len;
    }
    // Players have no server-side velocity state; a settled on-ground body
    // carries vanilla's one-tick gravity residue (-0.08 * 0.98 drag).
    let old_y = if vp.5 { -0.08 * 0.98 } else { 0.0 };
    let mut nx = 0.0f64 / 2.0 - dx * base_strength;
    let mut ny = if vp.5 {
        (old_y / 2.0 + base_strength).min(0.4)
    } else {
        old_y
    };
    let mut nz = 0.0f64 / 2.0 - dz * base_strength;
    let extra = extra_strength.max(0.0) * resist_scale;
    if extra > 0.0 {
        // `Player.attack` (`cmx.e` offsets 520..542):
        // `knockback(extra, Mth.sin(yaw * PI/180), -Mth.cos(yaw * PI/180))`.
        let yaw_rad = f64::from(pp.3).to_radians();
        let ex = yaw_rad.sin();
        let ez = -yaw_rad.cos();
        nx = nx / 2.0 - ex * extra;
        if vp.5 {
            ny = (ny / 2.0 + extra).min(0.4);
        }
        nz = nz / 2.0 - ez * extra;
    }
    (
        (nx.clamp(-3.9, 3.9) * 8000.0) as i16,
        (ny.clamp(-3.9, 3.9) * 8000.0) as i16,
        (nz.clamp(-3.9, 3.9) * 8000.0) as i16,
    )
}

fn spawn_mob(m: &Mob) -> Vec<u8> {
    #[cfg(feature = "neoforge-events")]
    {
        let _ = neoforge_entity_join_level(m.dim, false);
    }
    #[cfg(feature = "mod-suite")]
    if LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        if let Some(spec) = entity_spec_by_id(m.etype) {
            let _ = live_mod_roll_halloween_headgear(spec.name, 1, 1, 1.0);
        }
    }
    let (x, y, z, yaw, pitch) = *m.pos.lock_unpoison();
    let mut p = Vec::new();
    write_varint(&mut p, m.eid as i64);
    p.extend_from_slice(&m.uuid);
    write_varint(&mut p, m.etype);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    spawn_angles(&mut p, yaw, pitch);
    write_varint(&mut p, 0);
    p.extend_from_slice(&[0u8; 6]);
    p
}
/// `spawn_entity` for a placed painting. `HangingEntity.getAddEntityPacket`
/// passes `Direction.get3DDataValue()` as the object data, and the client hangs
/// the painting on that face; `spawn_mob`'s zero would stand it on the floor.
/// The live `Mob` keeps the direction in its yaw, which the placement path only
/// ever writes for the four horizontal faces.
fn spawn_live_painting(m: &Mob) -> Vec<u8> {
    let (x, y, z, yaw, pitch) = *m.pos.lock_unpoison();
    let mut p = Vec::new();
    write_varint(&mut p, m.eid as i64);
    p.extend_from_slice(&m.uuid);
    write_varint(&mut p, m.etype);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    spawn_angles(&mut p, yaw, pitch);
    write_varint(&mut p, hanging_object_data(yaw));
    p.extend_from_slice(&[0u8; 6]);
    p
}
#[allow(clippy::too_many_arguments)]
fn spawn_entity_pkt(
    eid: i32,
    etype: u32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    data: i64,
) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&[0u8; 16]);
    write_varint(&mut p, etype as i64);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    spawn_angles(&mut p, yaw, pitch);
    write_varint(&mut p, data);
    p.extend_from_slice(&[0u8; 6]);
    p
}
/// `minecraft:falling_block` (entity type 40) carries its block state as the spawn packet's
/// object data, so the client renders the right block while it falls.
fn spawn_falling_pkt(eid: i32, state: u32, x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&[0u8; 16]);
    write_varint(&mut p, 40);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&[0u8; 3]);
    write_varint(&mut p, state as i64);
    p.extend_from_slice(&[0u8; 6]);
    p
}

// sound/particle id subsets
//
// `sound_effect` (0x68) carries the event either as a registry holder
// (`Registry.getId + 1`) or as an inline `Holder.direct` reference (`0`,
// identifier, fixed-range flag). Both forms are byte-legal, and the split below
// is deliberate:
//
// - The **live** emitters (`sound_pkt_named*`, i.e. `Level.playSound`-shaped
//   sends) use the identifier form. It is exact for a vanilla client and for
//   ours, and no name can collapse onto another event: the old
//   `sound_id(name).unwrap_or(0) + 1` turned every unlisted name into holder 1 —
//   registry entry 0, `entity.allay.ambient_with_item` — so a typo played an
//   unrelated sound instead of failing, and a drifted table shifted by up to 9.
// - The **command** surface (`/playsound`) uses the reference form through
//   [`write_sound_event_holder`]: vanilla's `SoundEventArgumentType` resolves a
//   `minecraft:` name against `Registries.SOUND_EVENT` and fails the command for
//   anything else, so a resolved vanilla event is written as its registry id and
//   a name from another namespace — the one case vanilla has no registry for —
//   falls back to the identifier form.
//
// The id now comes from `assets/sound_facts_1211.json` (all 1611 events) instead
// of a hand table, and the `+ 1` is applied exactly once, in the writer.
//
// Every live emitter names the vanilla `SoundSource` its event plays on, so a
// client's per-category volume sliders separate blocks from hostile mobs from
// weather. `SoundSource.MASTER` is the one category no world sound belongs to —
// it exists here only for the codec pin that asserts a body written at source 0
// decodes as master, so it is test-only and a production emitter cannot
// silently inherit it.
// `SoundSource.MASTER` (= 0) is deliberately absent from production scope so no
// live world sound emitter can accidentally inherit it.
/// `SoundSource.WEATHER`
const SOUND_SOURCE_WEATHER: u32 = 3;
/// `SoundSource.BLOCKS`
const SOUND_SOURCE_BLOCKS: u32 = 4;
/// `SoundSource.HOSTILE`
const SOUND_SOURCE_HOSTILE: u32 = 5;
/// `SoundSource.NEUTRAL`
const SOUND_SOURCE_NEUTRAL: u32 = 6;
/// `SoundSource.AMBIENT`
const SOUND_SOURCE_AMBIENT: u32 = 8;
// `SoundSource.PLAYERS` (= 7) lives next to its first consumer in
// `combat_and_health.rs`; every `include!`d file shares the module scope.

/// `minecraft:<name>` for a bare event name; a namespaced name passes through.
fn sound_identifier(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

/// `sound_effect` (0x68) body: one sound event at a world position.
///
/// Layout is `ClientboundSoundPacket.write` with an inline holder —
/// `0`, identifier, absent-range flag, source, fixed-point position, volume,
/// pitch, seed — which is byte-identical to what vanilla writes for an event
/// outside the synced `sound_event` registry.
fn sound_pkt_named_ex(
    name: &str,
    source: u32,
    x: f64,
    y: f64,
    z: f64,
    volume: f32,
    pitch: f32,
) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, 0);
    write_str(&mut p, &sound_identifier(name));
    p.push(0); // no fixed audible range
    write_varint(&mut p, i64::from(source));
    p.extend_from_slice(&((x * 8.0) as i32).to_be_bytes());
    p.extend_from_slice(&((y * 8.0) as i32).to_be_bytes());
    p.extend_from_slice(&((z * 8.0) as i32).to_be_bytes());
    p.extend_from_slice(&volume.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    p.extend_from_slice(&0i64.to_be_bytes());
    p
}

/// [`sound_pkt_named_ex`] at vanilla's default (1.0, 1.0) volume/pitch — the
/// shape nearly every positional one-shot takes.
fn sound_pkt_named_src(name: &str, source: u32, x: f64, y: f64, z: f64) -> Vec<u8> {
    sound_pkt_named_ex(name, source, x, y, z, 1.0, 1.0)
}

/// `Level.playSound(null, x, y, z, event, source, volume, pitch)`: every player
/// in `dim` inside vanilla's `PlayerList` radius (`16 * volume`, 16-block
/// floor) hears the event. The range is passed in directly rather than read
/// back out of the body, because the body now carries the identifier form,
/// which `connection_limits::broadcast_radius` does not parse.
#[allow(clippy::too_many_arguments)]
fn play_world_sound(
    dim: DimId,
    name: &str,
    source: u32,
    x: f64,
    y: f64,
    z: f64,
    volume: f32,
    pitch: f32,
) {
    play_world_sound_except(dim, None, name, source, [x, y, z], volume, pitch);
}

fn play_world_sound_except(
    dim: DimId,
    exclude_eid: Option<i32>,
    name: &str,
    source: u32,
    [x, y, z]: [f64; 3],
    volume: f32,
    pitch: f32,
) {
    let body = sound_pkt_named_ex(name, source, x, y, z, volume, pitch);
    let radius = f64::from(volume).mul_add(16.0, 0.0).max(16.0);
    // `body` is identical for every recipient, so the fanout encodes and
    // compresses the frame once and hands the shared `Arc<[u8]>` to each
    // listener instead of cloning the payload per recipient. The per-recipient
    // gate (`update_packet`) still runs inside `send_broadcast_frame`.
    let mut shared = None;
    for c in client_snapshot() {
        if exclude_eid == Some(c.eid) {
            continue;
        }
        if *c.dim_guard() != dim {
            continue;
        }
        let (px, py, pz, ..) = *c.pos_guard();
        if !connection_limits::within_broadcast_range(px, py, pz, x, y, z, radius) {
            continue;
        }
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_broadcast_frame(&mut w, &mut shared, 0x68, &body);
        }
    }
}

/// `ClientboundLevelEventPacket` (0x28) body: `writeInt(event)`,
/// `writeBlockPos`, `writeInt(data)`, `writeBoolean(globalEvent)` — the fixed
/// i32 widths vanilla's `WorldEventS2CPacket` uses, not varints.
fn level_event_packet(event: i32, x: i32, y: i32, z: i32, data: i32, global: bool) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&event.to_be_bytes());
    write_pos(&mut p, x, y, z);
    p.extend_from_slice(&data.to_be_bytes());
    p.push(u8::from(global));
    p
}

/// `ServerLevel.globalLevelEvent` behind `syncWorldEvent`/`syncGlobalEvent`:
/// the `globalSoundEvents` gamerule picks the audience — on, every online
/// player gets the packet with `globalEvent=true` (vanilla `broadcastAll`
/// reaches every dimension); off, same-dimension players inside the vanilla
/// 64-block level-event radius get it with `globalEvent=false`. `me_eid` is not
/// a parameter because a level event is a world fact, not a player-targeted
/// one; a caller that must spare one recipient, or that owns a *local* event,
/// goes through [`sync_local_world_event`].
fn global_level_event_is_worldwide() -> bool {
    gamerule_live_value("globalSoundEvents") != 0
}

pub(crate) fn sync_world_event(dim: DimId, x: i32, y: i32, z: i32, event: i32, data: i32) {
    if global_level_event_is_worldwide() {
        let p = level_event_packet(event, x, y, z, data, true);
        broadcast_packet(-1, 0x28, &p);
        return;
    }
    // Vanilla measures the 64-block radius from the block position's raw
    // integer coordinates (`BlockPos.getX()` widened to double), not the cell
    // centre a sound packet would use.
    let p = level_event_packet(event, x, y, z, data, false);
    broadcast_near_packet(dim, f64::from(x), f64::from(y), f64::from(z), -1, 0x28, &p);
}

/// `ServerLevel.levelEvent(excludePlayer, event, pos, data)`: a *local* level
/// event (`2001` block break, `2013` mace smash, `2002`/`2007` splash potion,
/// `1505` bone meal, `1000` dispenser, `1030` anvil, and the block-entity
/// events) is `globalEvent=false` unconditionally — vanilla builds the packet
/// with the literal `false` and hands it to
/// `PlayerList.broadcast(exclude, x, y, z, 64.0, dimension, packet)`, so the
/// `globalSoundEvents` gamerule never widens it. `globalEvent=true` belongs to
/// [`sync_world_event`] alone (`1023` wither spawn, `1028` dragon death, `1038`
/// end portal), where vanilla's `globalLevelEvent` is the owner.
///
/// `exclude_eid` is vanilla's `excludePlayer` eid — the one client that must
/// not see the event — or `-1` for none.
pub(crate) fn sync_local_world_event(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    event: i32,
    data: i32,
    exclude_eid: i32,
) {
    let p = level_event_packet(event, x, y, z, data, false);
    broadcast_near_packet(
        dim,
        f64::from(x),
        f64::from(y),
        f64::from(z),
        exclude_eid,
        0x28,
        &p,
    );
}

/// The `SoundType` facts for the block a state id names, from the pinned
/// `block_sound_facts` artifact. `None` for air, a modded block, or a checkout
/// whose artifact did not load — callers skip the sound rather than inventing
/// one.
fn block_sound_group(state: u32) -> Option<&'static BlockSoundGroupFact> {
    let name = crate::block_registry::breg()?.name_of(state);
    block_sound_facts()?.group_of(name)
}

/// Raw (`Registry.getId`) `minecraft:sound_event` id of the named event — the
/// zero-based ordinal of `assets/sound_facts_1211.json`'s `sound_events`, which
/// is extracted from the pinned 1.21.1 jar (all 1611 events, ids `0..=1610`).
///
/// The wire form of a `Holder<SoundEvent>` reference is `id + 1` and
/// [`write_sound_event_holder`] is the one place that offset is applied; every
/// sound sender goes through it, so no call site can add the offset twice.
fn sound_id(name: &str) -> Option<i32> {
    sound_event_id_by_name(name).map(|id| id as i32)
}

/// Zero-based `minecraft:particle_type` id of the named particle.
///
/// The payload families below are the ones whose `ParticleOptions` stream codec
/// carries data ([`particle_options_wire`]); the ids are the pinned 1.21.1
/// registry order (`ParticleTypes`' static initializer registers in registry
/// order), and `client-app`'s `DecodedParticleOptions` decoder keys off the same
/// numbers.
///
/// Debt (AGENTS.md §Data-driven vanilla parity): this table is the one remaining
/// hand-maintained registry mapping on the particle path. It has no extractor
/// yet — `assets/` carries no `particle_type` column and
/// `tools/vanilla_data/Extract.java` does not dump `ParticleTypes` — so the
/// rows below are transcribed from the pinned jar rather than loaded. Adding a
/// `particle_facts_1211.json` (name -> raw id, header-pinned like
/// `sound_facts_1211.json`) and reading it here retires the whole function; the
/// ids are the only part that must come from data, the payload shapes are codec
/// behaviour.
fn particle_id(n: &str) -> Option<i32> {
    for (k, v) in [
        ("flame", 31),
        ("heart", 42),
        ("crit", 5),
        ("happy_villager", 40),
        ("explosion", 22),
        ("smoke", 56),
        ("end_rod", 19),
        ("totem_of_undying", 62),
        ("portal", 54),
        ("dragon_breath", 7),
        ("angry_villager", 0),
        ("note", 52),
        ("snowflake", 88),
        ("soul", 38),
        ("soul_fire_flame", 37),
        ("campfire_cosy_smoke", 71),
        ("gust", 102),
        ("small_gust", 103),
        ("gust_emitter_large", 104),
        ("gust_emitter_small", 105),
        ("trial_spawner_detection", 106),
        ("trial_spawner_detection_ominous", 107),
        ("vault_connection", 108),
        ("infested", 109),
        ("item_cobweb", 47),
        ("ominous_spawning", 110),
        ("raid_omen", 111),
        ("trial_omen", 112),
        ("enchanted_hit", 17),
        ("large_smoke", 49),
        ("cloud", 4),
        ("splash", 64),
        ("rain", 55),
        ("composter", 41),
        ("firework", 29),
        ("flash", 39),
        ("glow", 94),
        ("sculk_soul", 34),
        ("sonic_boom", 27),
        ("cherry_leaves", 33),
        ("poof", 53),
        // The families `/particle` must be able to name: the payload-bearing
        // ones above, plus the three `item_*` siblings, which are
        // `SimpleParticleType` and therefore carry no payload.
        ("block", 1),
        ("block_marker", 2),
        ("bubble", 3),
        ("dust", 13),
        ("dust_color_transition", 14),
        ("enchant", 18),
        ("entity_effect", 20),
        ("falling_dust", 28),
        ("sculk_charge", 35),
        ("item", 44),
        ("vibration", 45),
        ("item_slime", 46),
        ("item_cobweb", 47),
        ("item_snowball", 48),
        ("lava", 50),
        ("shriek", 99),
        ("dust_pillar", 105),
    ] {
        if k == n {
            return Some(v);
        }
    }
    None
}

/// How many command tokens the particle's own options take, i.e. the `{...}`
/// compound vanilla's `ParticleArgument` decodes through
/// `ParticleType.codec()`. `0` for a `SimpleParticleType`, whose `level_particles`
/// entry ends at the type id.
///
/// Megu spells the same values positionally (`/particle dust 1 0 0 1`) because
/// the `{...}` compound is parsed by `brigadier`'s SNBT reader, which is private
/// to `mod brigadier`; the payload [`particle_options_wire`] writes is the
/// vanilla codec's, so the two spellings agree on the wire.
fn particle_option_arity(name: &str) -> usize {
    match name {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" => 1,
        "dust" => 4,
        "dust_color_transition" => 7,
        "item" => 1,
        "sculk_charge" => 1,
        "shriek" => 1,
        "entity_effect" => 1,
        "vibration" => 4,
        _ => 0,
    }
}

/// `ParticleOptions.STREAM_CODEC`'s per-family body: the bytes vanilla writes
/// *after* the particle type id.
///
/// Every arm is read off the pinned jar's option codec, and each one is what
/// `client-app`'s `DecodedParticleOptions` (`read_particle_options`) reads back:
///
/// | id | family | body |
/// |---|---|---|
/// | 1, 2, 28, 105 | `block`, `block_marker`, `falling_dust`, `dust_pillar` | `VarInt` block-state id (`ByteBufCodecs.registry`, no `+1`) |
/// | 13 | `dust` | 4 × `f32`: red, green, blue, scale (`Vector3f` + `FLOAT`) |
/// | 14 | `dust_color_transition` | 7 × `f32`: from RGB, to RGB, scale |
/// | 20 | `entity_effect` | `i32` ARGB (`ByteBufCodecs.INT`) |
/// | 35 | `sculk_charge` | `f32` roll |
/// | 44 | `item` | `ItemStack.STREAM_CODEC` (count, item, components) |
/// | 45 | `vibration` | position source (`VarInt` 0 block = packed pos, 1 entity = id + eye height), then `VarInt` ticks |
/// | 99 | `shriek` | `VarInt` delay |
///
/// `item_slime`, `item_cobweb` and `item_snowball` are `SimpleParticleType` in
/// 1.21.1 even though their names suggest the item codec: they end at the type
/// id, so giving them an item argument would emit a payload the client never
/// reads and desync every later packet.
///
/// `None` when the name takes no options, when `args` is not the arity
/// [`particle_option_arity`] asked for, or when a token does not parse — the
/// caller reports the syntax error instead of emitting a truncated record, which
/// a client would read as the head of the next packet.
fn particle_options_wire(name: &str, args: &[&str]) -> Option<Vec<u8>> {
    if args.len() != particle_option_arity(name) {
        return None;
    }
    let mut out = Vec::new();
    let float = |token: &str| token.parse::<f32>().ok().filter(|f| f.is_finite());
    match name {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" => {
            let state = name_to_state(args[0])?;
            write_varint(&mut out, i64::from(state));
        }
        "dust" | "dust_color_transition" => {
            for &token in args {
                out.extend_from_slice(&float(token)?.to_be_bytes());
            }
        }
        "entity_effect" => {
            let argb = particle_color_argb(args[0])?;
            out.extend_from_slice(&argb.to_be_bytes());
        }
        "sculk_charge" => {
            out.extend_from_slice(&float(args[0])?.to_be_bytes());
        }
        "item" => {
            let item = item_id_by_name(args[0].trim_start_matches("minecraft:"))?;
            out.extend_from_slice(&slot_wire(&(item, 1, Vec::new())));
        }
        "shriek" => {
            let delay = args[0].parse::<i32>().ok().filter(|d| *d >= 0)?;
            write_varint(&mut out, i64::from(delay));
        }
        "vibration" => {
            // Block position source only: `BlockPositionSource`'s payload is the
            // packed `BlockPos` long, and an entity source needs a live entity id
            // this command has no argument for.
            let coord = |token: &str| token.parse::<f64>().ok().filter(|v| v.abs() < 3.0e7);
            let (x, y, z) = (coord(args[0])?, coord(args[1])?, coord(args[2])?);
            let ticks = args[3].parse::<i32>().ok().filter(|t| *t >= 0)?;
            write_varint(&mut out, 0);
            write_pos(&mut out, x.floor() as i32, y.floor() as i32, z.floor() as i32);
            write_varint(&mut out, i64::from(ticks));
        }
        _ => return None,
    }
    Some(out)
}

/// `ColorParticleOption`'s `i32` argument: `#RRGGBB`, `0xRRGGBB` (both opaque) or
/// a decimal/`0x` ARGB value.
fn particle_color_argb(token: &str) -> Option<i32> {
    let (digits, opaque) = if let Some(hex) = token.strip_prefix('#') {
        (hex, true)
    } else if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
        (hex, hex.len() <= 6)
    } else {
        return token
            .parse::<i64>()
            .ok()
            .and_then(|v| i32::try_from(v).ok());
    };
    let value = u32::from_str_radix(digits, 16).ok()?;
    if value > 0x00FF_FFFF && opaque {
        return None;
    }
    Some(if opaque { (0xFF00_0000 | value) as i32 } else { value as i32 })
}

fn resource_pack_pkt() -> Option<Vec<u8>> {
    let (url, hash) = pack_info().as_ref()?;
    let mut p = Vec::new();
    p.extend_from_slice(&[0xabu8; 16]); // uuid
    write_str(&mut p, url);
    write_str(&mut p, hash);
    p.push(resource_pack_required() as u8);
    p.push(0); // no prompt
    Some(p)
}
/// Whether the configured resource pack is mandatory. The server config's
/// `resource_pack_required` key boots into `MEGU_RESOURCE_PACK_REQUIRED`;
/// a Vanilla `server.properties` says `require-resource-pack`. Either marks the
/// pack required.
fn resource_pack_required() -> bool {
    fn truthy(value: &str) -> bool {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    }
    std::env::var("MEGU_RESOURCE_PACK_REQUIRED").is_ok_and(|v| truthy(&v))
        || server_properties_lookup("require-resource-pack").is_some_and(|v| truthy(&v))
}

// ---------- config blob replay ----------
// Registry packet order in the vanilla 1.21.1 configuration capture.
const SYNCED_REGISTRIES: [&str; 11] = [
    "worldgen/biome",
    "chat_type",
    "trim_pattern",
    "trim_material",
    "wolf_variant",
    "painting_variant",
    "dimension_type",
    "damage_type",
    "banner_pattern",
    "enchantment",
    "jukebox_song",
];

/// Build Configuration 0x07 payloads (starting at the registry ID) from pack
/// files in low-to-high priority order. Directory and ZIP readers supply paths
/// relative to the pack root. A partial input emits only its populated registries.
fn build_registry_data_payloads<'a>(
    packs: impl IntoIterator<Item = impl IntoIterator<Item = (&'a str, &'a [u8])>>,
) -> Result<Vec<Vec<u8>>, String> {
    let mut registries = std::collections::BTreeMap::<_, std::collections::BTreeMap<_, _>>::new();
    for (priority, files) in packs.into_iter().enumerate() {
        for (file, json) in files {
            let Some((namespace, relative)) = file
                .strip_prefix("data/")
                .and_then(|path| path.split_once('/'))
            else {
                continue;
            };
            let Some(relative) = relative.strip_suffix(".json") else {
                continue;
            };
            let Some((kind, path)) = SYNCED_REGISTRIES.iter().find_map(|&kind| {
                let path = relative.strip_prefix(kind)?.strip_prefix('/')?;
                Some((kind, path))
            }) else {
                continue;
            };
            // Vanilla ResourceLocation orders by path, then by namespace.
            let previous = registries
                .entry(kind)
                .or_default()
                .insert((path, namespace), (priority, file, json));
            if previous.is_some_and(|(previous_priority, _, _)| previous_priority == priority) {
                return Err(format!("duplicate registry file {file} in one datapack"));
            }
        }
    }

    let mut payloads = Vec::new();
    for kind in SYNCED_REGISTRIES {
        let Some(entries) = registries.remove(kind) else {
            continue;
        };
        let mut payload = Vec::new();
        write_str(&mut payload, &format!("minecraft:{kind}"));
        let count = i32::try_from(entries.len()).map_err(|_| "too many registry entries")?;
        write_varint(&mut payload, i64::from(count));
        for ((path, namespace), (_, file, json)) in entries {
            let location = brigadier_wire::ResourceLocation::new(namespace, path)
                .map_err(|_| format!("invalid registry entry path {file}"))?;
            let id = location.to_string();
            if id.len() > 32_767 || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(format!("invalid registry entry path {file}"));
            }
            let mut tag =
                nbt::registry_json_to_nbt(json).map_err(|err| format!("{file}: {err}"))?;
            if kind == "worldgen/biome" {
                // Biome's network codec carries only the climate and effects.
                if let nbt::Tag::Compound(fields) = &mut tag {
                    for field in [
                        "carvers",
                        "features",
                        "spawn_costs",
                        "spawners",
                        "creature_spawn_probability",
                    ] {
                        fields.remove(&nbt::NbtString::text(field));
                    }
                }
            }
            write_str(&mut payload, &id);
            payload.push(1); // Optional NBT is present for every entry.
            payload.extend(nbt::write_network_nbt(&tag).map_err(|err| format!("{file}: {err}"))?);
        }
        payloads.push(payload);
    }
    Ok(payloads)
}

fn registry_pack_files(
    base: &std::path::Path,
    zip: bool,
) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    if zip {
        let mut bytes = Vec::new();
        std::fs::File::open(base)?
            .take(ZIP_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        return (bytes.len() <= ZIP_MAX_BYTES)
            .then(|| zip_datapack_entries(&bytes))
            .flatten()
            .ok_or_else(|| std::io::Error::other("invalid or unsupported registry datapack ZIP"));
    }
    let data = base.join("data");
    let namespaces = match std::fs::read_dir(data) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for namespace in namespaces {
        let namespace = namespace?;
        if !namespace.file_type()?.is_dir() {
            continue;
        }
        for kind in SYNCED_REGISTRIES {
            let mut dirs = vec![namespace.path().join(kind)];
            while let Some(dir) = dirs.pop() {
                let entries = match std::fs::read_dir(dir) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                for entry in entries {
                    let entry = entry?;
                    let file_type = entry.file_type()?;
                    let path = entry.path();
                    if file_type.is_dir() {
                        dirs.push(path);
                    } else if file_type.is_file() && path.extension().is_some_and(|e| e == "json") {
                        if let Some(name) = path.strip_prefix(base).ok().and_then(|p| p.to_str()) {
                            files.push((name.replace('\\', "/"), std::fs::read(path)?));
                        }
                    }
                }
            }
        }
    }
    Ok(files)
}

fn load_registry_overlays(base: &std::path::Path) -> Result<Vec<Vec<u8>>, String> {
    let mut sources = datapack_sources(base);
    // The built-in pack is the base. User packs follow in the server's pack order.
    sources.sort_by_key(|(name, _, _)| name != "vanilla");
    let disabled = disabled_datapacks()
        .lock_unpoison()
        .clone();
    let mut packs = Vec::new();
    if !sources.iter().any(|(name, _, _)| name == "vanilla") {
        let mut jar_files = Vec::new();
        for kind in SYNCED_REGISTRIES {
            let prefix = format!("minecraft/{kind}/");
            for (relative, bytes) in vanilla_jar_worldgen_files(&prefix) {
                jar_files.push((format!("data/minecraft/{kind}/{relative}"), bytes.to_vec()));
            }
        }
        if !jar_files.is_empty() {
            // `jar_datapack` exposes the resolved (including bundler JAR) data
            // through the same reader used by worldgen and recipes. Keep it as
            // the lowest priority pack, before user datapacks.
            packs.push(jar_files);
        }
    }
    for (name, path, zip) in sources {
        if !disabled.contains(&name) {
            packs
                .push(registry_pack_files(&path, zip).map_err(|error| format!("{name}: {error}"))?);
        }
    }
    build_registry_data_payloads(packs.iter().map(|files| {
        files
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
    }))
}

fn captured_config_packets() -> Option<Vec<(i64, Vec<u8>)>> {
    let data = std::fs::read("config_packets.bin").ok()?;
    let mut packets = Vec::new();
    let mut input = data.as_slice();
    while !input.is_empty() {
        let len = usize::try_from(read_protocol_i32(&mut input)?).ok()?;
        let (packet, rest) = input.split_at_checked(len)?;
        let id = read_protocol_i32(&mut &packet[..])?;
        packets.push((i64::from(id), packet.to_vec()));
        input = rest;
    }
    Some(packets)
}

fn registry_wire_name<'a>(input: &mut &'a [u8]) -> Option<&'a str> {
    let len = usize::try_from(read_protocol_i32(input)?).ok()?;
    let (name, rest) = input.split_at_checked(len)?;
    *input = rest;
    std::str::from_utf8(name).ok()
}

fn config_registry_header(packet: &[u8]) -> Option<(&str, &[u8])> {
    let mut input = packet;
    (read_protocol_i32(&mut input)? == 0x07).then_some(())?;
    let name = registry_wire_name(&mut input)?;
    Some((name, input))
}

fn registry_wire_entries(mut input: &[u8]) -> Option<Vec<(&str, &[u8])>> {
    let count = read_protocol_i32(&mut input)?;
    if !(0..=4096).contains(&count) {
        return None;
    }
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = registry_wire_name(&mut input)?;
        let entry = input;
        let (&has_nbt, body) = input.split_first()?;
        let mut end = 0;
        match has_nbt {
            0 => {}
            1 if nbt_wire_skip(body, &mut end, 0) => {}
            _ => return None,
        }
        let (entry, rest) = entry.split_at_checked(1 + end)?;
        entries.push((name, entry));
        input = rest;
    }
    input.is_empty().then_some(entries)
}

/// Per-registry NBT field-path type schema built from every vanilla reference
/// payload of one synced registry (`0x07`), so a datapack adding a
/// codec-optional field (for example `effects.particle` on a biome vanilla
/// leaves particle-free) inherits the exact `NbtOps` wire tag from sibling
/// entries without guessing.
#[derive(Clone, Debug)]
enum RegistryFieldSchema {
    Compound(BTreeMap<nbt::NbtString, RegistryFieldSchema>),
    List(u8, Option<Box<RegistryFieldSchema>>),
    Leaf(nbt::Tag),
}

impl RegistryFieldSchema {
    fn from_tag(tag: &nbt::Tag) -> Self {
        match tag {
            nbt::Tag::Compound(fields) => {
                let mut map = BTreeMap::new();
                for (key, value) in fields {
                    map.insert(key.clone(), Self::from_tag(value));
                }
                Self::Compound(map)
            }
            nbt::Tag::List(kind, elems) => {
                let mut elem_schema: Option<Self> = None;
                for elem in elems {
                    match &mut elem_schema {
                        Some(existing) => existing.merge_tag(elem),
                        None => elem_schema = Some(Self::from_tag(elem)),
                    }
                }
                Self::List(*kind, elem_schema.map(Box::new))
            }
            other => Self::Leaf(other.clone()),
        }
    }

    fn merge_tag(&mut self, tag: &nbt::Tag) {
        match (self, tag) {
            (Self::Compound(fields), nbt::Tag::Compound(other)) => {
                for (key, value) in other {
                    if let Some(existing) = fields.get_mut(key) {
                        existing.merge_tag(value);
                    } else {
                        fields.insert(key.clone(), Self::from_tag(value));
                    }
                }
            }
            (Self::List(kind, elem_schema), nbt::Tag::List(other_kind, elems)) => {
                if *kind == 0 && *other_kind != 0 {
                    *kind = *other_kind;
                }
                for elem in elems {
                    match elem_schema {
                        Some(existing) => existing.merge_tag(elem),
                        None => *elem_schema = Some(Box::new(Self::from_tag(elem))),
                    }
                }
            }
            _ => {}
        }
    }

    fn field(&self, key: &nbt::NbtString) -> Option<&Self> {
        match self {
            Self::Compound(fields) => fields.get(key),
            _ => None,
        }
    }
}

fn build_registry_field_schema(entries: &[(&str, Vec<u8>)]) -> Option<RegistryFieldSchema> {
    let mut schema: Option<RegistryFieldSchema> = None;
    for (_, payload) in entries {
        let Some((&1, mut body)) = payload.split_first() else {
            continue;
        };
        let Ok(tag) = nbt::read_network_nbt(&mut body) else {
            continue;
        };
        match &mut schema {
            Some(existing) => existing.merge_tag(&tag),
            None => schema = Some(RegistryFieldSchema::from_tag(&tag)),
        }
    }
    schema
}

/// One registry entry payload (`[has-data][network NBT]`) re-encoded against
/// the reference payload the official server sent for the same registry entry
/// and the per-registry field-path type schema merged from all sibling vanilla
/// entries of that registry.
///
/// Vanilla packs a synced registry with each element's codec bound to `NbtOps`
/// (`RegistrySynchronization.packRegistry`), so a field's NBT tag *is* the
/// codec's type — `Codec.FLOAT` writes TAG_Float (`ambient_light`,
/// `temperature`, `downfall`, `particle.probability`), `Codec.LONG` writes
/// TAG_Long (`fixed_time`) — and a JSON key the codec never declares is
/// ignored. A field the pack adds that this specific vanilla entry omitted
/// inherits its NBT type from `registry_schema` when another vanilla entry in
/// the same registry declares that field path; truly unknown fields are logged
/// and dropped rather than guessed.
fn overlay_registry_entry(
    reference: &[u8],
    overlay: &[u8],
    registry_schema: Option<&RegistryFieldSchema>,
    entry: &str,
) -> Option<Vec<u8>> {
    let (Some((&1, reference_body)), Some((&1, overlay_body))) =
        (reference.split_first(), overlay.split_first())
    else {
        // One side carries no payload: there is no reference shape to inherit.
        return Some(overlay.to_vec());
    };
    let mut input = reference_body;
    let reference_tag = nbt::read_network_nbt(&mut input).ok()?;
    let mut input = overlay_body;
    let overlay_tag = nbt::read_network_nbt(&mut input).ok()?;
    let mut undeclared = Vec::new();
    let merged = overlay_onto_reference(
        &reference_tag,
        &overlay_tag,
        registry_schema,
        entry,
        &mut undeclared,
    );
    if !undeclared.is_empty() {
        eprintln!(
            "[spine] registry overlay for {entry} supplies fields the vanilla payload does not declare: {undeclared:?}"
        );
    }
    if merged == reference_tag {
        // Nothing a pack changed: keep the reference bytes, order included.
        return Some(reference.to_vec());
    }
    let mut out = vec![1];
    out.extend(nbt::write_network_nbt(&merged).ok()?);
    Some(out)
}

/// The numeric value of any NBT number, so a field keeps the reference's tag
/// and takes the overlay's value.
fn nbt_number(value: &nbt::Tag) -> Option<f64> {
    match value {
        nbt::Tag::Byte(v) => Some(f64::from(*v)),
        nbt::Tag::Short(v) => Some(f64::from(*v)),
        nbt::Tag::Int(v) => Some(f64::from(*v)),
        nbt::Tag::Long(v) => Some(*v as f64),
        nbt::Tag::Float(v) => Some(f64::from(f32::from_bits(*v))),
        nbt::Tag::Double(v) => Some(f64::from_bits(*v)),
        _ => None,
    }
}

fn coerce_leaf_tag(reference: &nbt::Tag, overlay: &nbt::Tag) -> nbt::Tag {
    if let (nbt::Tag::ByteArray(_), nbt::Tag::List(_, over)) = (reference, overlay) {
        let values: Option<Vec<u8>> = over.iter().map(|v| nbt_number(v).map(|n| n as i8 as u8)).collect();
        if let Some(values) = values {
            return nbt::Tag::ByteArray(values);
        }
    }
    if let (nbt::Tag::IntArray(_), nbt::Tag::List(_, over)) = (reference, overlay) {
        let values: Option<Vec<i32>> = over.iter().map(|v| nbt_number(v).map(|n| n as i32)).collect();
        if let Some(values) = values {
            return nbt::Tag::IntArray(values);
        }
    }
    if let (nbt::Tag::LongArray(_), nbt::Tag::List(_, over)) = (reference, overlay) {
        let values: Option<Vec<i64>> = over.iter().map(|v| nbt_number(v).map(|n| n as i64)).collect();
        if let Some(values) = values {
            return nbt::Tag::LongArray(values);
        }
    }
    let Some(number) = nbt_number(overlay) else {
        return overlay.clone();
    };
    match reference {
        nbt::Tag::Byte(_) => nbt::Tag::Byte(number as i8),
        nbt::Tag::Short(_) => nbt::Tag::Short(number as i16),
        nbt::Tag::Int(_) => nbt::Tag::Int(number as i32),
        nbt::Tag::Long(_) => nbt::Tag::Long(number as i64),
        nbt::Tag::Float(_) => nbt::Tag::Float((number as f32).to_bits()),
        nbt::Tag::Double(_) => nbt::Tag::Double(number.to_bits()),
        _ => overlay.clone(),
    }
}

fn coerce_to_schema(
    schema: &RegistryFieldSchema,
    overlay: &nbt::Tag,
    trail: &str,
    undeclared: &mut Vec<String>,
) -> nbt::Tag {
    match (schema, overlay) {
        (RegistryFieldSchema::Compound(fields), nbt::Tag::Compound(over)) => {
            let mut out = BTreeMap::new();
            for (key, value) in over {
                let path = format!("{trail}/{}", key.to_utf8().unwrap_or_default());
                match fields.get(key) {
                    Some(field_schema) => {
                        out.insert(
                            key.clone(),
                            coerce_to_schema(field_schema, value, &path, undeclared),
                        );
                    }
                    None => undeclared.push(path),
                }
            }
            nbt::Tag::Compound(out)
        }
        (RegistryFieldSchema::List(kind, elem_schema), nbt::Tag::List(over_kind, over)) => {
            let target_kind = if *kind != 0 { *kind } else { *over_kind };
            let items = over
                .iter()
                .map(|value| match elem_schema {
                    Some(es) => coerce_to_schema(es, value, trail, undeclared),
                    None => value.clone(),
                })
                .collect();
            nbt::Tag::List(target_kind, items)
        }
        (RegistryFieldSchema::Leaf(reference), over) => coerce_leaf_tag(reference, over),
        _ => overlay.clone(),
    }
}

/// `overlay`'s values carried in `reference`'s NBT types, falling back to the
/// per-registry `schema` for codec-optional fields omitted by this specific
/// vanilla entry. Fields absent from both are appended to `undeclared`.
fn overlay_onto_reference(
    reference: &nbt::Tag,
    overlay: &nbt::Tag,
    schema: Option<&RegistryFieldSchema>,
    trail: &str,
    undeclared: &mut Vec<String>,
) -> nbt::Tag {
    if let (nbt::Tag::Compound(base), nbt::Tag::Compound(over)) = (reference, overlay) {
        let mut out = base.clone();
        for (key, value) in over {
            let path = format!("{trail}/{}", key.to_utf8().unwrap_or_default());
            let child_schema = schema.and_then(|s| s.field(key));
            match base.get(key) {
                Some(existing) => {
                    out.insert(
                        key.clone(),
                        overlay_onto_reference(existing, value, child_schema, &path, undeclared),
                    );
                }
                None => match child_schema {
                    Some(field_schema) => {
                        out.insert(
                            key.clone(),
                            coerce_to_schema(field_schema, value, &path, undeclared),
                        );
                    }
                    None => undeclared.push(path),
                },
            }
        }
        return nbt::Tag::Compound(out);
    }
    if let (nbt::Tag::List(kind, base), nbt::Tag::List(_, over)) = (reference, overlay) {
        if base.len() == over.len() {
            let elem_schema = match schema {
                Some(RegistryFieldSchema::List(_, es)) => es.as_deref(),
                _ => None,
            };
            return nbt::Tag::List(
                *kind,
                base.iter()
                    .zip(over)
                    .map(|(existing, value)| {
                        overlay_onto_reference(existing, value, elem_schema, trail, undeclared)
                    })
                    .collect(),
            );
        }
    }
    coerce_leaf_tag(reference, overlay)
}

fn merge_registry_overlays(config: &mut [(i64, Vec<u8>)], overlays: &[Vec<u8>]) -> Option<()> {
    let mut pending = HashMap::new();
    for payload in overlays {
        let mut body = payload.as_slice();
        let name = registry_wire_name(&mut body)?;
        pending.insert(name, registry_wire_entries(body)?);
    }
    let mut replacements = Vec::new();
    for (index, (_, packet)) in config.iter().enumerate().filter(|(_, (id, _))| *id == 0x07) {
        let (name, body) = config_registry_header(packet)?;
        let Some(entries) = pending.remove(name) else {
            continue;
        };
        let mut overrides: HashMap<_, _> = entries.iter().copied().collect();
        let mut ordered: Vec<(&str, Vec<u8>)> = registry_wire_entries(body)?
            .into_iter()
            .map(|(id, payload)| (id, payload.to_vec()))
            .collect();
        let schema = build_registry_field_schema(&ordered);
        for (id, payload) in &mut ordered {
            if let Some(replacement) = overrides.remove(id) {
                let Some(merged) = overlay_registry_entry(
                    payload.as_slice(),
                    replacement,
                    schema.as_ref(),
                    id,
                )
                else {
                    eprintln!(
                        "[spine] registry overlay for {name}/{} does not decode against the reference payload",
                        *id
                    );
                    return None;
                };
                *payload = merged;
            }
        }
        // Keep baseline numeric IDs stable for Update Tags, chunk biome IDs and
        // dimension IDs. New entries are appended in the builder's order.
        ordered.extend(
            entries
                .into_iter()
                .filter(|(id, _)| overrides.contains_key(id))
                .map(|(id, payload)| (id, payload.to_vec())),
        );
        let mut merged = vec![0x07];
        write_str(&mut merged, name);
        write_varint(&mut merged, ordered.len() as i64);
        for (id, payload) in ordered {
            write_str(&mut merged, id);
            merged.extend_from_slice(&payload);
        }
        replacements.push((index, merged));
    }
    if !pending.is_empty() {
        return None;
    }
    for (index, packet) in replacements {
        config[index].1 = packet;
    }
    Some(())
}

fn config_packet_body(packet: &[u8], expected: i64) -> Option<&[u8]> {
    let mut body = packet;
    (read_varint(&mut body) == Some(expected)).then_some(body)
}

/// Structural completeness required of any configuration stream this server
/// may put on the wire: one known-packs offer, every synced registry a 1.21.1
/// client needs, and the update-tags packet. Extra operator packets are fine;
/// malformed or missing required packets are not.
fn validate_config_exchange_packets(config: &[(i64, Vec<u8>)]) -> Result<(), String> {
    let Some((_, known)) = config
        .iter()
        .find(|(id, _)| *id == CONFIG_S2C_SELECT_KNOWN_PACKS_767)
    else {
        return Err("configuration stream lacks select_known_packs 0x0e".to_string());
    };
    let body = config_packet_body(known, CONFIG_S2C_SELECT_KNOWN_PACKS_767)
        .ok_or_else(|| "malformed select_known_packs packet id".to_string())?;
    if decode_client_known_packs_0x07(body).is_none() {
        return Err("malformed select_known_packs body".to_string());
    }

    for registry in SYNCED_REGISTRIES {
        let want = format!("minecraft:{registry}");
        let mut matching = config
            .iter()
            .filter(|(id, _)| *id == CONFIG_S2C_REGISTRY_DATA_767)
            .filter_map(|(_, packet)| {
                let (name, entries) = config_registry_header(packet)?;
                (name == want).then_some(entries)
            });
        let Some(entries) = matching.next() else {
            return Err(format!(
                "configuration stream lacks registry_data for {want}"
            ));
        };
        if registry_wire_entries(entries).is_none_or(|entries| entries.is_empty()) {
            return Err(format!("malformed or empty registry_data for {want}"));
        }
        if matching.next().is_some() {
            return Err(format!("duplicate registry_data for {want}"));
        }
    }

    let Some((_, tags)) = config.iter().find(|(id, _)| *id == 0x0d) else {
        return Err("configuration stream lacks update_tags 0x0d".to_string());
    };
    let body = config_packet_body(tags, 0x0d)
        .ok_or_else(|| "malformed update_tags packet id".to_string())?;
    if update_tags_wire_decode(body).is_none() {
        return Err("malformed update_tags body".to_string());
    }
    Ok(())
}

/// Build the configuration stream from the resolved vanilla datapack when no
/// captured vanilla blob exists. The pack ordering is the same one used for
/// datapack overlays: extracted vanilla or the official JAR as the base pack,
/// then enabled operator packs. `Select Known Packs` names the vanilla core
/// pack version 1.21.1, the registry packets carry the complete synced set,
/// and Update Tags carries the live resolved tag map (possibly empty in a
/// data-less validation pass, but always structurally present).
fn synthesize_vanilla_config_packets() -> Result<Vec<(i64, Vec<u8>)>, String> {
    let overlays = load_registry_overlays(std::path::Path::new(DATAPACK_DIRECTORY))?;
    if overlays.len() != SYNCED_REGISTRIES.len() {
        return Err(format!(
            "vanilla datapack supplied {} of {} synced registries",
            overlays.len(),
            SYNCED_REGISTRIES.len()
        ));
    }

    let packs = [KnownPackEntry {
        namespace: "minecraft".to_string(),
        id: "core".to_string(),
        version: "1.21.1".to_string(),
    }];
    let known = encode_select_known_packs_0x0e(&packs);
    let mut features = Vec::new();
    write_varint(&mut features, 0x0c);
    write_varint(&mut features, 1);
    write_str(&mut features, "minecraft:vanilla");
    let mut config = vec![(0x0c, features), (CONFIG_S2C_SELECT_KNOWN_PACKS_767, known)];
    let mut seen = HashSet::new();
    for payload in overlays {
        let mut body = payload.as_slice();
        let name = registry_wire_name(&mut body)
            .ok_or_else(|| "synthetic registry payload lacks its registry name".to_string())?;
        if !name
            .strip_prefix("minecraft:")
            .is_some_and(|bare| SYNCED_REGISTRIES.contains(&bare))
        {
            return Err(format!("unexpected synced registry {name}"));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("duplicate synced registry {name}"));
        }
        let mut packet = Vec::with_capacity(payload.len() + 5);
        write_varint(&mut packet, CONFIG_S2C_REGISTRY_DATA_767);
        packet.extend_from_slice(&payload);
        config.push((CONFIG_S2C_REGISTRY_DATA_767, packet));
    }
    for registry in SYNCED_REGISTRIES {
        let name = format!("minecraft:{registry}");
        if !seen.contains(&name) {
            return Err(format!("vanilla datapack lacks synced registry {name}"));
        }
    }

    let mut tags = Vec::new();
    write_varint(&mut tags, 0x0d);
    tags.extend_from_slice(&update_tags_wire_payload());
    config.push((0x0d, tags));
    validate_config_exchange_packets(&config)?;
    Ok(config)
}

/// Pre-bind startup validation: either the pinned captured stream or a fully
/// synthesized stream from the resolved vanilla datapack must exist. This is
/// deliberately independent of socket state so `main` can fail fast before a
/// client ever reaches a half-empty configuration phase.
pub(crate) fn validate_config_exchange_ready() -> Result<(), String> {
    if let Some(config) = captured_config_packets() {
        return validate_config_exchange_packets(&config)
            .map_err(|error| format!("config_packets.bin is incomplete: {error}"));
    }
    if std::path::Path::new("config_packets.bin").exists() {
        return Err(
            "config_packets.bin exists but is not a readable protocol-767 capture".to_string(),
        );
    }
    let config = synthesize_vanilla_config_packets()?;
    validate_config_exchange_packets(&config)
}

fn load_config_packets() -> Vec<(i64, Vec<u8>)> {
    let mut config = match captured_config_packets() {
        Some(config) => config,
        None if !std::path::Path::new("config_packets.bin").exists() => {
            match synthesize_vanilla_config_packets() {
                Ok(config) => {
                    // No reference payloads exist on this path, so each entry's
                    // numeric NBT tags follow the pack JSON literal instead of
                    // the vanilla codec type. Say so rather than look vanilla.
                    eprintln!(
                        "[spine] configuration stream synthesised from the datapack (no reference registry payloads): numeric registry fields carry the JSON literal's NBT type, not the vanilla codec type"
                    );
                    config
                }
                Err(error) => {
                    eprintln!(
                        "[spine] missing config_packets.bin and no complete vanilla datapack stream: {error}. {}",
                        worldgen::VANILLA_DATA_MISSING
                    );
                    return Vec::new();
                }
            }
        }
        None => {
            eprintln!(
                "[spine] invalid config_packets.bin. {}",
                worldgen::VANILLA_DATA_MISSING
            );
            return Vec::new();
        }
    };
    match load_registry_overlays(std::path::Path::new(DATAPACK_DIRECTORY)) {
        Ok(overlays) => {
            if merge_registry_overlays(&mut config, &overlays).is_none() {
                eprintln!("[spine] unable to merge datapack registries into config_packets.bin");
            }
        }
        Err(error) => eprintln!("[spine] unable to load datapack registries: {error}"),
    }
    append_custom_dimension_types(&mut config);
    config_tags_merge(&mut config);
    config
}

/// The `minecraft:dimension_type` entry NBT a registered custom dimension declares,
/// in the field order the vanilla registry writer emits.
fn custom_dimension_type_nbt(spec: &worldgen::DimensionSpec) -> nbt::Tag {
    let b = |v: bool| nbt::Tag::Byte(v as i8);
    let t = nbt::NbtString::text;
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(t("piglin_safe"), b(spec.piglin_safe));
    fields.insert(t("has_raids"), b(spec.has_raids));
    fields.insert(
        t("monster_spawn_light_level"),
        nbt::Tag::Int(spec.monster_spawn_light_level),
    );
    fields.insert(
        t("monster_spawn_block_light_limit"),
        nbt::Tag::Int(spec.monster_spawn_block_light_limit),
    );
    fields.insert(t("natural"), b(spec.natural));
    fields.insert(
        t("ambient_light"),
        nbt::Tag::Float(spec.ambient_light.to_bits()),
    );
    if let Some(fixed_time) = spec.fixed_time {
        fields.insert(t("fixed_time"), nbt::Tag::Long(fixed_time));
    }
    fields.insert(
        t("infiniburn"),
        nbt::Tag::String(t(&spec.infiniburn)),
    );
    fields.insert(t("respawn_anchor_works"), b(spec.respawn_anchor_works));
    fields.insert(t("has_skylight"), b(spec.has_skylight));
    fields.insert(t("bed_works"), b(spec.bed_works));
    fields.insert(t("effects"), nbt::Tag::String(t(&spec.effects)));
    fields.insert(t("min_y"), nbt::Tag::Int(spec.min_y));
    fields.insert(t("height"), nbt::Tag::Int(spec.height));
    fields.insert(t("logical_height"), nbt::Tag::Int(spec.logical_height));
    fields.insert(
        t("coordinate_scale"),
        nbt::Tag::Double(spec.coordinate_scale.to_bits()),
    );
    fields.insert(t("ultrawarm"), b(spec.ultrawarm));
    fields.insert(t("has_ceiling"), b(spec.has_ceiling));
    nbt::Tag::Compound(fields)
}

/// Append the registered custom `dimension_type` entries to the merged `0x07` registry
/// packet — a datapack may already carry its type file (merged by the overlays), in
/// which case only the wire-id table learns its position — and record every entry's
/// wire index so `dim_type_wire_id` can answer for custom dimensions.
fn append_custom_dimension_types(config: &mut [(i64, Vec<u8>)]) {
    let specs = worldgen::custom_dimension_specs();
    if specs.is_empty() {
        return;
    }
    for (_, packet) in config.iter_mut().filter(|(id, _)| *id == 0x07) {
        let Some((name, body)) = config_registry_header(packet) else {
            continue;
        };
        if name != "minecraft:dimension_type" {
            continue;
        }
        let Some(entries) = registry_wire_entries(body) else {
            continue;
        };
        let mut ids: HashMap<String, i32> = entries
            .iter()
            .enumerate()
            .map(|(index, (entry, _))| (entry.to_string(), index as i32))
            .collect();
        let mut appended = Vec::new();
        for spec in &specs {
            if ids.contains_key(spec.type_key) {
                continue;
            }
            let Ok(nbt) = nbt::write_network_nbt(&custom_dimension_type_nbt(spec)) else {
                eprintln!("[spine] cannot encode dimension_type {}", spec.type_key);
                continue;
            };
            let mut entry = Vec::new();
            entry.push(1); // Optional NBT present.
            entry.extend_from_slice(&nbt);
            let index = (entries.len() + appended.len()) as i32;
            ids.insert(spec.type_key.to_string(), index);
            appended.push((spec.type_key, entry));
        }
        {
            let mut table = dim_type_entry_ids().lock_unpoison();
            for spec in &specs {
                if let Some(&index) = ids.get(spec.type_key) {
                    table.insert(spec.type_key, index);
                }
            }
        }
        if appended.is_empty() {
            continue;
        }
        let count = entries.len() + appended.len();
        let mut merged = vec![0x07];
        write_str(&mut merged, name);
        write_varint(&mut merged, count as i64);
        for (id, payload) in entries {
            write_str(&mut merged, id);
            merged.extend_from_slice(payload);
        }
        for (id, payload) in appended {
            write_str(&mut merged, id);
            merged.extend_from_slice(&payload);
        }
        *packet = merged;
    }
}

/// `type_key -> wire index` for the `minecraft:dimension_type` entries registered
/// custom dimensions reference, published by `append_custom_dimension_types` when the
/// config blob is built.
fn dim_type_entry_ids() -> &'static Mutex<HashMap<&'static str, i32>> {
    &server_stores_root().dim_type_entry_ids
}

/// `minecraft:damage_type` registry name -> wire index for the merged config
/// stream every client receives. Damage Events need the same id space the
/// Registry Data packet published, so the table is built once from the same
/// `load_config_packets` output rather than per victim.
fn damage_type_wire_ids_from_config(config: &[(i64, Vec<u8>)]) -> HashMap<String, i32> {
    let mut registry = None;
    for (_, packet) in config.iter().filter(|(id, _)| *id == 0x07) {
        let Some((name, body)) = config_registry_header(packet) else {
            continue;
        };
        if name == "minecraft:damage_type" {
            registry = Some(body);
            break;
        }
    }
    let Some(entries) = registry.and_then(registry_wire_entries) else {
        return HashMap::new();
    };
    entries
        .into_iter()
        .take(MAX_DAMAGE_TYPE_WIRE_IDS)
        .enumerate()
        .map(|(index, (name, _))| (name.to_string(), index as i32))
        .collect()
}

const MAX_DAMAGE_TYPE_WIRE_IDS: usize = 4096;

fn damage_type_wire_ids() -> &'static HashMap<String, i32> {
    static IDS: OnceLock<HashMap<String, i32>> = OnceLock::new();
    IDS.get_or_init(|| damage_type_wire_ids_from_config(&load_config_packets()))
}

/// Wire id for a bare or `minecraft:`-prefixed damage type id.
pub(crate) fn damage_type_wire_id(damage_type: &str) -> Option<i32> {
    let bare = damage_type.trim_start_matches("minecraft:");
    damage_type_wire_ids()
        .get(&format!("minecraft:{bare}"))
        .copied()
}

/// S2C `0x55` SetChunkCacheRadius + `0x62` SetSimulationDistance: sent right
/// after Join Game and whenever the client's effective view distance changes.
/// Both radii come from the live server config (`MEGU_VIEW_DISTANCE` /
/// `MEGU_SIMULATION_DISTANCE`, `server.toml`/`server.properties` included,
/// each clamped to Vanilla's `2..=32`).
fn send_view_distance(s: &mut TcpStream, view: i32) {
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(view));
    let _ = send_packet(s, 0x55, p);
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(live_simulation_distance()));
    let _ = send_packet(s, 0x62, p);
}

/// Decode protocol 767 Client Information; view distance is a signed Byte.
/// The connection bounds the requested value, not the packet decoder.
fn client_info_view_distance(body: &[u8]) -> Option<i32> {
    let mut p = body;
    let len = usize::try_from(read_protocol_i32(&mut p)?).ok()?;
    if len > 64 || p.len() < len {
        return None;
    }
    let locale = std::str::from_utf8(&p[..len]).ok()?;
    if locale.encode_utf16().count() > 16 {
        return None;
    }
    p = &p[len..];
    let view = *p.first()? as i8 as i32;
    p = &p[1..];
    if !(0..=2).contains(&read_protocol_i32(&mut p)?) {
        return None;
    } // chat mode
    if p.len() < 2 {
        return None;
    }
    p = &p[2..]; // chat colours and skin parts
    if !(0..=1).contains(&read_protocol_i32(&mut p)?) {
        return None;
    } // main hand
    if p.len() != 2 {
        return None;
    } // filtering and server listings
    Some(view)
}

/// Configuration `0x00 client_information`: keep the requested view distance and
/// the **whole** announced record on the link.
///
/// Vanilla's `ClientInformation` is one value on the connection cookie
/// (`this.k = packet.clientInformation()`), so the play phase reads chat
/// visibility, skin parts, main hand, text filtering and server listing off it
/// before the client ever re-announces. Storing only the view distance is what
/// made a player who joined with chat `HIDDEN` keep receiving chat until they
/// touched an option.
///
/// `None` for a body the connection rejects, which the caller disconnects on.
/// The two decoders apply the same bounds, so `decode_client_information`
/// failing here means the validators disagree — fail closed rather than silently
/// keeping the vanilla defaults.
fn record_config_client_information(link: &mut ConfigLink, body: &[u8]) -> Option<i32> {
    let view = client_info_view_distance(body)?;
    link.client_information = Some(decode_client_information(body)?);
    link.client_view = view;
    Some(view)
}

