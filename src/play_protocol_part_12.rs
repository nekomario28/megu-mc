// SPDX-License-Identifier: LGPL-3.0-or-later

/// Create a frame at a nearby safe site, or unconditionally carve a 4x5x3
/// pocket with obsidian landing pads at the clamped target so players never
/// suffocate in solid terrain or step out into open air or lava.
fn materialize_nether_landing(
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
    policy: PortalSearchPolicy,
) -> (i32, i32, i32) {
    let min_y = crate::worldgen::min_y_dim(dim) + 1;
    let max_y = portal_floor_ceiling(dim);
    let (bx, by, bz) = find_safe_portal_site(dim, bx, by, bz, policy)
        .unwrap_or((bx, by.clamp(min_y, max_y), bz));
    let air = name_to_state("air").unwrap_or(0);
    let obsidian = name_to_state("obsidian").unwrap_or(2354);
    let portal = nether_portal_state_for(true);
    let is_solid_floor = |st: u32| {
        crate::block_registry::breg().map_or(st != 0, |reg| reg.is_solid(st) && !reg.is_liquid(st))
    };
    // Carve the front and back of the 4x5x3 pocket and lay obsidian floor pads
    // over open air or fluids at dz = +/-1.
    for dz in [-1, 1] {
        for dx in -1..=2 {
            if !is_solid_floor(block_at_dim(dim, bx + dx, by - 1, bz + dz)) {
                set_block_dim(dim, bx + dx, by - 1, bz + dz, obsidian);
                note_block_update_dim(dim, bx + dx, by - 1, bz + dz, obsidian);
            }
            for dy in 0..=3 {
                if block_at_dim(dim, bx + dx, by + dy, bz + dz) != air {
                    set_block_dim(dim, bx + dx, by + dy, bz + dz, air);
                    note_block_update_dim(dim, bx + dx, by + dy, bz + dz, air);
                }
            }
        }
    }
    // Unconditionally materialize the 4x5 obsidian frame and 2x3 portal interior.
    for dx in -1..=2 {
        for dy in [-1, 3] {
            set_block_dim(dim, bx + dx, by + dy, bz, obsidian);
            note_block_update_dim(dim, bx + dx, by + dy, bz, obsidian);
        }
    }
    for dy in 0..3 {
        for dx in [-1, 2] {
            set_block_dim(dim, bx + dx, by + dy, bz, obsidian);
            note_block_update_dim(dim, bx + dx, by + dy, bz, obsidian);
        }
        for dx in 0..=1 {
            set_block_dim(dim, bx + dx, by + dy, bz, portal);
            note_block_update_dim(dim, bx + dx, by + dy, bz, portal);
        }
    }
    (bx, by, bz)
}

/// The six face neighbours a `Level.setBlock` update propagates to.
const NETHER_PORTAL_NEIGHBOURS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// `PortalShape.MAX_WIDTH * PortalShape.MAX_HEIGHT`: the largest portal vanilla
/// accepts is 21x21, so a flood-clear never has to walk more cells than that.
const NETHER_PORTAL_MAX_CELLS: usize = 21 * 21;

/// Every cell of the same portal state connected to `seed`, bounded at the 21x21
/// shape vanilla accepts. A stray portal cell that is no longer part of a complete
/// rectangle still belongs to the component — that is exactly what has to go.
fn connected_portal_cells(dim: DimId, seed: (i32, i32, i32)) -> Vec<(i32, i32, i32)> {
    let state = block_at_dim(dim, seed.0, seed.1, seed.2);
    if !is_nether_portal_state(state) {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::from([seed]);
    let mut stack = vec![seed];
    let mut cells = Vec::new();
    while let Some((x, y, z)) = stack.pop() {
        cells.push((x, y, z));
        if cells.len() >= NETHER_PORTAL_MAX_CELLS {
            break;
        }
        for (dx, dy, dz) in NETHER_PORTAL_NEIGHBOURS {
            let next = (x + dx, y + dy, z + dz);
            if seen.insert(next) && block_at_dim(dim, next.0, next.1, next.2) == state {
                stack.push(next);
            }
        }
    }
    cells
}

/// `NetherPortalBlock.updateShape`: a portal block survives a neighbour update only
/// while the rectangle it belongs to still scans as a complete frame, so removing a
/// frame block or any interior cell clears the whole portal. Vanilla reaches that
/// through the update cascade; one call here visits every portal the removed
/// position touches and drops an interior that no longer scans as a frame.
fn clear_detached_nether_portal(dim: DimId, x: i32, y: i32, z: i32) {
    for (dx, dy, dz) in NETHER_PORTAL_NEIGHBOURS {
        let seed = (x + dx, y + dy, z + dz);
        if !is_nether_portal_state(block_at_dim(dim, seed.0, seed.1, seed.2)) {
            continue;
        }
        // A portal whose frame still scans complete keeps its interior: the break
        // removed something outside the shape.
        if nether_portal_frame_at(dim, seed.0, seed.1, seed.2).is_some() {
            continue;
        }
        #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
        remove_aeronautics_portal_gates_at(dim, seed.0, seed.1, seed.2);
        for (px, py, pz) in connected_portal_cells(dim, seed) {
            if !is_nether_portal_state(block_at_dim(dim, px, py, pz)) {
                continue;
            }
            set_block_dim(dim, px, py, pz, 0);
            note_block_update_dim(dim, px, py, pz, 0);
        }
    }
}

/// Vanilla non-working-bed use (`BedBlock.useWithoutItem`): remove the
/// resolved head (`removeBlock(pos, false)`), remove the opposite half only
/// when it is still the same bed block, then explode at the **head** centre
/// with power 5, `ExplosionInteraction.BLOCK`, fire enabled, and the
/// `bad_respawn_point` damage source. The trailing coordinates keep the
/// existing call shape; the blast centre is always the normalized head.
fn explode_nonworking_bed(
    dim: DimId,
    head: (i32, i32, i32),
    foot: (i32, i32, i32),
    _x: i32,
    _y: i32,
    _z: i32,
) {
    let head_name = block_registry::breg().map(|reg| {
        reg.name_of(block_at_dim(dim, head.0, head.1, head.2)).to_string()
    });
    set_block_dim(dim, head.0, head.1, head.2, 0);
    note_block_update_dim(dim, head.0, head.1, head.2, 0);
    if let Some(head_name) = head_name {
        if block_registry::breg().is_some_and(|reg| {
            reg.name_of(block_at_dim(dim, foot.0, foot.1, foot.2)) == head_name.as_str()
        }) {
            set_block_dim(dim, foot.0, foot.1, foot.2, 0);
            note_block_update_dim(dim, foot.0, foot.1, foot.2, 0);
        }
    }
    let (ex, ey, ez) = (
        head.0 as f64 + 0.5,
        head.1 as f64 + 0.5,
        head.2 as f64 + 0.5,
    );
    explode_level(
        &ExplosionSpec::new(
            dim,
            [ex, ey, ez],
            5.0,
            ExplosionInteraction::Block,
            DamageSource::new("bad_respawn_point"),
        )
        .with_fire(true),
    );
    // `BedBlock.explodeBed` -> the blast's own `gameEvent(GameEvent.EXPLODE,
    // pos)` at the normalized head centre.
    emit_game_event(dim, "explode", head.0, head.1, head.2);
}

/// The End spawn platform: vanilla's obsidian 5x5 at (100, 48, 0) with three air layers
/// above it. Portalled players always arrive here, so it must exist even in a fresh world.
fn materialize_end_spawn() {
    let obsidian = name_to_state("obsidian").unwrap_or(2354);
    for dx in -2..=2 {
        for dz in -2..=2 {
            set_block_dim(DimId::End, 100 + dx, 48, dz, obsidian);
            for y in 49..=51 {
                set_block_dim(DimId::End, 100 + dx, y, dz, 0);
            }
        }
    }
}

fn portal_coordinate_ratio(from_scale: f64, to_scale: f64) -> f64 {
    let ratio = from_scale / to_scale;
    if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
}

/// The Nether portal landing, as a pure function of the source block. Horizontal
/// scaling follows the registered dimension coordinate scales; y is clamped
/// into the destination dimension's own bounds.
fn nether_portal_target(dim: DimId, bx: i32, by: i32, bz: i32) -> Option<(DimId, i32, i32, i32)> {
    // The link table decides the destination: the vanilla Overworld <-> Nether rows, or
    // whatever a mod or datapack registered. A dimension with no link — the End, or a
    // custom dimension nobody wired up — has no portal destination at all.
    let ndim = portal_link(dim)?.to;
    let policy = portal_search_policy(dim, ndim);
    let (nx, nz) = (bx as f64 * policy.scale_xz, bz as f64 * policy.scale_xz);
    let (min_x, min_z, max_x, max_z) = world_border()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bounds(border_now_ms());
    let (nx, nz) = (nx.clamp(min_x, max_x), nz.clamp(min_z, max_z));
    let ny = (by as f64).clamp(
        (ndim.min_y() + policy.landing_min_y_margin) as f64,
        (portal_floor_ceiling(ndim) - policy.landing_max_y_margin) as f64,
    );
    Some((ndim, nx.floor() as i32, ny.floor() as i32, nz.floor() as i32))
}

/// `ClientboundGameEventPacket.WIN_GAME` (event id 4): param 1.0 rolls the
/// credits on the player's first exit from the End, 0.0 on every later one.
/// Vanilla stores the flag as `seenCredits`/`wonGame` on the player; this port
/// keys it on the session eid, same shape as the gateway cooldown map.
static SEEN_CREDITS: Registry<[u8; 16], ()> = OnceLock::new();
/// `(portal ticks accumulated, authoritative server tick last advanced)` per
/// player. The stamp is what makes repeated movement/poll calls inside one
/// game tick idempotent: wall-clock time never enters the portal delay.
static PORTAL_GAME_TICKS: Registry<[u8; 16], (u32, u64)> = OnceLock::new();
const MAX_SEEN_CREDIT_ENTRIES: usize = 1_000_000;
const MAX_PORTAL_TICK_ENTRIES: usize = 8192;

fn clear_portal_game_ticks(uuid: [u8; 16]) {
    PORTAL_GAME_TICKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&uuid);
}

/// Advance the per-player portal counter to `tick` and return the accumulated
/// game ticks. The first tick inside the portal counts as one, matching
/// vanilla `handleInsidePortal`'s `++portalTime`; further calls on the same
/// server tick add nothing, while skipped server ticks contribute their whole
/// delta. A backwards stamp (only possible in tests that manipulate the tick
/// counter) is a no-op rather than a negative duration.
fn advance_portal_game_ticks(uuid: [u8; 16], tick: u64) -> u32 {
    let mut values = PORTAL_GAME_TICKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if values.len() >= MAX_PORTAL_TICK_ENTRIES && !values.contains_key(&uuid) {
        if let Some(stale) = values.keys().next().copied() {
            values.remove(&stale);
        }
    }
    let entry = values.entry(uuid).or_insert((1, tick));
    if tick <= entry.1 {
        return entry.0;
    }
    let delta = (tick - entry.1).min(u64::from(u32::MAX - entry.0)) as u32;
    entry.0 = entry.0.saturating_add(delta);
    entry.1 = tick;
    entry.0
}

