// SPDX-License-Identifier: LGPL-3.0-or-later

/// `RespawnAnchorBlock`'s 25 stand-position offsets in vanilla order: its
/// eight-entry `RESPAWN_ANCHOR_OFFSETS` ring, the same ring one block up, the
/// ring one block down, and the cell directly above the anchor **last**.
///
/// The order is behaviour, not bookkeeping: a blocked anchor resolves to the
/// first ring cell that fits, so the cell above the anchor is vanilla's last
/// choice, not its first. The list comes from `RespawnAnchorBlock.<clinit>`,
/// which builds it as `ring ++ ring.above() ++ ring.below() ++ {(0, 1, 0)}`.
const RESPAWN_ANCHOR_STAND_OFFSETS: [(i32, i32, i32); 25] = [
    (0, 0, -1),
    (-1, 0, 0),
    (0, 0, 1),
    (1, 0, 0),
    (-1, 0, -1),
    (1, 0, -1),
    (-1, 0, 1),
    (1, 0, 1),
    (0, 1, -1),
    (-1, 1, 0),
    (0, 1, 1),
    (1, 1, 0),
    (-1, 1, -1),
    (1, 1, -1),
    (-1, 1, 1),
    (1, 1, 1),
    (0, -1, -1),
    (-1, -1, 0),
    (0, -1, 1),
    (1, -1, 0),
    (-1, -1, -1),
    (1, -1, -1),
    (-1, -1, 1),
    (1, -1, 1),
    (0, 1, 0),
];

/// `DismountHelper.findSafeDismountLocation` for the player's 0.6 × 1.8 box.
///
/// `BlockGetter.getBlockFloorHeight` decides the feet: a cell with its own
/// collision shape stands the player on that shape's top (the bed-on-a-bed
/// fallback cell is a bed, so its 0.5625 top is the floor), and an empty cell
/// only has a floor when the block below is a full cube — anything else is a
/// hole, vanilla's `-Infinity`. Neither the cell nor the block below may be in
/// `minecraft:invalid_spawn_inside`, the tag that keeps end portals out.
///
/// Vanilla then rejects the cell when any collision intersects the box. The port
/// asks the cheaper, strictly-safer version of that question: every whole cell
/// the 1.8-tall box reaches must be collision-empty. Vanilla runs the search
/// twice, `safe` then not; the two passes differ only in
/// `EntityType.isBlockDangerous`, so the port's single collision rule stands in
/// for both.
fn respawn_stand_cell(dim: DimId, (x, y, z): (i32, i32, i32)) -> Option<(f64, f64, f64)> {
    let registry = block_registry::breg()?;
    let here = block_at_dim(dim, x, y, z);
    let below = block_at_dim(dim, x, y - 1, z);
    if registry.in_tag(here, "minecraft:invalid_spawn_inside")
        || registry.in_tag(below, "minecraft:invalid_spawn_inside")
    {
        return None;
    }
    let floor = if registry.is_collision_empty(here) {
        if !registry.is_collision_shape_full_block(below) {
            return None;
        }
        0.0
    } else {
        // `VoxelShape.max(Y)` over the cell's own collision boxes.
        let top = registry
            .collision_boxes(here)
            .map(|(_, max)| max[1])
            .fold(f64::NEG_INFINITY, f64::max);
        if !top.is_finite() {
            return None;
        }
        top
    };
    let first = y + floor.ceil() as i32;
    let last = (f64::from(y) + floor + PLAYER_ENTITY_DIMENSIONS.1).ceil() as i32 - 1;
    for dy in first..=last {
        if !registry.is_collision_empty(block_at_dim(dim, x, dy, z)) {
            return None;
        }
    }
    Some((f64::from(x) + 0.5, f64::from(y) + floor, f64::from(z) + 0.5))
}

/// `BedBlock.getOffsets(facing, side)` followed by `getOffsets(facing)`: the
/// ten cells around the side direction, then the bed's own cell and the cell
/// behind the pillow.
fn bed_stand_offsets(facing: (i32, i32), side: (i32, i32)) -> [(i32, i32); 12] {
    let (fx, fz) = facing;
    let (sx, sz) = side;
    [
        (sx, sz),
        (sx - fx, sz - fz),
        (sx - 2 * fx, sz - 2 * fz),
        (-2 * fx, -2 * fz),
        (-sx - 2 * fx, -sz - 2 * fz),
        (-sx - fx, -sz - fz),
        (-sx, -sz),
        (-sx + fx, -sz + fz),
        (fx, fz),
        (sx + fx, sz + fz),
        (0, 0),
        (-fx, -fz),
    ]
}

/// The ten ring offsets of [`bed_stand_offsets`] — what a bed stacked on another
/// bed searches around both halves before it tries the bed's own cell.
fn bed_stand_ring(facing: (i32, i32), side: (i32, i32)) -> [(i32, i32); 10] {
    let offsets = bed_stand_offsets(facing, side);
    [
        offsets[0], offsets[1], offsets[2], offsets[3], offsets[4], offsets[5], offsets[6],
        offsets[7], offsets[8], offsets[9],
    ]
}

/// `BedBlock.findStandUpPosition(EntityType, CollisionGetter, BlockPos, Direction, float)`.
///
/// Both bed halves resolve: vanilla reads the block's own `facing` property and
/// never asks whether the stored position is the head, so a foot position or a
/// head position both answer the same stand cell. The side direction flips when
/// the spawn angle faces it, and a bed stacked on a bed (`pos.below()` is a bed)
/// searches around the lower half as well before falling back to the bed itself.
fn bed_stand_position(
    dim: DimId,
    bed: (i32, i32, i32),
    facing: (i32, i32),
    yaw: f32,
) -> Option<(f64, f64, f64)> {
    let (x, y, z) = bed;
    let side = horizontal_clockwise(facing);
    let side = if direction_is_facing_angle(side, yaw) {
        (-side.0, -side.1)
    } else {
        side
    };
    if is_bed_state(block_at_dim(dim, x, y - 1, z)) {
        for (dx, dz) in bed_stand_ring(facing, side) {
            if let Some(stand) = respawn_stand_cell(dim, (x + dx, y, z + dz)) {
                return Some(stand);
            }
        }
        for (dx, dz) in bed_stand_ring(facing, side) {
            if let Some(stand) = respawn_stand_cell(dim, (x + dx, y - 1, z + dz)) {
                return Some(stand);
            }
        }
        // `getOffsets(facing)`: the bed's own cell first, then the cell behind
        // the pillow — a player can stand on top of the bed.
        for (dx, dz) in [(0, 0), (-facing.0, -facing.1)] {
            if let Some(stand) = respawn_stand_cell(dim, (x + dx, y, z + dz)) {
                return Some(stand);
            }
        }
        return None;
    }
    bed_stand_offsets(facing, side)
        .iter()
        .find_map(|&(dx, dz)| respawn_stand_cell(dim, (x + dx, y, z + dz)))
}

/// `RespawnAnchorBlock.findStandUpPosition`: the 25 offsets in vanilla order.
fn respawn_anchor_stand_position(dim: DimId, anchor: (i32, i32, i32)) -> Option<(f64, f64, f64)> {
    let (x, y, z) = anchor;
    RESPAWN_ANCHOR_STAND_OFFSETS
        .iter()
        .find_map(|&(dx, dy, dz)| respawn_stand_cell(dim, (x + dx, y + dy, z + dz)))
}

/// Which `findRespawnAndUseSpawnBlock` branch matched the stored target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RespawnRole {
    Anchor,
    Bed,
    /// A `RespawnPoint` role a mod registered for a block the vanilla
    /// predicates do not claim.
    Mod,
    /// A `forced` target — `/spawnpoint` — where any cell the player fits is
    /// enough, whatever block the target names.
    Forced,
}

/// A resolved respawn: where the player stands, and the block role that decided
/// it. `role` drives the anchor charge and the deplete sound, and it is read
/// from the world, never from the stored [`SpawnTargetKind`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct RespawnStand {
    dim: DimId,
    role: RespawnRole,
    /// The block the role matched: the anchor, either bed half, or the forced
    /// fallback cell.
    block: (i32, i32, i32),
    position: (f64, f64, f64),
    angle: f32,
    /// Charges the anchor held *before* this respawn, and whether the target was
    /// `forced` — the pair that decides whether a charge is spent.
    charges: u8,
    forced: bool,
}

/// The block a stored target names.
///
/// Two encodings reach this function: the bed use path records the head's
/// *stand* cell (the head block with `y + 1`), while the anchor path and
/// `/spawnpoint` record the block itself. A non-forced target whose cell holds
/// no respawn block therefore falls back to the cell below, which is exactly the
/// bed encoding's inverse.
fn respawn_target_block(dim: DimId, target: &SpawnTarget) -> (i32, i32, i32) {
    let (x, y, z) = (
        target.position.0.floor() as i32,
        target.position.1.floor() as i32,
        target.position.2.floor() as i32,
    );
    if !target.forced
        && !is_bed_state(block_at_dim(dim, x, y, z))
        && is_bed_state(block_at_dim(dim, x, y - 1, z))
    {
        return (x, y - 1, z);
    }
    (x, y, z)
}

