// SPDX-License-Identifier: LGPL-3.0-or-later
//! Block-entity staging: BER kind slots, materials, dye and animation state.

use super::*;
use super::super::*;
use megu_client_mesh::ber_vanilla_parity::{
    banner_sway_rad, sign_text_render_rgb, skull_kind_from_type_name, skull_yaw_deg,
    BannerPatternSet, BerOpenAnimation, EnchantingBookState,
};

/// Per-position Vanilla client animation state the wire does not carry.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::window) struct BerVanillaAnimationEntry {
    pub(in crate::window) chest: Option<BerOpenAnimation>,
    pub(in crate::window) shulker: Option<BerOpenAnimation>,
    pub(in crate::window) enchanting: Option<EnchantingBookState>,
}

/// Stable dispatch slots mirroring the [`VANILLA_EXTENDED_BER_KINDS`]
/// catalogue — one static template mesh per renderer family.
pub(in crate::window) const BER_KIND_SLOTS: usize = VANILLA_EXTENDED_BER_KINDS.len();

// ---------------------------------------------------------------------------
// Live entity/BER + particle staging helpers
// ---------------------------------------------------------------------------

/// Stable dispatch slot per [`VanillaBerExtendedKind`] for the template cache.
/// One slot per entry of [`VANILLA_EXTENDED_BER_KINDS`] — the exhaustive
/// match keeps the two lists from drifting apart.
pub(in crate::window) fn ber_kind_slot(kind: VanillaBerExtendedKind) -> usize {
    use VanillaBerExtendedKind as K;
    match kind {
        K::Chest => 0,
        K::ShulkerBox => 1,
        K::Bed => 2,
        K::Sign => 3,
        K::Banner => 4,
        K::Bell => 5,
        K::EnchantingTable => 6,
        K::Beacon => 7,
        K::Conduit => 8,
        K::Campfire => 9,
        K::Lectern => 10,
        K::DecoratedPot => 11,
        K::BrushableSand => 12,
        K::BrushableGravel => 13,
        K::TrialSpawner => 14,
        K::Vault => 15,
        K::MovingPiston => 16,
        K::Skull => 17,
        K::ItemFrame => 18,
        K::BrewingStand => 19,
        K::EndPortal => 20,
        K::EndGateway => 21,
    }
}

/// Classify a tracked block entity for the BER pass through the extended
/// 1.21.1 catalogue: the NBT `id` string is authoritative (chunk payloads
/// carry it), falling back to the protocol-767
/// `BuiltInRegistries.BLOCK_ENTITY_TYPE` wire id when the payload omits it
/// (bare `block_entity_data` updates). Every family Vanilla registers a
/// `BlockEntityRenderer` for reaches the renderer through this one function.
pub(in crate::window) fn classify_tracked_block_entity(be: &TrackedBlockEntity) -> Option<VanillaBerExtendedKind> {
    if let Ok(NbtValue::Compound(map)) = WireReader::new(&be.nbt_bytes).read_nbt() {
        if let Some(NbtValue::String(id)) = map.get("id") {
            if let Some(kind) = classify_vanilla_ber_extended(id) {
                return Some(kind);
            }
        }
    }
    ber_kind_for_wire_id(be.kind)
}

/// Wire-id fallback — `BuiltInRegistries.BLOCK_ENTITY_TYPE` ids in
/// 1.21.1 for the renderable families (the same numbering the server's
/// `live_block_entity_wire_id` pins: sign=7, beacon=14, lectern=29,
/// campfire=32, decorated_pot=40). Item frames are entities, not block
/// entities, so that family only ever arrives via the NBT name path.
pub(in crate::window) fn ber_kind_for_wire_id(kind: i32) -> Option<VanillaBerExtendedKind> {
    use VanillaBerExtendedKind as K;
    Some(match kind {
        1..=3 => K::Chest,
        7 | 8 => K::Sign,
        19 => K::Banner,
        14 => K::Beacon,
        24 => K::Bed,
        15 => K::Skull,
        32 => K::Campfire,
        11 => K::BrewingStand,
        29 => K::Lectern,
        40 => K::DecoratedPot,
        23 => K::ShulkerBox,
        _ => return None,
    })
}

/// Deterministic albedo per BER family — the software renderer's
/// `vanilla_ber_base_color` byte palette in `0..=1` tint form. The tint
/// multiplies the family sheet, so a family whose sheet already carries its
/// own colour (`end_portal`, `end_gateway`) stays near neutral.
pub(in crate::window) fn vanilla_ber_base_color_f32(kind: VanillaBerExtendedKind) -> [f32; 3] {
    use VanillaBerExtendedKind as K;
    let [r, g, b]: [u8; 3] = match kind {
        K::Chest => [162, 116, 63],
        K::ShulkerBox => [138, 92, 158],
        K::Bed => [178, 58, 58],
        K::Sign => [172, 134, 82],
        K::Banner => [196, 62, 62],
        K::Bell => [214, 176, 92],
        K::EnchantingTable => [128, 96, 148],
        K::Beacon => [214, 214, 214],
        K::Conduit => [126, 112, 100],
        K::Campfire => [104, 72, 48],
        K::Lectern => [138, 98, 58],
        K::DecoratedPot => [168, 138, 108],
        K::BrushableSand => [176, 160, 118],
        K::BrushableGravel => [128, 124, 120],
        K::TrialSpawner => [96, 112, 128],
        K::Vault => [110, 104, 92],
        K::MovingPiston => [150, 140, 128],
        K::Skull => [216, 216, 208],
        K::ItemFrame => [146, 104, 58],
        K::BrewingStand => [88, 70, 108],
        K::EndPortal => [40, 32, 90],
        K::EndGateway => [28, 28, 44],
    };
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    ]
}

