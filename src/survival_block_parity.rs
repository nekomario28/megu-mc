// SPDX-License-Identifier: LGPL-3.0-or-later
//
// Lane 3-FIX-12: Vanilla 1.21.1 survival block parity owners for bone meal,
// underwater plants, crop species and bed use. Spliced into the flat root
// module at the bottom of `play_protocol_part_15.rs` so the helpers are visible
// to `part_12`, `part_15`, and `part_17` without new module nodes.

/// `CropBlock.getBonemealAgeIncrease` draws `Mth.nextInt(random, 2, 5)`;
/// `BeetrootBlock` divides that draw by three; `CocoaBlock` and
/// `SweetBerryBushBlock` advance by one; `TorchflowerCropBlock` and
/// `PitcherCropBlock` each own their own one-stage bonemeal growth.
fn bonemeal_grow_aged_block(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    state: u32,
    name: &str,
    age: u8,
) -> Option<bool> {
    if name == "minecraft:pitcher_crop" {
        return Some(bonemeal_pitcher_crop(reg, dim, x, y, z, state));
    }
    if name == "minecraft:torchflower_crop" {
        return Some(bonemeal_torchflower_crop(reg, dim, x, y, z, state, age));
    }
    if !(reg.in_tag(state, "minecraft:crops")
        || name == "minecraft:sweet_berry_bush"
        || name == "minecraft:cocoa")
    {
        return None;
    }
    let Some(max_age) = reg.prop_max_u8(state, "age") else {
        return Some(false);
    };
    if age >= max_age {
        return Some(false);
    }
    let bump = if name == "minecraft:beetroots" {
        // `BeetrootBlock.getBonemealAgeIncrease`: `super.getBonemealAgeIncrease(level) / 3`.
        ((2 + world_rng::next_below(4)) / 3) as u8
    } else if name == "minecraft:cocoa" || name == "minecraft:sweet_berry_bush" {
        // `CocoaBlock.performBonemeal` / `SweetBerryBushBlock.performBonemeal`: +1.
        1
    } else {
        // `CropBlock` and `StemBlock`: `Mth.nextInt(random, 2, 5)`.
        2 + world_rng::next_below(4) as u8
    };
    let new_age = age.saturating_add(bump).min(max_age);
    if new_age != age {
        let new_state = reg.with_prop(state, "age", &new_age.to_string());
        if new_state != state {
            if !set_block_if_dim(dim, x, y, z, new_state, Some(state)) {
                return Some(false);
            }
            note_block_update_dim(dim, x, y, z, new_state);
        }
    }
    Some(true)
}

/// `TorchflowerCropBlock.getStateForAge(2)` returns `Blocks.TORCHFLOWER`'s
/// default state; age 1 still reports `torchflower_crop[age=1]`.
fn bonemeal_torchflower_crop(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    state: u32,
    age: u8,
) -> bool {
    if age >= 2 {
        return false;
    }
    let next_age = age + 1;
    let new_state = if next_age >= 2 {
        reg.state_of("minecraft:torchflower", None)
    } else {
        reg.with_prop(state, "age", &next_age.to_string())
    };
    if new_state == 0 || new_state == state {
        return false;
    }
    if !set_block_if_dim(dim, x, y, z, new_state, Some(state)) {
        return false;
    }
    note_block_update_dim(dim, x, y, z, new_state);
    true
}

/// `PitcherCropBlock.getLowerHalf`: a lower half names itself, an upper half
/// resolves to the `pitcher_crop` lower half directly beneath it.
fn pitcher_lower_half(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    state: u32,
) -> Option<(i32, i32, i32, u32)> {
    if reg.name_of(state) != "minecraft:pitcher_crop" {
        return None;
    }
    if reg.get_prop(state, "half").as_deref() == Some("lower") {
        return Some((x, y, z, state));
    }
    let below = block_at_dim(dim, x, y - 1, z);
    if reg.name_of(below) == "minecraft:pitcher_crop"
        && reg.get_prop(below, "half").as_deref() == Some("lower")
    {
        Some((x, y - 1, z, below))
    } else {
        None
    }
}

/// `PitcherCropBlock.canGrow`: not already max age, sufficient raw light
/// (`CropBlock.hasSufficientLight`, brightness >= 8), and a double-stage
/// target (`next_age >= 3`) needs air or a `pitcher_crop` above the lower half.
fn pitcher_can_grow(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    age: u8,
    next_age: u8,
) -> bool {
    if age >= 4 {
        return false;
    }
    if live_raw_brightness_at(dim, x, y, z) < 8 {
        return false;
    }
    if next_age >= 3 {
        let above = block_at_dim(dim, x, y + 1, z);
        if !(reg.is_air(above) || reg.name_of(above) == "minecraft:pitcher_crop") {
            return false;
        }
    }
    true
}