/// Vanilla `PortalProcessor.decayTick`: once an entity is no longer inside
/// the portal its accumulated portal time decays by four game ticks per game
/// tick instead of resetting instantly. Re-entry before expiry resumes the
/// remaining wait; expiry removes the entry so the next entry starts at one.
fn decay_portal_game_ticks(uuid: [u8; 16], tick: u64) -> u32 {
    let mut values = PORTAL_GAME_TICKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(entry) = values.get_mut(&uuid) else {
        return 0;
    };
    if tick > entry.1 {
        let decay = (tick - entry.1).saturating_mul(4).min(u64::from(entry.0)) as u32;
        entry.0 -= decay;
        entry.1 = tick;
    }
    let left = entry.0;
    if left == 0 {
        values.remove(&uuid);
    }
    left
}

fn has_seen_credits(uuid: [u8; 16]) -> bool {
    saved_player_seen_credits(&uuid)
        || SEEN_CREDITS.get_or_init(|| Mutex::new(HashMap::new())).lock()
        .unwrap_or_else(|e| e.into_inner()).contains_key(&uuid)
}

fn mark_seen_credits(uuid: [u8; 16]) -> bool {
    let mut credits = SEEN_CREDITS.get_or_init(|| Mutex::new(HashMap::new())).lock()
        .unwrap_or_else(|e| e.into_inner());
    if credits.len() >= MAX_SEEN_CREDIT_ENTRIES && !credits.contains_key(&uuid) {
        if let Some(stale) = credits.keys().next().copied() { credits.remove(&stale); }
    }
    credits.insert(uuid, ()).is_none()
}

fn send_win_game_event(me: &Client) {
    // Vanilla sends WIN_GAME on every End exit: 1.0 rolls the credits when
    // `seenCredits` is false, 0.0 skips directly to respawn afterwards.
    let first = !has_seen_credits(me.uuid);
    let mut ge = vec![4u8];
    ge.extend_from_slice(&(if first { 1.0f32 } else { 0.0f32 }).to_be_bytes());
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x22, ge);
    if first && mark_seen_credits(me.uuid) {
        set_saved_player_seen_credits(me.uuid, true);
    }
}

/// Complete one portal trip. `st` is the block the player stood in, which decides whether
/// this is an Overworld<->Nether trip (1:8 horizontal scaling) or an End trip.
#[allow(clippy::too_many_arguments)]
fn enter_portal(
    me: &Arc<Client>,
    st: u32,
    bx: i32,
    by: i32,
    bz: i32,
    yaw: f32,
    pitch: f32,
    view: i32,
) {
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    // Measured entry velocity (per-tick displacement into the portal cell):
    // feeds both the gravity-flip landing clamp and the MSP1 commit.
    let (px, py, pz, _, _, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (lx, ly, lz) = *me.lastp.lock().unwrap_or_else(|e| e.into_inner());
    let entry_vel = [px - lx, py - ly, pz - lz];
    let (target_dim, landing) = if is_end_portal_state(st) {
        if dim != DimId::End {
            // `EndPortalBlock.getPortalDestination`: every dimension that is
            // not the End — Overworld *and* Nether — enters the End. The old
            // `== Overworld` arm routed a Nether entry back to spawn.
            materialize_end_spawn();
            // The fixed arrival on the materialised platform: (100.5, 49.0,
            // 0.5) is the spawn point `resolve_portal_destination` pins — a
            // fast entry cannot carry the player off the edge into the Void,
            // and `switch_client_dimension` re-bases `fall_from` here.
            let landing = (100.5, 49.0, 0.5);
            switch_client_dimension(
                me,
                DimId::End,
                (landing.0, landing.1, landing.2, yaw, pitch),
                view,
            );
            live_end_dragon_fight_arrival();
            (DimId::End, landing)
        } else {
            // `EndPortalBlock.entityInside` → `ServerPlayer.showEndCredits`: the
            // WIN_GAME event is the first packet of the return, before the
            // respawn the client then asks for with PERFORM_RESPAWN. That
            // respawn is `PlayerList.respawn(player, true, CHANGED_DIMENSION)`,
            // the keep-all-data variant — which is also why it spends no anchor
            // charge and plays no deplete sound.
            send_win_game_event(me);
            let (sdim, sx, sy, sz) = {
                let spawn = *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = spawn {
                    let sdim = *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner());
                    (sdim, pos.0, pos.1, pos.2)
                } else {
                    // No respawn point: `EndPortalBlock.getPortalDestination`
                    // returns the Overworld's shared spawn, not whatever
                    // `spawn_dim` last recorded.
                    let w = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
                    let safe = resolve_safe_world_spawn_pos(DimId::Overworld, w);
                    (DimId::Overworld, safe.0, safe.1, safe.2)
                }
            };
            switch_client_dimension(me, sdim, (sx, sy, sz, yaw, pitch), view);
            (sdim, (sx, sy, sz))
        }
    } else {
        // The link out of this dimension carries the horizontal ratio (1:8 for the
        // vanilla Overworld <-> Nether rows), the search radius and the portal/frame
        // block names. A dimension with no link — the End, or a custom dimension nobody
        // wired up — has no destination, so an operator-placed `nether_portal` there is
        // a no-op, not a panic.
        let Some(link) = portal_link(dim) else {
            return;
        };
        let Some((ndim, nx, ny, nz)) = nether_portal_target(dim, bx, by, bz) else {
            return;
        };
        if (dim == DimId::Nether || ndim == DimId::Nether) && !vanilla_properties().allow_nether {
            return;
        }
        let portal_policy = portal_search_policy(dim, ndim);
        let source_frame = portal_frame_at(dim, bx, by, bz, link.portal_block, link.frame_block);
        let (landing, yaw) =
            if let Some((destination_frame, _)) = find_existing_portal(
                ndim,
                nx,
                ny,
                nz,
                portal_policy,
                link.portal_block,
                link.frame_block,
            ) {
                // Reuse is strict: no frame, foundation or clearance writes run
                // when a valid destination portal exists in range. The relative
                // entry position rides across through vanilla's width/height
                // fractions; crossing to a perpendicular portal turns the entity
                // 90 degrees just like `createDimensionTransition`.
                let relative = source_frame
                    .map(|frame| {
                        portal_relative_position(frame, (px, py, pz), PLAYER_ENTITY_DIMENSIONS)
                    })
                    .unwrap_or((0.5, 0.0, 0.0));
                let yaw =
                    if source_frame.is_some_and(|frame| frame.axis_x != destination_frame.axis_x) {
                        yaw + 90.0
                    } else {
                        yaw
                    };
                #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
                if let Some(source_frame) = source_frame {
                    register_aeronautics_portal_gate_pair(dim, source_frame, ndim, destination_frame);
                }
                (
                    portal_position_in_frame(destination_frame, relative, PLAYER_ENTITY_DIMENSIONS),
                    yaw,
                )
            } else {
                let (nx, ny, nz) =
                    materialize_nether_landing(ndim, nx, ny, nz, portal_policy);
                #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
                if let Some(source_frame) = source_frame {
                    if let Some(destination_frame) = portal_frame_at(
                        ndim,
                        nx,
                        ny,
                        nz,
                        link.portal_block,
                        link.frame_block,
                    ) {
                        register_aeronautics_portal_gate_pair(dim, source_frame, ndim, destination_frame);
                    }
                }
                ((nx as f64 + 1.0, ny as f64, nz as f64 + 0.5), yaw)
            };
        // `NetherPortalBlock.getExitPortal`'s tail runs `PortalShape
        // .findCollisionFreePosition` over whichever position the branch chose — a
        // reused frame's relative landing or a freshly materialised one — before the
        // transition is built, so an exit whose hitbox is inside a solid block lands on
        // the nearest clear spot instead of inside the block.
        let landing = portal_find_collision_free_position(ndim, landing, PLAYER_ENTITY_DIMENSIONS);
        switch_client_dimension(
            me,
            ndim,
            (landing.0, landing.1, landing.2, yaw, pitch),
            view,
        );
        (ndim, landing)
    };
    // `megu:portal_seamless_v1` (`MSP1`) CommitTransfer, emitted alongside
    // the standard dimension-switch packets: Megu clients that prefetched
    // the destination crossfade with zero loading screen while vanilla
    // clients ignore the unknown channel and continue cleanly.
    send_seamless_dim_commit(me, target_dim, landing, entry_vel, yaw, pitch);
    play_world_sound(
        target_dim,
        "block.portal.travel",
        SOUND_SOURCE_PLAYERS,
        landing.0,
        landing.1,
        landing.2,
        0.25,
        1.0,
    );
    // `ServerPlayer.changeDimension` -> the `changed_dimension` advancement
    // trigger, and the destination's `levelEvent(1032, pos, 0)` (the travel
    // sound + portal particles every player at the arrival point hears).
    adv_event(&me.name, "changed_dimension", None);
    sync_local_world_event(
        target_dim,
        landing.0.floor() as i32,
        landing.1.floor() as i32,
        landing.2.floor() as i32,
        1032,
        0,
        -1,
    );
    let arrival = block_at_dim(
        target_dim,
        landing.0.floor() as i32,
        landing.1.floor() as i32,
        landing.2.floor() as i32,
    );
    // Only an arrival inside a portal needs the bounce guard. The portal that leads out
    // of the destination is the link's own block, so a custom dimension's portal guards
    // its arrivals exactly like `nether_portal` does in the Nether.
    let arrival_block = portal_link(target_dim).map_or(NETHER_PORTAL_BLOCK, |link| {
        link.portal_block
    });
    *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) =
        portal_state_is_named(arrival, arrival_block) || is_end_portal_state(arrival);
}

/// `ServerPlayer.getPortalTransitionTime`: the game ticks a player stands inside
/// a portal before the transfer. Vanilla picks the rule from
/// `player.getAbilities().invulnerable` — Creative and Spectator are, Adventure
/// is not — so an adventure map pays `playersNetherPortalDefaultDelay` (80 GT)
/// like Survival instead of inheriting the creative 1 GT. One owner for the
/// choice, so no call site restates a game-mode comparison.
fn nether_portal_transition_ticks(gm: u8) -> u32 {
    players_nether_portal_delay_ticks(matches!(gm, 1 | 3)).max(0) as u32
}