/// Vanilla `Direction.getId()` → block-facing order. Piston move packets and
/// block-event parameters both carry this numbering.
pub(in crate::window) fn ber_facing_from_direction_id(id: u8) -> VanillaBerFacing {
    match id {
        0 => VanillaBerFacing::Down,
        1 => VanillaBerFacing::Up,
        2 => VanillaBerFacing::North,
        4 => VanillaBerFacing::West,
        5 => VanillaBerFacing::East,
        _ => VanillaBerFacing::South,
    }
}

/// Live-only inputs [`animated_ber_state`] cannot derive from the visual enum
/// alone: the richer block-state/NBT
/// [`megu_client::world::BlockEntityVisualSnapshot`], the beacon beam's
/// rotation clock, and whether the tracked sign hangs from a ceiling.
pub(in crate::window) struct BerVisualInputs<'a> {
    pub(in crate::window) snapshot: Option<&'a megu_client::world::BlockEntityVisualSnapshot>,
    pub(in crate::window) beacon_yaw_rad: f32,
    pub(in crate::window) sign_hanging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChestHalf {
    Single,
    Left,
    Right,
}

fn chest_connected_offset(facing: VanillaBerFacing, half: ChestHalf) -> Option<[i32; 3]> {
    // Vanilla `ChestBlock.getConnectedDirection` (`dhb.h`):
    // LEFT -> facing.getClockWise(), RIGHT -> facing.getCounterClockWise().
    match (facing, half) {
        (VanillaBerFacing::South, ChestHalf::Left) | (VanillaBerFacing::North, ChestHalf::Right) => Some([-1, 0, 0]),
        (VanillaBerFacing::South, ChestHalf::Right) | (VanillaBerFacing::North, ChestHalf::Left) => Some([1, 0, 0]),
        (VanillaBerFacing::East, ChestHalf::Left) | (VanillaBerFacing::West, ChestHalf::Right) => Some([0, 0, 1]),
        (VanillaBerFacing::East, ChestHalf::Right) | (VanillaBerFacing::West, ChestHalf::Left) => Some([0, 0, -1]),
        _ => None,
    }
}

fn ber_state_facing_and_chest_half(live: &LiveSession, pos: [i32; 3]) -> (VanillaBerFacing, ChestHalf) {
    let Some(state_id) = live.world.get_block_state(pos[0], pos[1], pos[2]) else {
        return (VanillaBerFacing::South, ChestHalf::Single);
    };
    let Some(name) = live.world.blocks.state_name(state_id) else {
        return (VanillaBerFacing::South, ChestHalf::Single);
    };
    let Some((_, props)) = name.split_once('[') else {
        return (VanillaBerFacing::South, ChestHalf::Single);
    };
    let props = props.trim_end_matches(']');
    let mut facing = VanillaBerFacing::South;
    let mut half = ChestHalf::Single;
    for pair in props.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "facing" => {
                    facing = match v {
                        "north" => VanillaBerFacing::North,
                        "east" => VanillaBerFacing::East,
                        "west" => VanillaBerFacing::West,
                        _ => VanillaBerFacing::South,
                    };
                }
                "type" => {
                    half = match v {
                        "left" => ChestHalf::Left,
                        "right" => ChestHalf::Right,
                        _ => ChestHalf::Single,
                    };
                }
                _ => {}
            }
        }
    }
    (facing, half)
}

/// `true` when `pos` is the `type=left` partner of a loaded double chest whose
/// `type=right` owner already draws the full 2-block-wide `double: true` mesh
/// (matching `ChestBlock.getConnectedDirection` + `ber_orient`).
pub(in crate::window) fn is_double_chest_left_partner(live: &LiveSession, pos: [i32; 3]) -> bool {
    let (facing, half) = ber_state_facing_and_chest_half(live, pos);
    if half != ChestHalf::Left {
        return false;
    }
    let Some([dx, dy, dz]) = chest_connected_offset(facing, ChestHalf::Left) else {
        return false;
    };
    let partner = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
    live.world.block_entities.contains_key(&partner)
        && ber_state_facing_and_chest_half(live, partner) == (facing, ChestHalf::Right)
}

/// `DyeColor` serialized name → [`BerDyeColor`] through the active graphics
/// facts; unknown names keep Vanilla's sign-text default (black).
pub(in crate::window) fn ber_dye_from_name(name: &str) -> BerDyeColor {
    visual_facts::active()
        .and_then(|facts| facts.dye_ordinal(name))
        .map(|ordinal| BerDyeColor::ALL[usize::from(ordinal.min(15))])
        .unwrap_or(BerDyeColor::Black)
}

