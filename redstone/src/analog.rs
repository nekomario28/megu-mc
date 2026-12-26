// SPDX-License-Identifier: LGPL-3.0-or-later
//! Analog sources, sensors, tripwire/sculk evaluation and the vanilla piston
//! push model.

use crate::block_registry::{block_behaviour_facts, BlockBehaviourFact, BReg};
use crate::engine::{
    RedstoneUpdates, RsTickPriority, RS_SCULK_ACTIVE_TICKS, RS_SCULK_CALIBRATED_ACTIVE_TICKS,
    RS_SCULK_COOLDOWN_TICKS,
};
use crate::types::{
    RedstoneWorld, RsAxis, RsBlock, RsDir, RsPos, RsSculkVibration, RsWireConnection,
};

// These evaluators intentionally take the environmental observations as inputs. The
// world adapter owns storage and event/entity queries; keeping the math here makes
// the 1.21.1 state transitions deterministic and independently testable.

/// `DimensionType.timeOfDay(long)` (`DimensionType.java:168-173`), which is what
/// `LevelTimeAccess.getTimeOfDay(float)` (`LevelTimeAccess.java:13`) returns: the
/// celestial angle in `[0, 1)` with vanilla's cosine easing, ignoring the partial
/// tick.
pub fn rs_time_of_day(day_time: i64) -> f32 {
    let frac = day_time as f64 / 24_000.0 - 0.25;
    let d0 = frac - frac.floor();
    let d1 = 0.5 - (d0 * std::f64::consts::PI).cos() / 2.0;
    ((d0 * 2.0 + d1) / 3.0) as f32
}

/// `Level.updateSkyBrightness` (`Level.java:646-652`), the value
/// `Level.getSkyDarken()` answers: weather dims the sky by `5/16` each and the
/// celestial angle contributes up to 11 levels of darkness. Rain and thunder are
/// read here, never as a post-multiply on the detector's output.
pub fn rs_sky_darken(day_time: i64, raining: bool, thundering: bool) -> i32 {
    let rain_level = if raining { 1.0_f64 } else { 0.0 };
    let thunder_level = if thundering { 1.0_f64 } else { 0.0 };
    let d0 = 1.0 - rain_level * 5.0 / 16.0;
    let d1 = 1.0 - thunder_level * 5.0 / 16.0;
    let sun = f64::from((rs_time_of_day(day_time) * std::f32::consts::TAU).cos());
    let d2 = 0.5 + 2.0 * sun.clamp(-0.25, 0.25);
    ((1.0 - d2 * d0 * d1) * 11.0) as i32
}