/// [`resolve_respawn_stand`] with the respawning player's entity id, which the
/// `RespawnPoint` hooks record in their dispatch context.
fn resolve_respawn_stand_for(target: &SpawnTarget, player_eid: i32) -> Option<RespawnStand> {
    let dim = target.dim;
    let block = respawn_target_block(dim, target);
    let (x, y, z) = block;
    let state = block_at_dim(dim, x, y, z);
    let registry = block_registry::breg()?;
    let stand = |role: RespawnRole, position: (f64, f64, f64), charges: u8| RespawnStand {
        dim,
        role,
        block,
        position,
        angle: target.angle,
        charges,
        forced: target.forced,
    };
    if is_respawn_anchor_state(state) {
        let charges = registry
            .get_prop(state, "charges")
            .and_then(|charges| charges.parse::<u8>().ok())
            .unwrap_or(0);
        // A forced target charges past an empty anchor; the anchor still has to
        // work in this dimension.
        if (target.forced || charges > 0) && crate::worldgen::dim_respawn_anchor_works(dim) {
            let position = respawn_anchor_stand_position(dim, block)?;
            return Some(stand(RespawnRole::Anchor, position, charges));
        }
    } else if is_bed_state(state) && crate::worldgen::dim_bed_works(dim) {
        let facing = registry
            .get_prop(state, "facing")
            .and_then(|facing| horizontal_step(&facing))?;
        let position = bed_stand_position(dim, block, facing, target.angle)?;
        return Some(stand(RespawnRole::Bed, position, 0));
    }
    if !target.forced {
        // `RespawnPoint` data rows: a mod-registered role claims a block the
        // vanilla predicates above do not know. Its ordered stand-up search
        // probes the same `respawn_stand_cell`, then the point hooks may keep,
        // refuse or replace the answer. "No role", "no stand" and "refused"
        // all land on the world-spawn fallback.
        return mod_respawn_role_stand(dim, block, state, target.angle, player_eid)
            .map(|position| stand(RespawnRole::Mod, position, 0));
    }
    if !possible_to_respawn_in_this(state)
        || !possible_to_respawn_in_this(block_at_dim(dim, x, y + 1, z))
    {
        return None;
    }
    Some(stand(
        RespawnRole::Forced,
        (f64::from(x) + 0.5, f64::from(y) + 0.1, f64::from(z) + 0.5),
        0,
    ))
}

/// The `facing` property as a [`HorizontalFacing`]; roles that ignore it still
/// need one argument, so an unreadable or absent property answers `North`.
fn mod_respawn_block_facing(state: u32) -> megu_core::world_cycle::HorizontalFacing {
    use megu_core::world_cycle::HorizontalFacing;
    let step = block_registry::breg()
        .and_then(|registry| registry.get_prop(state, "facing"))
        .and_then(|facing| horizontal_step(&facing));
    match step {
        Some((0, 1)) => HorizontalFacing::South,
        Some((-1, 0)) => HorizontalFacing::West,
        Some((1, 0)) => HorizontalFacing::East,
        _ => HorizontalFacing::North,
    }
}

/// `RespawnPoint` resolution for a block the vanilla predicates do not claim:
/// [`live_mod_respawn_block_role`] gates on a registered role, then
/// [`live_mod_resolve_respawn_point`] runs the role's ordered stand-up search
/// over the same [`respawn_stand_cell`] probe the vanilla searches use and lets
/// the point hooks keep, refuse or replace the answer. `None` covers "no
/// role", "no stand cell" and "a hook refused the point" — all of which are
/// the caller's world-spawn fallback.
fn mod_respawn_role_stand(
    dim: DimId,
    block: (i32, i32, i32),
    state: u32,
    yaw: f32,
    player_eid: i32,
) -> Option<(f64, f64, f64)> {
    live_mod_respawn_block_role(state)?;
    let (id, tag_names) = live_mod_respawn_block_parts(state)?;
    let tags: Vec<&str> = tag_names.iter().map(String::as_str).collect();
    let mod_block = ModRespawnBlock {
        state,
        id: &id,
        tags: &tags,
    };
    let facing = mod_respawn_block_facing(state);
    let stacked = is_bed_state(block_at_dim(dim, block.0, block.1 - 1, block.2));
    let point = live_mod_resolve_respawn_point(
        dim,
        mod_block,
        facing,
        yaw,
        stacked,
        player_eid,
        |probe| {
            let cell = (
                block.0 + probe.offset.dx,
                block.1 + probe.offset.dy,
                block.2 + probe.offset.dz,
            );
            respawn_stand_cell(dim, cell).map(|_| cell)
        },
    )?;
    // A hook's `Replace` names a cell, not a floor height; re-run the probe so
    // the stand lands on the cell's real floor, and a replaced cell the world
    // cannot hold falls back like a refused point.
    respawn_stand_cell(dim, point.pos)
}

/// `Respawn` seam: the registered hooks observe the resolved stand and may
/// move where the player lands. [`live_mod_respawn_armed`] is the cheap
/// pre-check — the block parts are only built once a hook exists, and an
/// unmodded respawn pays one relaxed load inside the dispatch itself.
fn mod_respawn_dispatch(mut stand: RespawnStand, player_eid: i32) -> RespawnStand {
    if !live_mod_respawn_armed() {
        return stand;
    }
    let state = block_at_dim(stand.dim, stand.block.0, stand.block.1, stand.block.2);
    let Some((id, tag_names)) = live_mod_respawn_block_parts(state) else {
        return stand;
    };
    let tags: Vec<&str> = tag_names.iter().map(String::as_str).collect();
    let mod_block = ModRespawnBlock {
        state,
        id: &id,
        tags: &tags,
    };
    let cell = (
        stand.position.0.floor() as i32,
        stand.position.1.floor() as i32,
        stand.position.2.floor() as i32,
    );
    let resolved = live_mod_dispatch_respawn(
        stand.dim,
        mod_block,
        LiveRespawnPosition {
            dim: stand.dim,
            pos: cell,
            yaw: stand.angle,
        },
        player_eid,
    );
    if resolved.pos != cell || resolved.yaw != stand.angle {
        // `Move` names a block cell, not a floor height: re-probe it so the
        // stand lands on the cell's real floor. A cell the world cannot hold
        // keeps the resolved position and only takes the yaw.
        if let Some(position) = respawn_stand_cell(stand.dim, resolved.pos) {
            stand.position = position;
        }
        stand.angle = resolved.yaw;
    }
    stand
}

/// `findRespawnAndUseSpawnBlock`'s anchor charge, spent inside the resolution.
///
/// One charge leaves the anchor only when the role is the anchor, the target was
/// not forced, and the respawn is a death respawn — `keepAllPlayerData` (`bl` in
/// `PlayerList.respawn`, threaded through as `findRespawnAndUseSpawnBlock`'s
/// fourth argument) is what the End return sets, and it spends nothing.
fn spend_respawn_anchor_charge(stand: RespawnStand, keep_all_player_data: bool) {
    if keep_all_player_data
        || stand.role != RespawnRole::Anchor
        || stand.forced
        || stand.charges == 0
    {
        return;
    }
    let (bx, by, bz) = stand.block;
    let state = block_at_dim(stand.dim, bx, by, bz);
    let next = match block_registry::breg() {
        Some(registry) => registry.with_prop(
            state,
            "charges",
            &respawn_anchor_consume(stand.charges).to_string(),
        ),
        None => return,
    };
    if set_block_if_dim(stand.dim, bx, by, bz, next, Some(state)) {
        note_block_update_dim(stand.dim, bx, by, bz, next);
    }
}

/// `PlayerList.respawn`'s tail: the anchor deplete sound. It follows every
/// non-keep respawn whose *stand cell* holds a respawn anchor — vanilla's
/// `BlockPos.containing(transition.position())` test — and goes to the
/// respawning player only, not to the sound radius.
fn send_respawn_deplete_sound(me: &Client, stand: RespawnStand, keep_all_player_data: bool) {
    if keep_all_player_data {
        return;
    }
    let Some((dx, dy, dz)) = respawn_deplete_block(&stand) else {
        return;
    };
    let body = sound_pkt_named_ex(
        "block.respawn_anchor.deplete",
        SOUND_SOURCE_BLOCKS,
        f64::from(dx),
        f64::from(dy),
        f64::from(dz),
        1.0,
        1.0,
    );
    let _ = send_packet(
        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
        0x68,
        body,
    );
}

/// The block `PlayerList.respawn` plays the anchor deplete sound at: the block
/// containing the stand position, when that block is a respawn anchor. Vanilla
/// sends the sound to the respawning player only, not to the radius.
fn respawn_deplete_block(stand: &RespawnStand) -> Option<(i32, i32, i32)> {
    let block = (
        stand.position.0.floor() as i32,
        stand.position.1.floor() as i32,
        stand.position.2.floor() as i32,
    );
    is_respawn_anchor_state(block_at_dim(stand.dim, block.0, block.1, block.2)).then_some(block)
}

/// The respawn target a live player carries.
///
/// `saved_players` is authoritative: the bed use, anchor use and `/spawnpoint`
/// paths all write it, and a session restored from disk rebuilds `spawn_pt` from
/// it. The live `spawn_pt`/`spawn_dim` pair is the fallback for a client that has
/// not been snapshotted yet (a test client, or the first tick after a join).
fn player_respawn_target(me: &Client) -> Option<SpawnTarget> {
    if let Some(target) = saved_players()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&me.uuid)
        .and_then(|save| save.respawn)
    {
        return Some(target);
    }
    let (x, y, z, angle) = (*me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()))?;
    Some(SpawnTarget {
        kind: SpawnTargetKind::Legacy,
        dim: *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()),
        position: (x, y, z),
        angle,
        forced: false,
    })
}

/// `ServerPlayer.findRespawnPositionAndUseSpawnBlock`: resolve the player's
/// stored target, spend the anchor charge the resolution owes, and report the
/// destination and stand angle. `None` means the respawn has no block to stand
/// on and must fall back to the world spawn with `NO_RESPAWN_BLOCK_AVAILABLE`;
/// the deplete sound is the respawn's last packet, so the caller sends it with
/// [`send_respawn_deplete_sound`] once the dimension switch is out.
fn take_respawn_stand(me: &Client, keep_all_player_data: bool) -> Option<RespawnStand> {
    let target = player_respawn_target(me)?;
    let stand = resolve_respawn_stand_for(&target, me.eid)?;
    spend_respawn_anchor_charge(stand, keep_all_player_data);
    Some(mod_respawn_dispatch(stand, me.eid))
}

fn broadcast_in<F: Fn(&Client) -> (i64, Vec<u8>)>(audience: &[Arc<Client>], me_eid: i32, mk: F) {
    fanout_in(audience, |c| c.eid != me_eid, mk)
}
struct TrackedSpawn {
    dim: DimId,
    range: u32,
    eid: i32,
    x: f64,
    z: f64,
    cx: i32,
    cz: i32,
    spawn: SpawnDescriptor,
}