/// Called after a movement frame. Returns whether a dimension transition happened.
fn tick_portal(me: &Arc<Client>, view: i32) -> bool {
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let (px, py, pz, yaw, pitch, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (bx, by, bz) = (px.floor() as i32, py.floor() as i32, pz.floor() as i32);
    let st = block_at_dim(dim, bx, by, bz);
    // Standing in the block the dimension's link names — `nether_portal` for the vanilla
    // rows, a mod's own block for a registered link — is what starts a transfer.
    let portal_block = portal_link(dim).map_or(NETHER_PORTAL_BLOCK, |link| link.portal_block);
    if !portal_state_is_named(st, portal_block) && !is_end_portal_state(st) {
        *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *me.portal_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        decay_portal_game_ticks(me.uuid, TICK.load(Ordering::Relaxed));
        return false;
    }
    if *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) {
        return false; // arrival guard: wait until the player leaves the portal block
    }
    if is_end_portal_state(st) {
        enter_portal(me, st, bx, by, bz, yaw, pitch, view);
        return true;
    }
    // `in_portal` is set only by `enter_portal` — it is the arrival guard, not
    // a "seen portal" latch. Setting it on detection would short-circuit the
    // delay branch below on every later call, so a nonzero survival delay
    // could never complete.
    // `playersNetherPortalDefaultDelay` (survival and adventure, 80 GT = 4 s) and
    // `playersNetherPortalCreativeDelay` (creative/spectator, 1 GT) are vanilla
    // game ticks of 50 ms. The gamerule read goes through the
    // `player_mechanisms` hook (MEGA-W2 §2.3).
    let delay_gt = nether_portal_transition_ticks(*me.gm.lock().unwrap_or_else(|e| e.into_inner()));
    // A zero delay disables the wait, and a 1-GT delay completes on the tick the
    // player enters (`portalTime` starts at 1), so both crossings are immediate.
    if delay_gt <= 1 {
        enter_portal(me, st, bx, by, bz, yaw, pitch, view);
        return true;
    }
    let ticks = advance_portal_game_ticks(me.uuid, TICK.load(Ordering::Relaxed));
    if ticks < delay_gt {
        return false;
    }
    *me.portal_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
    clear_portal_game_ticks(me.uuid);
    enter_portal(me, st, bx, by, bz, yaw, pitch, view);
    true
}

// ---------- non-player portal transfer ----------
//
// `Entity.handlePortal` is the same code path players take, but nothing about
// it is player-shaped except the numbers: the exit position comes from
// `PortalShape.getRelativePosition` with the *traveller's* `EntityDimensions`,
// the perpendicular-axis turn comes from `createDimensionTransition`, and the
// wait between crossings is `Entity.getDimensionChangingDelay`. Item entities,
// arrows and minecarts enter portals in vanilla, so they enter them here too —
// through one cooldown table and one destination computation.

/// `Entity.getDimensionChangingDelay()` for every entity that is not a player:
/// `300` game ticks (`ServerPlayer` overrides the delay with the
/// `playersNetherPortal*Delay` gamerules, which `tick_portal` already reads).
const NON_PLAYER_PORTAL_COOLDOWN_TICKS: u32 = 300;
/// Ceiling on the cooldown table. A row is dropped as soon as it decays to zero
/// outside a portal, so only entities that are inside a portal or still cooling
/// down hold one; the ceiling is a backstop for a world that never ticks them.
const MAX_NON_PLAYER_PORTAL_COOLDOWNS: usize = 8192;

/// One entity's portal cooldown: `Entity.portalCooldown` plus the authoritative
/// server tick it was last advanced on. The stamp is what makes a repeated poll
/// inside one tick idempotent — the pool, the arrows and the minecarts can all
/// be walked twice in a tick without a second crossing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PortalCooldown {
    remaining: u32,
    stamp: u64,
}

static NON_PLAYER_PORTAL_COOLDOWN: Registry<i32, PortalCooldown> = OnceLock::new();

/// `Entity.setAsInsidePortal` + `Entity.processPortalCooldown` for one entity on
/// one server tick, returning whether this tick may complete a crossing.
///
/// Vanilla splits the work in two places. `setAsInsidePortal` runs while the
/// entity's cell is a portal block and, when the entity is already on cooldown,
/// re-arms the full 300 ticks — that is why an entity that lands inside the
/// exit portal cannot bounce straight back. `handlePortal` then decays the
/// remaining cooldown by one tick per tick and processes the portal only when
/// the entity was *not* on cooldown, i.e. `portalCooldown == 0`. Both fold into
/// this one transition: inside a portal the delay is the full 300, outside it
/// decays, and a crossing is legal only from a zeroed delay.
///
/// `tick` is the authoritative server tick, so a stalled tick loop counts its
/// skipped ticks in full instead of losing them, and a backwards stamp (only
/// possible from a test that rewinds the counter) never grants a crossing.
fn non_player_portal_cooldown_step(state: &mut PortalCooldown, inside: bool, tick: u64) -> bool {
    if tick <= state.stamp {
        return false;
    }
    let may_cross = inside && state.remaining == 0;
    if inside {
        state.remaining = NON_PLAYER_PORTAL_COOLDOWN_TICKS;
    } else if state.remaining > 0 {
        let elapsed = (tick - state.stamp).min(u64::from(state.remaining)) as u32;
        state.remaining -= elapsed;
    }
    state.stamp = tick;
    may_cross
}

/// The registry view of [`non_player_portal_cooldown_step`]. The guard is
/// released before the caller reads a block or a world position, so no portal
/// computation runs under this lock.
fn non_player_portal_cooldown(eid: i32, inside: bool, tick: u64) -> bool {
    let mut cooldowns = NON_PLAYER_PORTAL_COOLDOWN
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cooldowns.len() >= MAX_NON_PLAYER_PORTAL_COOLDOWNS && !cooldowns.contains_key(&eid) {
        if let Some(stale) = cooldowns.keys().next().copied() {
            cooldowns.remove(&stale);
        }
    }
    let state = cooldowns.entry(eid).or_default();
    let may_cross = non_player_portal_cooldown_step(state, inside, tick);
    // A zeroed row outside a portal carries no state: dropping it keeps the
    // table proportional to the entities standing in portals, not to every item
    // entity the world ever saw.
    if state.remaining == 0 && !inside {
        cooldowns.remove(&eid);
    }
    may_cross
}

/// Where one non-player portal crossing puts the entity, and with what motion.
/// The motion is the *result* rather than a flag: a perpendicular crossing
/// turns it, and the End's fixed arrival leaves it alone, so the caller only
/// has to store the answer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NonPlayerPortalArrival {
    dim: DimId,
    position: (f64, f64, f64),
    motion: [f64; 3],
}

/// `EndPortalBlock.getPortalDestination` for a non-player entity.
///
/// Entering the End materialises the obsidian platform and lands the entity on
/// `Level.END_SPAWN_POINT`'s bottom centre, `(100.5, 50.0, 0.5)`. The `+1` Y
/// `EndPortalBlock` adds to that arrival is inside its `instanceof
/// ServerPlayer` branch, so it is a player-only term. Leaving the End resolves
/// to the Overworld's shared spawn, which is where a non-player's
/// `findDimensionEntryPoint` lands; neither arm rotates the motion.
fn non_player_end_arrival(dim: DimId, motion: [f64; 3]) -> NonPlayerPortalArrival {
    if dim == DimId::End {
        let w = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let safe = resolve_safe_world_spawn_pos(DimId::Overworld, w);
        return NonPlayerPortalArrival {
            dim: DimId::Overworld,
            position: (safe.0, safe.1, safe.2),
            motion,
        };
    }
    materialize_end_spawn();
    NonPlayerPortalArrival {
        dim: DimId::End,
        position: (100.5, 50.0, 0.5),
        motion,
    }
}

/// `NetherPortalBlock.getPortalDestination` + `PortalForcer.findPortalAround`
/// for a non-player entity of `dimensions` standing in the portal cell
/// `(bx, by, bz)` of `dim`.
///
/// The link table decides the destination dimension and the horizontal scale,
/// exactly as it does for players; the landing itself uses the traveller's own
/// width and height, and a perpendicular exit portal turns the motion 90
/// degrees. A destination with no portal in range gets the vanilla frame
/// materialisation, and the entity lands in front of it at the same offset the
/// player path uses.
fn non_player_nether_arrival(
    dim: DimId,
    (bx, by, bz): (i32, i32, i32),
    pos: (f64, f64, f64),
    motion: [f64; 3],
    dimensions: (f64, f64),
) -> Option<NonPlayerPortalArrival> {
    let link = portal_link(dim)?;
    let (ndim, nx, ny, nz) = nether_portal_target(dim, bx, by, bz)?;
    let policy = portal_search_policy(dim, ndim);
    let source_frame = portal_frame_at(dim, bx, by, bz, link.portal_block, link.frame_block);
    let Some((destination_frame, _)) = find_existing_portal(
        ndim,
        nx,
        ny,
        nz,
        policy,
        link.portal_block,
        link.frame_block,
    ) else {
        let (nx, ny, nz) = materialize_nether_landing(ndim, nx, ny, nz, policy);
        #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
        if let Some(source_frame) = source_frame {
            if let Some(destination_frame) = portal_frame_at(
                ndim,
                nx,
                ny,
                nz,
                link.portal_block,
                link.frame_block,
            ) {
                register_aeronautics_portal_gate_pair(dim, source_frame, ndim, destination_frame);
            }
        }
        return Some(NonPlayerPortalArrival {
            dim: ndim,
            position: portal_find_collision_free_position(
                ndim,
                (nx as f64 + 1.0, ny as f64, nz as f64 + 0.5),
                dimensions,
            ),
            motion,
        });
    };
    #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
    if let Some(source_frame) = source_frame {
        register_aeronautics_portal_gate_pair(dim, source_frame, ndim, destination_frame);
    }
    let relative = source_frame
        .map(|frame| portal_relative_position(frame, pos, dimensions))
        .unwrap_or((0.5, 0.0, 0.0));
    let perpendicular =
        source_frame.is_some_and(|frame| frame.axis_x != destination_frame.axis_x);
    // The same `findCollisionFreePosition` tail as the player path: `getExitPortal`
    // applies it to the traveller's own dimensions whichever entity crosses.
    Some(NonPlayerPortalArrival {
        dim: ndim,
        position: portal_find_collision_free_position(
            ndim,
            portal_position_in_frame(destination_frame, relative, dimensions),
            dimensions,
        ),
        motion: portal_rotate_motion(motion, perpendicular),
    })
}