/// The tracked block entity's `id` NBT tail (`minecraft:hanging_sign` →
/// `hanging_sign`), when the payload carries one.
pub(in crate::window) fn tracked_be_id_tail(be: &TrackedBlockEntity) -> Option<String> {
    if let Ok(NbtValue::Compound(map)) = WireReader::new(&be.nbt_bytes).read_nbt() {
        if let Some(NbtValue::String(id)) = map.get("id") {
            return id.rsplit(':').next().map(str::to_owned);
        }
    }
    None
}

pub(in crate::window) fn live_animated_ber_state(
    live: &LiveSession,
    cache: &mut LiveEntityRenderCache,
    pos: [i32; 3],
    be: &TrackedBlockEntity,
    mut visual: megu_client::world::BlockEntityVisualState,
    snapshot: Option<&megu_client::world::BlockEntityVisualSnapshot>,
) -> Option<VanillaBerExtendedState> {
    let phase = (live.world.world_age.rem_euclid(24_000) as f32 / 24_000.0) * std::f32::consts::TAU;
    let wall_sign = matches!(
        snapshot,
        Some(megu_client::world::BlockEntityVisualSnapshot::Sign { wall: true, .. })
    );
    let (facing, chest_half) = ber_state_facing_and_chest_half(live, pos);
    let mut chest_double = false;
    let mut partner_pos = None;
    if chest_half == ChestHalf::Right {
        if let Some([dx, dy, dz]) = chest_connected_offset(facing, ChestHalf::Right) {
            let partner = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
            if ber_state_facing_and_chest_half(live, partner) == (facing, ChestHalf::Left) {
                chest_double = true;
                partner_pos = Some(partner);
                // Vanilla `ChestBlock.opennessCombiner`: max openness across both halves.
                if let (
                    megu_client::world::BlockEntityVisualState::Chest { open_count, .. },
                    Some(megu_client::world::BlockEntityVisualState::Chest { open_count: p_open, .. }),
                ) = (&mut visual, live.world.block_entity_visual_state(partner))
                {
                    *open_count = (*open_count).max(p_open);
                }
            }
        }
    }
    let inputs = BerVisualInputs {
        snapshot,
        beacon_yaw_rad: beacon_beam_yaw(live.world.world_age, live.tick_partial()),
        sign_hanging: !wall_sign
            && tracked_be_id_tail(be).is_some_and(|id| id.contains("hanging_sign")),
    };
    let chest_open = matches!(
        &visual,
        megu_client::world::BlockEntityVisualState::Chest { open_count, .. } if *open_count > 0
    );
    let shulker_open = matches!(
        &visual,
        megu_client::world::BlockEntityVisualState::ShulkerBox { open_count, .. } if *open_count > 0
    );
    let mut state = animated_ber_state_oriented(
        visual,
        pos,
        phase,
        &inputs,
        facing,
        chest_double,
        &mut |_pos, target| target,
    )?;
    let partial = live.tick_partial();
    match state {
        VanillaBerExtendedState::Chest { double, facing, chest, .. } => {
            let own = {
                let entry = cache.ber_vanilla_animations.entry(pos).or_default();
                let anim = entry.chest.get_or_insert_with(BerOpenAnimation::default);
                anim.tick(chest_open);
                anim.sample(partial)
            };
            let mut lid_open = own;
            if double {
                if let Some(partner) = partner_pos {
                    let p_open = live
                        .world
                        .block_entity_visual_state(partner)
                        .is_some_and(|v| {
                            matches!(v, megu_client::world::BlockEntityVisualState::Chest { open_count, .. } if open_count > 0)
                        });
                    let partner_sample = {
                        let entry = cache.ber_vanilla_animations.entry(partner).or_default();
                        let anim = entry.chest.get_or_insert_with(BerOpenAnimation::default);
                        anim.tick(p_open);
                        anim.sample(partial)
                    };
                    lid_open = lid_open.max(partner_sample);
                }
            }
            state = VanillaBerExtendedState::Chest { lid_open, double, facing, chest };
        }
        VanillaBerExtendedState::ShulkerBox { facing, dye, .. } => {
            let open_progress = {
                let entry = cache.ber_vanilla_animations.entry(pos).or_default();
                let anim = entry.shulker.get_or_insert_with(BerOpenAnimation::default);
                anim.tick(shulker_open);
                anim.sample(partial)
            };
            state = VanillaBerExtendedState::ShulkerBox { open_progress, facing, dye };
        }
        VanillaBerExtendedState::EnchantingTable { .. } => {
            let delta = enchanting_player_delta(live, pos);
            let frame = {
                let entry = cache.ber_vanilla_animations.entry(pos).or_default();
                let anim = entry
                    .enchanting
                    .get_or_insert_with(|| EnchantingBookState::seeded(pos));
                anim.tick(delta);
                anim.frame_sample(partial)
            };
            state = VanillaBerExtendedState::EnchantingTableBook {
                facing_yaw: 0.0,
                book_yaw_rad: frame.book_yaw_rad,
                time_ticks: frame.time_ticks,
                page_open: frame.open,
                flip_page1: frame.flip_page1,
                flip_page2: frame.flip_page2,
                bob_y: frame.bob_y,
            };
        }
        VanillaBerExtendedState::Banner { wall, facing_yaw, dye, .. }
        | VanillaBerExtendedState::BannerPatterns { wall, facing_yaw, dye, .. } => {
            let sway_rad = banner_sway_rad(pos, live.world.world_age, partial);
            let patterns = match snapshot {
                Some(megu_client::world::BlockEntityVisualSnapshot::Banner { patterns, .. }) => {
                    BannerPatternSet::from_slice(patterns)
                }
                _ => BannerPatternSet::default(),
            };
            state = if patterns.is_empty() {
                VanillaBerExtendedState::Banner { wall, sway_rad, facing_yaw, dye }
            } else {
                VanillaBerExtendedState::BannerPatterns {
                    wall,
                    sway_rad,
                    facing_yaw,
                    dye,
                    patterns,
                }
            };
        }
        VanillaBerExtendedState::SignText {
            wall,
            glowing,
            facing_yaw,
            dye,
            front_lines,
            back_lines,
            ..
        } if inputs.sign_hanging => {
            let attached = sign_state_attached(live, pos);
            state = VanillaBerExtendedState::HangingSign {
                wall,
                attached,
                glowing,
                facing_yaw,
                dye,
                front_lines,
                back_lines,
            };
        }
        _ => {}
    }
    Some(state)
}