/// `DaylightDetectorBlock.updateSignalStrength (DaylightDetectorBlock.java:65-83)`:
/// `i = getBrightness(SKY, pos) - getSkyDarken()`; an inverted detector subtracts
/// that from 15 and skips the sun term, otherwise a positive reading is scaled by
/// `cos` of the time of day eased one step (`+0.2`) towards the sun; then
/// `Mth.clamp(i, 0, 15)`.
pub fn rs_daylight_detector_signal(
    sky_light: u8,
    day_time: i64,
    raining: bool,
    thundering: bool,
    inverted: bool,
) -> u8 {
    let mut signal = i32::from(sky_light) - rs_sky_darken(day_time, raining, thundering);
    if inverted {
        signal = 15 - signal;
    } else if signal > 0 {
        // `Level.getSunAngle(1.0F)` (`dcw.a(F)F`) is `getTimeOfDay(1.0F) * TAU`
        // in `[0, 2π)`, not the `[0, 1)` celestial fraction.
        let sun_angle = rs_time_of_day(day_time) * std::f32::consts::TAU;
        // `f1 = f < PI ? 0 : TAU; f += (f1 - f) * 0.2f`.
        let target = if sun_angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        let eased = sun_angle + (target - sun_angle) * 0.2;
        // `Math.round(i * Mth.cos(f))` is `floor(x + 0.5)`.
        signal = (signal as f32 * eased.cos() + 0.5).floor() as i32;
    }
    signal.clamp(0, 15) as u8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsTripwireCell {
    Wire {
        powered: bool,
        disarmed: bool,
        entity_intersects: bool,
    },
    Hook {
        facing: RsDir,
        attached: bool,
    },
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsTripwireWireResult {
    pub attached: bool,
    // The entity-driven powered flag the cell's own tick would write, not the
    // stored one it read; writing it back keeps `powered` from latching.
    pub powered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RsTripwireResult {
    pub attached: bool,
    pub powered: bool,
    pub wire_count: u8,
    pub wires: Vec<RsTripwireWireResult>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RsAabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// One entity the block-contact queries see: its bounding box plus
/// `Entity.noPhysics` (`bsr.ag`). `TripWireBlock` is powered from
/// `Block.entityInside`, which only runs from `Entity.move` — and `move`
/// answers a no-physics entity before collision, so a spectator standing in a
/// wire cell never trips it. Carrying the flag here is what stops a caller from
/// having to remember to filter spectators out of the entity list.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RsContactEntity {
    pub aabb: RsAabb,
    pub no_physics: bool,
}

#[cfg(test)]
impl RsContactEntity {
    /// An entity that can physically touch blocks — a mob or a non-spectator
    /// player.
    pub fn physical(aabb: RsAabb) -> Self {
        Self {
            aabb,
            no_physics: false,
        }
    }

    /// A spectator: `Entity.noPhysics` is set while `isSpectator()`.
    pub fn spectator(aabb: RsAabb) -> Self {
        Self {
            aabb,
            no_physics: true,
        }
    }
}

#[cfg(test)]
pub fn rs_tripwire_entity_intersects(wire: RsAabb, entities: &[RsContactEntity]) -> bool {
    entities
        .iter()
        .filter(|entity| !entity.no_physics)
        .any(|entity| {
            let entity = &entity.aabb;
            (0..3)
                .all(|axis| wire.min[axis] < entity.max[axis] && wire.max[axis] > entity.min[axis])
        })
}

/// One `RsTripwireResult` literal; `wire_count` always mirrors `wires.len()`.
pub fn rs_tripwire_result(
    attached: bool,
    powered: bool,
    wires: Vec<RsTripwireWireResult>,
) -> RsTripwireResult {
    RsTripwireResult {
        attached,
        powered,
        wire_count: wires.len() as u8,
        wires,
    }
}

/// `cells` starts immediately beyond the near hook and advances along its facing.
/// At most 40 wire blocks may occur before the opposing hook. Each wire input carries
/// the result of the entity AABB intersection check for that wire.
pub fn rs_tripwire_line(facing: RsDir, cells: &[RsTripwireCell]) -> RsTripwireResult {
    let mut wire_states = Vec::new();
    let mut powered = false;
    for cell in cells.iter().take(41) {
        match *cell {
            RsTripwireCell::Wire {
                powered: wire_powered,
                disarmed,
                entity_intersects,
            } if wire_states.len() < 40 => {
                powered |= wire_powered || (entity_intersects && !disarmed);
                wire_states.push(RsTripwireWireResult {
                    attached: false,
                    powered: entity_intersects && !disarmed,
                });
            }
            RsTripwireCell::Hook {
                facing: other_facing,
                attached,
            } => {
                let connected =
                    other_facing == facing.opposite() && attached && !wire_states.is_empty();
                for wire in &mut wire_states {
                    wire.attached = connected;
                }
                return rs_tripwire_result(connected, connected && powered, wire_states);
            }
            _ => return rs_tripwire_result(false, false, wire_states),
        }
    }
    rs_tripwire_result(false, false, wire_states)
}

/// `VibrationSystem.getGameEventFrequency` answers the sculk vibration
/// frequency for a `GameEvent` name. The 55-row map is
/// `VIBRATION_FREQUENCY_FOR_EVENT` extracted into
/// `assets/sound_facts_1211.json` — the hand table this replaced had 28 of
/// its 35 values wrong against the pinned jar and knew none of the
/// `resonate_*`, `note_block_play`, `prime_fuse`, `shear`,
/// `entity_interact`, `elytra_glide`, `entity_mount`/`dismount` or
/// `entity_action`/`instrument_play` events the artifact carries.
/// `None` means the artifact is unloaded or the event vibrates at the
/// map's default frequency 0 ("no vibration").
pub fn rs_sculk_frequency(event: &str) -> Option<u8> {
    crate::game_event_vibration_frequency(event)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsSculkPhase {
    Inactive,
    Active,
    Cooldown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsSculkEvaluation {
    pub phase: RsSculkPhase,
    pub power: u8,
}

/// `VibrationSystem.getRedstoneStrengthForDistance (VibrationSystem.java:151-152)`:
/// `Math.max(1, 15 - Mth.floor(distance * (15.0 / range)))`. The `max(1, ...)`
/// is load-bearing — an in-range vibration at the range boundary reads 1, not 0,
/// so the sensor still activates at maximum range.
pub fn rs_sculk_redstone_strength(distance: f64, range: u8) -> u8 {
    if range == 0 {
        return 0;
    }
    let strength = 15.0 - (distance * (15.0 / f64::from(range))).floor();
    strength.clamp(1.0, 15.0) as u8
}

/// `SculkSensorBlock.getActiveTicks (SculkSensorBlock.java:223)` and
/// `CalibratedSculkSensorBlock.getActiveTicks (CalibratedSculkSensorBlock.java:85)`.
pub fn rs_sculk_active_ticks(calibrated: bool) -> u64 {
    if calibrated {
        RS_SCULK_CALIBRATED_ACTIVE_TICKS
    } else {
        RS_SCULK_ACTIVE_TICKS
    }
}

/// Compute event power and the elapsed-tick phase for one heard vibration.
/// The sensor's own tuning (`range`, the calibration filter, the elapsed ticks)
/// stays separate from the [`RsSculkVibration`] the host delivered, which owns
/// the event, its distance and the emitter's physics verdict.
pub fn rs_sculk_sensor_evaluate(
    vibration: &RsSculkVibration,
    range: u8,
    calibrated_frequency: Option<u8>,
    calibrated: bool,
    elapsed_ticks: Option<u8>,
) -> RsSculkEvaluation {
    let frequency = rs_sculk_frequency(&vibration.event).unwrap_or(0);
    // A no-physics source produces no game event at all: `Entity.move` returns
    // before the block interaction that submits one, so the sensor stays
    // inactive and unpowered for a spectator's step.
    let in_range = !vibration.emitter_no_physics
        && !vibration.wool_occluded
        && range > 0
        && vibration.distance <= f64::from(range);
    // `CalibratedSculkSensorBlockEntity$VibrationUser.canReceiveVibration`
    // (`dqm$a.a`): `if (i != 0 && getGameEventFrequency(event) != i) return false;`
    // — an unpowered (`i == 0` / `None`) calibrated sensor accepts all frequencies.
    let matches_calibration = !calibrated
        || calibrated_frequency.is_none_or(|filter| filter == 0 || filter == frequency);
    let power = if in_range && matches_calibration && frequency > 0 {
        rs_sculk_redstone_strength(vibration.distance, range)
    } else {
        0
    };
    let active_ticks = rs_sculk_active_ticks(calibrated);
    let phase = if vibration.emitter_no_physics {
        RsSculkPhase::Inactive
    } else {
        match elapsed_ticks {
            Some(ticks) if u64::from(ticks) < active_ticks => RsSculkPhase::Active,
            Some(ticks) if u64::from(ticks) < active_ticks + RS_SCULK_COOLDOWN_TICKS => {
                RsSculkPhase::Cooldown
            }
            _ => RsSculkPhase::Inactive,
        }
    };
    RsSculkEvaluation {
        phase,
        power: if phase == RsSculkPhase::Active {
            power
        } else {
            0
        },
    }
}

pub fn rs_signal_source(
    world: &impl RedstoneWorld,
    pos: RsPos,
    toward: RsDir,
    include_wire: bool,
) -> RsBlock {
    match world.redstone_block(pos) {
        RsBlock::Wire(_) if !include_wire => RsBlock::Air,
        // Vanilla samples current geometry for horizontal dust output.
        RsBlock::Wire(wire) if wire.power != 0 && toward.horizontal_index().is_some() => {
            RsBlock::Wire(wire.with_connections(world, pos))
        }
        block => block,
    }
}

// Signal directions point from the emitting block toward the receiver.
pub fn rs_signal_from(world: &impl RedstoneWorld, pos: RsPos, toward: RsDir, include_wire: bool) -> u8 {
    let weak = rs_signal_source(world, pos, toward, include_wire).weak_signal(toward);
    if weak == 15 || !world.is_redstone_conductor(pos) {
        return weak;
    }

    // A conductor receives strong power from one neighboring source and emits
    // an effective signal. The lookup never walks through a second conductor.
    let mut signal = weak;
    for dir in RsDir::ALL {
        let toward = dir.opposite();
        let source = rs_signal_source(world, pos.relative(dir), toward, include_wire);
        signal = signal.max(source.direct_signal(toward));
        if signal == 15 {
            break;
        }
    }
    signal
}

pub fn rs_neighbor_signal(world: &impl RedstoneWorld, pos: RsPos, include_wire: bool) -> u8 {
    RsDir::ALL
        .into_iter()
        .map(|dir| rs_signal_from(world, pos.relative(dir), dir.opposite(), include_wire))
        .max()
        .unwrap_or(0)
}

/// `RedStoneWireBlock.shouldConnectTo (RedStoneWireBlock.java:413-426)`.
///
/// The two overloads are one predicate: the direction-less form (`:409`)
/// passes a null direction, which the last arm rejects — so with no direction
/// **only dust** connects, never an arbitrary signal source. The step-up and
/// step-down probes below are that null-direction form; the side probe passes
/// the direction it faces and therefore also accepts every `isSignalSource()`
/// block (plates, rails, rods, sensors, daylight detectors, tripwire hooks...).
pub fn rs_should_connect_to(block: RsBlock, toward: Option<RsDir>) -> bool {
    match block {
        RsBlock::Wire(_) => true,
        RsBlock::Repeater(repeater) => toward
            .is_some_and(|dir| repeater.facing == dir || repeater.facing == dir.opposite()),
        RsBlock::Observer { facing, .. } => toward == Some(facing),
        _ => toward.is_some() && block.is_signal_source(),
    }
}

pub fn rs_wire_connection(world: &impl RedstoneWorld, pos: RsPos, dir: RsDir) -> RsWireConnection {
    let side = pos.relative(dir);
    let block = world.redstone_block(side);
    // `hasSignal` is `getMissingConnections`' `!isRedstoneConductor(above)`;
    // the step-up branch then needs a trapdoor or `canSurviveOn` support and a
    // connectable cell above.
    if !world.is_redstone_conductor(pos.above())
        && world.allows_wire_step_up(side)
        && rs_should_connect_to(world.redstone_block(side.above()), None)
    {
        return if world.is_face_sturdy(side, dir.opposite()) {
            RsWireConnection::Up
        } else {
            RsWireConnection::Side
        };
    }

    if rs_should_connect_to(block, Some(dir))
        || (!world.is_redstone_conductor(side)
            && rs_should_connect_to(world.redstone_block(side.relative(RsDir::Down)), None))
    {
        RsWireConnection::Side
    } else {
        RsWireConnection::None
    }
}

pub fn rs_wire_inputs(world: &impl RedstoneWorld, pos: RsPos) -> impl Iterator<Item = RsPos> + '_ {
    let can_step_up = !world.is_redstone_conductor(pos.above());
    RsDir::HORIZONTAL.into_iter().flat_map(move |dir| {
        let side = pos.relative(dir);
        let stepped = if world.is_redstone_conductor(side) {
            can_step_up.then(|| side.above())
        } else {
            Some(side.relative(RsDir::Down))
        };
        [Some(side), stepped].into_iter().flatten()
    })
}

pub fn rs_diode_rear_input(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> u8 {
    let rear = pos.relative(facing.opposite());
    let signal = rs_signal_from(world, rear, facing, true);
    match world.redstone_block(rear) {
        RsBlock::Wire(wire) => signal.max(wire.power),
        _ => signal,
    }
}

pub fn rs_side_input(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir, diodes_only: bool) -> u8 {
    [facing.left(), facing.right()]
        .into_iter()
        .map(|dir| {
            let block = world.redstone_block(pos.relative(dir));
            let toward = dir.opposite();
            if diodes_only {
                return if block.diode_facing().is_some() {
                    block.direct_signal(toward)
                } else {
                    0
                };
            }
            match block {
                RsBlock::Wire(wire) => wire.power,
                RsBlock::RedstoneBlock => 15,
                _ => block.direct_signal(toward),
            }
        })
        .max()
        .unwrap_or(0)
}

pub fn container_analog_output_signal(slots: &[(u32, u32)], num_slots: usize) -> u8 {
    if num_slots == 0 {
        return 0;
    }
    let fullness: f32 = slots
        .iter()
        .take(num_slots)
        .filter(|&&(count, max_stack)| count != 0 && max_stack != 0)
        .map(|&(count, max_stack)| count as f32 / max_stack as f32)
        .sum();
    if fullness == 0.0 {
        return 0;
    }
    (1.0 + (14.0 * (fullness / num_slots as f32)).floor()).min(15.0) as u8
}

// ---------- Vanilla 1.21.1 analog comparator outputs ----------

/// A block family's analog output inputs. `getAnalogOutputSignal` lives on the
/// block (or its block entity) in vanilla; these are the exact per-family
/// formulas from the 1.21.1 server classes. Block-entity families with no
/// live record are constructed with their vanilla empty-source reading by
/// `RedstoneWorldAdapter::registry_analog_signal`; test hosts feed the rest.
#[derive(Clone, Debug)]
pub enum RsAnalogSource {
    /// (item count, per-slot max stack) per occupied container slot; the
    /// vanilla formula divides each by `min(item_max, container_max)`.
    Container { slots: Vec<(u32, u32)>, num_slots: usize },
    /// `LayeredCauldronBlock`: water and powder snow read LEVEL directly.
    LayeredCauldron { level: u8 },
    /// `LavaCauldronBlock` is a constant 3.
    LavaCauldron,
    /// `ComposterBlock` reads LEVEL (0..=8) directly.
    Composter { level: u8 },
    /// `CakeBlock.getOutputSignal`: `(7 - bites) * 2`.
    Cake { bites: u8 },
    /// `LecternBlockEntity.getRedstoneSignal`:
    /// `floor(page/(pageCount-1) * 14) + 1`, or 15 for a one-page book; no
    /// book means no comparator source at all.
    Lectern { has_book: bool, page: u16, page_count: u16 },
    /// `EndPortalFrameBlock`: 15 while HAS_EYE.
    EndPortalFrame { eye: bool },
    /// `RespawnAnchorBlock.getScaledAnalogOutput`:
    /// `floor((charges - min) / (max - min) * 15)`.
    RespawnAnchor { charges: u8 },
    /// `DecoratedPotBlock` defers to the one-slot container formula.
    DecoratedPot { count: u32, max_stack: u32 },
    /// `ChiseledBookShelfBlock`: `lastInteractedSlot + 1`, 0 with no last slot.
    ChiseledBookshelf { last_slot: Option<u8> },
    /// `BeehiveBlock` reads HONEY_LEVEL (0..=5) directly.
    Beehive { honey_level: u8 },
    /// `JukeboxBlockEntity`: the loaded record's jukebox_song
    /// `comparator_output`, or 0 when empty.
    Jukebox { song_output: Option<u8> },
    /// `CommandBlock`: the command chain's success count.
    CommandBlock { success_count: i32 },
    /// `CopperBulbBlock.getAnalogOutputSignal`: 15 while LIT, else 0.
    CopperBulb { lit: bool },
    /// `DetectorRailBlock.getAnalogOutputSignal`: container or command-block
    /// minecart analog readout (0..=15) when powered.
    DetectorRail { cart_signal: u8 },
    /// `SculkSensorBlock.getAnalogOutputSignal`: last vibration frequency
    /// (1..=15) while `sculk_sensor_phase=active`, else 0.
    SculkSensor { frequency: u8 },
    /// `CrafterBlock.getAnalogOutputSignal`: count of occupied or disabled
    /// crafting slots (0..=9).
    Crafter { signal: u8 },
    /// `ItemFrame.getAnalogOutput`: 0 when empty, else `rotation % 8 + 1`.
    ItemFrame { rotation: Option<u8> },
}

pub fn rs_comparator_signal(source: &RsAnalogSource) -> u8 {
    match source {
        RsAnalogSource::Container { slots, num_slots } => {
            container_analog_output_signal(slots, *num_slots)
        }
        RsAnalogSource::LayeredCauldron { level } => (*level).min(3),
        RsAnalogSource::LavaCauldron => 3,
        RsAnalogSource::Composter { level } => (*level).min(8),
        RsAnalogSource::Cake { bites } => 7u8.saturating_sub((*bites).min(6)) * 2,
        RsAnalogSource::Lectern {
            has_book,
            page,
            page_count,
        } => {
            if !*has_book {
                return 0;
            }
            let ratio = if *page_count > 1 {
                (*page).min(*page_count - 1) as f32 / (*page_count - 1) as f32
            } else {
                1.0
            };
            ((ratio * 14.0).floor() as u8 + 1).min(15)
        }
        RsAnalogSource::EndPortalFrame { eye } => u8::from(*eye) * 15,
        RsAnalogSource::RespawnAnchor { charges } => {
            ((*charges).min(4) as f32 / 4.0 * 15.0).floor() as u8
        }
        RsAnalogSource::DecoratedPot { count, max_stack } => {
            container_analog_output_signal(&[(*count, *max_stack)], 1)
        }
        RsAnalogSource::ChiseledBookshelf { last_slot } => {
            last_slot.map_or(0, |slot| slot.min(5) + 1)
        }
        RsAnalogSource::Beehive { honey_level } => (*honey_level).min(5),
        RsAnalogSource::Jukebox { song_output } => song_output.unwrap_or(0).min(15),
        RsAnalogSource::CommandBlock { success_count } => {
            (*success_count).clamp(0, 15) as u8
        }
        RsAnalogSource::CopperBulb { lit } => u8::from(*lit) * 15,
        RsAnalogSource::DetectorRail { cart_signal } => (*cart_signal).min(15),
        RsAnalogSource::SculkSensor { frequency } => (*frequency).min(15),
        RsAnalogSource::Crafter { signal } => (*signal).min(9),
        RsAnalogSource::ItemFrame { rotation } => rotation.map_or(0, |r| r.rem_euclid(8) + 1),
    }
}

/// Vanilla 1.21.1 jukebox_song `comparator_output` values (the record item's
/// registry entry), by disc item name.
#[cfg(test)]
pub fn rs_jukebox_song_output(disc: &str) -> Option<u8> {
    Some(match disc {
        "music_disc_13" => 1,
        "music_disc_cat" => 2,
        "music_disc_blocks" => 3,
        "music_disc_chirp" => 4,
        "music_disc_far" => 5,
        "music_disc_mall" => 6,
        "music_disc_mellohi" => 7,
        "music_disc_stal" => 8,
        "music_disc_strad" => 9,
        "music_disc_ward" => 10,
        "music_disc_11" | "music_disc_creator_music_box" => 11,
        "music_disc_wait" | "music_disc_creator" => 12,
        "music_disc_pigstep" | "music_disc_precipice" => 13,
        "music_disc_otherside" | "music_disc_relic" => 14,
        "music_disc_5" => 15,
        _ => return None,
    })
}

// ---------- Vanilla 1.21.1 target block (dog) ----------

pub const RS_TARGET_PROJECTILE_PULSE_TICKS: u64 = 20;
pub const RS_TARGET_PULSE_TICKS: u64 = 8;

/// `TargetBlock.getSignal` (dog): the radial hit strength in the plane
/// perpendicular to the hit face — `max(1, ceil(15 * (0.5 - d) / 0.5))` where
/// `d` is the larger of the two perpendicular |frac(coord) - 0.5| offsets.
/// Arrows and other projectiles get the same signal; the projectile flag only
/// sets the longer power-off schedule.
pub fn rs_target_block_signal(hit: [f64; 3], face_axis: RsAxis) -> u8 {
    let frac = |v: f64| (v - v.floor()).abs();
    let dx = (frac(hit[0]) - 0.5).abs();
    let dy = (frac(hit[1]) - 0.5).abs();
    let dz = (frac(hit[2]) - 0.5).abs();
    let d = match face_axis {
        RsAxis::X => dy.max(dz),
        RsAxis::Y => dx.max(dz),
        RsAxis::Z => dx.max(dy),
    };
    let t = ((0.5 - d) / 0.5).clamp(0.0, 1.0);
    ((15.0 * t).ceil() as u8).max(1)
}

/// The power-off delay `TargetBlock` schedules: 20 game ticks for arrows
/// (`instanceof AbstractArrow`), 8 for every other projectile.
pub fn rs_target_pulse_ticks(arrow: bool) -> u64 {
    if arrow {
        RS_TARGET_PROJECTILE_PULSE_TICKS
    } else {
        RS_TARGET_PULSE_TICKS
    }
}

/// Vanilla `TargetBlock.onProjectileHit`: the radial hit strength is stored on
/// the block and the power-off tick is queued through the same scheduler every
/// other device uses. `rs_run_tick` clears the stored power when it fires.
pub fn rs_target_projectile_hit(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    hit: [f64; 3],
    face_axis: RsAxis,
    arrow: bool,
) {
    if !matches!(world.redstone_block(pos), RsBlock::Target { .. }) {
        return;
    }
    let power = rs_target_block_signal(hit, face_axis);
    world.set_component(pos, RsBlock::Target { power });
    world.schedule(
        pos,
        rs_target_pulse_ticks(arrow),
        RsTickPriority::Normal,
    );
}

// ---------- Vanilla 1.21.1 piston push model (dsv/dsz) ----------

/// `PistonBaseBlock#MAX_PUSH` / `PistonStructureResolver#a`.
pub const RS_PISTON_MAX_PUSH: usize = 12;

/// `PushReaction` (epj) as it affects `isPushable`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RsPushReaction {
    #[default]
    Normal,
    /// Breaks instead of moving when *pushed* (torches, flowers, crops, snow).
    Destroy,
    /// Never movable (moving_piston, spawners via BLOCK, ...).
    Block,
    /// Only pushable in the piston's facing direction (glazed terracotta).
    PushOnly,
}

/// Slime/honey glue families (`isStickyBlock`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RsSticky {
    #[default]
    None,
    Slime,
    Honey,
}

impl RsSticky {
    pub fn sticks(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Everything `isPushable` (dsv.a) reads off a block state.
#[derive(Clone, Copy, Debug, Default)]
pub struct RsPushBlock {
    pub air: bool,
    /// The hard-coded list: obsidian, crying_obsidian, respawn_anchor,
    /// reinforced_deepslate.
    pub immovable: bool,
    /// `destroySpeed == -1`: bedrock, barrier, end_portal_frame, command
    /// blocks, spawners, structure blocks, portals/gateways.
    pub unbreakable: bool,
    /// A piston or sticky_piston body (retracted bases are pushable, extended
    /// ones are not and skip the breakability/reaction checks).
    pub piston_base: bool,
    pub extended: bool,
    /// `hasBlockEntity`: chests, furnaces, signs and every other BE block.
    pub block_entity: bool,
    pub reaction: RsPushReaction,
    pub sticky: RsSticky,
}

/// `PistonBaseBlock.isPushable` minus the world-border checks, which the
/// resolver applies separately via `rs_piston_is_pushable_at`.
pub fn rs_piston_is_pushable(
    block: &RsPushBlock,
    allow_destroy: bool,
    same_direction: bool,
) -> bool {
    if block.air {
        return true;
    }
    if block.immovable {
        return false;
    }
    if block.piston_base {
        if block.extended {
            return false;
        }
    } else {
        if block.unbreakable {
            return false;
        }
        match block.reaction {
            RsPushReaction::Block => return false,
            RsPushReaction::Destroy => return allow_destroy,
            RsPushReaction::PushOnly => return same_direction,
            RsPushReaction::Normal => {}
        }
    }
    !block.block_entity
}

/// `PistonStructureResolver.canStickToEachOther` (dsz.a(dtc,dtc)): slime and
/// honey never stick to each other; otherwise the pair sticks when either side
/// is sticky — a sticky block also drags plain pushable neighbours.
pub fn rs_piston_can_stick(front: RsSticky, back: RsSticky) -> bool {
    let slime_honey_clash = matches!(
        (front, back),
        (RsSticky::Slime, RsSticky::Honey) | (RsSticky::Honey, RsSticky::Slime)
    );
    !slime_honey_clash && (front.sticks() || back.sticks())
}

/// The block-storage half of `PistonStructureResolver`: a position lookup plus
/// the vanilla `isPushable` world bounds (build height, world border).
pub trait RsPistonWorld {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock;
    fn in_world_border(&self, _pos: RsPos) -> bool {
        true
    }
    /// (min_y, max_y) build range, like `level.getMinBuildHeight() /
    /// getMaxBuildHeight()`.
    fn build_height(&self) -> (i32, i32) {
        (i32::MIN / 2, i32::MAX / 2)
    }
}

/// The world-border half of `PistonBaseBlock.isPushable`: out-of-bounds and
/// build-edge moves are refused before the block itself is examined.
pub fn rs_piston_is_pushable_at(
    world: &impl RsPistonWorld,
    pos: RsPos,
    move_dir: RsDir,
    allow_destroy: bool,
    piston_facing: RsDir,
) -> bool {
    let (min_y, max_y) = world.build_height();
    if pos.1 < min_y || pos.1 > max_y - 1 || !world.in_world_border(pos) {
        return false;
    }
    let block = world.piston_block(pos);
    if block.air {
        return true;
    }
    if block.immovable {
        return false;
    }
    if move_dir == RsDir::Down && pos.1 == min_y {
        return false;
    }
    if move_dir == RsDir::Up && pos.1 == max_y - 1 {
        return false;
    }
    rs_piston_is_pushable(&block, allow_destroy, move_dir == piston_facing)
}

/// The resolver outcome: every cell the piston actually moves plus the cells
/// whose `DESTROY` reaction ends a push line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RsPistonPlan {
    pub to_move: Vec<RsPos>,
    pub to_destroy: Vec<RsPos>,
}

/// `PistonBaseBlock.moveBlocks` vacates the `piston_head` cell before a
/// retraction resolves, so vanilla's resolver reads air there. Registry
/// worlds keep the head state until the plan applies; this view presents the
/// same post-clear world. Extension needs no mask — the head cell holds the
/// first pushed block, not a head.
pub struct RsRetractHeadView<'w, W: RsPistonWorld> {
    pub inner: &'w W,
    pub head: RsPos,
}

impl<W: RsPistonWorld> RsPistonWorld for RsRetractHeadView<'_, W> {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock {
        if pos == self.head {
            RsPushBlock {
                air: true,
                ..Default::default()
            }
        } else {
            self.inner.piston_block(pos)
        }
    }

    fn in_world_border(&self, pos: RsPos) -> bool {
        self.inner.in_world_border(pos)
    }

    fn build_height(&self) -> (i32, i32) {
        self.inner.build_height()
    }
}

/// Faithful port of `PistonStructureResolver` (dsz): extension walks forward
/// from the piston face, retraction starts two cells out and pulls. `None`
/// means vanilla `resolve()` returned false — nothing moves.
pub fn rs_piston_resolve(
    world: &impl RsPistonWorld,
    piston_pos: RsPos,
    piston_facing: RsDir,
    extending: bool,
) -> Option<RsPistonPlan> {
    if extending {
        rs_piston_resolve_inner(world, piston_pos, piston_facing, true)
    } else {
        // `moveBlocks` clears the head cell before a retraction resolves.
        let view = RsRetractHeadView {
            inner: world,
            head: piston_pos.relative(piston_facing),
        };
        rs_piston_resolve_inner(&view, piston_pos, piston_facing, false)
    }
}

pub fn rs_piston_resolve_inner(
    world: &impl RsPistonWorld,
    piston_pos: RsPos,
    piston_facing: RsDir,
    extending: bool,
) -> Option<RsPistonPlan> {
    let (push_dir, start) = if extending {
        (piston_facing, piston_pos.relative(piston_facing))
    } else {
        (piston_facing.opposite(), piston_pos.steps(piston_facing, 2))
    };
    let mut resolver = RsPistonResolver {
        world,
        piston_pos,
        push_dir,
        to_move: Vec::new(),
        to_destroy: Vec::new(),
    };
    let head = world.piston_block(start);
    if !rs_piston_is_pushable_at(world, start, push_dir, false, piston_facing) {
        return if extending && head.reaction == RsPushReaction::Destroy {
            Some(RsPistonPlan {
                to_destroy: vec![start],
                ..Default::default()
            })
        } else {
            None
        };
    }
    if !resolver.add_block_line(start, push_dir) {
        return None;
    }
    let mut index = 0;
    while index < resolver.to_move.len() {
        let pos = resolver.to_move[index];
        let block = world.piston_block(pos);
        if block.sticky.sticks() && !resolver.add_branching_blocks(pos) {
            return None;
        }
        index += 1;
    }
    Some(RsPistonPlan {
        to_move: resolver.to_move,
        to_destroy: resolver.to_destroy,
    })
}

pub struct RsPistonResolver<'w, W: RsPistonWorld> {
    pub world: &'w W,
    pub piston_pos: RsPos,
    pub push_dir: RsDir,
    pub to_move: Vec<RsPos>,
    pub to_destroy: Vec<RsPos>,
}