/// `PitcherCropBlock.isValidBonemealTarget` + `performBonemeal`: grow the
/// lower half by one age (capped at `MAX_AGE = 4`); once `isDouble(new_age)`
/// (`new_age >= 3`) place/update `pitcher_crop[age=new_age,half=upper]` at
/// `lower_y + 1`. The clicked half may be either lower or upper.
fn bonemeal_pitcher_crop(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    state: u32,
) -> bool {
    let Some((lx, ly, lz, lower_state)) = pitcher_lower_half(reg, dim, x, y, z, state) else {
        return false;
    };
    let Some(age) = reg
        .get_prop(lower_state, "age")
        .and_then(|value| value.parse::<u8>().ok())
    else {
        return false;
    };
    if age >= 4 {
        return false;
    }
    let next_age = (age + 1).min(4);
    if !pitcher_can_grow(reg, dim, lx, ly, lz, age, next_age) {
        return false;
    }
    let lower_new = reg.with_prop(lower_state, "age", &next_age.to_string());
    if lower_new == lower_state {
        return false;
    }
    let above = block_at_dim(dim, lx, ly + 1, lz);
    if !set_block_if_dim(dim, lx, ly, lz, lower_new, Some(lower_state)) {
        return false;
    }
    if next_age >= 3 {
        // Match `PitcherCropBlock.grow`: write lower with flag 2 (no neighbor
        // update) before placing upper with flag 3, so `updateShape` sees both
        // halves intact.
        let upper_new = reg.with_prop(lower_new, "half", "upper");
        let placed_upper = set_block_if_dim(dim, lx, ly + 1, lz, upper_new, Some(above));
        note_block_update_dim(dim, lx, ly, lz, lower_new);
        if placed_upper {
            note_block_update_dim(dim, lx, ly + 1, lz, upper_new);
        }
    } else {
        note_block_update_dim(dim, lx, ly, lz, lower_new);
    }
    true
}

/// `State.is(Blocks.WATER) && level.getFluidState(pos).getAmount() == 8`:
/// the plain water block at source level zero.
fn is_water_source_state(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.name_of(state) == "minecraft:water"
        && reg.get_prop(state, "level").as_deref().unwrap_or("0") == "0"
}

fn direction_name_of_face(face: usize) -> &'static str {
    match face {
        0 => "down",
        1 => "up",
        2 => "north",
        3 => "south",
        4 => "west",
        _ => "east",
    }
}

fn face_of_direction_name(name: &str) -> Option<usize> {
    match name {
        "down" => Some(0),
        "up" => Some(1),
        "north" => Some(2),
        "south" => Some(3),
        "west" => Some(4),
        "east" => Some(5),
        _ => None,
    }
}

/// `BlockState.canSurvive` for the three shapes `growWaterPlant` can select:
/// `SeagrassBlock.mayPlaceOn` (sturdy up face, never magma), standing coral
/// plants/fans (`BaseCoralPlantTypeBlock`: sturdy up face), and wall coral
/// fans (`BaseCoralWallFanBlock`: sturdy face behind `facing`).
fn can_survive_water_plant(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    pos: (i32, i32, i32),
    state: u32,
) -> bool {
    let name = reg.name_of(state);
    if name == "minecraft:seagrass" {
        let below = block_at_dim(dim, pos.0, pos.1 - 1, pos.2);
        return reg.is_face_sturdy(below, 1, crate::block_registry::Support::Full)
            && reg.name_of(below) != "minecraft:magma_block";
    }
    if reg.in_tag(state, "minecraft:wall_corals") {
        let Some(facing) = reg
            .get_prop(state, "facing")
            .and_then(|value| face_of_direction_name(&value))
        else {
            return false;
        };
        let (dx, dy, dz) = FACE_OFF[facing ^ 1];
        let support = block_at_dim(dim, pos.0 + dx, pos.1 + dy, pos.2 + dz);
        return reg.is_face_sturdy(
            support,
            facing as u8,
            crate::block_registry::Support::Full,
        );
    }
    if reg.in_tag(state, "minecraft:corals") || reg.in_tag(state, "minecraft:coral_plants") {
        let below = block_at_dim(dim, pos.0, pos.1 - 1, pos.2);
        return reg.is_face_sturdy(below, 1, crate::block_registry::Support::Full);
    }
    true
}