fn enchanting_player_delta(live: &LiveSession, pos: [i32; 3]) -> Option<[f64; 2]> {
    let center = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]) + 0.5,
        f64::from(pos[2]) + 0.5,
    ];
    let mut best: Option<(f64, [f64; 2])> = None;
    for (_eid, spec, feet, _tracked) in live.entity_render_entries() {
        if spec.name != "minecraft:player" {
            continue;
        }
        let dx = feet[0] - center[0];
        let dy = feet[1] - center[1];
        let dz = feet[2] - center[2];
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if dist_sq > 9.0 {
            continue;
        }
        if best.is_none_or(|(current, _)| dist_sq < current) {
            best = Some((dist_sq, [dx, dz]));
        }
    }
    best.map(|(_, delta)| delta)
}

fn sign_state_attached(live: &LiveSession, pos: [i32; 3]) -> bool {
    let Some(state_id) = live.world.get_block_state(pos[0], pos[1], pos[2]) else {
        return false;
    };
    let Some(name) = live.world.blocks.state_name(state_id) else {
        return false;
    };
    name.split(',').any(|part| part.contains("attached=true"))
}

#[cfg(test)]
pub(in crate::window) fn animated_ber_state(
    visual: megu_client::world::BlockEntityVisualState,
    pos: [i32; 3],
    phase: f32,
    inputs: &BerVisualInputs<'_>,
    ease: &mut dyn FnMut([i32; 3], f32) -> f32,
) -> Option<VanillaBerExtendedState> {
    animated_ber_state_oriented(visual, pos, phase, inputs, VanillaBerFacing::South, false, ease)
}