impl<W: RsPistonWorld> RsPistonResolver<'_, W> {
    /// `addBlockLine`: walk the line from `pos` along `push_dir`, pulling a
    /// sticky chain behind the anchor first, then walking forward until air,
    /// a DESTROY block, an immovable block, or the 12-block cap.
    pub fn add_block_line(&mut self, pos: RsPos, dir: RsDir) -> bool {
        let mut state = self.world.piston_block(pos);
        if state.air
            || !rs_piston_is_pushable_at(self.world, pos, self.push_dir, false, dir)
            || pos == self.piston_pos
            || self.to_move.contains(&pos)
        {
            return true;
        }

        let mut back_count = 1usize;
        if back_count + self.to_move.len() > RS_PISTON_MAX_PUSH {
            return false;
        }
        while state.sticky.sticks() {
            let back = pos.steps(self.push_dir.opposite(), back_count as i32);
            let prev = state;
            state = self.world.piston_block(back);
            if state.air
                || !rs_piston_can_stick(prev.sticky, state.sticky)
                || !rs_piston_is_pushable_at(
                    self.world,
                    back,
                    self.push_dir,
                    false,
                    self.push_dir.opposite(),
                )
                || back == self.piston_pos
            {
                break;
            }
            back_count += 1;
            if back_count + self.to_move.len() > RS_PISTON_MAX_PUSH {
                return false;
            }
        }

        let push_dir = self.push_dir;
        self.to_move.extend(
            (0..back_count)
                .rev()
                .map(|step| pos.steps(push_dir.opposite(), step as i32)),
        );
        let mut added = back_count;

        let mut ahead = 1i32;
        loop {
            let front = pos.steps(self.push_dir, ahead);
            if let Some(collision) = self.to_move.iter().position(|&p| p == front) {
                reorder_list_at_collision(&mut self.to_move, added, collision);
                for index in 0..=collision + added {
                    let cell = self.to_move[index];
                    let block = self.world.piston_block(cell);
                    if block.sticky.sticks() && !self.add_branching_blocks(cell) {
                        return false;
                    }
                }
                return true;
            }
            state = self.world.piston_block(front);
            if state.air {
                return true;
            }
            if !rs_piston_is_pushable_at(self.world, front, self.push_dir, true, self.push_dir)
                || front == self.piston_pos
            {
                return false;
            }
            if state.reaction == RsPushReaction::Destroy {
                self.to_destroy.push(front);
                return true;
            }
            if self.to_move.len() >= RS_PISTON_MAX_PUSH {
                return false;
            }
            self.to_move.push(front);
            added += 1;
            ahead += 1;
        }
    }

    /// `addBranchingBlocks`: sticky cells pull perpendicular neighbours that
    /// `canStickToEachOther` matches; each pulled neighbour resolves its own
    /// line along that branch direction.
    pub fn add_branching_blocks(&mut self, pos: RsPos) -> bool {
        let state = self.world.piston_block(pos);
        let push_axis = self.push_dir.axis();
        for dir in RsDir::ALL {
            if dir.axis() == push_axis {
                continue;
            }
            let neighbour = pos.relative(dir);
            let neighbour_state = self.world.piston_block(neighbour);
            if rs_piston_can_stick(neighbour_state.sticky, state.sticky)
                && !self.add_block_line(neighbour, dir)
            {
                return false;
            }
        }
        true
    }
}