/// Value form of the old per-tick `Box<dyn FnOnce>` spawn job. The descriptor is
/// built for every live entity every tick, but its packets are encoded only when
/// a client actually transitions from untracked to tracked.
enum SpawnDescriptor {
    Cart(generated_content::Cart),
    Frame(generated_content::Frame),
    Mob(Arc<Mob>),
    Projectile(LiveMobProjectile),
    Player(Arc<Client>),
    ItemDrop {
        eid: i32,
        x: f64,
        y: f64,
        z: f64,
        item: i64,
        cnt: u8,
        comps: Comps,
    },
    Falling {
        eid: i32,
        state: u32,
        x: f64,
        y: f64,
        z: f64,
    },
    /// `ClientboundAddExperienceOrbPacket` carries `ExperienceOrb.value`, the
    /// amount one unit pays, not the entity's point total: `getIcon` sizes the
    /// orb from it, and a merged orb still reports its own value once per unit.
    ExperienceOrb {
        eid: i32,
        x: f64,
        y: f64,
        z: f64,
        value: i16,
    },
    Typed {
        eid: i32,
        etype: i64,
        x: f64,
        y: f64,
        z: f64,
    },
}

impl SpawnDescriptor {
    fn packets(&self) -> Vec<(i64, Vec<u8>)> {
        SPAWN_DESCRIPTOR_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
        match self {
            Self::Cart(cart) => vec![(0x01, spawn_generated_cart(cart))],
            Self::Frame(frame) => vec![
                (0x01, spawn_generated_frame(frame)),
                (0x58, frame_meta_pkt(frame)),
            ],
            Self::Mob(mob) if mob.etype == PAINTING_ENTITY_TYPE => {
                let mut packets = vec![(0x01, spawn_live_painting(mob))];
                // `HangingEntity`'s variant holder rides the same spawn
                // `set_entity_data` every other mob gets.
                packets.push((0x58, mob_spawn_meta_packet(mob)));
                packets
            }
            Self::Mob(mob) => {
                let mut packets = live_mob_spawn_packets(mob);
                // SetEquipment trails the spawn so a skeleton's bow or a
                // pillager's crossbow is visible from the first frame.
                if let Some(equipment) = mob_equipment_packet(mob) {
                    packets.push((0x5b, equipment));
                }
                packets
            }
            Self::Projectile(projectile) => {
                let mut packets = live_mob_projectile_packets(*projectile);
                // `ServerEntity.sendPairingData`: every tracked
                // `AbstractHurtingProjectile` carries a
                // `set_projectile_power` right after the spawn — the
                // vanilla `accelerationPower` default is 0.1.
                if matches!(
                    projectile.kind,
                    MobProjectileKind::SmallFireball
                        | MobProjectileKind::GhastFireball
                        | MobProjectileKind::DragonFireball
                        | MobProjectileKind::WitherSkull { .. }
                ) {
                    packets.push(encode_play_set_projectile_power(projectile.eid, 0.1));
                }
                packets
            }
            Self::Player(player) => {
                let mut packets = vec![
                    (0x01, spawn_player(player)),
                    (0x58, player_spawn_metadata_packet(player)),
                ];
                // SetEquipment trails the spawn so an observer sees the
                // player's held item and armor from the first frame.
                if let Some(equipment) = player_equipment_packet(player) {
                    packets.push((0x5b, equipment));
                }
                packets
            }
            Self::ItemDrop {
                eid,
                x,
                y,
                z,
                item,
                cnt,
                comps,
            } => {
                let drop = Drop {
                    eid: *eid,
                    x: *x,
                    y: *y,
                    z: *z,
                    item: *item,
                    cnt: *cnt,
                    comps: comps.clone(),
                    age: 0,
                    target: None,
                    thrower: None,
                };
                vec![(0x01, spawn_drop_pkt(&drop)), (0x58, drop_meta_pkt(&drop))]
            }
            Self::Falling {
                eid,
                state,
                x,
                y,
                z,
            } => vec![(0x01, spawn_falling_pkt(*eid, *state, *x, *y, *z))],
            Self::ExperienceOrb {
                eid,
                x,
                y,
                z,
                value,
            } => {
                let (id, body) = encode_play_add_experience_orb(*eid, *x, *y, *z, *value);
                debug_assert_eq!(body, xp_orb_pkt(*eid, *x, *y, *z, *value));
                vec![(id, body)]
            }
            Self::Typed {
                eid,
                etype,
                x,
                y,
                z,
            } => vec![(0x01, spawn_typed_pkt(*eid, *etype, *x, *y, *z))],
        }
    }
}

/// Entities grouped by the chunk cell `sync_entity_interest` tests for chunk
/// membership. `order` is the entity indices sorted by `(dim, cx, cz)` and
/// `ranges` maps each distinct cell to its slice inside `order`, so building the
/// index allocates two containers rather than a `Vec` per occupied chunk.
///
/// `ranges` is a [`megu_core::coords::CoordMap`]: it is probed once per chunk a
/// player is sent (from the chunk sender's `ServerEntity.sendPairingData`
/// pairing) and once per held chunk in the interest sweep, so the
/// `(dim, cx, cz)` cell hashes through the zero-seed rotate-multiply mixer
/// instead of SipHash.
struct InterestChunkIndex {
    order: Vec<usize>,
    ranges: megu_core::coords::CoordMap<(DimId, i32, i32), (usize, usize)>,
}

impl InterestChunkIndex {
    fn new(entities: &[TrackedSpawn]) -> Self {
        let mut order: Vec<usize> = (0..entities.len()).collect();
        order.sort_unstable_by_key(|&index| {
            let entity = &entities[index];
            (entity.dim, entity.cx, entity.cz)
        });
        let mut ranges = megu_core::coords::CoordMap::default();
        let mut start = 0usize;
        while start < order.len() {
            let first = &entities[order[start]];
            let key = (first.dim, first.cx, first.cz);
            let mut end = start + 1;
            while end < order.len() {
                let entity = &entities[order[end]];
                if (entity.dim, entity.cx, entity.cz) != key {
                    break;
                }
                end += 1;
            }
            ranges.insert(key, (start, end));
            start = end;
        }
        Self { order, ranges }
    }
}

#[derive(Default)]
struct InterestSyncScratch {
    eligible: Vec<(i32, usize)>,
    removed: Vec<i32>,
    added: Vec<(i32, usize)>,
}

thread_local! {
    static INTEREST_SYNC_SCRATCH: std::cell::RefCell<InterestSyncScratch> =
        std::cell::RefCell::new(InterestSyncScratch::default());
}