pub(in crate::window) fn animated_ber_state_oriented(
    visual: megu_client::world::BlockEntityVisualState,
    pos: [i32; 3],
    phase: f32,
    inputs: &BerVisualInputs<'_>,
    facing: VanillaBerFacing,
    chest_double: bool,
    ease: &mut dyn FnMut([i32; 3], f32) -> f32,
) -> Option<VanillaBerExtendedState> {
    use megu_client::world::{BlockEntityVisualSnapshot as S, BlockEntityVisualState as V};
    Some(match visual {
        V::Chest {
            open_count,
            trapped,
            ender,
        } => VanillaBerExtendedState::Chest {
            lid_open: ease(pos, if open_count > 0 { 1.0 } else { 0.0 }),
            double: !ender && chest_double,
            facing,
            chest: if ender {
                BerChestKind::Ender
            } else if trapped {
                BerChestKind::Trapped
            } else {
                BerChestKind::Normal
            },
        },
        V::ShulkerBox { open_count, color } => {
            let dye = BerDyeColor::ALL[usize::from(color.min(15))];
            VanillaBerExtendedState::ShulkerBox {
                open_progress: ease(pos, (f32::from(open_count) / 100.0).clamp(0.0, 1.0)),
                facing,
                dye,
            }
        }
        V::Bell {
            ring_dir,
            ringing_ticks,
        } => {
            let elapsed = f32::from(50u16.saturating_sub(ringing_ticks));
            let envelope = (f32::from(ringing_ticks) / 50.0).clamp(0.0, 1.0);
            VanillaBerExtendedState::Bell {
                mount: BerBellMount::Floor,
                facing: match ring_dir % 4 {
                    0 => VanillaBerFacing::South,
                    1 => VanillaBerFacing::West,
                    2 => VanillaBerFacing::North,
                    _ => VanillaBerFacing::East,
                },
                swing_rad: (elapsed * 0.24).sin() * envelope * 0.45,
            }
        }
        V::EnchantingTable { book_open } => VanillaBerExtendedState::EnchantingTable {
            facing_yaw: 0.0,
            book_yaw_rad: phase + pos[0] as f32 * 0.17 + pos[2] as f32 * 0.11,
            page_open: ease(pos, if book_open { 1.0 } else { 0.0 }),
        },
        V::Beacon { level, .. } => match inputs.snapshot {
            // `BeaconRenderer.render`: one `BeamSection` per contiguous
            // stained-glass dye run the snapshot walked above the beacon,
            // rotated by the 40-tick `beacon_beam_yaw` clock.
            Some(S::Beacon {
                levels,
                beam_sections,
            }) if *levels > 0 && !beam_sections.is_empty() => {
                let count = beam_sections.len().min(MAX_BEACON_BEAM_SECTIONS);
                let mut sections = [BeamSection::default(); MAX_BEACON_BEAM_SECTIONS];
                for (slot, (height, rgb)) in beam_sections.iter().take(count).enumerate() {
                    sections[slot] = BeamSection::new(*height, *rgb);
                }
                VanillaBerExtendedState::BeaconSections {
                    sections,
                    count: count as u8,
                    beam_yaw: inputs.beacon_yaw_rad,
                }
            }
            _ => VanillaBerExtendedState::Beacon {
                beam_height: level.clamp(0, 4) as f32,
                active: level > 0,
                rgb: [0.35, 0.75, 1.0],
                beam_yaw: phase,
            },
        },
        V::Conduit { active } => VanillaBerExtendedState::Conduit {
            cage_yaw_rad: phase,
            eye_open: if active { 1.0 } else { 0.0 },
        },
        V::TrialSpawner { active, ominous } => VanillaBerExtendedState::TrialSpawner {
            spin_rad: phase * 2.0,
            active,
            ominous,
            mob_scale: if active { 0.8 } else { 0.0 },
        },
        V::Vault { ominous, state } => VanillaBerExtendedState::Vault {
            spin_rad: phase * 1.5,
            active: state != 0,
            ominous,
        },
        // A moving piston's extension is a one-block slide between the two
        // `progress` endpoints; without the block entity's `progress` field on
        // the wire the eased value stands in for the frame-interpolated
        // `dsy.a(partialTick)` the head pose consumes.
        V::Piston { extending, facing } => VanillaBerExtendedState::MovingPistonHead {
            facing: ber_facing_from_direction_id(facing),
            progress: ease(pos, if extending { 1.0 } else { 0.0 }),
            extending,
            short_arm: false,
            sticky: false,
        },
        V::EndPortal => VanillaBerExtendedState::EndPortal,
        V::EndGateway => VanillaBerExtendedState::EndGateway {
            spin_rad: phase,
            active: false,
        },
        // A bed has no animation clock on the wire — only its dye is decoded.
        // The head/foot model split needs the block state's `part` property,
        // which is still the sibling BE-1 row's work, so every bed keeps the
        // foot shape it drew before and rides the dye material slot instead.
        V::Bed { color } => {
            let dye = BerDyeColor::ALL[usize::from(color.min(15))];
            match inputs.snapshot {
                Some(S::Bed {
                    facing: bed_facing,
                    is_head,
                }) => VanillaBerExtendedState::Bed {
                    is_head: *is_head,
                    facing: VanillaBerFacing::from_two_d_data_value(i32::from(*bed_facing)),
                    dye,
                },
                _ => VanillaBerExtendedState::Bed {
                    is_head: false,
                    facing,
                    dye,
                },
            }
        }
        // A campfire's `FACING`/`LIT`/occupied `Items` slots ride the block
        // snapshot; without it the family keeps the block state's `north`
        // default and the decoded cook count.
        V::Campfire { item_count } => match inputs.snapshot {
            Some(S::Campfire {
                facing: fire_facing,
                lit,
                items,
            }) => VanillaBerExtendedState::CampfireFacing {
                lit: *lit,
                item_count: items.iter().flatten().count().min(4) as u8,
                soul: false,
                facing: VanillaBerFacing::from_two_d_data_value(i32::from(*fire_facing)),
            },
            _ => VanillaBerExtendedState::Campfire {
                lit: true,
                item_count: item_count.min(4),
                soul: false,
            },
        },
        // `SignRenderer`/`HangingSignRenderer`: the visual enum carries both
        // text faces and their glow flags; the snapshot adds the dye colour
        // and the block state's orientation.
        V::Sign {
            front_lines,
            back_lines,
            front_glowing,
            back_glowing,
        } => {
            let (wall, facing_yaw, dye) = match inputs.snapshot {
                Some(S::Sign {
                    front_color,
                    facing_or_rotation,
                    wall: sign_wall,
                    ..
                }) => {
                    let yaw = if *sign_wall {
                        VanillaBerFacing::from_two_d_data_value(i32::from(*facing_or_rotation))
                            .yaw_rad()
                    } else {
                        -(*facing_or_rotation as f32 * 22.5).to_radians()
                    };
                    (*sign_wall, yaw, ber_dye_from_name(front_color))
                }
                _ => (false, 0.0, BerDyeColor::Black),
            };
            VanillaBerExtendedState::SignText {
                wall,
                hanging: inputs.sign_hanging,
                glowing: front_glowing || back_glowing,
                facing_yaw,
                dye,
                front_lines: front_lines.iter().filter(|line| !line.is_empty()).count() as u8,
                back_lines: back_lines.iter().filter(|line| !line.is_empty()).count() as u8,
            }
        }
        V::Banner { base_color, .. } => {
            let dye = BerDyeColor::ALL[usize::from(base_color.min(15))];
            let sway_rad = (phase * 0.35).sin() * 0.06;
            match inputs.snapshot {
                Some(S::Banner {
                    rotation,
                    wall: banner_wall,
                    patterns,
                }) => {
                    // Vanilla `BannerRenderer` draws the base quad plus one
                    // tinted layer per `BannerPatternLayer`, in application
                    // order. `VanillaBerExtendedState::Banner` (in
                    // `client-port/src/ber_instancing.rs`) has no layer field,
                    // so those layers cannot reach the mesh from here: count
                    // them instead of swallowing them in a `..`, which keeps the
                    // gap observable rather than silent.
                    note_banner_pattern_layers(patterns.len());
                    VanillaBerExtendedState::Banner {
                        wall: *banner_wall,
                        sway_rad,
                        facing_yaw: if *banner_wall {
                            VanillaBerFacing::from_two_d_data_value(i32::from(*rotation)).yaw_rad()
                        } else {
                            -(*rotation as f32 * 22.5).to_radians()
                        },
                        dye,
                    }
                }
                _ => VanillaBerExtendedState::Banner {
                    wall: false,
                    sway_rad,
                    facing_yaw: 0.0,
                    dye,
                },
            }
        }
        // `LecternRenderer` draws only the book, and only `HAS_BOOK` gates
        // it; the lectern keeps no client-only visual state of its own, so
        // this arm fires on the snapshot alone.
        V::Generic => match inputs.snapshot {
            Some(S::Skull { skull_type, wall, rotation }) => VanillaBerExtendedState::Skull {
                skull: skull_kind_from_type_name(skull_type)?,
                wall: *wall,
                yaw_deg: skull_yaw_deg(*wall, *rotation)?,
                jaw_open: 0.0,
            },
            Some(S::Lectern { has_book, facing }) => VanillaBerExtendedState::Lectern {
                has_book: *has_book,
                facing: VanillaBerFacing::from_two_d_data_value(i32::from(*facing)),
            },
            _ => return None,
        },
    })
}