/// `reorderListAtCollision` (dsz.a(int,int)): vanilla rebuilds `toPush` as
/// `[0..collision)` + the last `added` entries (this call's new segment) +
/// `[collision..size-added)` — on the tail slice that is a right rotation.
pub fn reorder_list_at_collision(to_move: &mut [RsPos], added: usize, collision: usize) {
    to_move[collision..].rotate_right(added);
}

/// A `moving_piston` block entity still extending when its base retracts.
/// `progress` is `getProgress(0)` in [0, 1); `last_ticked` is the block
/// entity's last ticked game time; `direction`/`extending` are the fields
/// `checkIfExtend` reads for the one-tick-pulse drop rule.
#[derive(Clone, Copy, Debug)]
pub struct RsMovingPiston {
    pub progress: f32,
    pub last_ticked: u64,
    /// `PistonMovingBlockEntity.direction` (`dsy.e`): the piston's facing —
    /// `getMovementDirection` derives motion from this plus `extending`.
    pub direction: RsDir,
    /// `PistonMovingBlockEntity.extending` (`dsy.f`).
    pub extending: bool,
}

/// The registry-state `PistonMovingBlockEntity` record a real `moving_piston`
/// cell carries (`dsy`): `movedState`, `direction`, `extending`,
/// `isSourcePiston`, `progress`, `progressO` (`dsy.c`, the NBT `progress`
/// field and `getProgress(0)` source) and `lastTicked` — enough for
/// `finalTick` landing, `tick`'s progress advance and the
/// `ClientboundBlockEntityDataPacket` update tag
/// (`blockState`/`facing`/`extending`/`progress`/`source`).
#[derive(Clone, Copy, Debug)]
pub struct RsMovingPistonBe {
    /// `movedState` (`dsy.d`) as a protocol state id.
    pub moved_state: u32,
    pub direction: RsDir,
    pub extending: bool,
    /// `isSourcePiston` (`dsy.g`): the head-entity of an extension or the
    /// piston base's own flight entity of a retraction.
    pub source: bool,
    pub progress: f32,
    /// `progressO` (`dsy.c`): `progress` as of the previous game tick —
    /// `getProgress(0)` and the serialized `progress` NBT field.
    pub progress_o: f32,
    pub last_ticked: u64,
}