// Count of `SpawnDescriptor::packets` materializations. The steady-state test
// asserts it stays flat over a no-change tick, so the count lives in every build
// instead of forking the materialization path on the test cfg.
thread_local! {
    static SPAWN_DESCRIPTOR_MATERIALIZATIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

fn entity_tracking_range(etype: i64) -> u32 {
    static RANGES: OnceLock<Vec<u32>> = OnceLock::new();
    let ranges = RANGES.get_or_init(|| {
        entity_registry_1211()
            .iter()
            .map(|spec| client_tracking_range_chunks(spec.name))
            .collect()
    });
    usize::try_from(etype)
        .ok()
        .and_then(|id| ranges.get(id))
        .copied()
        .unwrap_or(0)
}

fn entity_in_tracking_range(player: (f64, f64), target: (f64, f64), range: u32, view: i32) -> bool {
    let pct = vanilla_properties()
        .entity_broadcast_range_percentage
        .clamp(10, 1000) as f64
        / 100.0;
    let distance = f64::from(range.min(view as u32)) * 16.0 * pct;
    let dx = player.0 - target.0;
    let dz = player.1 - target.1;
    range > 0 && dx * dx + dz * dz <= distance * distance
}

fn interest_tick() {
    let cls = client_snapshot();
    if cls.is_empty() {
        return;
    }
    // `CompassItem.inventoryTick`: bound lodestone compasses re-check their
    // target before the tracking pass, so a compass whose lodestone is gone
    // spins again on the very tick the block disappears.
    lodestone_compass_tick(&cls);
    sleep_tick();
    player_levelup_sound_tick(&cls);
    live_end_dragon_fight_tick();
    persist_live_enchantment_seeds();
    play_content_revision_sync();
    biome_override_sync_tick();
    // `Entity.handlePortal` for the entities that are not players. The crossings
    // land before the tracking pass below reads the pools, so an item, arrow or
    // minecart that crosses on this tick is spawned in its new dimension on the
    // same tick instead of lingering in the old one.
    let portal_tick = TICK.load(Ordering::Relaxed);
    non_player_portal_step_drops_and_arrows(portal_tick);
    non_player_portal_step_carts(portal_tick);
    // Build value descriptors once per tick; spawn packets are encoded only
    // for clients that actually start tracking an entity.
    let mut ents = Vec::new();
    let mut queue = |dim: DimId,
                     etype: i64,
                     eid: i32,
                     x: f64,
                     z: f64,
                     spawn: SpawnDescriptor| {
        ents.push(TrackedSpawn {
            dim,
            range: entity_tracking_range(etype),
            eid,
            x,
            z,
            cx: spatial_chunk_coord(x),
            cz: spatial_chunk_coord(z),
            spawn,
        });
    };
    for cart in generated_content().lock().unwrap_or_else(|e| e.into_inner()).carts.iter() {
        let cart = cart.clone();
        let pos = cart.pos().expect("validated generated cart");
        queue(
            cart.dim(),
            name_to_etype("chest_minecart").unwrap(),
            cart.eid,
            pos[0],
            pos[2],
            SpawnDescriptor::Cart(cart),
        );
    }
    for frame in generated_content().lock().unwrap_or_else(|e| e.into_inner()).frames.iter() {
        let frame = frame.clone();
        let pos = frame.pos().expect("validated generated frame");
        queue(
            frame.dim(),
            name_to_etype(if frame.glow() {
                "glow_item_frame"
            } else {
                "item_frame"
            })
            .unwrap(),
            frame.eid,
            pos[0],
            pos[2],
            SpawnDescriptor::Frame(frame),
        );
    }
    let mut live_eids = HashSet::new();
    for m in mobs().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let p = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
        let mob = m.clone();
        live_eids.insert(mob.eid);
        queue(
            mob.dim,
            mob.etype,
            mob.eid,
            p.0,
            p.2,
            SpawnDescriptor::Mob(mob),
        );
    }
    mob_equipment()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|eid, _| live_eids.contains(eid));
    for (&knot_eid, &(dim, pos)) in leash_knots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        let (x, y, z) = (
            pos.0 as f64 + 0.5,
            pos.1 as f64 + 0.5,
            pos.2 as f64 + 0.5,
        );
        queue(
            dim,
            name_to_etype("leash_knot").unwrap(),
            knot_eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid: knot_eid,
                etype: 63,
                x,
                y,
                z,
            },
        );
    }
    for &projectile in live_mob_projectiles().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let [x, _y, z] = projectile.pos;
        queue(
            projectile.dim,
            projectile.entity_type(),
            projectile.eid,
            x,
            z,
            SpawnDescriptor::Projectile(projectile),
        );
    }
    for cloud in live_dragon_clouds().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, [x, y, z]) = (cloud.eid, cloud.pos);
        queue(
            cloud.dim,
            1,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype: 1,
                x,
                y,
                z,
            },
        );
    }
    // `Drop` carries no dimension, so the spawn-time side index is the only
    // non-ambient answer: a Nether drop must not spawn for a player standing at
    // the same Overworld column. The index stores only the non-Overworld
    // spawns, so a miss *is* the Overworld. Lock order matches
    // `hopper_suck_in_dim` — the pool, then the index — and both are released
    // before the tick sweep below, which spawns drops itself.
    {
        let drop_pool = drops().lock().unwrap_or_else(|e| e.into_inner());
        let drop_dim_index = drop_dims().lock().unwrap_or_else(|e| e.into_inner());
        for d in drop_pool.iter() {
            let (eid, x, y, z, item, cnt, comps) =
                (d.eid, d.x, d.y, d.z, d.item, d.cnt, d.comps.clone());
            queue(
                drop_dim_index
                    .get(&eid)
                    .copied()
                    .unwrap_or_else(|| entity_dim_of(eid)),
                name_to_etype("item").unwrap(),
                eid,
                x,
                z,
                SpawnDescriptor::ItemDrop {
                    eid,
                    x,
                    y,
                    z,
                    item,
                    cnt,
                    comps,
                },
            );
        }
    }
    for a in arrows().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let etype = match a.kind {
            1 => name_to_etype("trident").unwrap_or(112),
            2 => name_to_etype("spectral_arrow").unwrap_or(99),
            _ => name_to_etype("arrow").unwrap_or(4),
        };
        queue(
            entity_dim_of(a.eid),
            etype,
            a.eid,
            a.x,
            a.z,
            SpawnDescriptor::Typed {
                eid: a.eid,
                etype,
                x: a.x,
                y: a.y,
                z: a.z,
            },
        );
    }
    for b in bobbers().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z) = (b.eid, b.x, b.y, b.z);
        queue(
            entity_dim_of(eid),
            129,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype: 129,
                x,
                y,
                z,
            },
        );
    }
    for p in pearls().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z) = (p.eid, p.x, p.y, p.z);
        queue(
            entity_dim_of(eid),
            32,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype: 32,
                x,
                y,
                z,
            },
        );
    }
    for sb in snowballs().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z) = (sb.eid, sb.x, sb.y, sb.z);
        let etype = match sb.kind {
            ThrownKind::Snowball => 97,
            ThrownKind::Egg => 28,
            ThrownKind::ExperienceBottle => 37,
        };
        queue(
            entity_dim_of(eid),
            etype,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype,
                x,
                y,
                z,
            },
        );
    }
    for e in eyes().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z) = (e.eid, e.x, e.y, e.z);
        queue(
            entity_dim_of(eid),
            39,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype: 39,
                x,
                y,
                z,
            },
        );
    }
    for t in primed().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z) = (t.eid, t.x, t.y, t.z);
        queue(
            entity_dim_of(eid),
            106,
            eid,
            x,
            z,
            SpawnDescriptor::Typed {
                eid,
                etype: 106,
                x,
                y,
                z,
            },
        );
    }
    for f in falling().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let (eid, x, y, z, state) = (f.eid, f.x, f.y, f.z, f.state);
        queue(
            entity_dim_of(eid),
            name_to_etype("falling_block").unwrap(),
            eid,
            x,
            z,
            SpawnDescriptor::Falling {
                eid,
                state,
                x,
                y,
                z,
            },
        );
    }
    {
        let xs = xps().lock().unwrap_or_else(|e| e.into_inner());
        // The wire value is `ExperienceOrb.value`, which the row only carries
        // while the orb is one unit; the model table has the rest.
        let model = xp_orb_model().lock().unwrap_or_else(|e| e.into_inner());
        for o in xs.iter() {
            let (eid, x, y, z) = (o.eid, o.x, o.y, o.z);
            let value = model
                .get(&eid)
                .and_then(|orb| i16::try_from(orb.value).ok())
                .unwrap_or(o.val);
            queue(
                entity_dim_of(eid),
                name_to_etype("experience_orb").unwrap(),
                eid,
                x,
                z,
                SpawnDescriptor::ExperienceOrb {
                    eid,
                    x,
                    y,
                    z,
                    value,
                },
            );
        }
    }
    // P2-3-S4: a player is only interested in players sharing their dimension. Two players
    // at the same coordinates in different worlds must not spawn for one another; on a
    // dimension switch the 0x42 removals below retire the old-world players.
    for o in cls.iter() {
        let (dim, x, _, z, _, _) = client_dim_pos(o);
        queue(
            dim,
            PLAYER_ENTITY_TYPE,
            o.eid,
            x,
            z,
            SpawnDescriptor::Player(o.clone()),
        );
    }
    let index = InterestChunkIndex::new(&ents);
    for client in &cls {
        sync_entity_interest_indexed(client, &ents, &index);
    }
    // Publish for chunk pairing: vanilla's `ServerEntity.sendPairingData`
    // fires when the chunk is sent — between interest sweeps — so the chunk
    // sender reads this snapshot instead of waiting for the next sweep.
    *INTEREST_SNAPSHOT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(InterestSnapshot { ents, index }));
    dig_progress_tick(&cls);
    combat_tick(&cls);
    flight_kick_tick(&cls);
    // Death is a server-tick event (vanilla LivingEntity.die): an idle
    // victim's own read loop may not wake for seconds, so the tick sweep
    // drives drop_player_items_on_death — it emits the 0x1f death event and
    // drops exactly once via death_drop_marks.
    for c in &cls {
        drop_player_items_on_death(c);
    }
}

/// `Level.destroyBlockProgress`: the dig's crack stage goes to every viewer
/// within the vanilla 32-block update radius in the dig's dimension —
/// excluding the breaker, whose own client plays the local crack animation.
/// `stage` `-1` clears the cracks on a cancelled dig.
fn broadcast_block_destroy(cls: &[Arc<Client>], dim: DimId, pos: (i32, i32, i32), breaker: i32, stage: i8) {
    let (_, payload) = encode_play_block_destruction(breaker, pos, stage);
    let (x, y, z) = pos;
    let mut shared = None;
    for c in cls {
        if c.eid == breaker || *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        let (px, py, pz, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (dx, dy, dz) = (px - x as f64 - 0.5, py - y as f64 - 0.5, pz - z as f64 - 0.5);
        if dx * dx + dy * dy + dz * dz <= 32.0 * 32.0 {
            if let Ok(mut w) = c.sock.lock() {
                let _ = send_broadcast_frame(&mut w, &mut shared, 0x06, &payload);
            }
        }
    }
}

/// The pending-dig sweep: crack-stage broadcasting and stale-dig reaping, which
/// is all vanilla 1.21.1's `ServerPlayerGameMode` does per tick.
///
/// Dig progress itself is the client's model — `MultiPlayerGameMode` advances
/// `destroyProgress` locally and sends `STOP_DESTROY_BLOCK` when it completes —
/// so this pass never breaks a block. It broadcasts the `block_destruction`
/// crack stage to nearby viewers whenever the pending dig's age crosses a stage
/// boundary (`Level.destroyBlockProgress`), and it drops the record when the
/// dig can no longer apply: a spectator or dimension change, a reach failure, or
/// a cell whose state no longer matches the dig. The breaker's own client plays
/// the local crack animation, so it is excluded from the broadcast.
fn dig_progress_tick(cls: &[Arc<Client>]) {
    for c in cls {
        let Some(dig) = *c.dig.lock().unwrap_or_else(|e| e.into_inner()) else {
            continue;
        };
        let (dim, x, y, z) = dig.pos;
        if c.is_spectator() || *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            *c.dig.lock().unwrap_or_else(|e| e.into_inner()) = None;
            broadcast_block_destroy(cls, dim, (x, y, z), c.eid, -1);
            continue;
        }
        if !can_interact_with_block(c, (x, y, z), 1.0) {
            *c.dig.lock().unwrap_or_else(|e| e.into_inner()) = None;
            broadcast_block_destroy(cls, dim, (x, y, z), c.eid, -1);
            continue;
        }
        let current = block_at_dim(dim, x, y, z);
        if current != dig.state {
            *c.dig.lock().unwrap_or_else(|e| e.into_inner()) = None;
            continue;
        }
        let elapsed_ticks = TICK_IDX.load(Ordering::Relaxed).saturating_sub(dig.start_tick);
        let required_ticks = dig_required_ticks(dig.seconds, 1.0).max(1);
        let stage = ((elapsed_ticks as f64 / required_ticks as f64) * 10.0)
            .clamp(0.0, 9.0) as i8;
        if stage != dig.last_stage {
            if let Some(d) = c.dig.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                d.last_stage = stage;
            }
            broadcast_block_destroy(cls, dim, (x, y, z), c.eid, stage);
        }
    }
}

/// Per-player `CombatTracker` mirrors — `(first damage, last damage)` keyed by
/// player eid. Vanilla opens the combat window on the first accepted hit and
/// closes it 100 ticks (5 seconds) after the most recent one.
fn combat_sessions() -> &'static Mutex<EntityIntMap<(Instant, Instant)>> {
    static COMBAT: OnceLock<Mutex<EntityIntMap<(Instant, Instant)>>> = OnceLock::new();
    COMBAT.get_or_init(Mutex::default)
}