/// Static family template: `(slot, origin, tint, atlas window, material
/// table index)`.
pub(in crate::window) type StaticBerRef = (usize, [f32; 3], [f32; 3], Option<[f32; 4]>, Option<usize>);

/// Animated instance: `(block pos, tint, atlas window, material table index)`.
pub(in crate::window) type AnimatedBerRef = ([i32; 3], [f32; 3], Option<[f32; 4]>, Option<usize>);

/// Family-level atlas window — the single sheet a BER mesh is drawn with when
/// none of its quads names a material slot (see [`vanilla_ber_material_slots`]
/// for the families that resolve a sheet per part). The window is chosen from
/// the decoded block state, not the family alone: Vanilla takes the bed sheet
/// from the dye and the chest sheet from the chest type.
pub(in crate::window) fn vanilla_ber_appearance_uv(
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    kind: VanillaBerExtendedKind,
    visual: Option<&megu_client::world::BlockEntityVisualState>,
    sign_hanging: bool,
) -> Option<[f32; 4]> {
    use megu_client::world::BlockEntityVisualState as V;
    let appearance = appearance?;
    let (kind_name, variant) = match kind {
        VanillaBerExtendedKind::Chest => (
            match visual {
                Some(V::Chest { ender: true, .. }) => "ender_chest",
                Some(V::Chest { trapped: true, .. }) => "trapped_chest",
                _ => "chest",
            },
            "",
        ),
        VanillaBerExtendedKind::Bed => (
            "bed",
            vanilla_dye_color_name(match visual {
                Some(V::Bed { color }) => *color,
                _ => 14,
            }),
        ),
        VanillaBerExtendedKind::ShulkerBox => (
            "shulker_box",
            match visual {
                Some(V::ShulkerBox { color, .. }) => vanilla_dye_color_name(*color),
                _ => "",
            },
        ),
        VanillaBerExtendedKind::Banner => (
            "banner",
            match visual {
                Some(V::Banner { base_color, .. }) => vanilla_dye_color_name(*base_color),
                _ => "",
            },
        ),
        VanillaBerExtendedKind::Sign => {
            if sign_hanging {
                return appearance
                    .resolve_ber("hanging_sign", "")
                    .or_else(|| appearance.resolve_ber("sign", ""));
            }
            ("sign", "")
        }
        VanillaBerExtendedKind::Bell => ("bell", ""),
        VanillaBerExtendedKind::EnchantingTable | VanillaBerExtendedKind::Lectern => {
            ("enchanting_table", "")
        }
        VanillaBerExtendedKind::Beacon => ("beacon", ""),
        VanillaBerExtendedKind::Conduit => ("conduit", ""),
        VanillaBerExtendedKind::DecoratedPot => ("decorated_pot", ""),
        VanillaBerExtendedKind::EndPortal => ("end_portal", ""),
        VanillaBerExtendedKind::EndGateway => ("end_gateway", ""),
        VanillaBerExtendedKind::Campfire
        | VanillaBerExtendedKind::BrushableSand
        | VanillaBerExtendedKind::BrushableGravel
        | VanillaBerExtendedKind::TrialSpawner
        | VanillaBerExtendedKind::Vault
        | VanillaBerExtendedKind::MovingPiston
        | VanillaBerExtendedKind::Skull
        | VanillaBerExtendedKind::ItemFrame
        | VanillaBerExtendedKind::BrewingStand => return None,
    };
    appearance.resolve_ber(kind_name, variant)
}