impl RsMovingPistonBe {
    pub fn projection(&self) -> RsMovingPiston {
        RsMovingPiston {
            progress: self.progress_o,
            last_ticked: self.last_ticked,
            direction: self.direction,
            extending: self.extending,
        }
    }
}

/// Vanilla `PistonBaseBlock.checkIfExtend` retraction events: any extended
/// piston that is switched off while the block two cells ahead is still a
/// mid-extension `moving_piston` (`progressO < 0.5`, same tick, or during
/// tick processing) fires block-event `2` — it "drops" the pushed block
/// instead of pulling it. Event `1` is the normal pull-back. This is the
/// 1-tick pulse rule; sticky or not, the choice is the same — only the
/// `triggerEvent` handling of the two events differs.
pub fn rs_piston_retraction_event(
    facing: RsDir,
    moving_extension: Option<RsMovingPiston>,
    now: u64,
    handling_tick: bool,
) -> u8 {
    const EVENT_PULL: u8 = 1;
    const EVENT_DROP: u8 = 2;
    // `checkIfExtend` reads the two-out cell's block entity: it must be a
    // mid-extension `moving_piston` facing the same way — a retraction's own
    // flight entity there does not qualify.
    match moving_extension {
        Some(moving)
            if moving.direction == facing
                && moving.extending
                && (moving.progress < 0.5
                    || moving.last_ticked == now
                    || handling_tick) =>
        {
            EVENT_DROP
        }
        _ => EVENT_PULL,
    }
}