/// The block state at an entity's cell, or `None` when the cell's chunk is not
/// in the world store.
///
/// A portal cell is a block write, so it can only live in a chunk the world
/// already holds. The distinction matters on the tick path: `block_at_dim`
/// falls back to `dim_base_state` for an absent chunk, and paying a worldgen
/// evaluation for every item entity parked in an unloaded chunk — once per tick
/// until it despawns — is not something a portal probe may do.
fn portal_state_at(dim: DimId, (bx, by, bz): (i32, i32, i32)) -> Option<u32> {
    let key = (dim, bx >> 4, bz >> 4);
    // Scoped so the shard guard is released before `block_at_dim` takes it
    // again: a recursive read lock on the same shard deadlocks behind a waiting
    // writer.
    let loaded = {
        let shard = world().read(&key);
        shard.contains_key(&key)
    };
    loaded.then(|| block_at_dim(dim, bx, by, bz))
}

/// The arrival of the non-player entity `eid` standing at `pos` in `dim`, or
/// `None` when its cell is not a portal, its cooldown has not expired, or the
/// dimension has no route out.
///
/// Every world read — the portal probe, the destination search, the frame
/// materialisation — runs through here; the caller must not hold an entity pool
/// while it runs.
fn non_player_portal_arrival_at(
    eid: i32,
    dim: DimId,
    pos: (f64, f64, f64),
    motion: [f64; 3],
    dimensions: (f64, f64),
    tick: u64,
) -> Option<NonPlayerPortalArrival> {
    let (bx, by, bz) = (
        pos.0.floor() as i32,
        pos.1.floor() as i32,
        pos.2.floor() as i32,
    );
    let Some(st) = portal_state_at(dim, (bx, by, bz)) else {
        // The chunk is not loaded, so the entity is not standing in a portal and
        // only its cooldown moves.
        non_player_portal_cooldown(eid, false, tick);
        return None;
    };
    // `Portal.entityInside` hands the block's portal to the entity; the block a
    // dimension's link names is that portal here, plus the End's ring.
    let portal_block = portal_link(dim).map_or(NETHER_PORTAL_BLOCK, |link| link.portal_block);
    let inside = portal_state_is_named(st, portal_block) || is_end_portal_state(st);
    // The cooldown advances on every tick, inside a portal or not: that decay
    // is what makes the entity able to cross again after 300 ticks.
    if !non_player_portal_cooldown(eid, inside, tick) {
        return None;
    }
    if is_end_portal_state(st) {
        return Some(non_player_end_arrival(dim, motion));
    }
    non_player_nether_arrival(dim, (bx, by, bz), pos, motion, dimensions)
}

/// Enter one item entity into the pool in `dim`.
///
/// `Drop` carries no dimension, so its eid is registered in the side index in
/// the same breath as the push. A spawn that skips this step answers
/// `DimId::Overworld` for the rest of the entity's life: the drop is spawned for
/// Overworld clients, absorbs into Overworld hoppers, and — the reason this
/// exists — is offered to Overworld players at the same coordinates a Nether or
/// End drop happens to share.
fn spawn_drop_in_dim(d: Drop, dim: DimId) {
    note_drop_dim(d.eid, dim);
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(d);
}

/// `Entity.handlePortal` for every item entity and arrow: an entity standing in
/// a portal block of its dimension crosses to that portal's destination once its
/// own 300-tick cooldown has expired.
///
/// Vanilla ticks entities one at a time with no pool lock in hand, which is why
/// this is two passes: the pools are held only long enough to copy the
/// `(eid, dim, pos, motion)` rows out, every block read and portal search runs
/// on that copy, and the pools are re-acquired once at the end to apply the
/// answers. Item entities keep no velocity in this engine (their vanilla flight
/// is folded into the resting position at spawn), so only an arrow's heading can
/// carry the perpendicular-axis turn.
fn non_player_portal_step_drops_and_arrows(tick: u64) {
    let items: Vec<(i32, f64, f64, f64)> = drops()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|d| (d.eid, d.x, d.y, d.z))
        .collect();
    let arrow_snaps: Vec<(i32, f64, f64, f64, [f64; 3])> = {
        let pool = arrows().lock().unwrap_or_else(|e| e.into_inner());
        pool.iter()
            .map(|a| (a.eid, a.x, a.y, a.z, [a.dx, a.dy, a.dz]))
            .collect()
    };
    if items.is_empty() && arrow_snaps.is_empty() {
        return;
    }
    // The dimension side index holds only the non-Overworld spawns, so a miss is
    // the Overworld. Cloned once instead of held: the pool locks above and this
    // one are never taken together.
    let item_dims: HashMap<i32, DimId> = drop_dims()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut moved_items: Vec<(i32, NonPlayerPortalArrival)> = Vec::new();
    for (eid, x, y, z) in items {
        let dim = item_dims.get(&eid).copied().unwrap_or(DimId::Overworld);
        if let Some(arrival) = non_player_portal_arrival_at(
            eid,
            dim,
            (x, y, z),
            [0.0; 3],
            ITEM_ENTITY_DIMENSIONS,
            tick,
        ) {
            moved_items.push((eid, arrival));
        }
    }
    let mut moved_arrows: Vec<(i32, NonPlayerPortalArrival)> = Vec::new();
    for (eid, x, y, z, motion) in arrow_snaps {
        if let Some(arrival) = non_player_portal_arrival_at(
            eid,
            entity_dim_of(eid),
            (x, y, z),
            motion,
            ARROW_ENTITY_DIMENSIONS,
            tick,
        ) {
            moved_arrows.push((eid, arrival));
        }
    }
    if !moved_items.is_empty() {
        let moves: HashMap<i32, NonPlayerPortalArrival> = moved_items.iter().copied().collect();
        let mut pool = drops().lock().unwrap_or_else(|e| e.into_inner());
        for d in pool.iter_mut() {
            if let Some(arrival) = moves.get(&d.eid) {
                d.x = arrival.position.0;
                d.y = arrival.position.1;
                d.z = arrival.position.2;
            }
        }
        drop(pool);
        // Same update as `set_entity_dim`, on the drop side index: the dimension
        // is stored as an exception to Overworld, so a return trip removes it.
        let mut index = drop_dims().lock().unwrap_or_else(|e| e.into_inner());
        for (eid, arrival) in &moved_items {
            if arrival.dim == DimId::Overworld {
                index.remove(eid);
            } else {
                index.insert(*eid, arrival.dim);
            }
        }
        drop(index);
    }
    if !moved_arrows.is_empty() {
        let moves: HashMap<i32, NonPlayerPortalArrival> = moved_arrows.iter().copied().collect();
        {
            let mut pool = arrows().lock().unwrap_or_else(|e| e.into_inner());
            for a in pool.iter_mut() {
                if let Some(arrival) = moves.get(&a.eid) {
                    a.x = arrival.position.0;
                    a.y = arrival.position.1;
                    a.z = arrival.position.2;
                    a.dx = arrival.motion[0];
                    a.dy = arrival.motion[1];
                    a.dz = arrival.motion[2];
                }
            }
        }
        for (eid, arrival) in moved_arrows {
            set_entity_dim(eid, arrival.dim);
        }
    }
}

/// `Entity.handlePortal` for generated minecarts. The cart's save compound is
/// its whole state — `cart_tick` reads position and motion back out of it and
/// `interest_tick` re-spawns it from `dim()` — so a crossing is the position
/// rewrite plus [`generated_content::Cart::set_dim`], and the next tick's sync
/// carries both to every client.
///
/// The record is what moves. `cart_tick` resolves rails and collisions through
/// its own Overworld-shaped world view, so a cart that lands outside the
/// Overworld keeps its position and its dimension but gets no rail physics until
/// that pass learns dimensions. A cart parked inside a portal used to sit there
/// forever; it now crosses, which is the half this file owns.
fn non_player_portal_step_carts(tick: u64) {
    let carts: Vec<(i32, DimId, [f64; 3], [f64; 3])> = {
        let gen = generated_content().lock().unwrap_or_else(|e| e.into_inner());
        gen.carts
            .iter()
            .filter_map(|c| c.pos().ok().map(|pos| (c.eid, c.dim(), pos, c.motion())))
            .collect()
    };
    if carts.is_empty() {
        return;
    }
    let mut moved: Vec<(i32, NonPlayerPortalArrival)> = Vec::new();
    for (eid, dim, pos, motion) in carts {
        if let Some(arrival) = non_player_portal_arrival_at(
            eid,
            dim,
            (pos[0], pos[1], pos[2]),
            motion,
            MINECART_ENTITY_DIMENSIONS,
            tick,
        ) {
            moved.push((eid, arrival));
        }
    }
    if moved.is_empty() {
        return;
    }
    let mut gen = generated_content().lock().unwrap_or_else(|e| e.into_inner());
    for (eid, arrival) in moved {
        let Some(cart) = gen.carts.iter_mut().find(|c| c.eid == eid) else {
            continue;
        };
        cart.set_pos([arrival.position.0, arrival.position.1, arrival.position.2]);
        cart.set_motion(arrival.motion);
        cart.set_dim(arrival.dim);
    }
}

/// Is `st` an `end_gateway` state? `EndGatewayBlock` has no properties, so a registry
/// answers exactly one; the name is what makes it the right one.
fn is_end_gateway_state(st: u32) -> bool {
    is_portal_state(st, PORTAL_FLAG_END_GATEWAY, |state| {
        state == CANONICAL_END_GATEWAY
    })
}

/// One edge cell of the 5x5 `EndPortalPattern`: an `end_portal_frame` holding an
/// eye and facing `want` — the inward direction for that edge of the ring.
fn end_portal_ring_cell(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    want: &str,
) -> bool {
    let st = block_at_dim(dim, x, y, z);
    reg.name_of(st) == "minecraft:end_portal_frame"
        && reg.get_prop(st, "eye").as_deref() == Some("true")
        && reg.get_prop(st, "facing").as_deref() == Some(want)
}

/// The twelve non-corner cells of a 5x5 end-portal ring anchored at `(ox, oz)`, each
/// with the facing that looks at the ring's centre: the north row faces south into
/// the centre and every other edge mirrors it. `cell` answers one cell, so the same
/// contract can be read from the live world here and from a structure writer's own
/// cells in `stronghold_structures.rs`.
fn end_portal_ring_matches(
    ox: i32,
    oz: i32,
    mut cell: impl FnMut(i32, i32, &str) -> bool,
) -> bool {
    for d in 1..=3 {
        if !cell(ox + d, oz, "south")
            || !cell(ox + d, oz + 4, "north")
            || !cell(ox, oz + d, "east")
            || !cell(ox + 4, oz + d, "west")
        {
            return false;
        }
    }
    true
}

/// Vanilla `EndPortalBlock`'s `?vvv? / >???<x3 / ?^^^?` aisle: the 5x5 ring
/// anchored at (ox, oz) is complete when its twelve non-corner edge cells are
/// eyed frames facing the centre. The four corner cells accept anything.
fn end_portal_ring_complete(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    ox: i32,
    y: i32,
    oz: i32,
) -> bool {
    end_portal_ring_matches(ox, oz, |x, z, want| {
        end_portal_ring_cell(reg, dim, x, y, z, want)
    })
}