/// Deterministic content hash of sign front/back text lines so glyph meshes
/// rebuild when text changes even if the non-empty line count stays constant.
pub(in crate::window) fn sign_text_content_hash(front: &[String; 4], back: &[String; 4]) -> u64 {
    let mut hash = FNV1A64_OFFSET_BASIS;
    for line in front.iter().chain(back.iter()) {
        for &byte in line.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV1A64_PRIME);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// `DyeColor.getTextColor()` (`0xRRGGBB`) from the generated graphics
/// artifact's `dyes.entries[].text` field. The artifact's `text` is `null` for
/// `blue` (`sipush 255` = `#0000FF`) and `black` (`iconst_0`) because the
/// extractor only captured `ldc` constants; those two bytecode literals are
/// supplied here until `tools/vanilla_graphics_facts.py` reads `sipush` /
/// `iconst` into the artifact.
pub(in crate::window) fn ber_dye_text_rgb(color: u8) -> Option<u32> {
    static TABLE: std::sync::OnceLock<Vec<Option<u32>>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut values = vec![None; 16];
        let Some(facts) = visual_facts::active() else {
            return values;
        };
        let Ok(text) = std::fs::read_to_string(&facts.source().path) else {
            return values;
        };
        let Ok(doc) = megu_core::json::parse_json(&text) else {
            return values;
        };
        let Some(entries) = doc
            .get("dyes")
            .and_then(|section| section.get("entries"))
            .and_then(|v| v.as_array())
        else {
            return values;
        };
        for entry in entries {
            let Some(id) = entry.get("id").and_then(|v| v.as_i64()) else {
                continue;
            };
            let Ok(slot) = usize::try_from(id) else {
                continue;
            };
            if slot >= values.len() {
                continue;
            }
            let text = entry.get("text").and_then(|v| v.as_str());
            let rgb = if let Some(hex) = text {
                u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()
            } else {
                match entry.get("name").and_then(|v| v.as_str()) {
                    Some("blue") => Some(0x0000ff),
                    _ => Some(0x000000),
                }
            };
            values[slot] = rgb;
        }
        values
    });
    *table.get(usize::from(color.min(15))).unwrap_or(&None)
}

/// `DyeColor.getTextureDiffuseColors()` from active `visual_facts`, in `0..=1`
/// RGB form. Returns `None` when the facts artifact is unavailable.
pub(in crate::window) fn ber_dye_rgb(color: u8) -> Option<[f32; 3]> {
    let dye = visual_facts::active()?
        .dyes()
        .get(usize::from(color.min(15)))?;
    Some([
        f32::from((dye.srgb >> 16) as u8) / 255.0,
        f32::from((dye.srgb >> 8) as u8) / 255.0,
        f32::from(dye.srgb as u8) / 255.0,
    ])
}