/// The pushability half of `redstone_block`: how `PistonBaseBlock.isPushable`
/// would read each block the engine models. Block entities never move,
/// attached components break, unknown registry states keep vanilla's safest
/// answer — do not move — and the rest are plain movable.
pub fn rs_push_block_of(block: RsBlock) -> RsPushBlock {
    match block {
        RsBlock::Air => RsPushBlock {
            air: true,
            ..Default::default()
        },
        RsBlock::Piston { extended, .. } => RsPushBlock {
            piston_base: true,
            extended,
            ..Default::default()
        },
        RsBlock::Wire(_)
        | RsBlock::Torch(_)
        | RsBlock::WallTorch(_)
        | RsBlock::Lever { .. }
        | RsBlock::Button { .. }
        | RsBlock::Repeater(_)
        | RsBlock::TripwireHook { .. }
        // Every `minecraft:doors` member — wood, iron, copper and the
        // waxed/oxidised variants — reports `pushReaction: destroy` in
        // `assets/block_behaviour_facts_1211.json`, so the modeled door breaks
        // like the registry state it stands for instead of moving.
        | RsBlock::Door { .. }
        // Every pressure plate is `PushReaction.DESTROY` in
        // `assets/block_behaviour_facts_1211.json` (`stone`, `wooden`,
        // `light|heavy_weighted` alike), so the modeled source breaks like the
        // registry state it stands for instead of falling to the NORMAL default.
        | RsBlock::PressurePlate { .. } => RsPushBlock {
            reaction: RsPushReaction::Destroy,
            ..Default::default()
        },
        // Vanilla comparators break when pushed; the block-entity flag is
        // unreachable behind the DESTROY reaction but documents the storage.
        RsBlock::Comparator(_) => RsPushBlock {
            reaction: RsPushReaction::Destroy,
            block_entity: true,
            ..Default::default()
        },
        #[cfg(test)]
        RsBlock::Container(_) => RsPushBlock {
            block_entity: true,
            ..Default::default()
        },
        RsBlock::Hopper { .. }
        | RsBlock::Dispenser { .. }
        | RsBlock::Dropper { .. }
        | RsBlock::DaylightDetector { .. }
        | RsBlock::SculkSensor { .. }
        | RsBlock::TrappedChest { .. } => RsPushBlock {
            block_entity: true,
            ..Default::default()
        },
        RsBlock::RegistryState(_) => RsPushBlock {
            reaction: RsPushReaction::Block,
            ..Default::default()
        },
        _ => RsPushBlock::default(),
    }
}