/// `EndPortalBlock.trySpawnPortal`: vanilla scans a 5x5x5 anchor cube around the
/// clicked frame under all four horizontal rotations — i.e. every 5x5 ring whose
/// perimeter contains the frame, which here is the four corner-anchored
/// candidates plus the twelve non-corner edge positions. A complete ring fills
/// its inner 3x3 with `end_portal` (the corners are pattern wildcards, so a
/// decorative frame there cannot suppress a match).
fn try_end_portal_activation(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    fx: i32,
    fy: i32,
    fz: i32,
) -> bool {
    for dx in 0..=4 {
        for dz in [0, 4] {
            let (ox, oz) = (fx - dx, fz - dz);
            if !end_portal_ring_complete(reg, dim, ox, fy, oz) {
                continue;
            }
            // The 3x3 portal interior is one bulk write: a single
            // SectionBlocksUpdate batch, not nine per-cell updates (T2).
            let edits: Vec<(i32, i32, i32, u32)> = (1..=3)
                .flat_map(|ix| {
                    (1..=3).map(move |iz| (ox + ix, fy, oz + iz, end_portal_state()))
                })
                .collect();
            set_blocks_bulk_dim(dim, &edits);
            end_portal_spawn_sound(dim, ox as f64 + 2.5, fy as f64, oz as f64 + 2.5);
            return true;
        }
    }
    for dx in [0, 4] {
        for dz in 1..=3 {
            let (ox, oz) = (fx - dx, fz - dz);
            if !end_portal_ring_complete(reg, dim, ox, fy, oz) {
                continue;
            }
            let edits: Vec<(i32, i32, i32, u32)> = (1..=3)
                .flat_map(|ix| {
                    (1..=3).map(move |iz| (ox + ix, fy, oz + iz, end_portal_state()))
                })
                .collect();
            set_blocks_bulk_dim(dim, &edits);
            end_portal_spawn_sound(dim, ox as f64 + 2.5, fy as f64, oz as f64 + 2.5);
            return true;
        }
    }
    false
}

/// `EndPortalFrameBlock.useItemOn`: an `ender_eye` used on an eyeless frame sets
/// its eye — consuming one outside creative — then tries the ring activation.
/// Returns whether the click was handled (the caller owes the use ack).
#[allow(clippy::too_many_arguments)]
fn try_insert_ender_eye(
    me: &Arc<Client>,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    clicked: u32,
    held_slot: i16,
    seq: i64,
) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    if reg.name_of(clicked) != "minecraft:end_portal_frame"
        || reg.get_prop(clicked, "eye").as_deref() != Some("false")
    {
        return false;
    }
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&held_player_menu_slot(held_slot))
        .map(|s| s.0)
        .unwrap_or(0);
    if held != 1006 {
        // ender_eye
        return false;
    }
    let eyed = reg.with_prop(clicked, "eye", "true");
    set_block_dim(dim, x, y, z, eyed);
    note_block_update_dim(dim, x, y, z, eyed);
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let hs = held_player_menu_slot(held_slot);
        if let Some((it, c, cc)) = inv.get(&hs).cloned() {
            if it == 1006 {
                if c <= 1 {
                    inv.remove(&hs);
                } else {
                    inv.insert(hs, (it, c - 1, cc));
                }
            }
        }
        drop(inv);
        inventory_slot_resync(me, hs);
    }
    try_end_portal_activation(reg, dim, x, y, z);
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
    true
}

/// `CompassItem.useOn`: right-clicking a lodestone locks the held compass onto
/// it. The binding is the `minecraft:lodestone_tracker` component written
/// through [`LodestoneTracker`] — the same tracker the per-tick validation pass
/// re-checks — and it stores the *clicked* dimension, so a compass bound in the
/// Nether never resolves against an Overworld cell at the same coordinates.
/// Vanilla plays `lodestone_compass_lock` first, then either writes the binding
/// into the held stack (a single item, or a creative player) or splits one
/// bound compass off the stack.
fn try_bind_lodestone_compass(
    me: &Arc<Client>,
    dim: DimId,
    (x, y, z): BlockPos,
    clicked: u32,
    held_slot: i16,
    seq: i64,
) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    if reg.name_of(clicked) != "minecraft:lodestone" {
        return false;
    }
    let slot = held_player_menu_slot(held_slot);
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .cloned()
        .unwrap_or_default();
    // `CompassItem` owns the interaction: `compass` and its `recovery_compass`
    // sibling share the class in 1.21.1, so both lock onto a lodestone.
    let compass = item_to_name(held.0).is_some_and(|name| {
        matches!(name, "compass" | "recovery_compass")
    });
    if held.1 == 0 || !compass {
        return false;
    }
    let mut tracker = LodestoneTracker::default();
    tracker.bind(dim, (x, y, z));
    let data = tracker.to_component();
    play_world_sound(
        dim,
        "item.lodestone_compass.lock",
        SOUND_SOURCE_PLAYERS,
        f64::from(x) + 0.5,
        f64::from(y) + 0.5,
        f64::from(z) + 0.5,
        1.0,
        1.0,
    );
    let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
    if creative || held.1 == 1 {
        let mut bound = held;
        comp_set(&mut bound.2, COMP_LODESTONE_TRACKER, data);
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slot, bound);
        inventory_slot_resync(me, slot);
    } else {
        // One compass leaves the stack with the binding; the rest stay plain.
        let mut single = held.clone();
        single.1 = 1;
        comp_set(&mut single.2, COMP_LODESTONE_TRACKER, data);
        let mut stack = held;
        stack.1 -= 1;
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slot, stack);
        inventory_slot_resync(me, slot);
        give_stack_or_drop(me, single);
    }
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
    true
}

/// `CompassItem.inventoryTick` → `LodestoneTracker.tick`: a bound compass
/// re-checks its lodestone on every tick that the target dimension is the
/// player's own and the target chunk is loaded. The liveness check is the block
/// registry's (this build has no POI manager to ask), and an unresolvable or
/// unloaded target keeps the binding — vanilla never invalidates from an
/// unloaded chunk.
fn lodestone_compass_tick(cls: &[Arc<Client>]) {
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    for c in cls {
        let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
        let bound: Vec<(i16, LodestoneTracker)> = {
            let inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.iter()
                .filter(|(_, stack)| stack.1 > 0)
                .filter_map(|(slot, stack)| {
                    let data = comp_get(&stack.2, COMP_LODESTONE_TRACKER)?;
                    let tracker = LodestoneTracker::from_component(data)?;
                    tracker.tracked.then_some((*slot, tracker))
                })
                .collect()
        };
        for (slot, mut tracker) in bound {
            let Some(target) = tracker.target else { continue };
            // A tracker only validates in its own dimension.
            if target.dim != dim {
                continue;
            }
            if !live_chunk_is_ticketed(dim, target.pos.0 >> 4, target.pos.2 >> 4) {
                continue;
            }
            if tracker.validate(reg) {
                continue;
            }
            // The lodestone is gone: rewrite the component with an empty
            // target and `tracked = true`, exactly as `LodestoneTracker.tick`
            // returns `new LodestoneTracker(Optional.empty(), true)`.
            let data = tracker.to_component();
            rewrite_lodestone_component(c, slot, &data);
        }
    }
}

/// Replace one inventory slot's `lodestone_tracker` payload when the slot still
/// holds the compass the pass read, then resync just that slot to its owner.
fn rewrite_lodestone_component(c: &Arc<Client>, slot: i16, data: &[u8]) {
    let updated = {
        let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
        match inv.get_mut(&slot) {
            Some(stack) if comp_get(&stack.2, COMP_LODESTONE_TRACKER).is_some() => {
                comp_set(&mut stack.2, COMP_LODESTONE_TRACKER, data.to_vec());
                true
            }
            _ => false,
        }
    };
    if updated {
        inventory_slot_resync(c, slot);
    }
}

/// A thrown `eye_of_ender`: rises and drifts toward the stronghold the throw
/// resolved, then resolves its 80/20 survive-or-shatter split on expiry.
struct EnderEye {
    eid: i32,
    owner: i32,
    x: f64,
    y: f64,
    z: f64,
    tx: f64,
    tz: f64,
    ttl: i32,
}
static EYES: OnceLock<Mutex<Vec<EnderEye>>> = OnceLock::new();
fn eyes() -> &'static Mutex<Vec<EnderEye>> {
    EYES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Vanilla `EyeOfEnder` resolves its flight after ~80 game ticks.
const EYE_TTL_GT: u64 = 80;

fn spawn_eye_of_ender(me: &Arc<Client>, tx: f64, tz: f64) -> i32 {
    let (x, y, z, _, _, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    set_entity_dim(eid, DimId::Overworld);
    eyes().lock().unwrap_or_else(|e| e.into_inner()).push(EnderEye {
        eid,
        owner: me.eid,
        x,
        y: y + 1.5,
        z,
        tx,
        tz,
        ttl: server_ticks(EYE_TTL_GT) as i32,
    });
    eid
}

/// `EnderEyeItem.use`: an `ender_eye` swung in the Overworld throws an
/// `eye_of_ender` toward the nearest `#minecraft:eye_of_ender_located` start
/// (the stronghold ring locator `/locate` already resolves), consuming one
/// outside creative. A null target — wrong dimension, no worldgen, nothing in
/// range — keeps the item, exactly vanilla's `blockpos == null` path. Returns
/// whether the swing was an `ender_eye` use (already acked).
fn try_use_ender_eye(me: &Arc<Client>, held_slot: i16, seq: i64) -> bool {
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&held_player_menu_slot(held_slot))
        .map(|s| s.0)
        .unwrap_or(0);
    if item_to_name(held) != Some("ender_eye") {
        return false;
    }
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
    if *me.dim.lock().unwrap_or_else(|e| e.into_inner()) != DimId::Overworld {
        return true;
    }
    let (px, _, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let target = match locate_structure_spiral(
        DimId::Overworld,
        "#minecraft:eye_of_ender_located",
        px.floor() as i32,
        pz.floor() as i32,
        100,
    ) {
        Ok(Some(hit)) => Some((hit.x as f64, hit.z as f64)),
        Ok(None) => None,
        Err(_) => Some((px + 1280.0, pz)),
    };
    let Some((tx, tz)) = target else {
        return true;
    };
    spawn_eye_of_ender(me, tx, tz);
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let hs = held_player_menu_slot(held_slot);
        if let Some((it, c, cc)) = inv.get(&hs).cloned() {
            if it == held {
                if c <= 1 {
                    inv.remove(&hs);
                } else {
                    inv.insert(hs, (it, c - 1, cc));
                }
            }
        }
        drop(inv);
        inventory_slot_resync(me, hs);
    }
    true
}