/// `CombatTracker.recordDamage`: the first hit opens the victim's combat
/// window (`player_combat_enter` to the victim); every accepted hit refreshes
/// the five-second end timer.
fn combat_note_damage(victim: &Client) {
    let mut sessions = combat_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    match sessions.get_mut(&victim.eid) {
        Some((_, last)) => *last = now,
        None => {
            sessions.insert(victim.eid, (now, now));
            drop(sessions);
            let _ = send_packet(
                &mut victim.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x3b,
                encode_play_player_combat_enter().1,
            );
        }
    }
}

/// `ServerGamePacketListenerImpl`'s `floatingTicks` ledger: consecutive
/// airborne, non-falling ticks per player eid, plus the last sampled `y` so
/// the per-tick `dy` is the same measurement Vanilla takes per move packet.
/// Entries are swept with the client list so a disconnect frees its row.
fn floating_ticks() -> &'static Mutex<EntityIntMap<(u32, f64)>> {
    static FLOATING: OnceLock<Mutex<EntityIntMap<(u32, f64)>>> = OnceLock::new();
    FLOATING.get_or_init(Mutex::default)
}

/// `allow-flight` (`MEGU_ALLOW_FLIGHT`, Vanilla `allow-flight`): `false`
/// kicks a survival/adventure player who reports airborne for 80 straight
/// ticks without actually falling — Vanilla's `floatingTicks` check with the
/// same exemptions (creative/spectator, dead, sleeping, riding, elytra
/// gliding, submerged). "Airborne without falling" is vanilla's
/// `dY >= -0.03125 && noBlocksAround`: a non-air block in the half-block
/// band under the feet, or real downward speed, both reset the count.
fn flight_kick_tick(cls: &[Arc<Client>]) {
    let mut floating = floating_ticks().lock().unwrap_or_else(|e| e.into_inner());
    floating.retain(|eid, _| cls.iter().any(|c| c.eid == *eid));
    if live_allow_flight() {
        floating.clear();
        return;
    }
    let air_supply = server_ticks(AIR_SUPPLY_GT) as i32;
    for c in cls {
        let exempt = matches!(*c.gm.lock().unwrap_or_else(|e| e.into_inner()), 1 | 3)
            || *c.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
            || c.sleeping.lock().unwrap_or_else(|e| e.into_inner()).is_some()
            || *c.fall_fly.lock().unwrap_or_else(|e| e.into_inner())
            || vehicle_of(c.eid).is_some()
            || *c.air.lock().unwrap_or_else(|e| e.into_inner()) < air_supply;
        if exempt {
            floating.remove(&c.eid);
            continue;
        }
        let (x, y, z, _, _, grounded) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let entry = floating.entry(c.eid).or_insert((0, y));
        let dy = y - entry.1;
        entry.1 = y;
        let supported = crate::block_registry::breg().is_some_and(|reg| {
            let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
            let (bx, bz) = (x.floor() as i32, z.floor() as i32);
            [y - 0.1, y - 0.55]
                .iter()
                .any(|probe| !reg.is_air(block_at_dim(dim, bx, probe.floor() as i32, bz)))
        });
        if grounded || supported || dy < -0.03125 {
            entry.0 = 0;
            continue;
        }
        entry.0 += 1;
        if entry.0 >= 80 {
            kick_client(c, "Flying is not enabled on this server");
        }
    }
}

/// `CombatTracker.tick`: five quiet seconds after the last damage the combat
/// window closes with `player_combat_end` carrying the open duration in
/// ticks; a dead player's window closes silently — `player_combat_kill`
/// carries the death instead.
fn combat_tick(cls: &[Arc<Client>]) {
    for c in cls {
        let alive = *c.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0;
        let ended = {
            let mut sessions = combat_sessions().lock().unwrap_or_else(|e| e.into_inner());
            match sessions.get(&c.eid) {
                Some(&(started, last)) if alive && last.elapsed() >= Duration::from_secs(5) => {
                    sessions.remove(&c.eid);
                    Some(started.elapsed())
                }
                Some(_) if !alive => {
                    sessions.remove(&c.eid);
                    None
                }
                _ => None,
            }
        };
        if let Some(duration) = ended {
            let ticks = (duration.as_millis() / 50) as u32;
            let _ = send_packet(
                &mut c.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x3a,
                encode_play_player_combat_end(ticks).1,
            );
        }
    }
}

/// `Inventory.getSuitableHotbarSlot` (1.21.1 `cmw.i()`): scan forward from the
/// held slot for an empty hotbar slot, then for an unenchanted one
/// (`ItemStack.isEnchanted` == a non-empty `enchantments` component), else
/// keep the held slot. Hotbar slots are menu slots 36..=44.
fn player_menu_hotbar_slot(
    hotbar: megu_core::slot_coords::HotbarSlot,
) -> megu_core::slot_coords::PlayerMenuSlot {
    hotbar.into()
}

fn hotbar_menu_index(hotbar: i16) -> Option<i16> {
    let index = u8::try_from(hotbar).ok()?;
    let hotbar = megu_core::slot_coords::HotbarSlot::try_from(index).ok()?;
    Some(i16::from(player_menu_hotbar_slot(hotbar).index()))
}

const OFFHAND_MENU_SLOT: i16 = 45;
// Placement and item helpers use indices relative to the first hotbar slot.
const OFFHAND_USE_INDEX: i16 = OFFHAND_MENU_SLOT - 36;

fn held_player_menu_slot(held_index: i16) -> i16 {
    if held_index == OFFHAND_USE_INDEX {
        OFFHAND_MENU_SLOT
    } else {
        hotbar_menu_index(held_index).expect("held hotbar slot is validated")
    }
}

fn player_hotbar_menu_slots() -> std::ops::RangeInclusive<i16> {
    i16::from(megu_core::slot_coords::PlayerMenuSlot::HOTBAR_FIRST)
        ..=i16::from(megu_core::slot_coords::PlayerMenuSlot::HOTBAR_LAST)
}

#[allow(dead_code)]
const DIG_REACH_POLICY: megu_core::pose_ray::ReachPolicy =
    megu_core::pose_ray::ReachPolicy::with_server_acceptance(
        megu_core::pose_ray::InteractionReach {
            block_survival: 4.9,
            block_creative: 5.6,
            entity_survival: 3.0,
            entity_creative: 5.0,
        },
    );

fn hotbar_slot_from_menu(menu: i16) -> Option<megu_core::slot_coords::HotbarSlot> {
    let index = u8::try_from(menu).ok()?;
    let menu = megu_core::slot_coords::PlayerMenuSlot::try_from(index).ok()?;
    megu_core::slot_coords::HotbarSlot::try_from(menu).ok()
}

fn suitable_hotbar_slot(inv: &HashMap<i16, Stack>, held: i16) -> i16 {
    for i in 0..9i16 {
        let cand = (held + i) % 9;
        let empty = inv
            .get(&hotbar_menu_index(cand).expect("wrapped hotbar index"))
            .is_none_or(|st| st.0 == 0 || st.1 == 0);
        if empty {
            return cand;
        }
    }
    for i in 0..9i16 {
        let cand = (held + i) % 9;
        let enchanted = inv
            .get(&hotbar_menu_index(cand).expect("wrapped hotbar index"))
            .is_some_and(|st| !enchantments_get(&st.2).is_empty());
        if !enchanted {
            return cand;
        }
    }
    held
}

/// `ClientboundContainerSetSlotPacket` on the `-2` (`PLAYER_INVENTORY`)
/// window `handlePickItem` uses: slot numbers are `Inventory.items` indices
/// (0..=8 hotbar, 9..=35 main inventory), not menu slots.
fn send_pick_slot(me: &Client, items_slot: i16, st: &Stack) {
    let mut p = vec![0xFEu8]; // containerId -2
    write_varint(&mut p, i64::from(inv_state_next(me)));
    p.extend_from_slice(&items_slot.to_be_bytes());
    p.extend_from_slice(&slot_wire(st));
    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x15, p);
}

/// `ServerGamePacketListenerImpl.handlePickItem` + `Inventory.pickSlot`
/// (1.21.1): the client resolves the middle-clicked block to an
/// `Inventory.items` index — 0..=8 hotbar, 9..=35 main inventory — and the
/// server swaps that stack into the suitable hotbar slot. Vanilla clients
/// only ever send main-inventory hits (hotbar matches select locally), but
/// the handler is written for the full `items` index space; out-of-range
/// slots are dropped fail-closed. Both touched slots are resent on the `-2`
/// window followed by `SetCarriedItem`.
fn pick_item(me: &Arc<Client>, held_slot: &mut i16, slot: i64) {
    if !(0..36).contains(&slot) {
        return;
    }
    let slot = slot as i16;
    if slot < 9 {
        // Hotbar index: select it — the same visible result the vanilla
        // client produces locally for a hotbar match.
        let hotbar = megu_core::slot_coords::HotbarSlot::try_from(slot as u8)
            .expect("validated pick-item hotbar index");
        let slot = i16::from(hotbar.index());
        *held_slot = slot;
        *me.held.lock().unwrap_or_else(|e| e.into_inner()) = slot;
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x53,
            vec![slot as u8],
        );
        return;
    }
    let hslot = {
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        suitable_hotbar_slot(&inv, *held_slot)
    };
    // items index -> menu slot: hotbar i -> 36+i, main i -> i
    let hotbar = megu_core::slot_coords::HotbarSlot::try_from(hslot as u8)
        .expect("selected hotbar slot is valid");
    let hot_menu = i16::from(player_menu_hotbar_slot(hotbar).index());
    let (st_hot, st_main) = {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let displaced = inv.get(&hot_menu).cloned().unwrap_or((0, 0, Vec::new()));
        let picked = inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
        if picked.0 != 0 && picked.1 > 0 {
            inv.insert(hot_menu, picked);
        } else {
            inv.remove(&hot_menu);
        }
        if displaced.0 != 0 && displaced.1 > 0 {
            inv.insert(slot, displaced);
        } else {
            inv.remove(&slot);
        }
        (
            inv.get(&hot_menu).cloned().unwrap_or((0, 0, Vec::new())),
            inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new())),
        )
    };
    *held_slot = hslot;
    *me.held.lock().unwrap_or_else(|e| e.into_inner()) = hslot;
    send_pick_slot(me, hslot, &st_hot);
    send_pick_slot(me, slot, &st_main);
    let _ = send_packet(
        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
        0x53,
        vec![hslot as u8],
    );
}