/// `BoneMealItem.growWaterPlant` (`csq`): requires a water source at `pos`,
/// then runs 128 attempts spreading seagrass / coral around it. In a biome in
/// `#minecraft:produces_corals_from_bonemeal`, attempt zero with a horizontal
/// clicked face selects a random `#minecraft:wall_corals` member facing that
/// face; otherwise a 1-in-4 roll selects from `#minecraft:underwater_bonemeals`.
/// Wall corals retry random horizontal facings up to four times before
/// `canSurvive`; a cell that was already seagrass gets a 1-in-10 promotion to
/// tall seagrass when water sits above it.
fn grow_water_plant(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    direction: Option<usize>,
) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    if !is_water_source_state(reg, block_at_dim(dim, x, y, z)) {
        return false;
    }
    let initial_seagrass = reg.state_of("minecraft:seagrass", None);
    if initial_seagrass == 0 {
        return false;
    }
    'attempt: for i in 0..128usize {
        let (mut px, mut py, mut pz) = (x, y, z);
        let mut state = initial_seagrass;
        for _ in 0..(i / 16) {
            let rx = world_rng::next_below(3) as i32 - 1;
            let ry_a = world_rng::next_below(3) as i32 - 1;
            let ry_b = world_rng::next_below(3) as i32;
            let rz = world_rng::next_below(3) as i32 - 1;
            px += rx;
            py += (ry_a * ry_b) / 2;
            pz += rz;
            if reg.is_collision_shape_full_block(block_at_dim(dim, px, py, pz)) {
                continue 'attempt;
            }
        }
        let coral_biome = crate::worldgen::biome_name_at_dim_lockfree(dim, px, py, pz)
            .as_deref()
            .is_some_and(|biome| {
                crate::biome_tag_contains("minecraft:produces_corals_from_bonemeal", biome)
            });
        if coral_biome {
            if i == 0 && direction.is_some_and(|face| (2..=5).contains(&face)) {
                let members = reg.tag_members("minecraft:wall_corals");
                if !members.is_empty() {
                    let chosen =
                        members[world_rng::next_below(members.len() as u32) as usize];
                    state = reg.default_state(chosen);
                    if reg.get_prop(state, "facing").is_some() {
                        if let Some(face) = direction {
                            state = reg.with_prop(state, "facing", direction_name_of_face(face));
                        }
                    }
                }
            } else if world_rng::next_below(4) == 0 {
                let members = reg.tag_members("minecraft:underwater_bonemeals");
                if !members.is_empty() {
                    let chosen =
                        members[world_rng::next_below(members.len() as u32) as usize];
                    state = reg.default_state(chosen);
                }
            }
        }
        if reg.in_tag(state, "minecraft:wall_corals")
            && reg.get_prop(state, "facing").is_some()
        {
            for _ in 0..4 {
                if can_survive_water_plant(reg, dim, (px, py, pz), state) {
                    break;
                }
                // Direction.Plane.HORIZONTAL = NORTH, EAST, SOUTH, WEST.
                let face = match world_rng::next_below(4) as usize {
                    0 => 2,
                    1 => 5,
                    2 => 3,
                    _ => 4,
                };
                state = reg.with_prop(state, "facing", direction_name_of_face(face));
            }
        }
        if !can_survive_water_plant(reg, dim, (px, py, pz), state) {
            continue;
        }
        let current = block_at_dim(dim, px, py, pz);
        if is_water_source_state(reg, current) {
            if set_block_if_dim(dim, px, py, pz, state, Some(current)) {
                note_block_update_dim(dim, px, py, pz, state);
            }
            continue;
        }
        if reg.name_of(current) != "minecraft:seagrass" || world_rng::next_below(10) != 0 {
            continue;
        }
        // `SeagrassBlock.performBonemeal`: promote to tall seagrass when the cell
        // above is water (`Blocks.WATER`, any level).
        let above_y = py + 1;
        let above = block_at_dim(dim, px, above_y, pz);
        if reg.name_of(above) != "minecraft:water" {
            continue;
        }
        let tall_lo = reg.state_of("minecraft:tall_seagrass", None);
        if tall_lo == 0 {
            continue;
        }
        let tall_lo = reg.with_prop(tall_lo, "half", "lower");
        let tall_hi = reg.with_prop(tall_lo, "half", "upper");
        if set_block_if_dim(dim, px, py, pz, tall_lo, Some(current)) {
            note_block_update_dim(dim, px, py, pz, tall_lo);
            if set_block_if_dim(dim, px, above_y, pz, tall_hi, Some(above)) {
                note_block_update_dim(dim, px, above_y, pz, tall_hi);
            }
        }
    }
    true
}