/// `EyeOfEnder.tick`: drift toward the stronghold while shimmying upward, then
/// on expiry the vanilla 20% shatter roll decides destroy vs `ender_eye` drop.
fn tick_eyes_of_ender() {
    let mut ey = eyes().lock().unwrap_or_else(|e| e.into_inner());
    if ey.is_empty() {
        return;
    }
    let mut dead: Vec<EnderEye> = Vec::new();
    ey.retain_mut(|e| {
        e.ttl -= 1;
        if e.ttl <= 0 {
            dead.push(EnderEye {
                eid: e.eid,
                owner: e.owner,
                x: e.x,
                y: e.y,
                z: e.z,
                tx: e.tx,
                tz: e.tz,
                ttl: e.ttl,
            });
            return false;
        }
        let (dx, dz) = (e.tx - e.x, e.tz - e.z);
        let horiz = dx.hypot(dz);
        if horiz > 1.0 {
            let step = 0.5f64.min(horiz);
            e.x += dx / horiz * step;
            e.z += dz / horiz * step;
        }
        e.y += 0.15;
        let (ax, ay, az, eid) = (e.x, e.y, e.z, e.eid);
        let teleport = entity_teleport(eid, ax, ay, az, 0.0, 0.0, true);
        broadcast_seen_packet(eid, 0x70, &teleport);
        true
    });
    drop(ey);
    for e in dead {
        eye_of_ender_expire(e, world_rng::next_u64());
    }
}

/// One eye's end of flight: `roll % 5 == 0` shatters it (vanilla's 20%);
/// otherwise it survives as an `ender_eye` item entity where it died.
fn eye_of_ender_expire(e: EnderEye, roll: u64) {
    broadcast_seen_destroy(e.eid);
    if roll.is_multiple_of(5) {
        return;
    }
    drops().lock().unwrap_or_else(|e2| e2.into_inner()).push(
        Drop {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            x: e.x,
            y: e.y,
            z: e.z,
            item: 1006,
            cnt: 1,
            comps: Vec::new(),
            age: 0,
            target: None,
            thrower: None,
        }
        .world_scatter(DimId::Overworld),
    );
}

/// The End column's highest safe landing at (x, z): the top non-air,
/// non-liquid, non-gateway block with two air cells above it, or `None` for a
/// void column.
fn end_top_solid(x: i32, z: i32) -> Option<i32> {
    let reg = crate::block_registry::breg()?;
    let top = DimId::End.min_y() + DimId::End.height() - 3;
    (DimId::End.min_y()..top).rev().find(|&y| {
        let st = block_at_dim(DimId::End, x, y, z);
        !reg.is_air(st)
            && !reg.is_liquid(st)
            && !is_end_gateway_state(st)
            && !is_end_portal_state(st)
            && reg.is_air(block_at_dim(DimId::End, x, y + 1, z))
            && reg.is_air(block_at_dim(DimId::End, x, y + 2, z))
    })
}

/// The void fallback for an outer-island exit: a 3x3 `end_stone` pad at y=65
/// with the two air layers an arrival needs cleared above it.
fn materialize_end_gateway_pad(ex: i32, ez: i32) {
    let end_stone = name_to_state("end_stone").unwrap_or(7415);
    for dx in -1..=1 {
        for dz in -1..=1 {
            set_block_dim(DimId::End, ex + dx, 65, ez + dz, end_stone);
            note_block_update_dim(DimId::End, ex + dx, 65, ez + dz, end_stone);
            for dy in [66, 67, 68] {
                if block_at_dim(DimId::End, ex + dx, dy, ez + dz) != 0 {
                    set_block_dim(DimId::End, ex + dx, dy, ez + dz, 0);
                    note_block_update_dim(DimId::End, ex + dx, dy, ez + dz, 0);
                }
            }
        }
    }
}

/// The deterministic exit a `minecraft:end_gateway` beam lands at. A gateway on
/// the main island (`x^2+z^2 < 512^2`) exits on an outer island ~1024 blocks out
/// along the same ray, on the column's top safe solid or a materialised
/// `end_stone` pad when the column is void. An outer-island gateway returns to
/// the main island's centre (the top solid at (0,0), else the y=65 fallback).
fn end_gateway_exit_pos(gateway: (i32, i32, i32)) -> (f64, f64, f64) {
    let (gx, _gy, gz) = gateway;
    let (gx64, gz64) = (i64::from(gx), i64::from(gz));
    if gx64 * gx64 + gz64 * gz64 < 512 * 512 {
        let len = ((gx as f64) * (gx as f64) + (gz as f64) * (gz as f64))
            .sqrt()
            .max(1.0);
        let ex = (gx as f64 / len * 1024.0).round() as i32;
        let ez = (gz as f64 / len * 1024.0).round() as i32;
        if let Some(top) = end_top_solid(ex, ez) {
            return (ex as f64 + 0.5, top as f64 + 1.0, ez as f64 + 0.5);
        }
        materialize_end_gateway_pad(ex, ez);
        (ex as f64 + 0.5, 66.0, ez as f64 + 0.5)
    } else {
        match end_top_solid(0, 0) {
            Some(top) => (0.5, top as f64 + 1.0, 0.5),
            None => (0.5, 65.0, 0.5),
        }
    }
}

/// Per-entity gateway cooldown: the server tick of each entity's last gateway
/// warp. 40 game ticks between warps keeps an exit that lands inside another
/// gateway from ping-ponging the entity every tick.
static GATEWAY_WARP: OnceLock<Mutex<HashMap<i32, u64>>> = OnceLock::new();
fn gateway_warps() -> &'static Mutex<HashMap<i32, u64>> {
    GATEWAY_WARP.get_or_init(|| Mutex::new(HashMap::new()))
}
const GATEWAY_COOLDOWN_GT: u64 = 40;

fn gateway_ready(eid: i32, now: u64) -> bool {
    gateway_warps()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .is_none_or(|&last| now.saturating_sub(last) >= server_ticks(GATEWAY_COOLDOWN_GT))
}

fn gateway_mark(eid: i32, now: u64) {
    gateway_warps()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, now);
}

/// Teleport `me` — and the vehicle it rides, keeping the seat — through
/// `gateway` to the gateway's computed exit. `fall_from` resets at the exit, so
/// a gateway transit can never arrive as fall damage.
fn end_gateway_warp(me: &Arc<Client>, gateway: (i32, i32, i32)) -> (f64, f64, f64) {
    let (ex, ey, ez) = end_gateway_exit_pos(gateway);
    let (yaw, pitch) = {
        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        (p.3, p.4)
    };
    let vehicle = vehicle_of(me.eid);
    if let Some(v) = vehicle {
        if let Some(mob) = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == v)
            .cloned()
        {
            *mob.pos.lock().unwrap_or_else(|e| e.into_inner()) = (ex, ey, ez, yaw, pitch);
            mounts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registry
                .register_rider(v, [ex, ey, ez]);
            let rider_teleport = entity_teleport(v, ex, ey, ez, yaw, pitch, true);
            broadcast_seen_packet(v, 0x70, &rider_teleport);
        }
    }
    // A rider re-seats on the moved vehicle's attachment offset; anyone else
    // stands at the exit itself.
    let (tx, ty, tz) = vehicle
        .and_then(|v| {
            let (kind, seat) = {
                let live = mounts().lock().unwrap_or_else(|e| e.into_inner());
                let kind = live.registry.kinds.get(&v).copied()?;
                let seat = live
                    .registry
                    .passengers_of(v)
                    .iter()
                    .position(|&e| e == me.eid)?;
                (kind, seat)
            };
            Some(kind.seat_offset(seat))
        })
        .map(|off| (ex + off[0], ey + off[1], ez + off[2]))
        .unwrap_or((ex, ey, ez));
    {
        let mut w = me.sock.lock().unwrap_or_else(|e| e.into_inner());
        teleport_in_dimension(me, &mut w, (tx, ty, tz, yaw, pitch));
    }
    *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = ty;
    (ex, ey, ez)
}

/// `EndGatewayBlockEntity.entityInside` for one player: an unmounted player
/// whose feet or head cell is `end_gateway` (standing, crawling or the 1-block
/// trapdoor pose), or the vehicle they ride, warps to the gateway's exit — once
/// per `GATEWAY_COOLDOWN_GT`, keyed on the entity that entered. Returns whether
/// a warp happened.
fn end_gateway_entry_check(me: &Arc<Client>, now: u64) -> bool {
    if me.is_spectator() || *me.dim.lock().unwrap_or_else(|e| e.into_inner()) != DimId::End {
        return false;
    }
    if let Some(vehicle) = vehicle_of(me.eid) {
        let gateway = {
            let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
            let Some(mob) = ms.iter().find(|m| m.eid == vehicle) else {
                return false;
            };
            let p = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            (
                p.0.floor() as i32,
                p.1.floor() as i32,
                p.2.floor() as i32,
            )
        };
        if is_end_gateway_state(block_at_dim(DimId::End, gateway.0, gateway.1, gateway.2))
            && gateway_ready(vehicle, now)
        {
            gateway_mark(vehicle, now);
            end_gateway_warp(me, gateway);
            return true;
        }
        return false;
    }
    let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (bx, bz) = (px.floor() as i32, pz.floor() as i32);
    for by in [py.floor() as i32, (py + 1.0).floor() as i32] {
        if is_end_gateway_state(block_at_dim(DimId::End, bx, by, bz))
            && gateway_ready(me.eid, now)
        {
            gateway_mark(me.eid, now);
            end_gateway_warp(me, (bx, by, bz));
            return true;
        }
    }
    false
}

/// The per-tick gateway sweep over live clients; riding a vehicle delegates the
/// entry test to the vehicle's own block cell.
fn tick_end_gateway_entries() {
    let now = TICK.load(Ordering::Relaxed);
    for c in client_snapshot().iter() {
        end_gateway_entry_check(c, now);
    }
}

/// `ThrownEnderpearl`'s landing roll: a 1-in-20 chance spawns a live `endermite`
/// (entity 34) when `doMobSpawning` is on and the live-mob cap has room — at the
/// thrower's pre-teleport position, where vanilla creates it. `roll` is a
/// parameter so tests pin both outcomes.
fn pearl_landed_endermite(dim: DimId, x: f64, y: f64, z: f64, roll: u64) -> bool {
    if !roll.is_multiple_of(20) || !gr_do_mob_spawning() {
        return false;
    }
    spawn_live_mob_canonical(CanonicalMobSpawn {
        etype: name_to_etype("endermite").unwrap_or(34),
        dim,
        pos: (x, y, z, 0.0, 0.0),
        hp: Some(8.0),
        slime_size: None,
        nbt: None,
        broadcast: true,
        register_despawn: true,
    })
    .is_some()
}