/// `can_place_on`/`can_break` component ids (protocol 767 data-component
/// registry indices 10 and 11). Both encode `AdventureModePredicate`: a
/// VarInt count of `BlockPredicate` entries — optional block holder-set,
/// optional property-matcher list, optional NBT — where any one matching
/// predicate allows the interaction.
const COMP_CAN_PLACE_ON: i64 = 10;
const COMP_CAN_BREAK: i64 = 11;

/// The `BlockInWorld` an `AdventureModePredicate` tests: the state at the
/// clicked cell plus the position its `nbt` clause reads the block entity
/// from. `pos` is `None` where the caller has no world position (the
/// state-only matcher tests), which makes an NBT clause deny *and* log instead
/// of silently matching.
#[derive(Clone, Copy)]
struct AdventureTarget {
    state: u32,
    pos: Option<(DimId, i32, i32, i32)>,
}

impl AdventureTarget {
    fn at(state: u32, dim: DimId, x: i32, y: i32, z: i32) -> Self {
        Self {
            state,
            pos: Some((dim, x, y, z)),
        }
    }
}

/// One trace line per (block, reason) for an `AdventureModePredicate` arm the
/// server cannot evaluate. A pack that legitimately relies on
/// `BlockPredicate.nbt` used to be denied with no evidence anywhere; the bound
/// keeps a client that spams digs from turning that into a log flood.
fn log_unevaluable_adventure_predicate(block: &str, reason: &str) {
    const MAX_LOGGED_ADVENTURE_PREDICATES: usize = 64;
    static LOGGED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = LOGGED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = format!("{block}\u{1}{reason}");
    if seen.len() < MAX_LOGGED_ADVENTURE_PREDICATES && seen.insert(key) {
        eprintln!(
            "[adventure] {block}: can_break/can_place_on predicate denied \
             (cannot be evaluated: {reason})"
        );
    }
}

/// `Property<T>` ordering for a `PropertyMatcher` range arm. Vanilla compares
/// through the property's own `Comparable`: `IntegerProperty` numerically,
/// `BooleanProperty` `false < true`, `EnumProperty` by declaration order.
///
/// The registry's state ids are an odometer over the declared value lists (the
/// first property varies slowest), so setting the same property to two
/// candidate values on one base state moves the id by exactly
/// `ordinal * stride`. The ids therefore order like the property's values, and
/// no per-property table is needed. `None` means the pair cannot be ordered by
/// this property at all.
fn prop_value_cmp(
    reg: &block_registry::BReg,
    st: u32,
    prop: &str,
    a: &str,
    b: &str,
) -> Option<std::cmp::Ordering> {
    // `BooleanProperty`'s value type is `Boolean`, whose natural order is
    // `false < true` — the reverse of the property's declaration order
    // (`true` is created first), so the enum-odometer answer would invert
    // every `boolean` range. The value pair itself is the type evidence.
    match (a, b) {
        ("false", "true") => return Some(std::cmp::Ordering::Less),
        ("true", "false") => return Some(std::cmp::Ordering::Greater),
        ("true", "true") | ("false", "false") => return Some(std::cmp::Ordering::Equal),
        _ => {}
    }
    let block_idx = u32::try_from(reg.block_id_of(st)?).ok()?;
    let base = reg.default_state(block_idx);
    let sa = reg.with_prop(base, prop, a);
    let sb = reg.with_prop(base, prop, b);
    // `with_prop` answers the input state unchanged for a name or value it does
    // not know, so reading the property back is what proves both sides landed.
    if reg.get_prop(sa, prop).as_deref() != Some(a) || reg.get_prop(sb, prop).as_deref() != Some(b) {
        return None;
    }
    Some(sa.cmp(&sb))
}

/// A `PropertyMatcher`'s min/max arm: `true` when `value` falls inside the
/// closed range under the property's own ordering. An unorderable pair fails
/// the predicate and leaves a trace rather than guessing.
fn prop_value_in_range(
    reg: &block_registry::BReg,
    st: u32,
    prop: &str,
    value: &str,
    min: &str,
    max: &str,
) -> bool {
    let order = |a: &str, b: &str| prop_value_cmp(reg, st, prop, a, b);
    match (order(value, min), order(value, max)) {
        (Some(low), Some(high)) => {
            low != std::cmp::Ordering::Less && high != std::cmp::Ordering::Greater
        }
        _ => {
            log_unevaluable_adventure_predicate(
                reg.name_of(st),
                &format!("property '{prop}' range {min}..{max} is not orderable"),
            );
            false
        }
    }
}

/// Parse one `BlockPredicate` off `b` and test it against `target`: the
/// holder-set (explicit ids or a named tag), the property matchers and the
/// block-entity NBT clause. Returns `Ok(false)` for a parsed-but-unmatched
/// predicate and `Err(())` for truncated/unsupported input.
fn adventure_predicate_match(
    reg: &block_registry::BReg,
    target: AdventureTarget,
    b: &mut &[u8],
) -> Result<bool, ()> {
    let AdventureTarget { state: st, pos } = target;
    // Optional<HolderSet<Block>>: absent matches every block. On the wire a
    // negative size (-1) names a registry tag; otherwise `n` VarInt block ids.
    let has_blocks = *b.first().ok_or(())? != 0;
    *b = &b[1..];
    if has_blocks {
        let n = read_varint(b).ok_or(())?;
        let in_set = if (n as i32) < 0 {
            let tag = read_string_bounded(b, 32767).ok_or(())?;
            reg.in_tag(st, &tag)
        } else {
            if n > 4096 {
                return Err(());
            }
            let mut hit = false;
            for _ in 0..n {
                hit |= reg.block_id_of(st) == Some(read_varint(b).ok_or(())? as i32);
            }
            hit
        };
        if !in_set {
            return Ok(false);
        }
    }
    // Optional<List<PropertyMatcher>>: absent matches every state.
    let has_props = *b.first().ok_or(())? != 0;
    *b = &b[1..];
    if has_props {
        let count = read_varint(b).ok_or(())?;
        if !(0..=256).contains(&count) {
            return Err(());
        }
        for _ in 0..count {
            let name = read_string_bounded(b, 32767).ok_or(())?;
            let kind = *b.first().ok_or(())?;
            *b = &b[1..];
            let value = reg.get_prop(st, &name);
            let ok = match kind {
                0 => {
                    let want = read_string_bounded(b, 32767).ok_or(())?;
                    value.as_deref() == Some(want.as_str())
                }
                1 => {
                    let min = read_string_bounded(b, 32767).ok_or(())?;
                    let max = read_string_bounded(b, 32767).ok_or(())?;
                    value.is_some_and(|v| prop_value_in_range(reg, st, &name, &v, &min, &max))
                }
                _ => return Err(()),
            };
            if !ok {
                return Ok(false);
            }
        }
    }
    // Optional<Nbt>: `BlockPredicate.test` compares it with the block entity's
    // own NBT (`NbtUtils.compareNbt(pattern, blockEntity.saveWithFullMetadata(),
    // true)`), so the clause is answerable here — the block entity is read from
    // the same writer `/execute if block` and `/data get block` use. A cell
    // without a block entity, or one whose data this server cannot materialise,
    // fails the clause exactly as vanilla fails a missing block entity does —
    // but with a trace, because a pack's legitimate NBT predicate must not
    // disappear silently.
    if *b.first().ok_or(())? != 0 {
        *b = &b[1..];
        let pattern = match nbt::read_network_nbt(b) {
            Ok(pattern) => pattern,
            Err(reason) => {
                log_unevaluable_adventure_predicate(reg.name_of(st), reason);
                return Ok(false);
            }
        };
        let Some((dim, x, y, z)) = pos else {
            log_unevaluable_adventure_predicate(
                reg.name_of(st),
                "the caller supplied no block position for the block entity",
            );
            return Ok(false);
        };
        let stored = execute_block_data(dim, (x, y, z));
        let Some(stored) = stored else {
            log_unevaluable_adventure_predicate(
                reg.name_of(st),
                "no block-entity data at the tested cell",
            );
            return Ok(false);
        };
        return Ok(execute_nbt_matches(&pattern, &stored));
    }
    *b = &b[1..];
    Ok(true)
}

/// `AdventureModePredicate.test` over a held stack's `can_place_on` /
/// `can_break` component against one clicked cell. A stack without the
/// component allows nothing in adventure mode; a malformed component is treated
/// the same — deny.
fn adventure_stack_allows(
    reg: &block_registry::BReg,
    target: AdventureTarget,
    held: &Stack,
    comp: i64,
) -> bool {
    let Some(data) = comp_get(&held.2, comp) else {
        return false;
    };
    let mut b = data;
    let Some(count) = read_varint(&mut b) else {
        return false;
    };
    if !(0..=256).contains(&count) {
        return false;
    }
    for _ in 0..count {
        match adventure_predicate_match(reg, target, &mut b) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(()) => return false,
        }
    }
    false
}

/// `TrapDoorBlock.useWithoutItem`: every trapdoor but the iron one toggles
/// `open` on right-click; the iron variant answers redstone only. A toggled
/// state is pushed to every chunk watcher through `note_block_update_dim`.
/// Returns whether a toggle ran.
fn try_toggle_trapdoor(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let st = block_at_dim(dim, x, y, z);
    if !trapdoor_state(st) {
        return false;
    }
    let Some(reg) = block_registry::breg() else {
        return false;
    };
    if reg.name_of(st) == "minecraft:iron_trapdoor" {
        return false;
    }
    let Some(opened) = reg.get_prop(st, "open").map(|v| v == "true") else {
        return false;
    };
    let updated = reg.with_prop(st, "open", if opened { "false" } else { "true" });
    set_block_dim(dim, x, y, z, updated);
    note_block_update_dim(dim, x, y, z, updated);
    true
}