/// `PistonBaseBlock.isPushable` for a raw registry state: the block's
/// namespaced name selects the vanilla `PushReaction`, the `EntityBlock`
/// flag and the slime/honey glue; `hardness < 0` is the `destroySpeed == -1`
/// unbreakable rule and `is_air` covers air/cave_air/void_air.
pub fn rs_push_block_of_state(reg: &BReg, state: u32) -> RsPushBlock {
    let name = reg.name_of(state);
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let mut block = rs_push_block_of_name(
        name,
        reg.is_air(state),
        reg.hardness_of(state),
        reg.get_prop(state, "extended").as_deref() == Some("true"),
    );
    // `hasBlockEntity` is a per-state fact: `moving_piston` sits in the piston
    // type's `validBlocks` yet its block never implements `EntityBlock`, so the
    // name-level answer is wrong there — the state row is authoritative.
    block.block_entity = crate::block_registry::block_entity_facts()
        .is_some_and(|facts| facts.state_entry(state).is_some());
    block
}

/// `PushReaction` as `assets/block_behaviour_facts_1211.json` spells it.
///
/// The four-state vocabulary is the vanilla enum's own; the membership is the
/// artifact's (`BlockStateBase.getPistonPushReaction()`), so a block this tree
/// has never named still gets the answer the jar gives.
pub fn rs_push_reaction(fact: Option<&BlockBehaviourFact>) -> RsPushReaction {
    match fact.map(|fact| fact.push_reaction) {
        Some("destroy") => RsPushReaction::Destroy,
        Some("block") => RsPushReaction::Block,
        Some("push_only") => RsPushReaction::PushOnly,
        // `NORMAL` and `IGNORE` are both "no reaction" for `isPushable`: vanilla's
        // switch only names BLOCK/DESTROY/PUSH_ONLY and falls through for both.
        _ => RsPushReaction::Normal,
    }
}

