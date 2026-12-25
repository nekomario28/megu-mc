// SPDX-License-Identifier: LGPL-3.0-or-later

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
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
    let mut seen = client.seen.lock().unwrap_or_else(|e| e.into_inner());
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
    let chunks = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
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
    let view = *client.view.lock().unwrap_or_else(|e| e.into_inner());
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
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        // Stream and unload take the chunk lock before the socket. Keep the
        // audience check in that order so a delta cannot follow an unload.
        let chunks = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
        if !chunks.contains(&(cx, cz)) {
            continue;
        }
        let Ok(mut socket) = client.sock.lock() else {
            continue;
        };
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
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
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        let chunks = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
        if !chunks.contains(&(cx, cz)) {
            continue;
        }
        let Ok(mut socket) = client.sock.lock() else {
            continue;
        };
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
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
        let seen = client.seen.lock().unwrap_or_else(|e| e.into_inner());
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
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        let (id, packet) = mk(client);
        let Some(radius) = connection_limits::broadcast_radius(id, &packet) else {
            continue;
        };
        let (px, py, pz, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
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
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        let (px, py, pz, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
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
    let (v, n) = megu_core::varint::read_varlong_i64(&b[p..])
        .expect("read_varint_at: malformed varint");
    (v, p + n)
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
            Some((name_to_item("bucket")?, 1, Vec::new()))
        }
        "honey_bottle" | "dragon_breath" => {
            Some((name_to_item("glass_bottle")?, 1, Vec::new()))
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