/// Apply a confirmed block break: clear the cell, fan the update out to every
/// chunk watcher, then run the survival bookkeeping (exhaustion, tool wear,
/// drops). Shared by the dig packet's immediate path and the tick-driven
/// destroy progress that runs after START_DESTROY_BLOCK.
/// `IceBlock.playerDestroy` (`djw`): breaking `minecraft:ice` in survival or
/// adventure without Silk Touch outside an ultrawarm dimension (Nether) melts
/// into `minecraft:water` whenever the block directly below blocks motion or is
/// a liquid. Other blocks fall back to [`break_replacement_state`].
fn break_replacement_state_with_context(
    dim: DimId,
    pos: BlockPos,
    old: u32,
    creative: bool,
    silk_touch: bool,
) -> u32 {
    let base = break_replacement_state(old);
    if base != 0 || creative || silk_touch || dim == DimId::Nether {
        return base;
    }
    let Some(reg) = block_registry::breg() else {
        return 0;
    };
    if reg.name_of(old) != "minecraft:ice" || pos.1 <= dim.min_y() {
        return 0;
    }
    let below = block_at_dim(dim, pos.0, pos.1 - 1, pos.2);
    if reg.blocks_motion(below) || reg.is_liquid(below) {
        reg.state_of("minecraft:water", None)
    } else {
        0
    }
}

fn finish_block_break(me: &Arc<Client>, dim: DimId, x: i32, y: i32, z: i32, old: u32) {
    // Lane WIRE-MINECUT-ORBITAL-SYNC (`mod-suite` only): the opt-in
    // MineAll/CutAll plan must run while the origin block is still in the
    // world — it is the BFS search origin. `live_mine_cut_all_apply` below
    // fires only after the origin actually broke, and both policies default
    // to `off`, which returns an empty plan before touching the world.
    #[cfg(feature = "mod-suite")]
    let vein_plan = live_mine_cut_all_plan(me, dim, x, y, z);
    finish_block_break_one(me, dim, x, y, z, old);
    #[cfg(feature = "mod-suite")]
    live_mine_cut_all_apply(me, dim, vein_plan, (x, y, z), old);
}

/// The confirmed single-block break [`finish_block_break`] runs for the
/// origin and — under `mod-suite` — for every extra position the opt-in
/// MineAll/CutAll planner emits. Extras re-enter this body so the adventure
/// `mayDestroy` recheck, the progression gate, and the NeoForge break event
/// all apply to every expanded cell exactly as they do to the origin.
fn finish_block_break_one(me: &Arc<Client>, dim: DimId, x: i32, y: i32, z: i32, old: u32) {
    let game_mode = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
    if game_mode == 3 {
        return;
    }
    let held = {
        let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        inv.get(&held_player_menu_slot(held_slot)).cloned().unwrap_or((0, 0, Vec::new()))
    };
    // Vanilla rechecks mayDestroy in `destroyAndAck`: an adventure-mode dig
    // still finishes only while the held stack's can_break matches.
    if game_mode == 2 {
        let allowed = block_registry::breg().is_some_and(|reg| {
            adventure_stack_allows(
                reg,
                AdventureTarget::at(old, dim, x, y, z),
                &held,
                COMP_CAN_BREAK,
            )
        });
        if !allowed {
            return;
        }
    }
    // Live progression gates (mod-suite): a sealed dimension/biome rule
    // denies the break before any world mutation and resyncs the cell so the
    // client sees the block reappear, matching the recheck above.
    if live_progression_denies_break(me, dim, x, y, z) {
        return;
    }
    let silk_touch = enchant_level(&held.2, 33) > 0;
    let replacement = break_replacement_state_with_context(
        dim,
        (x, y, z),
        old,
        game_mode == 1,
        silk_touch,
    );
    #[cfg(feature = "neoforge-events")]
    if java_compat::NEOFORGE.get().is_some() {
        let result = neoforge_event(me, java_compat::S1Event::BlockBreak {
            dim: dim.index() as u8,
            pos: (x, y, z),
            state: old,
            player: (me.eid, me.name.clone()),
            exp_to_drop: 0,
        });
        if result.is_err() || !set_block_if_dim(dim, x, y, z, replacement, Some(old)) {
            neoforge_resync_block(me, dim, (x, y, z));
            return;
        }
    } else {
        set_block_dim(dim, x, y, z, replacement);
    }
    #[cfg(not(feature = "neoforge-events"))]
    set_block_dim(dim, x, y, z, replacement);
    note_block_update_dim(dim, x, y, z, replacement);
    tripwire_break_notify(dim, (x, y, z), old, is_shear_tool(held.0));
    if replacement != 0 {
        schedule_water_source_tick(dim, (x, y, z));
    }
    // `World.breakBlock` -> `levelEvent(null, 2001, pos, Block.getRawIdFromState
    // (state))`: the client turns the level event into the break particles and
    // the `SoundType.getBreakSound()` event, so the server only has to carry
    // the destroyed state's id. It is a *local* event — `globalEvent=false`
    // whatever the `globalSoundEvents` gamerule says. Every early return above
    // already mirrors the vanilla predicates that keep `breakBlock` from
    // running, and air is never a break target.
    if !block_registry::breg().is_some_and(|reg| reg.is_air(old)) {
        sync_local_world_event(dim, x, y, z, 2001, old as i32, -1);
        // `Level.destroyBlock` -> `gameEvent(GameEvent.BLOCK_DESTROY, pos, …)`;
        // the vibration frequency is the sound-facts row for `block_destroy`.
        emit_game_event(dim, "block_destroy", x, y, z);
        // `BaseFireBlock.playerWillDestroy` -> `levelEvent(null, 1009, pos, 0)`:
        // the extinguish sound/particles for the fire block a player broke.
        if block_registry::breg().is_some_and(|reg| {
            matches!(reg.name_of(old), "minecraft:fire" | "minecraft:soul_fire")
        }) {
            sync_local_world_event(dim, x, y, z, 1009, 0, -1);
        }
    }
    // `BeehiveBlock.playerDestroy`: Silk Touch keeps the occupants inside the
    // dropped item, otherwise `emptyAllLivingFromHive` releases every occupant
    // as a live bee and the colony turns hostile unless a fire nearby has
    // `isSedated` armed. Both halves come from one `on_break` call, and the
    // released bees are already live entities, so the drop below only carries
    // the preserved side.
    let hive_break = break_world_beehive(dim, (x, y, z), old, enchant_level(&held.2, 33) > 0);
    let hive_comps: Comps = match hive_break {
        Some(BeehiveBreak {
            kept,
            released,
            angers_bees,
        }) => {
            // Exactly one side carries the occupants: Silk Touch keeps them on
            // the item, otherwise they are already live entities and only the
            // colony's mood is left to report — the same contract the harvest
            // channel states explicitly.
            debug_assert!(kept.is_empty() || released.is_empty());
            let _ = angers_bees;
            beehive_bees_component(&kept).unwrap_or_default()
        }
        None => Vec::new(),
    };
    // `NetherPortalBlock.updateShape`: a frame block and the portal interior are
    // each other's survival condition, so breaking an obsidian frame block or any
    // portal cell collapses the whole portal.
    if is_nether_portal_state(old) || old == name_to_state("obsidian").unwrap_or(2354) {
        clear_detached_nether_portal(dim, x, y, z);
    }
    dispatch_player_shrieker_vibration(me, (x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5));
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
        *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) += 0.005; // block-break exhaustion
        // `Stats.BLOCK_MINED` for the block that was there — keyed by the
        // block item registry id like every other mined stat entry.
        if let Some(reg) = crate::block_registry::breg() {
            if let Some(block_id) = reg.block_id_of(old) {
                stat_increment(me, StatCategory::Mined, block_id, 1);
            }
        }
        // `Item.mineBlock` damages the held tool only when the broken
        // state has a nonzero destroy speed — insta-mine blocks (torch,
        // tall grass, TNT…) never cost durability, even for a tool.
        if block_hardness(old as i64) != 0.0
            && (tool_max_damage(held.0).is_some()
                || comp_get(&held.2, COMP_MAX_DAMAGE).is_some())
        {
            if damage_held(me) {
                let (pxx, pyy, pzz, ..) = {
                    let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    *p
                };
                let sound_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                play_world_sound(
                    sound_dim,
                    "entity.item.break",
                    SOUND_SOURCE_PLAYERS,
                    pxx,
                    pyy + 1.0,
                    pzz,
                    1.0,
                    1.0,
                );
            }
            held_slot_resync(me);
        }
        // `Block.dropResources`/`playerDestroy`: the block's
        // `loot_table/blocks/<name>` evaluation owns Silk Touch, Fortune,
        // `block_state_property` (crop `age`, slab `type`, snow `layers`,
        // candles, sea pickles), `table_bonus`, `survives_explosion` and
        // `explosion_decay`; the held stack is the `TOOL` context. Shulker
        // boxes stay excluded — `retire_block_entity_dim` already emitted the
        // single `DropSelfWithComponents` item. The asset `block_drops` table
        // inside the fallback is only for bare boots with no datapack/JAR.
        crops().lock().unwrap_or_else(|e| e.into_inner()).remove(&(dim, x, y, z));
        if can_harvest(old as i64, held.0) && GR_DO_TILE_DROPS.load(Ordering::Relaxed) != 0
            && !shulker_box_named(old)
        {
            let stacks = block_loot_drop_stacks(old, Some(&held), Some((dim, x, y, z)))
                .unwrap_or_else(|| {
                    block_drops(old)
                        .into_iter()
                        .map(|item| (item, 1, Vec::new()))
                        .collect()
                });
            for (item, cnt, mut comps) in stacks {
                // Silk Touch on a hive keeps its occupants inside the dropped
                // item (`copy_components` source `block_entity`); the wire
                // component patch is not encoded, so the preserved side rides
                // the stack's comps exactly as before.
                comps.extend(hive_comps.iter().cloned());
                let d = Drop {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    x: x as f64 + 0.5,
                    y: y as f64 + 0.25,
                    z: z as f64 + 0.5,
                    item,
                    cnt,
                    comps,
                    age: 0,
                    target: None,
                    thrower: None,
                }
                .world_scatter(dim);
                spawn_drop_in_dim(d, dim);
            }
            // Vanilla `DropExperienceBlock`/`RedStoneOreBlock`/`SpawnerBlock`/
            // `Sculk*Block.spawnAfterBreak`: spawn XP orbs on non-Silk-Touch
            // survival breaks when `doTileDrops` is enabled.
            if !silk_touch {
                if let Some(reg) = crate::block_registry::breg() {
                    let xp = block_break_experience(reg.name_of(old));
                    if xp > 0 {
                        xp_award_dim(dim, x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5, xp, None);
                    }
                }
            }
        }
    }
}