/// `BoneMealItem.useOn`: try `growCrop` at the clicked cell first; if it
/// passed, level event `1505` belongs at the clicked cell. Otherwise require a
/// sturdy clicked face and run `growWaterPlant` on the face-adjacent cell, with
/// event `1505` at that adjacent cell. Returns the event cell on success.
fn bonemeal_use_on(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    face: usize,
) -> Option<(i32, i32, i32)> {
    if try_bonemeal_growth(dim, x, y, z) {
        return Some((x, y, z));
    }
    let reg = crate::block_registry::breg()?;
    let face = face.min(5);
    let clicked = block_at_dim(dim, x, y, z);
    if !reg.is_face_sturdy(
        clicked,
        face as u8,
        crate::block_registry::Support::Full,
    ) {
        return None;
    }
    let (dx, dy, dz) = FACE_OFF[face];
    let target = (x + dx, y + dy, z + dz);
    if grow_water_plant(dim, target.0, target.1, target.2, Some(face)) {
        Some(target)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BedUseDecision {
    Handled,
    Occupied,
    Sleep { head: (i32, i32, i32) },
}

/// `BedBlock.useWithoutItem`'s head normalization and non-working/occupied
/// gates: a clicked foot resolves forward along its `facing` to the head and
/// must land on the same bed block; a non-working dimension removes the head
/// then the opposite half only if it is still that bed, and explodes at the
/// head center; a working bed whose head blockstate is `occupied=true` tries
/// to wake a sleeping villager before refusing with `block.minecraft.bed.occupied`.
fn bed_use_preflight(dim: DimId, x: i32, y: i32, z: i32) -> BedUseDecision {
    let Some(reg) = crate::block_registry::breg() else {
        return BedUseDecision::Handled;
    };
    let clicked_state = block_at_dim(dim, x, y, z);
    let name = reg.name_of(clicked_state);
    let Some(part) = reg.get_prop(clicked_state, "part") else {
        return BedUseDecision::Handled;
    };
    let Some(facing) = reg.get_prop(clicked_state, "facing") else {
        return BedUseDecision::Handled;
    };
    let Some((dx, dz)) = horizontal_step(&facing) else {
        return BedUseDecision::Handled;
    };
    let head = if part == "head" {
        (x, y, z)
    } else if part == "foot" {
        (x + dx, y, z + dz)
    } else {
        return BedUseDecision::Handled;
    };
    let head_state = block_at_dim(dim, head.0, head.1, head.2);
    if reg.name_of(head_state) != name {
        return BedUseDecision::Handled;
    }
    let head_facing = reg
        .get_prop(head_state, "facing")
        .unwrap_or_else(|| facing.clone());
    let Some((fdx, fdz)) = horizontal_step(&head_facing) else {
        return BedUseDecision::Handled;
    };
    let foot = (head.0 - fdx, head.1, head.2 - fdz);
    if !crate::worldgen::dim_bed_works(dim) {
        explode_nonworking_bed(dim, head, foot, head.0, head.1, head.2);
        return BedUseDecision::Handled;
    }
    if reg.get_prop(head_state, "occupied").as_deref() == Some("true") {
        if bed_kick_villager_out_of_bed(dim, head) {
            return BedUseDecision::Handled;
        }
        return BedUseDecision::Occupied;
    }
    BedUseDecision::Sleep { head }
}

/// `BedBlock.kickVillagerOutOfBed`: find a sleeping villager whose AABB
/// intersects the head block cell, wake it (`stopSleeping`), and clear
/// `occupied=false` on the bed halves. Returns whether one was woken.
fn bed_kick_villager_out_of_bed(dim: DimId, head: (i32, i32, i32)) -> bool {
    let candidates: Vec<Arc<Mob>> = {
        let list = mobs().lock().unwrap_or_else(|e| e.into_inner());
        list.iter()
            .filter(|mob| {
                mob.dim == dim
                    && etype_is(mob.etype, "villager")
                    && *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0
            })
            .cloned()
            .collect()
    };
    let mut kicked_eid = None;
    for mob in candidates {
        let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let inside = mx >= f64::from(head.0)
            && mx < f64::from(head.0 + 1)
            && my >= f64::from(head.1)
            && my < f64::from(head.1 + 1)
            && mz >= f64::from(head.2)
            && mz < f64::from(head.2 + 1);
        if !inside {
            continue;
        }
        let sleeping = live_villagers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&mob.eid)
            .is_some_and(|villager| villager.sleeping);
        if sleeping {
            kicked_eid = Some(mob.eid);
            break;
        }
    }
    let Some(eid) = kicked_eid else {
        return false;
    };
    if let Some(villager) = live_villagers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&eid)
    {
        villager.sleeping = false;
    }
    set_bed_occupied(dim, head, false);
    true
}