/// The name-level half of [`rs_push_block_of_state`], split out so
/// `PistonBaseBlock.isPushable` is testable without a loaded registry.
/// `extended` is the raw `extended` property read — only meaningful on piston
/// bodies, which [`RsPushBlock::piston_base`] gates anyway.
///
/// The `PushReaction` column is `assets/block_behaviour_facts_1211.json`'s. Vanilla
/// hard-codes the other three inputs in `PistonBaseBlock.isPushable` itself:
/// `is(Blocks.OBSIDIAN) || is(CRYING_OBSIDIAN) || is(RESPAWN_ANCHOR) ||
/// is(REINFORCED_DEEPSLATE)` (the `immovable` flag), the piston-body `is()` pair
/// checked before the reaction switch (`piston_base`), and `isStickyBlock`
/// (`sticky`). Those are four and two names plus a two-name membership, not a
/// registry copy, and no oracle exports them yet: the missing extractor is a
/// `dsv.a` disassembly of its `is()` constants.
pub fn rs_push_block_of_name(name: &str, is_air: bool, hardness: f32, extended: bool) -> RsPushBlock {
    // Vanilla hard-codes piston bodies: retracted bases push, extended ones
    // never move and skip the breakability/reaction checks entirely.
    let piston_base = matches!(name, "piston" | "sticky_piston");
    let fact = block_behaviour_facts().and_then(|facts| facts.block(name));
    RsPushBlock {
        air: is_air,
        immovable: matches!(
            name,
            "obsidian" | "crying_obsidian" | "respawn_anchor" | "reinforced_deepslate"
        ),
        unbreakable: hardness < 0.0,
        piston_base,
        extended: piston_base && extended,
        // `hasBlockEntity` is `block.entityType != null`: the pinned
        // `BlockEntityType.validBlocks` facts answer it; the behaviour facts'
        // `blockEntityType` column is the same membership from the same jar.
        block_entity: crate::block_registry::block_entity_facts().map_or_else(
            || fact.is_some_and(|fact| fact.block_entity_type.is_some()),
            |facts| facts.block_has_block_entity(name),
        ),
        reaction: rs_push_reaction(fact),
        sticky: match name {
            "slime_block" => RsSticky::Slime,
            "honey_block" => RsSticky::Honey,
            _ => RsSticky::None,
        },
    }
}

/// Every `RedstoneWorld` is also a `PistonStructureResolver` world: pushability
/// reads straight off `redstone_block`, and vanilla's Overworld build bounds
/// (`minY = -64`, `height = 384`) apply by default.
impl<W: RedstoneWorld> RsPistonWorld for W {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock {
        self.piston_push_block(pos)
    }

    fn build_height(&self) -> (i32, i32) {
        RedstoneWorld::build_height(self)
    }
}

/// How a retraction's sticky arm resolves inside
/// `PistonBaseBlock.triggerEvent` (dsv.a): `Pull` is the `moveBlocks(false)`
/// that shifts the pulled line back, `RemoveHead` is the `removeBlock(head)`
/// fallback (non-sticky bases, the sticky gate failing, and the action-2
/// drop), and `Ignored` is a `moveBlocks(false)` whose own resolve failed —
/// vanilla discards the result, leaving every cell untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsPistonRetract {
    Pull,
    RemoveHead,
    Ignored,
}

/// Vanilla `PistonBaseBlock.triggerEvent`: resolve the structure through
/// [`rs_piston_resolve`], then let the host move the cells. A retraction
/// first asks `rs_piston_retraction_event` whether the mid-flight block must
/// be dropped instead of pulled; a sticky base additionally gates the pull on
/// the two-out cell (`!isAir`, `isPushable` toward the piston,
/// NORMAL-reaction-or-piston-body) exactly like `triggerEvent`'s `iload 6`
/// chain before calling `moveBlocks(false)`. Returns false when the resolve
/// failed or the host cannot rewrite blocks — the `extended` flag only flips
/// when the move actually applied.
pub fn rs_piston_apply(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    sticky: bool,
    facing: RsDir,
    extending: bool,
    now: u64,
) -> bool {
    let drop_pulled = !extending
        && rs_piston_retraction_event(
            facing,
            world.moving_piston_at(pos.steps(facing, 2), now),
            now,
            world.piston_handling_tick(),
        ) == 2;
    let (plan, retract) = if extending {
        // `moveBlocks` failure vetoes the extension: the event is consumed
        // and the piston stays retracted.
        let Some(plan) = rs_piston_resolve(world, pos, facing, true) else {
            return false;
        };
        (plan, RsPistonRetract::RemoveHead)
    } else if !sticky || drop_pulled {
        // `triggerEvent` (dsv.a 418-421): `id != 1` — the action-2 drop —
        // jumps straight to `removeBlock(head)`; `moveBlocks(false)` and
        // the whole `isPushable` gate are never reached. Non-sticky bases
        // skip the sticky arm the same way (308-312 -> 512).
        (RsPistonPlan::default(), RsPistonRetract::RemoveHead)
    } else {
        // `triggerEvent` sticky arm: the two-out cell must be non-air,
        // pushable toward the piston and NORMAL-or-piston — anything else
        // takes the `removeBlock(head)` arm instead of `moveBlocks(false)`.
        let two_out = pos.steps(facing, 2);
        let gate_block = world.piston_block(two_out);
        let gate = !gate_block.air
            && rs_piston_is_pushable_at(world, two_out, facing.opposite(), false, facing)
            && (gate_block.reaction == RsPushReaction::Normal || gate_block.piston_base);
        if !gate {
            (RsPistonPlan::default(), RsPistonRetract::RemoveHead)
        } else {
            match rs_piston_resolve(world, pos, facing, false) {
                Some(plan) => (plan, RsPistonRetract::Pull),
                // `moveBlocks`' own resolve failed: vanilla ignores the
                // `false` result — the base still contracts and only the
                // prelude head clear writes a cell.
                None => (RsPistonPlan::default(), RsPistonRetract::Ignored),
            }
        }
    };
    world.apply_piston_plan(pos, facing, extending, &plan, retract, drop_pulled, now)
}