/// Vanilla 1.21.1 survival block-break XP roll (`DropExperienceBlock`,
/// `RedStoneOreBlock`, `SpawnerBlock`, `Sculk*Block`). Returns `0` for blocks
/// that yield no XP.
fn block_break_experience(block_name: &str) -> i32 {
    let sample_inclusive = |min: i32, max: i32| -> i32 {
        if max <= min {
            min
        } else {
            min + world_rng::next_below((max - min + 1) as u32) as i32
        }
    };
    match block_name {
        "minecraft:coal_ore" | "minecraft:deepslate_coal_ore" => sample_inclusive(0, 2),
        "minecraft:diamond_ore"
        | "minecraft:deepslate_diamond_ore"
        | "minecraft:emerald_ore"
        | "minecraft:deepslate_emerald_ore" => sample_inclusive(3, 7),
        "minecraft:lapis_ore" | "minecraft:deepslate_lapis_ore" | "minecraft:nether_quartz_ore" => {
            sample_inclusive(2, 5)
        }
        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" => sample_inclusive(1, 5),
        "minecraft:nether_gold_ore" => sample_inclusive(0, 1),
        "minecraft:spawner" => {
            15 + world_rng::next_below(15) as i32 + world_rng::next_below(15) as i32
        }
        "minecraft:sculk" => 1,
        "minecraft:sculk_catalyst"
        | "minecraft:sculk_sensor"
        | "minecraft:calibrated_sculk_sensor"
        | "minecraft:sculk_shrieker" => 5,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Lane WIRE-MINECUT-ORBITAL-SYNC: opt-in MineAll/CutAll expansion over
// `mod_adapter_core::mine_cut_all`. Armed only by `/megu policy set
// mine_all|cut_all <sneak_only|while_not_sneaking|always>` (or server.toml);
// both modes default `off` and the live break path is then byte-identical to
// vanilla. The planner's `can_break` closure is the same spawn-protection +
// claim predicate the dig handler enforces on the origin, so an expansion
// can never reach into a protected chunk.
// ---------------------------------------------------------------------------

/// Read-only live-world view for `mod_adapter_core::mine_cut_all`: block
/// names and effective tag membership come from `breg()`, claim/spawn
/// protection comes from `can_player_modify_block` — the predicate the dig
/// handler itself enforces, so the expansion stops at exactly the same wall.
#[cfg(feature = "mod-suite")]
struct LiveMineCutAllWorld<'a> {
    dim: DimId,
    reg: &'static block_registry::BReg,
    player_name: &'a str,
    op_level: u8,
}

#[cfg(feature = "mod-suite")]
impl mod_adapter_core::mine_cut_all::MineCutAllWorld for LiveMineCutAllWorld<'_> {
    fn block_id_at(
        &self,
        pos: mod_adapter_core::mine_cut_all::MineCutAllPos,
    ) -> Option<&str> {
        let st = block_at_dim(self.dim, pos.x, pos.y, pos.z);
        if self.reg.is_air(st) {
            None
        } else {
            Some(self.reg.name_of(st))
        }
    }

    fn block_has_tag(&self, block_id: &str, tag: &str) -> bool {
        self.reg.in_tag(self.reg.state_of(block_id, None), tag)
    }

    fn can_break(&self, pos: mod_adapter_core::mine_cut_all::MineCutAllPos) -> bool {
        can_player_modify_block(self.dim, pos.x, pos.z, self.player_name, self.op_level)
    }
}

#[cfg(feature = "mod-suite")]
fn live_mine_cut_all_trigger(mode: &str) -> mod_adapter_core::mine_cut_all::TriggerMode {
    use mod_adapter_core::mine_cut_all::TriggerMode;
    match mode {
        "sneak_only" => TriggerMode::SneakOnly,
        "while_not_sneaking" => TriggerMode::WhileNotSneaking,
        "always" => TriggerMode::Always,
        _ => TriggerMode::Off,
    }
}

/// Map the live held stack onto the planner's mod-agnostic tool descriptor:
/// vanilla tool-band items synthesize their `minecraft:<tool>s` family tag,
/// datapack/builtin item tags carry modded families (`c:tools/pickaxe` et
/// al.), and a `minecraft:tool` component contributes its mineable block
/// tags. Durability is `max_damage - damage`; unbreakable and non-damageable
/// stacks carry no budget at all.
#[cfg(feature = "mod-suite")]
fn live_mine_cut_all_tool(held: &Stack) -> mod_adapter_core::mine_cut_all::ToolDescriptor {
    use mod_adapter_core::mine_cut_all as mca;
    let item_id = item_to_name(held.0).unwrap_or("minecraft:air");
    let mut tags = std::collections::BTreeSet::new();
    for tag in [
        "minecraft:swords",
        "minecraft:shovels",
        "minecraft:pickaxes",
        "minecraft:axes",
        "minecraft:hoes",
    ] {
        if pack_item_tag_contains(tag, item_id) {
            tags.insert(tag.to_string());
        }
    }
    {
        let item_tags = item_tags().lock().unwrap_or_else(|e| e.into_inner());
        for (tag, members) in item_tags.iter() {
            if members.iter().any(|m| name_to_item(m) == Some(held.0)) {
                tags.insert(tag.clone());
            }
        }
    }
    let mut tool = mca::ToolDescriptor::new(item_id).with_item_tags(tags);
    if let Some(component) = tool_component_for(held) {
        tool = tool.with_mineable_tags(component.rules.iter().filter_map(|r| r.tag.clone()));
    }
    if comp_get(&held.2, COMP_UNBREAKABLE).is_some() {
        return tool.with_unbreakable();
    }
    if let Some(max_damage) =
        comp_varint(&held.2, COMP_MAX_DAMAGE).or_else(|| tool_max_damage(held.0))
    {
        let used = comp_varint(&held.2, COMP_DAMAGE).unwrap_or(0);
        tool = tool.with_remaining_durability((max_damage - used).max(0) as u32);
    }
    tool
}

/// Plan the opt-in vein/tree expansion for a confirmed break at `(x, y, z)`.
/// Runs BEFORE the origin mutates — the BFS needs it as its search origin.
/// Every early-out (both modes off, sneak gate closed, no registry) returns
/// the shared empty plan, so the vanilla-default path costs one policy read.
#[cfg(feature = "mod-suite")]
fn live_mine_cut_all_plan(
    me: &Arc<Client>,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> mod_adapter_core::mine_cut_all::MineCutAllPlan {
    use mod_adapter_core::mine_cut_all as mca;
    let (mine_all, cut_all) = live_mine_cut_all_modes();
    let config = mca::MineCutAllConfig::default().with_trigger(
        live_mine_cut_all_trigger(&mine_all),
        live_mine_cut_all_trigger(&cut_all),
    );
    if config.mine_all.is_off() && config.cut_all.is_off() {
        return mca::MineCutAllPlan::default();
    }
    let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    if !config.mine_all.allows(sneaking) && !config.cut_all.allows(sneaking) {
        return mca::MineCutAllPlan::default();
    }
    let Some(reg) = block_registry::breg() else {
        return mca::MineCutAllPlan::default();
    };
    let held = {
        let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&held_player_menu_slot(held_slot))
            .cloned()
            .unwrap_or((0, 0, Vec::new()))
    };
    let tool = live_mine_cut_all_tool(&held);
    let world = LiveMineCutAllWorld {
        dim,
        reg,
        player_name: &me.name,
        op_level: client_permission_level(me),
    };
    mca::plan_vein_or_tree_break(
        &config,
        &tool,
        &world,
        mca::MineCutAllPos::new(x, y, z),
        sneaking,
    )
}

/// Break every extra position a [`live_mine_cut_all_plan`] produced. The
/// apply fires only when the origin cell actually left `origin_state` — a
/// denied or resynced break never expands — and each extra goes back through
/// [`finish_block_break_one`], so drops, block updates, tool damage,
/// exhaustion, the adventure `mayDestroy` recheck and the progression gate
/// all behave exactly as they do for the origin. Positions re-read their
/// live state: a cell another actor cleared in the meantime is a no-op, and
/// recursion is impossible because extras never re-plan.
#[cfg(feature = "mod-suite")]
fn live_mine_cut_all_apply(
    me: &Arc<Client>,
    dim: DimId,
    plan: mod_adapter_core::mine_cut_all::MineCutAllPlan,
    (ox, oy, oz): (i32, i32, i32),
    origin_state: u32,
) {
    if plan.positions.len() < 2
        || plan.kind == mod_adapter_core::mine_cut_all::MineCutAllKind::None
        || block_at_dim(dim, ox, oy, oz) == origin_state
    {
        return;
    }
    for pos in &plan.positions[1..] {
        let cur = block_at_dim(dim, pos.x, pos.y, pos.z);
        if block_registry::breg().is_none_or(|reg| reg.is_air(cur)) {
            continue;
        }
        finish_block_break_one(me, dim, pos.x, pos.y, pos.z, cur);
        record_live_block_audit(
            dim,
            (pos.x, pos.y, pos.z),
            &me.name,
            cur,
            block_at_dim(dim, pos.x, pos.y, pos.z),
            TICK_IDX.load(Ordering::Relaxed),
        );
    }
}