static SIGNS: Registry<SignKey, SignLines> = OnceLock::new();
fn signs() -> &'static LockedMap<SignKey, SignLines> {
    SIGNS.get_or_init(|| Mutex::new(HashMap::new()))
}
/// The signs one dimension's chunk packet carries. One filter owns the dimension check so a chunk
/// sent to the Nether cannot answer with an Overworld sign at the same coordinates (and vice versa).
fn signs_in_chunk(dim: DimId, cx: i32, cz: i32) -> Vec<(SignKey, SignLines)> {
    signs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(&(sdim, x, _, z, _), _)| sdim == dim && x >> 4 == cx && z >> 4 == cz)
        .map(|(k, v)| (*k, v.clone()))
        .collect()
}
/// One sign side's dye state, mirroring `SignText`'s `color` and
/// `hasGlowingText`. Vanilla defaults are `black` and `false`.
#[derive(Clone)]
struct SignSideMeta {
    color: String,
    has_glowing_text: bool,
}
impl Default for SignSideMeta {
    fn default() -> Self {
        Self {
            color: "black".to_string(),
            has_glowing_text: false,
        }
    }
}
/// `SignBlockEntity` display state Save v2 does not persist: both sides' dye
/// state plus the block-level wax flag. Keyed by block position only — the
/// wax flag belongs to the sign block, not to either side.
#[derive(Clone, Default)]
struct SignBlockMeta {
    front: SignSideMeta,
    back: SignSideMeta,
    is_waxed: bool,
}
static SIGN_META: Registry<(DimId, i32, i32, i32), SignBlockMeta> = OnceLock::new();
fn sign_meta() -> &'static LockedMap<(DimId, i32, i32, i32), SignBlockMeta> {
    SIGN_META.get_or_init(|| Mutex::new(HashMap::new()))
}
/// The sign's display metadata, or vanilla defaults when none was applied.
/// A position whose block stopped being a sign drops its entry on read, so a
/// sign placed over an old one never inherits wax or dye.
fn sign_meta_at(dim: DimId, x: i32, y: i32, z: i32) -> SignBlockMeta {
    let key = (dim, x, y, z);
    if !is_sign_block_state(block_at_dim(dim, x, y, z)) {
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        return SignBlockMeta::default();
    }
    sign_meta()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        .unwrap_or_default()
}
fn sign_meta_update(dim: DimId, x: i32, y: i32, z: i32, f: impl FnOnce(&mut SignBlockMeta)) {
    f(sign_meta()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((dim, x, y, z))
        .or_default());
}
/// Both sides' stored text lines for one sign position; a missing side is the
/// all-empty `SignLines` vanilla shows for an untouched side.
fn sign_lines_at(dim: DimId, x: i32, y: i32, z: i32) -> ([String; 4], [String; 4]) {
    let g = signs().lock().unwrap_or_else(|e| e.into_inner());
    (
        g.get(&(dim, x, y, z, 1))
            .cloned()
            .unwrap_or_else(Default::default),
        g.get(&(dim, x, y, z, 0))
            .cloned()
            .unwrap_or_else(Default::default),
    )
}
fn is_sign_block_state(state: u32) -> bool {
    crate::block_registry::breg().is_some_and(|reg| {
        let name = reg.canonical_state(state);
        let block = name.split_once('[').map_or(name.as_str(), |(block, _)| block);
        block.strip_prefix("minecraft:").is_some_and(|name| {
            name.ends_with("_sign") || name.ends_with("_wall_sign")
                || name.ends_with("_hanging_sign") || name.ends_with("_wall_hanging_sign")
        })
    })
}
/// One `SignText` message out of a block-entity payload. Vanilla serializes a
/// component as JSON, so a stored line is the plain-string form (`"Hi"`) or the
/// `{"text": ...}` object form; a payload a hand-written tool left as bare text
/// is kept verbatim, the same fallback `anvil_sign_lines` takes for a line the
/// codec cannot read.
fn sign_message_text(raw: &str) -> String {
    match crate::json::jparse(raw.as_bytes()) {
        Some(crate::json::J::Str(text)) => text,
        Some(object @ crate::json::J::Obj(_)) => {
            crate::json::jstr(&object, "text").unwrap_or_else(|| raw.to_owned())
        }
        _ => raw.to_owned(),
    }
}
/// One `SignText` side out of a block-entity payload, or `None` when the payload
/// names no such side. A side the payload does name replaces that side's four
/// lines wholesale, the way `SignText.DIRECT_CODEC` re-reads the whole side; the
/// other side is left alone.
fn sign_side_from_nbt(tag: &Tag, name: &str) -> Option<(SignLines, SignSideMeta)> {
    // A `SignText` side is a compound; any other tag type is not a side this
    // codec can read, so the payload leaves that side alone.
    let side = tag
        .get(name)
        .filter(|side| matches!(side, Tag::Compound(_)))?;
    let mut lines: SignLines = Default::default();
    for (line, message) in lines.iter_mut().zip(block_entity_entries(side, "messages")) {
        if let Some(raw) = message.string().and_then(|text| text.to_utf8().ok()) {
            *line = sign_message_text(&raw);
        }
    }
    let mut meta = SignSideMeta::default();
    if let Some(color) = block_entity_str_field(side, "color") {
        meta.color = color;
    }
    if block_entity_number(side, "has_glowing_text").is_some_and(|glow| glow != 0) {
        meta.has_glowing_text = true;
    }
    Some((lines, meta))
}
/// The `SignText` half of `minecraft:block_entity_data`: vanilla
/// `SignBlockEntity.loadAdditional` reads `front_text`, `back_text` and
/// `is_waxed` into the same stored text the editor writes, so a placed, copied
/// or `/give`d sign shows its text. Megu keeps that text in `signs()` (side 1 is
/// front, side 0 is back) and its dye/glow/wax in `SIGN_META`, never in
/// `live_block_entities()`, so the generic payload restore routes it here.
///
/// The type check is vanilla `BlockEntityType.isValid`: the payload's `id` must
/// name the block entity type the cell's state carries, which the pinned
/// `block_entity_facts` table answers, so a `minecraft:hanging_sign` payload on a
/// standing sign is refused rather than rendered. Without that artifact the
/// loader has already named the missing file, and the sign family the state
/// belongs to (the same predicate `anvil_io` applies to world records) is the
/// only identity left.
///
/// `filtered_messages` is deliberately not carried: `signs()` holds one text set
/// per side and this server never filters chat, so the stored text is exactly
/// what vanilla shows an unfiltered client (`SignText.getMessages(false)`).
/// Rendering the filtered variant needs a per-viewer filter flag this store does
/// not have; carrying the filtered text here would show it to every player.
fn restore_sign_block_entity(dim: DimId, x: i32, y: i32, z: i32, state: u32, tag: &Tag) -> bool {
    if !is_sign_block_state(state) {
        return false;
    }
    let Some(payload_id) = block_entity_str_field(tag, "id") else {
        return false;
    };
    let type_matches = match crate::block_registry::block_entity_facts() {
        Some(facts) => matches!(
            (facts.type_id_of(&payload_id), facts.state_entry(state)),
            (Some(payload), Some((cell, _))) if payload == cell
        ),
        None => payload_id.ends_with(":sign") || payload_id.ends_with(":hanging_sign"),
    };
    if !type_matches {
        return false;
    }
    for (name, side) in [("front_text", 1u8), ("back_text", 0u8)] {
        let Some((lines, meta)) = sign_side_from_nbt(tag, name) else {
            continue;
        };
        // An all-empty side reads the same as a missing one, so it drops the
        // record instead of persisting four empty strings; a payload that
        // clears a side clears it the same way.
        let key = (dim, x, y, z, side);
        let mut store = signs().lock().unwrap_or_else(|e| e.into_inner());
        if lines.iter().all(|line| line.is_empty()) {
            store.remove(&key);
        } else {
            store.insert(key, lines);
        }
        drop(store);
        sign_meta_update(dim, x, y, z, |block| match side {
            1 => block.front = meta,
            _ => block.back = meta,
        });
    }
    if let Some(waxed) = block_entity_number(tag, "is_waxed") {
        sign_meta_update(dim, x, y, z, |block| block.is_waxed = waxed != 0);
    }
    true
}