/// Per-quad material slots for all 21/22 non-Beacon extended BER families.
///
/// Material ids and logical part roles come from [`ber_material_slot_specs`]
/// in `client-port/src/ber_instancing.rs`; this function resolves each role to
/// its atlas window and/or albedo tint in the active appearance atlas.
pub(in crate::window) fn vanilla_ber_material_slots(
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    kind: VanillaBerExtendedKind,
    state: VanillaBerExtendedState,
    visual: Option<&megu_client::world::BlockEntityVisualState>,
    sign_hanging: bool,
) -> Option<Vec<crate::renderer::BerMaterialSlot>> {
    use crate::renderer::BerMaterialSlot;
    let specs = ber_material_slot_specs(kind, state);
    if specs.is_empty() {
        return None;
    }
    let base_rect = vanilla_ber_appearance_uv(appearance, kind, visual, sign_hanging);
    let mut slots = Vec::with_capacity(specs.len());
    for spec in specs {
        let (uv_rect, tint) = match spec.role {
            BerMaterialRole::Primary => (base_rect, None),
            BerMaterialRole::DyedPrimary(dye) => match kind {
                VanillaBerExtendedKind::Banner => (base_rect, ber_dye_rgb(dye as u8)),
                _ => (base_rect, None),
            },
            BerMaterialRole::Frame => {
                let tint = match kind {
                    VanillaBerExtendedKind::Bell => Some([0.58, 0.48, 0.38]),
                    VanillaBerExtendedKind::Sign => Some([0.78, 0.75, 0.72]),
                    VanillaBerExtendedKind::TrialSpawner | VanillaBerExtendedKind::Vault => {
                        Some([0.46, 0.52, 0.56])
                    }
                    VanillaBerExtendedKind::MovingPiston => Some([0.55, 0.55, 0.56]),
                    VanillaBerExtendedKind::Skull => Some([0.52, 0.50, 0.48]),
                    VanillaBerExtendedKind::ItemFrame => Some([0.62, 0.44, 0.26]),
                    VanillaBerExtendedKind::BrewingStand => Some([0.48, 0.48, 0.50]),
                    _ => None,
                };
                (base_rect, tint)
            }
            BerMaterialRole::Secondary => {
                let tint = match kind {
                    VanillaBerExtendedKind::ShulkerBox => Some([0.78, 0.78, 0.80]),
                    VanillaBerExtendedKind::Vault => Some([0.34, 0.40, 0.44]),
                    VanillaBerExtendedKind::MovingPiston => Some([0.76, 0.64, 0.46]),
                    VanillaBerExtendedKind::BrushableSand
                    | VanillaBerExtendedKind::BrushableGravel => Some([0.82, 0.78, 0.70]),
                    _ => None,
                };
                (base_rect, tint)
            }
            BerMaterialRole::Accent => {
                let tint = match kind {
                    VanillaBerExtendedKind::ShulkerBox => Some([0.92, 0.88, 0.78]),
                    VanillaBerExtendedKind::Bell => Some([0.45, 0.42, 0.36]),
                    VanillaBerExtendedKind::EnchantingTable => Some([0.96, 0.93, 0.84]),
                    VanillaBerExtendedKind::Lectern => Some([0.68, 0.46, 0.30]),
                    VanillaBerExtendedKind::DecoratedPot => Some([0.88, 0.72, 0.62]),
                    VanillaBerExtendedKind::MovingPiston => Some([0.48, 0.78, 0.36]),
                    VanillaBerExtendedKind::Skull => Some([0.20, 0.20, 0.22]),
                    VanillaBerExtendedKind::BrewingStand => Some([0.82, 0.88, 0.95]),
                    _ => None,
                };
                (base_rect, tint)
            }
            BerMaterialRole::Emissive => {
                let tint = match kind {
                    VanillaBerExtendedKind::TrialSpawner | VanillaBerExtendedKind::Vault => {
                        Some([1.0, 0.62, 0.18])
                    }
                    VanillaBerExtendedKind::ItemFrame => Some([0.55, 0.92, 0.84]),
                    VanillaBerExtendedKind::BrewingStand => Some([1.0, 0.78, 0.22]),
                    _ => None,
                };
                (base_rect, tint)
            }
            BerMaterialRole::OminousEmissive => (base_rect, Some([0.24, 0.88, 0.95])),
            BerMaterialRole::SignText(dye) => (
                appearance.and_then(|atlas| atlas.texture_uv("font/ascii.png")),
                Some(sign_text_render_rgb(
                    dye,
                    ber_dye_text_rgb(dye as u8),
                    false,
                )),
            ),
            BerMaterialRole::SignTextGlow(dye) => (
                appearance.and_then(|atlas| atlas.texture_uv("font/ascii.png")),
                Some(sign_text_render_rgb(
                    dye,
                    ber_dye_text_rgb(dye as u8),
                    true,
                )),
            ),
            BerMaterialRole::ConduitEye { active } => {
                let eye_key = if active {
                    "entity/conduit/open_eye.png"
                } else {
                    "entity/conduit/closed_eye.png"
                };
                let rect = appearance
                    .and_then(|atlas| atlas.texture_uv(eye_key))
                    .or(base_rect);
                let tint = if active {
                    Some([0.75, 0.98, 1.0])
                } else {
                    Some([0.65, 0.72, 0.76])
                };
                (rect, tint)
            }
            BerMaterialRole::ConduitCage => {
                let rect = appearance
                    .and_then(|atlas| atlas.texture_uv("entity/conduit/cage.png"))
                    .or(base_rect);
                (rect, None)
            }
            BerMaterialRole::PotSide => {
                let rect = appearance
                    .and_then(|atlas| atlas.texture_uv("entity/decorated_pot/decorated_pot_side.png"))
                    .or(base_rect);
                (rect, None)
            }
            BerMaterialRole::PotSherd { .. } => {
                let rect = appearance
                    .and_then(|atlas| atlas.texture_uv("entity/decorated_pot/decorated_pot_side.png"))
                    .or(base_rect);
                (rect, Some([0.92, 0.82, 0.74]))
            }
            BerMaterialRole::ItemSlot => (base_rect, Some([0.92, 0.78, 0.56])),
            BerMaterialRole::EndPortal => {
                let rect = appearance
                    .and_then(|atlas| atlas.resolve_ber("end_portal", ""))
                    .or(base_rect);
                (rect, None)
            }
            BerMaterialRole::EndGatewayBeam => {
                let rect = appearance
                    .and_then(|atlas| atlas.resolve_ber("end_gateway", ""))
                    .or(base_rect);
                (rect, Some([0.72, 0.36, 0.88]))
            }
        };
        if uv_rect.is_some() || tint.is_some() {
            slots.push(BerMaterialSlot {
                material: spec.material,
                uv_rect,
                tint,
            });
        }
    }
    (!slots.is_empty()).then_some(slots)
}