/// The full `BedBlock.useWithoutItem` interaction for a clicked bed cell.
fn use_bed(me: &Arc<Client>, dim: DimId, clicked: (i32, i32, i32)) {
    match bed_use_preflight(dim, clicked.0, clicked.1, clicked.2) {
        BedUseDecision::Handled => {}
        BedUseDecision::Occupied => {
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x4c,
                translate_component_nbt("block.minecraft.bed.occupied"),
            );
        }
        BedUseDecision::Sleep { head } => {
            let occupied = client_snapshot().iter().any(|c| {
                c.eid != me.eid
                    && c.sleeping
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_some_and(|s| s.bed == head)
            });
            let angle = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
            let position = (
                f64::from(head.0) + 0.5,
                f64::from(head.1) + 1.0,
                f64::from(head.2) + 0.5,
            );
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((position.0, position.1, position.2, angle));
            *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
            let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut snapshot = PlayerSave::capture(me, client_dim_pos(me), &inventory);
            snapshot.respawn = Some(SpawnTarget {
                kind: SpawnTargetKind::Bed,
                dim,
                position,
                angle,
                forced: false,
            });
            saved_players()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me.uuid, snapshot);
            let mut spawn = Vec::new();
            write_pos(&mut spawn, head.0, head.1, head.2);
            spawn.extend_from_slice(&angle.to_be_bytes());
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x56,
                spawn,
            );
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x6c,
                system_chat("Respawn point set"),
            );
            let sleep_ok = sleep_window_open();
            let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
            let monsters_nearby = !creative && {
                let (bx, by, bz) = (
                    f64::from(head.0) + 0.5,
                    f64::from(head.1),
                    f64::from(head.2) + 0.5,
                );
                mobs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .any(|m| {
                        if m.dim != dim
                            || *m.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
                            || entity_category_1211(m.etype) != EntityMobCategory::Monster
                        {
                            return false;
                        }
                        let (mx, my, mz, ..) =
                            *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (mx - bx).abs() <= 8.0
                            && (my - by).abs() <= 5.0
                            && (mz - bz).abs() <= 8.0
                    })
            };
            if sleep_ok && !occupied && !monsters_nearby {
                enter_bed(me, head.0, head.1, head.2);
            } else {
                let key = if occupied {
                    "block.minecraft.bed.occupied"
                } else if !sleep_ok {
                    "block.minecraft.bed.no_sleep"
                } else {
                    "block.minecraft.bed.not_safe"
                };
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x4c,
                    translate_component_nbt(key),
                );
            }
        }
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod survival_block_parity_tests {
    use super::*;

    fn drain_frames(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        use std::io::Read;
        let _ = peer.set_read_timeout(Some(std::time::Duration::from_millis(120)));
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut quiet = 0u8;
        while quiet < 2 {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    quiet = 0;
                }
                Err(_) => quiet += 1,
            }
        }
        let mut out = Vec::new();
        let mut stream = raw.as_slice();
        while let Some(len) = read_varint(&mut stream) {
            if len < 0 || len as usize > stream.len() {
                break;
            }
            let mut body = &stream[..len as usize];
            stream = &stream[len as usize..];
            let Some(id) = read_varint(&mut body) else {
                break;
            };
            out.push((id, body.to_vec()));
        }
        out
    }

    fn bed_state(reg: &crate::block_registry::BReg, part: &str, facing: &str) -> u32 {
        let bed = reg.state_of("minecraft:red_bed", None);
        reg.with_prop(reg.with_prop(bed, "part", part), "facing", facing)
    }

    #[test]
    fn crop_bonemeal_draws_vanilla_ranges_per_species() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let old_rng = world_rng::saved_state();
        let (x, y, z) = (33_400, 220, 33_400);
        let farm = reg.state_of("minecraft:farmland", None);
        set_block_dim(dim, x, y - 1, z, farm);

        let wheat = reg.state_of("minecraft:wheat", None);
        let mut wheat_ages = [false; 8];
        for seed in 0..64u64 {
            world_rng::seed(seed);
            set_block_dim(dim, x, y, z, wheat);
            assert!(try_bonemeal_growth(dim, x, y, z));
            let age = reg
                .get_prop(block_at_dim(dim, x, y, z), "age")
                .and_then(|value| value.parse::<u8>().ok())
                .unwrap_or(255);
            assert!((2..=5).contains(&age), "wheat turn {seed} grew to age {age}");
            wheat_ages[age as usize] = true;
        }
        for age in 2..=5 {
            assert!(wheat_ages[age], "wheat must reach age {age} across seeds");
        }

        let beetroots = reg.state_of("minecraft:beetroots", None);
        let mut beet_ages = [false; 4];
        for seed in 0..64u64 {
            world_rng::seed(seed);
            set_block_dim(dim, x, y, z, beetroots);
            assert!(try_bonemeal_growth(dim, x, y, z));
            let age = reg
                .get_prop(block_at_dim(dim, x, y, z), "age")
                .and_then(|value| value.parse::<u8>().ok())
                .unwrap_or(255);
            assert!(age <= 1, "beetroot turn {seed} grew to age {age}");
            beet_ages[age as usize] = true;
        }
        assert!(beet_ages[0] && beet_ages[1], "beetroot /3 bump covers 0 and 1");

        world_rng::restore(old_rng);
        set_block_dim(dim, x, y, z, 0);
        set_block_dim(dim, x, y - 1, z, 0);
    }

    #[test]
    fn torchflower_bonemeal_increments_one_and_becomes_torchflower() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, y, z) = (33_410, 220, 33_410);
        let crop = reg.state_of("minecraft:torchflower_crop", None);
        set_block_dim(dim, x, y, z, crop);
        assert!(try_bonemeal_growth(dim, x, y, z));
        let after_one = block_at_dim(dim, x, y, z);
        assert_eq!(reg.name_of(after_one), "minecraft:torchflower_crop");
        assert_eq!(reg.get_prop(after_one, "age").as_deref(), Some("1"));
        assert!(try_bonemeal_growth(dim, x, y, z));
        assert_eq!(reg.name_of(block_at_dim(dim, x, y, z)), "minecraft:torchflower");
        assert!(!try_bonemeal_growth(dim, x, y, z));
        set_block_dim(dim, x, y, z, 0);
    }

    #[test]
    fn pitcher_bonemeal_grows_lower_and_upper_halves_and_rejects_blocked_above() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, y, z) = (33_420, 250, 33_420);
        let farmland = reg.state_of("minecraft:farmland", None);
        let glowstone = reg.state_of("minecraft:glowstone", None);
        let stone = reg.state_of("minecraft:stone", None);
        let base = reg.state_of("minecraft:pitcher_crop", None);
        let lower = |age: &str| {
            reg.with_prop(reg.with_prop(base, "age", age), "half", "lower")
        };
        set_block_dim(dim, x, y - 1, z, farmland);
        set_block_dim(dim, x + 1, y, z, glowstone);
        set_block_dim(dim, x, y + 1, z, 0);
        set_block_dim(dim, x, y + 2, z, 0);

        // Age 1 -> 2 is still single; 2 -> 3 creates the upper half at y + 1.
        set_block_dim(dim, x, y, z, lower("1"));
        assert!(try_bonemeal_growth(dim, x, y, z));
        assert_eq!(reg.get_prop(block_at_dim(dim, x, y, z), "age").as_deref(), Some("2"));
        assert_eq!(block_at_dim(dim, x, y + 1, z), 0);

        assert!(try_bonemeal_growth(dim, x, y, z));
        let lower3 = block_at_dim(dim, x, y, z);
        let upper3 = block_at_dim(dim, x, y + 1, z);
        assert_eq!(reg.get_prop(lower3, "age").as_deref(), Some("3"));
        assert_eq!(reg.name_of(upper3), "minecraft:pitcher_crop");
        assert_eq!(reg.get_prop(upper3, "half").as_deref(), Some("upper"));
        assert_eq!(reg.get_prop(upper3, "age").as_deref(), Some("3"));

        // Clicking the upper half resolves the lower half and grows both to 4.
        assert!(try_bonemeal_growth(dim, x, y + 1, z));
        assert_eq!(reg.get_prop(block_at_dim(dim, x, y, z), "age").as_deref(), Some("4"));
        let upper4 = block_at_dim(dim, x, y + 1, z);
        assert_eq!(reg.get_prop(upper4, "half").as_deref(), Some("upper"));
        assert_eq!(reg.get_prop(upper4, "age").as_deref(), Some("4"));
        assert!(!try_bonemeal_growth(dim, x, y, z), "age 4 is mature");

        // Blocked above rejects a double-stage growth without consuming it.
        set_block_dim(dim, x, y, z, lower("2"));
        set_block_dim(dim, x, y + 1, z, stone);
        assert!(!try_bonemeal_growth(dim, x, y, z));
        assert_eq!(reg.get_prop(block_at_dim(dim, x, y, z), "age").as_deref(), Some("2"));
        assert_eq!(block_at_dim(dim, x, y + 1, z), stone);

        set_block_dim(dim, x, y, z, 0);
        set_block_dim(dim, x, y + 1, z, 0);
        set_block_dim(dim, x, y + 2, z, 0);
        set_block_dim(dim, x, y - 1, z, 0);
        set_block_dim(dim, x + 1, y, z, 0);
    }

    #[test]
    fn bonemeal_use_on_grows_seagrass_tall_seagrass_and_rejects_bad_sources() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let old_rng = world_rng::saved_state();
        let (x, y, z) = (33_430, 250, 33_430);
        let stone = reg.state_of("minecraft:stone", None);
        let water = reg.state_of("minecraft:water", None);
        let grass = reg.state_of("minecraft:short_grass", None);

        // Sturdy face below a water source: seagrass lands in the target cell.
        set_block_dim(dim, x, y, z, stone);
        set_block_dim(dim, x, y + 1, z, water);
        assert_eq!(bonemeal_use_on(dim, x, y, z, 1), Some((x, y + 1, z)));
        assert_eq!(
            reg.name_of(block_at_dim(dim, x, y + 1, z)),
            "minecraft:seagrass"
        );

        // Non-water target fails the growWaterPlant precondition.
        set_block_dim(dim, x, y + 1, z, 0);
        assert_eq!(bonemeal_use_on(dim, x, y, z, 1), None);

        // Non-sturdy clicked face refuses before touching the water target.
        set_block_dim(dim, x, y + 1, z, water);
        set_block_dim(dim, x, y, z, grass);
        assert_eq!(bonemeal_use_on(dim, x, y, z, 1), None);
        set_block_dim(dim, x, y, z, stone);

        // Seagrass with water above promotes to tall_seagrass on the 1-in-10 roll.
        let mut saw_tall = false;
        for seed in 0..64u64 {
            world_rng::seed(seed);
            set_block_dim(dim, x, y + 1, z, water);
            set_block_dim(dim, x, y + 2, z, water);
            assert_eq!(bonemeal_use_on(dim, x, y, z, 1), Some((x, y + 1, z)));
            let low = block_at_dim(dim, x, y + 1, z);
            let high = block_at_dim(dim, x, y + 2, z);
            if reg.name_of(low) == "minecraft:tall_seagrass"
                && reg.name_of(high) == "minecraft:tall_seagrass"
                && reg.get_prop(low, "half").as_deref() == Some("lower")
                && reg.get_prop(high, "half").as_deref() == Some("upper")
            {
                saw_tall = true;
                break;
            }
        }
        assert!(saw_tall, "seagrass bonemeal must promote tall_seagrass");

        world_rng::restore(old_rng);
        set_block_dim(dim, x, y, z, 0);
        set_block_dim(dim, x, y + 1, z, 0);
        set_block_dim(dim, x, y + 2, z, 0);
    }

    #[test]
    fn bonemeal_use_on_grows_wall_coral_in_warm_ocean_biome() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _gen_guard = crate::worldgen::lock_gen_for_tests();
        assert!(crate::worldgen::init(13579, crate::name_to_state));
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let y = 64;
        let mut spot = None;
        'search: for dx in -128..=128i32 {
            for dz in -128..=128i32 {
                let bx = (123 + dx) * 4;
                let bz = (123 + dz) * 4;
                if crate::worldgen::biome_name_at_dim_lockfree(dim, bx, y, bz).as_deref()
                    == Some("minecraft:warm_ocean")
                {
                    spot = Some((bx, y, bz));
                    break 'search;
                }
            }
        }
        let (x, y, z) = spot.expect("seed 13579 has warm_ocean near quart (123,123)");
        let stone = reg.state_of("minecraft:stone", None);
        let water = reg.state_of("minecraft:water", None);
        set_block_dim(dim, x, y, z, stone);
        set_block_dim(dim, x + 1, y, z, water);
        assert_eq!(bonemeal_use_on(dim, x, y, z, 5), Some((x + 1, y, z)));
        let coral = block_at_dim(dim, x + 1, y, z);
        assert!(
            reg.in_tag(coral, "minecraft:wall_corals"),
            "warm ocean bonemeal places a wall coral, got {}",
            reg.name_of(coral)
        );
        assert_eq!(reg.get_prop(coral, "facing").as_deref(), Some("east"));
        set_block_dim(dim, x, y, z, 0);
        set_block_dim(dim, x + 1, y, z, 0);
    }

    #[test]
    fn bed_foot_click_explodes_at_head_center_and_occupied_blocks_spawn() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let old_rng = world_rng::saved_state();

        // Non-working dimension: clicking the foot normalizes to the head and
        // the ClientboundExplodePacket carries the head center, not the foot.
        let nether = DimId::Nether;
        let (x, y, z) = (33_500, 200, 33_500);
        let head = (x, y, z);
        let foot = (x, y, z - 1);
        set_block_dim(nether, head.0, head.1, head.2, bed_state(reg, "head", "south"));
        set_block_dim(nether, foot.0, foot.1, foot.2, bed_state(reg, "foot", "south"));
        let (client, mut peer) = crate::effect_tests::client_pair();
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = nether;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            f64::from(head.0) + 20.5,
            f64::from(head.1),
            f64::from(head.2) + 0.5,
            0.0,
            0.0,
            true,
        );
        let me = Arc::new(client);
        let old_clients = std::mem::replace(
            &mut *clients().lock().unwrap_or_else(|e| e.into_inner()),
            vec![Arc::clone(&me)],
        );
        use_bed(&me, nether, foot);
        let frames = drain_frames(&mut peer);
        let body = frames
            .iter()
            .find(|(id, _)| *id == 0x20)
            .map(|(_, body)| body.as_slice())
            .expect("non-working bed explosion sends ClientboundExplodePacket");
        assert!(body.len() >= 24, "explode packet carries DDD center");
        let ex = f64::from_be_bytes(body[0..8].try_into().unwrap_or([0; 8]));
        let ey = f64::from_be_bytes(body[8..16].try_into().unwrap_or([0; 8]));
        let ez = f64::from_be_bytes(body[16..24].try_into().unwrap_or([0; 8]));
        assert_eq!(
            (ex, ey, ez),
            (
                f64::from(head.0) + 0.5,
                f64::from(head.1) + 0.5,
                f64::from(head.2) + 0.5
            ),
            "blast center must be the normalized head center"
        );
        assert_eq!(block_at_dim(nether, head.0, head.1, head.2), 0);
        assert_eq!(block_at_dim(nether, foot.0, foot.1, foot.2), 0);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
        world_rng::restore(old_rng);

        // Working dimension: occupied=true refuses and never overwrites spawn.
        let ow = DimId::Overworld;
        let (bx, by, bz) = (33_510, 220, 33_510);
        let bhead = (bx, by, bz);
        let bfoot = (bx, by, bz - 1);
        let occupied_head = reg.with_prop(bed_state(reg, "head", "south"), "occupied", "true");
        let occupied_foot = reg.with_prop(bed_state(reg, "foot", "south"), "occupied", "true");
        set_block_dim(ow, bhead.0, bhead.1, bhead.2, occupied_head);
        set_block_dim(ow, bfoot.0, bfoot.1, bfoot.2, occupied_foot);
        let (client, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(client);
        let sentinel: (f64, f64, f64, f32) = (1.25, 2.5, 3.75, 12.0);
        *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some(sentinel);
        *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = ow;
        use_bed(&me, ow, bfoot);
        assert_eq!(
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()),
            Some(sentinel),
            "occupied bed must not overwrite the respawn point"
        );
        assert_eq!(
            reg.get_prop(block_at_dim(ow, bhead.0, bhead.1, bhead.2), "occupied").as_deref(),
            Some("true"),
            "occupied stays set when no sleeping villager occupies the bed"
        );
        set_block_dim(ow, bhead.0, bhead.1, bhead.2, 0);
        set_block_dim(ow, bfoot.0, bfoot.1, bfoot.2, 0);

        // A sleeping villager in the head cell is kicked out, the bed clears
        // occupied, and the player still does not get a new respawn point.
        let (vx, vy, vz) = (33_520, 220, 33_520);
        let vhead = (vx, vy, vz);
        let vfoot = (vx, vy, vz - 1);
        let occupied_head = reg.with_prop(bed_state(reg, "head", "south"), "occupied", "true");
        let occupied_foot = reg.with_prop(bed_state(reg, "foot", "south"), "occupied", "true");
        set_block_dim(ow, vhead.0, vhead.1, vhead.2, occupied_head);
        set_block_dim(ow, vfoot.0, vfoot.1, vfoot.2, occupied_foot);
        let spawned = live_spawn_named(
            ow,
            "villager",
            (
                f64::from(vhead.0) + 0.5,
                f64::from(vhead.1),
                f64::from(vhead.2) + 0.5,
                0.0,
                0.0,
            ),
        )
        .expect("villager mob fixture");
        let mut villager = Villager::new([0x5A; 16], VillagerProfession::None);
        villager.home = Some(vhead);
        villager.sleeping = true;
        live_villagers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spawned.eid, villager);
        let (client, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(client);
        *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some(sentinel);
        *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = ow;
        use_bed(&me, ow, vfoot);
        assert_eq!(
            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()),
            Some(sentinel),
            "kicking a villager must not set the player's respawn point"
        );
        assert!(
            !live_villagers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&spawned.eid)
                .is_some_and(|villager| villager.sleeping),
            "sleeping villager is woken"
        );
        assert_eq!(
            reg.get_prop(block_at_dim(ow, vhead.0, vhead.1, vhead.2), "occupied").as_deref(),
            Some("false"),
            "kickVillagerOutOfBed clears occupied on the bed"
        );
        let _ = live_villagers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&spawned.eid);
        let _ = remove_live_mob(spawned.eid);
        set_block_dim(ow, vhead.0, vhead.1, vhead.2, 0);
        set_block_dim(ow, vfoot.0, vfoot.1, vfoot.2, 0);
    }
}