fn sign_edit_in_range(pos: (f64, f64, f64), x: i32, y: i32, z: i32) -> bool {
    let (dx, dy, dz) = (
        pos.0 - (x as f64 + 0.5),
        pos.1 - (y as f64 + 0.5),
        pos.2 - (z as f64 + 0.5),
    );
    dx * dx + dy * dy + dz * dz <= 64.0
}
fn nbt_named_str(v: &mut Vec<u8>, name: &str, val: &str) {
    v.push(8);
    nbt_str(v, name);
    nbt_str(v, val);
}
fn nbt_named_byte(v: &mut Vec<u8>, name: &str, b: u8) {
    v.push(1);
    nbt_str(v, name);
    v.push(b);
}
/// A plain string component, as the game encodes it: `"Hi"`, not `{"text":"Hi"}`.
/// The escaping is the canonical `megu_core::json` writer's — `\n` `\t` `\r`
/// `\b` `\f` short forms like Vanilla's Gson, `\u00xx` for the other control
/// characters — so every JSON the server emits (chat components, sign text,
/// and the `ops.json`/`whitelist.json`/`banned-*.json` writes in
/// `server_ops.rs`) is byte-identical to `megu-admin`/`megu-init`.
fn json_text(s: &str) -> String {
    megu_core::json::quote_json_string(s)
}
/// A sign side, in the shape the game itself writes.
///
/// Live-1.21.1 `SignText.DIRECT_CODEC` writes `{color, has_glowing_text, messages:[4]}`
/// with each message a **JSON string** component (`'"Hi"'`), not a `{"text":...}`
/// object. `filtered_messages` is an optional codec field the game only emits
/// when chat filtering actually replaced a line; an unfiltered sign omits it.
fn sign_side_nbt_meta(
    v: &mut Vec<u8>,
    name: &str,
    lines: &[String; 4],
    color: &str,
    has_glowing_text: bool,
) {
    v.push(10);
    nbt_str(v, name); // TAG_Compound <name>
    nbt_named_str(v, "color", color);
    nbt_named_byte(v, "has_glowing_text", u8::from(has_glowing_text));
    v.push(9);
    nbt_str(v, "messages"); // TAG_List<String>
    v.push(8);
    v.extend_from_slice(&4i32.to_be_bytes());
    for l in lines {
        nbt_str(v, &json_text(l));
    }
    v.push(0);
}
/// The `0x07` block-entity packet for one sign, carrying both sides' stored
/// lines plus the dye/glow/wax state `SignBlockEntity` would report. `dim` is
/// needed because `signs()` and `SIGN_META` are dimension-scoped.
fn sign_entity_pkt(dim: DimId, x: i32, y: i32, z: i32) -> Vec<u8> {
    let (fl, bl) = sign_lines_at(dim, x, y, z);
    let meta = sign_meta_at(dim, x, y, z);
    let mut p = Vec::new();
    write_pos(&mut p, x, y, z);
    // The type id comes from the same pinned `block_entity_facts` table the
    // chunk packet reads; 7 is the vanilla `sign` registry id the oracle
    // anchors, kept only for a pack that lacks the table.
    let ty = crate::block_registry::block_entity_facts()
        .and_then(|facts| facts.state_entry(block_at_dim(dim, x, y, z)))
        .map(|(t, _)| i64::from(t))
        .unwrap_or(7);
    write_varint(&mut p, ty);
    p.push(10); // root compound (anonymousNbt)
    sign_side_nbt_meta(
        &mut p,
        "front_text",
        &fl,
        &meta.front.color,
        meta.front.has_glowing_text,
    );
    sign_side_nbt_meta(
        &mut p,
        "back_text",
        &bl,
        &meta.back.color,
        meta.back.has_glowing_text,
    );
    nbt_named_byte(&mut p, "is_waxed", u8::from(meta.is_waxed));
    p.push(0);
    p
}
/// The sign's facing in degrees, from its block state: `rotation` on standing
/// and ceiling-hanging signs (`n * 22.5`), `facing` on wall signs (vanilla
/// `Direction.toYRot`: south 0, west 90, north 180, east 270).
fn sign_yaw_degrees(st: u32) -> f64 {
    let Some(reg) = crate::block_registry::breg() else {
        return 0.0;
    };
    if let Some(rot) = reg.get_prop(st, "rotation") {
        return rot.parse::<f64>().unwrap_or(0.0) * 22.5;
    }
    match reg.get_prop(st, "facing").as_deref() {
        Some("south") => 0.0,
        Some("west") => 90.0,
        Some("north") => 180.0,
        Some("east") => 270.0,
        _ => 0.0,
    }
}
/// Vanilla `SignBlock.isFacingFrontText`: the player sees the front side when
/// the horizontal angle from the sign's facing to the player is within 90°.
fn sign_facing_front(x: i32, z: i32, st: u32, px: f64, pz: f64) -> bool {
    let dx = px - (x as f64 + 0.5);
    let dz = pz - (z as f64 + 0.5);
    if dx == 0.0 && dz == 0.0 {
        return true;
    }
    let angle = dz.atan2(dx).to_degrees() - 90.0 - sign_yaw_degrees(st);
    let wrapped = (angle + 180.0).rem_euclid(360.0) - 180.0;
    wrapped.abs() <= 90.0
}
/// One item id the live play paths name by role, resolved from the item registry
/// on first use.
///
/// `name_to_item` reads `megu_proto::V767_ITEMS`, a compiled-in 1.21.1 table, so
/// the id resolves in a clean-room checkout without `assets/` and cannot drift
/// from the registry a mod or a protocol revision installs. A numeric id written
/// in production code would be a second, silently stale copy of that table.
struct RegistryItem(OnceLock<Option<i64>>);

impl RegistryItem {
    const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The id, or `None` when the registry has no such name.
    fn id(&self, name: &'static str) -> Option<i64> {
        *self.0.get_or_init(|| name_to_item(name))
    }
}

static BOW_ITEM: RegistryItem = RegistryItem::new();
static CROSSBOW_ITEM: RegistryItem = RegistryItem::new();
static ARROW_ITEM: RegistryItem = RegistryItem::new();
static INK_SAC_ITEM: RegistryItem = RegistryItem::new();
static GLOW_INK_SAC_ITEM: RegistryItem = RegistryItem::new();
static HONEYCOMB_ITEM: RegistryItem = RegistryItem::new();

/// `SignBlock.useItemOn`/`useWithoutItem` plus the sign applicators
/// (`minecraft:dye`, `glow_ink_sac`, `ink_sac`, `honeycomb`) on the side the
/// player faces. Returns true when the click was consumed — a waxed sign
/// answers any item with the fail sound and never opens the editor. False
/// falls through to the sign editor open, matching vanilla `PASS`.
fn use_sign_item(
    me: &Arc<Client>,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    held_slot: i16,
    seq: i64,
) -> bool {
    let st = block_at_dim(dim, x, y, z);
    if !is_sign_block_state(st) {
        return false;
    }
    let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
    // Spectator cannot interact with signs at all.
    if gm == 3 {
        return false;
    }
    let pos = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    // Waxed: `useWithoutItem` plays WAXED_SIGN_INTERACT_FAIL and succeeds;
    // no dye, no editor.
    if sign_meta_at(dim, x, y, z).is_waxed {
        // `SoundEvents.WAXED_SIGN_INTERACT_FAIL` is `block.sign.
        // waxed_interact_fail` in 1.21.1; the older spelling here named no
        // event at all and played the fail sound with an undecodable body.
        let snd = sound_pkt_named_src(
            "block.sign.waxed_interact_fail",
            SOUND_SOURCE_BLOCKS,
            pos.0,
            pos.1,
            pos.2,
        );
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x68,
            snd,
        );
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x05,
            ack(seq),
        );
        return true;
    }
    // Vanilla `SignBlock.useItemOn`: dyeing, glowing, and waxing require
    // `player.mayBuild()` (Survival or Creative) and block-modify permission.
    if !matches!(gm, 0 | 1)
        || !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me))
    {
        return false;
    }
    let inv_slot = held_player_menu_slot(held_slot);
    let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let Some(held) = inv.get_mut(&inv_slot).filter(|stack| stack.1 > 0) else {
        return false;
    };
    let item = held.0;
    let dye = dye_color_for_item(item);
    let is_glow_ink = Some(item) == GLOW_INK_SAC_ITEM.id("glow_ink_sac");
    let is_ink = Some(item) == INK_SAC_ITEM.id("ink_sac");
    let is_honeycomb = Some(item) == HONEYCOMB_ITEM.id("honeycomb");
    if dye.is_none() && !is_glow_ink && !is_ink && !is_honeycomb {
        return false;
    }
    let front = sign_facing_front(x, z, st, pos.0, pos.2);
    // `SignApplicator.canApplyToSign`: dye and ink sacs need a non-empty
    // message on the faced side; honeycomb always applies.
    let (fl, bl) = sign_lines_at(dim, x, y, z);
    let side_lines = if front { &fl } else { &bl };
    if !is_honeycomb && !side_lines.iter().any(|l| !l.is_empty()) {
        return false;
    }
    let meta = sign_meta_at(dim, x, y, z);
    let side_meta = if front { &meta.front } else { &meta.back };
    // `tryApplyToSign` only succeeds when the state actually changes;
    // otherwise vanilla falls through to `useWithoutItem` (editor open).
    enum SignApply {
        Dye(String),
        Glow(bool),
        Wax,
    }
    let apply = if let Some(color) = dye {
        (side_meta.color != color).then(|| SignApply::Dye(color.to_string()))
    } else if is_glow_ink {
        (!side_meta.has_glowing_text).then_some(SignApply::Glow(true))
    } else if is_ink {
        side_meta.has_glowing_text.then_some(SignApply::Glow(false))
    } else {
        (!meta.is_waxed).then_some(SignApply::Wax)
    };
    let Some(apply) = apply else {
        return false;
    };
    sign_meta_update(dim, x, y, z, |m| match &apply {
        SignApply::Dye(color) => {
            let side = if front { &mut m.front } else { &mut m.back };
            side.color = color.clone();
        }
        SignApply::Glow(on) => {
            let side = if front { &mut m.front } else { &mut m.back };
            side.has_glowing_text = *on;
        }
        SignApply::Wax => m.is_waxed = true,
    });
    // `ItemStack.consume` spends the dye/ink/honeycomb unless
    // `player.hasInfiniteMaterials()` — Creative and Spectator keep it, every mode
    // that can modify a sign pays for it.
    let remaining = if ac_has_infinite_materials(gm) {
        None
    } else {
        held.1 -= 1;
        if held.1 == 0 {
            inv.remove(&inv_slot);
            Some((0, 0, Vec::new()))
        } else {
            Some(held.clone())
        }
    };
    drop(inv);
    if let Some(stack) = remaining {
        resync_slot(me, 0, inv_slot, &stack);
    }
    let sign_pkt = sign_entity_pkt(dim, x, y, z);
    broadcast_chunk_dim_packet(dim, x.div_euclid(16), z.div_euclid(16), 0x07, &sign_pkt);
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
    true
}
fn sign_base_for_item(item: i64) -> Option<u32> {
    Some(match item {
        886 => 4302,
        887 => 4334,
        888 => 4366,
        889 => 4462,
        890 => 4398,
        891 => 4430,
        892 => 4494,
        893 => 4526,
        894 => 4558,
        895 => 19276,
        896 => 19308,
        _ => return None,
    })
}
fn chat_nbt(text: &str) -> Vec<u8> {
    // {"text":"..."} as anonymousNbt compound
    let mut v = vec![10u8];
    v.push(8); // TAG_String
    nbt_str(&mut v, "text");
    nbt_str(&mut v, text);
    v.push(0);
    v
}
fn teleport_in_dimension(
    c: &Client,
    sock: &mut TcpStream,
    (x, y, z, yaw, pitch): (f64, f64, f64, f32, f32),
) {
    let mut teleport = c.teleport.lock().unwrap_or_else(|e| e.into_inner());
    let id = teleport.begin();
    ac_expect_teleport(c.eid);
    ac_note_tx_grant(c.eid, i64::from(id), megu_core::anticheat_v2::TxKind::Teleport);
    *c.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, yaw, pitch, true);
    send_prepared_teleport(sock, &mut teleport, (x, y, z, yaw, pitch), id);
}

/// The server tick, narrowed to the `i64` the teleport bookkeeping counts in
/// (`awaitingTeleportTime` is an `int` in vanilla, and tick counts here never
/// approach `i64::MAX`).
fn server_tick() -> i64 {
    i64::try_from(TICK.load(Ordering::Relaxed)).unwrap_or(i64::MAX)
}

fn send_prepared_teleport(
    sock: &mut TcpStream,
    teleport: &mut connection_limits::TeleportSync,
    (x, y, z, yaw, pitch): (f64, f64, f64, f32, f32),
    id: i32,
) {
    // Vanilla `teleport` publishes `awaitingPositionFromClient` and
    // `awaitingTeleportTime` before the send, so a write that fails leaves the
    // position awaiting rather than the connection stuck mid-prepare: the
    // `updateAwaitingTeleport` retry is what recovers it.
    teleport.publish((x, y, z), server_tick());
    let _ = send_packet(sock, 0x40, teleport_pkt(x, y, z, yaw, pitch, i64::from(id)));
}

fn teleport_pkt(x: f64, y: f64, z: f64, yaw: f32, pitch: f32, tid: i64) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&yaw.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    p.push(0);
    write_varint(&mut p, tid);
    p
}

