// SPDX-License-Identifier: LGPL-3.0-or-later

//! Create 6.0.x machine-behaviour compatibility kernels.
//!
//! These small deterministic models cover the factory semantics that are
//! independent of chunk/region scheduling: direction-sensitive gearbox
//! transfer, RPM-scaled pumps and processors, filtered funnel handoff, and
//! mechanical-arm target reservation. The factory models intentionally use
//! integer arithmetic only; tests pin conservation and ordering rather than
//! implementation-internal timestamps. The client BER section is the float
//! exception: it evaluates the render-side animation clock and never feeds a
//! committed game state.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::factory::Axis;

/// Create 6.0.x's default symmetric rotation-speed ceiling, in whole RPM.
pub const CREATE_MAX_RPM: i64 = 256;

// ---------------------------------------------------------------------------
// Direction-sensitive gearbox transfer
// ---------------------------------------------------------------------------

/// A world direction used for shaft/gearbox faces. Sign matters: Create's
/// bevel-gear transfer is not a universal `-1` on every gearbox port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateFace {
    East,
    West,
    Up,
    Down,
    South,
    North,
}

impl CreateFace {
    fn axis(self) -> u8 {
        match self {
            Self::East | Self::West => 0,
            Self::Up | Self::Down => 1,
            Self::South | Self::North => 2,
        }
    }

    fn positive(self) -> bool {
        matches!(self, Self::East | Self::Up | Self::South)
    }
}

/// Exact Create 6.0.x gearbox speed modifier from the powered input face to
/// an output face, both expressed as directions outward from the gearbox.
/// This is `GearboxBlockEntity`'s direction-dependent `getAxisModifier`:
/// straight-through opposite faces reverse; same-direction perpendicular
/// axis signs reverse; opposite perpendicular axis signs preserve direction.
pub fn create_gearbox_transfer_sign(input_face: CreateFace, output_face: CreateFace) -> i32 {
    if input_face.axis() == output_face.axis() {
        if input_face == output_face {
            1
        } else {
            -1
        }
    } else if input_face.positive() == output_face.positive() {
        -1
    } else {
        1
    }
}

// ---------------------------------------------------------------------------
// Item/attribute filters used by filtered funnel handoff
// ---------------------------------------------------------------------------

/// Whether listed entries are accepted or rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateFilterMode {
    AllowListed,
    DenyListed,
}

/// Deterministic item/attribute filter. Item IDs and attribute IDs are the
/// adapter's interned numeric identifiers, so evaluation has no string-order
/// or hash-order dependence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateItemFilter {
    mode: CreateFilterMode,
    items: BTreeSet<u32>,
    attributes: BTreeSet<u32>,
}

impl CreateItemFilter {
    pub fn unfiltered() -> Self {
        Self {
            mode: CreateFilterMode::DenyListed,
            items: BTreeSet::new(),
            attributes: BTreeSet::new(),
        }
    }

    pub fn allow_items(items: impl IntoIterator<Item = u32>) -> Self {
        Self {
            mode: CreateFilterMode::AllowListed,
            items: items.into_iter().collect(),
            attributes: BTreeSet::new(),
        }
    }

    pub fn deny_items(items: impl IntoIterator<Item = u32>) -> Self {
        Self {
            mode: CreateFilterMode::DenyListed,
            items: items.into_iter().collect(),
            attributes: BTreeSet::new(),
        }
    }

    pub fn with_attributes(mut self, attributes: impl IntoIterator<Item = u32>) -> Self {
        self.attributes.extend(attributes);
        self
    }

    /// An unlisted empty filter accepts everything; otherwise direct item
    /// membership or any listed attribute marks the stack as listed.
    pub fn matches(&self, item_id: u32, item_attributes: &[u32]) -> bool {
        let listed = self.items.contains(&item_id)
            || item_attributes
                .iter()
                .any(|attribute| self.attributes.contains(attribute));
        match self.mode {
            CreateFilterMode::AllowListed => listed,
            CreateFilterMode::DenyListed => !listed,
        }
    }
}

// ---------------------------------------------------------------------------
// RPM-scaled pump network
// ---------------------------------------------------------------------------

/// Fixed-point pump throughput denominator: Create 6.0.x pumps move
/// `abs(RPM) / 2` milli-buckets per tick. Doubling RPM exactly doubles flow.
pub const CREATE_PUMP_MB_PER_RPM_DENOMINATOR: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreateFluidTankSnapshot {
    pub fluid: Option<u32>,
    pub amount_mb: u32,
    pub capacity_mb: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateFluidError {
    DuplicateTank(u32),
    MissingTank(u32),
    InvalidCapacity(u32),
    DuplicatePump(u32),
    MissingPump(u32),
    PumpSelfLink,
}

#[derive(Clone, Copy, Debug)]
struct CompatFluidTank {
    fluid: Option<u32>,
    amount_mb: u32,
    capacity_mb: u32,
}

#[derive(Clone, Copy, Debug)]
struct CompatFluidPump {
    left: u32,
    right: u32,
    rpm: i32,
    reversed: bool,
    remainder_num: u32,
}

/// Deterministic conservation-first pipe/pump network. Each pump connects
/// two tank endpoints. Like Create's arrow-facing mechanical pump, rotational
/// direction does not select flow direction: magnitude `abs(RPM)` drives flow
/// along the pump arrow (`left -> right` unless wrenched/reversed), and zero
/// RPM moves nothing. Multiple pumps may connect the same pair and are
/// evaluated in ascending pump-ID order every tick.
pub struct CreateFluidNetwork {
    tanks: BTreeMap<u32, CompatFluidTank>,
    pumps: BTreeMap<u32, CompatFluidPump>,
    total_moved_mb: u64,
}

impl Default for CreateFluidNetwork {
    fn default() -> Self {
        Self::new()
    }
}

impl CreateFluidNetwork {
    pub fn new() -> Self {
        Self {
            tanks: BTreeMap::new(),
            pumps: BTreeMap::new(),
            total_moved_mb: 0,
        }
    }

    pub fn add_tank(&mut self, id: u32, capacity_mb: u32) -> Result<(), CreateFluidError> {
        if capacity_mb == 0 {
            return Err(CreateFluidError::InvalidCapacity(id));
        }
        if self.tanks.contains_key(&id) {
            return Err(CreateFluidError::DuplicateTank(id));
        }
        self.tanks.insert(
            id,
            CompatFluidTank {
                fluid: None,
                amount_mb: 0,
                capacity_mb,
            },
        );
        Ok(())
    }

    pub fn add_pump(&mut self, id: u32, left: u32, right: u32) -> Result<(), CreateFluidError> {
        if left == right {
            return Err(CreateFluidError::PumpSelfLink);
        }
        if !self.tanks.contains_key(&left) {
            return Err(CreateFluidError::MissingTank(left));
        }
        if !self.tanks.contains_key(&right) {
            return Err(CreateFluidError::MissingTank(right));
        }
        if self.pumps.contains_key(&id) {
            return Err(CreateFluidError::DuplicatePump(id));
        }
        self.pumps.insert(
            id,
            CompatFluidPump {
                left,
                right,
                rpm: 0,
                reversed: false,
                remainder_num: 0,
            },
        );
        Ok(())
    }

    pub fn set_pump_rpm(&mut self, id: u32, rpm: i32) -> Result<(), CreateFluidError> {
        let pump = self.pumps.get_mut(&id).ok_or(CreateFluidError::MissingPump(id))?;
        pump.rpm = rpm;
        Ok(())
    }

    /// Apply the wrench-visible pump arrow direction. Rotation sign never
    /// reverses a Create mechanical pump; this orientation flag does.
    pub fn set_pump_reversed(&mut self, id: u32, reversed: bool) -> Result<(), CreateFluidError> {
        let pump = self.pumps.get_mut(&id).ok_or(CreateFluidError::MissingPump(id))?;
        pump.reversed = reversed;
        Ok(())
    }

    /// Insert into one tank. The receiver never accepts a second fluid type;
    /// the unaccepted remainder is returned to the caller, never voided.
    pub fn insert_fluid(
        &mut self,
        id: u32,
        fluid: u32,
        amount_mb: u32,
    ) -> Result<u32, CreateFluidError> {
        let tank = self.tanks.get_mut(&id).ok_or(CreateFluidError::MissingTank(id))?;
        if tank.amount_mb != 0 && tank.fluid != Some(fluid) {
            return Ok(0);
        }
        let accepted = amount_mb.min(tank.capacity_mb - tank.amount_mb);
        if accepted != 0 {
            tank.fluid = Some(fluid);
            tank.amount_mb += accepted;
        }
        Ok(accepted)
    }

    pub fn extract_fluid(&mut self, id: u32, amount_mb: u32) -> Result<u32, CreateFluidError> {
        let tank = self.tanks.get_mut(&id).ok_or(CreateFluidError::MissingTank(id))?;
        let extracted = amount_mb.min(tank.amount_mb);
        tank.amount_mb -= extracted;
        if tank.amount_mb == 0 {
            tank.fluid = None;
        }
        Ok(extracted)
    }

    pub fn tank(&self, id: u32) -> Option<CreateFluidTankSnapshot> {
        self.tanks.get(&id).map(|tank| CreateFluidTankSnapshot {
            fluid: tank.fluid,
            amount_mb: tank.amount_mb,
            capacity_mb: tank.capacity_mb,
        })
    }

    pub fn total_moved_mb(&self) -> u64 {
        self.total_moved_mb
    }

    /// Evaluate all pumps once in pump-ID order. The returned value is the
    /// total milli-buckets transferred this tick; full receivers, empty
    /// sources, and incompatible fluids apply backpressure without loss.
    pub fn tick(&mut self) -> u64 {
        let mut moved_total = 0u64;
        let tanks = &mut self.tanks;
        for pump in self.pumps.values_mut() {
            let rpm_abs = pump.rpm.unsigned_abs();
            if rpm_abs == 0 {
                continue;
            }
            let numerator = rpm_abs + pump.remainder_num;
            let rate_mb = numerator / CREATE_PUMP_MB_PER_RPM_DENOMINATOR;
            pump.remainder_num = numerator % CREATE_PUMP_MB_PER_RPM_DENOMINATOR;
            if rate_mb == 0 {
                continue;
            }
            let (source_id, destination_id) = if pump.reversed {
                (pump.right, pump.left)
            } else {
                (pump.left, pump.right)
            };
            let (Some(&source), Some(&destination)) =
                (tanks.get(&source_id), tanks.get(&destination_id))
            else {
                continue;
            };
            if source.amount_mb == 0
                || destination.amount_mb == destination.capacity_mb
                || (destination.amount_mb != 0 && destination.fluid != source.fluid)
            {
                continue;
            }
            let moved = rate_mb
                .min(source.amount_mb)
                .min(destination.capacity_mb - destination.amount_mb);
            if moved == 0 {
                continue;
            }
            let Some(fluid) = source.fluid else {
                continue;
            };
            {
                let Some(source) = tanks.get_mut(&source_id) else {
                    continue;
                };
                source.amount_mb -= moved;
                if source.amount_mb == 0 {
                    source.fluid = None;
                }
            }
            {
                let Some(destination) = tanks.get_mut(&destination_id) else {
                    continue;
                };
                destination.fluid = Some(fluid);
                destination.amount_mb += moved;
            }
            moved_total += u64::from(moved);
        }
        self.total_moved_mb += moved_total;
        moved_total
    }
}

// ---------------------------------------------------------------------------
// RPM-scaled mechanical processors and basin output backpressure
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessingMachineKind {
    MechanicalPress,
    MechanicalMixer,
}

impl ProcessingMachineKind {
    /// Create 6.0.x minimum rotational speed. The mixer refuses to operate
    /// below 30 RPM; the press has no additional minimum beyond nonzero power.
    pub fn minimum_rpm(self) -> u32 {
        match self {
            Self::MechanicalPress => 1,
            Self::MechanicalMixer => 30,
        }
    }
}

/// Create 6.0.x mechanical press animation length in internal press ticks.
pub const CREATE_PRESS_CYCLE_TICKS: u64 = 240;

/// Internal press-tick advance per game tick at `rpm`, mirroring Create's
/// integer-truncated `lerp(clamp(abs(rpm) / 512, 0, 1), 1, 60)`.
pub fn create_press_running_tick_speed(rpm: u32) -> u64 {
    if rpm == 0 {
        return 0;
    }
    let scaled = u64::from(rpm.min(512));
    1 + (scaled * 59) / 512
}

/// Exact mixer processing ticks at a constant nonzero RPM. `recipe_duration`
/// is Create's data-driven `processing_time`; zero uses Create's default
/// recipe speed of one. The total craft cadence is 40 animation ticks plus
/// this value.
pub fn create_mixer_processing_ticks(rpm: u32, recipe_duration: u32) -> u64 {
    if rpm == 0 {
        return 0;
    }
    let ratio = (512 / rpm).max(1);
    let log2 = u64::from(u32::BITS - 1 - ratio.leading_zeros());
    let recipe_speed_ceil = if recipe_duration == 0 {
        15
    } else {
        (u64::from(recipe_duration) * 15).div_ceil(100)
    };
    (log2 * recipe_speed_ceil + 1).max(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateProcessingRecipe {
    pub input_item: u32,
    pub input_count: u32,
    /// `(item_id, count)` outputs, including probabilistic byproducts after
    /// their deterministic roll has already selected them.
    pub outputs: Vec<(u32, u32)>,
    /// Create's data-driven `processing_time`. Zero selects the default
    /// mixer recipe speed; press cadence is animation-controlled regardless.
    pub processing_time: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessingError {
    InvalidRecipe,
    WrongItem,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessorTickState {
    Idle,
    Stalled,
    Working,
    Backpressured,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessorSnapshot {
    pub input_items: u32,
    pub output_items: u32,
    pub active: bool,
    pub progress: u64,
    pub required_progress: u64,
}

/// One press/mixer coupled to a basin-like output buffer. Inputs are consumed
/// exactly once when a craft starts; completion is all-or-nothing, so a
/// near-full basin cannot drop a secondary byproduct or duplicate the craft.
pub struct CreateProcessingMachine {
    kind: ProcessingMachineKind,
    recipe: CreateProcessingRecipe,
    rpm: i32,
    input_items: u32,
    input_capacity: u32,
    outputs: BTreeMap<u32, u32>,
    output_capacity: u32,
    active: bool,
    progress: u64,
}

impl CreateProcessingMachine {
    pub fn new(
        kind: ProcessingMachineKind,
        recipe: CreateProcessingRecipe,
        input_capacity: u32,
        output_capacity: u32,
    ) -> Result<Self, ProcessingError> {
        if recipe.input_count == 0
            || recipe.outputs.is_empty()
            || recipe.outputs.iter().any(|&(_, count)| count == 0)
        {
            return Err(ProcessingError::InvalidRecipe);
        }
        Ok(Self {
            kind,
            recipe,
            rpm: 0,
            input_items: 0,
            input_capacity,
            outputs: BTreeMap::new(),
            output_capacity,
            active: false,
            progress: 0,
        })
    }

    pub fn set_rpm(&mut self, rpm: i32) {
        self.rpm = rpm;
    }

    pub fn insert_input(&mut self, item: u32, count: u32) -> Result<u32, ProcessingError> {
        if item != self.recipe.input_item {
            return Err(ProcessingError::WrongItem);
        }
        let accepted = count.min(self.input_capacity.saturating_sub(self.input_items));
        self.input_items += accepted;
        Ok(accepted)
    }

    /// Insert output produced by another machine sharing the basin. This is
    /// what can make a previously started craft backpressure before its
    /// all-or-nothing completion check.
    pub fn insert_output(&mut self, item: u32, count: u32) -> u32 {
        let accepted = count.min(self.output_capacity.saturating_sub(self.output_items()));
        if accepted != 0 {
            *self.outputs.entry(item).or_insert(0) += accepted;
        }
        accepted
    }

    pub fn extract_output(&mut self, item: u32, count: u32) -> u32 {
        let Some(held) = self.outputs.get_mut(&item) else {
            return 0;
        };
        let extracted = count.min(*held);
        *held -= extracted;
        if *held == 0 {
            self.outputs.remove(&item);
        }
        extracted
    }

    pub fn required_progress(&self) -> u64 {
        match self.kind {
            // Completion fires only once runningTicks exceeds 240, so use
            // 241 as the integer threshold.
            ProcessingMachineKind::MechanicalPress => CREATE_PRESS_CYCLE_TICKS + 1,
            ProcessingMachineKind::MechanicalMixer => {
                40 + create_mixer_processing_ticks(
                    self.rpm.unsigned_abs(),
                    self.recipe.processing_time,
                )
            }
        }
    }

    pub fn output_items(&self) -> u32 {
        self.outputs.values().sum()
    }

    pub fn snapshot(&self) -> ProcessorSnapshot {
        ProcessorSnapshot {
            input_items: self.input_items,
            output_items: self.output_items(),
            active: self.active,
            progress: self.progress,
            required_progress: self.required_progress(),
        }
    }

    fn powered(&self) -> bool {
        self.rpm.unsigned_abs() >= self.kind.minimum_rpm()
    }

    fn output_space_available(&self) -> bool {
        let needed: u32 = self.recipe.outputs.iter().map(|&(_, count)| count).sum();
        self.output_items().saturating_add(needed) <= self.output_capacity
    }

    fn try_start(&mut self) {
        if !self.active
            && self.powered()
            && self.input_items >= self.recipe.input_count
            && self.output_space_available()
        {
            self.input_items -= self.recipe.input_count;
            self.active = true;
            self.progress = 0;
        }
    }

    fn try_finish(&mut self) -> bool {
        if !self.active || self.progress < self.required_progress() || !self.output_space_available()
        {
            return false;
        }
        for &(item, count) in &self.recipe.outputs {
            *self.outputs.entry(item).or_insert(0) += count;
        }
        self.active = false;
        self.progress = 0;
        true
    }

    pub fn tick(&mut self) -> ProcessorTickState {
        self.try_start();
        if !self.active {
            return ProcessorTickState::Idle;
        }
        if self.powered() {
            let advance = match self.kind {
                ProcessingMachineKind::MechanicalPress => {
                    create_press_running_tick_speed(self.rpm.unsigned_abs())
                }
                // Mixer animation and mixing ticks elapse one game tick at a
                // time; RPM has already selected processing_ticks.
                ProcessingMachineKind::MechanicalMixer => 1,
            };
            self.progress = self.progress.saturating_add(advance);
        }
        if self.try_finish() {
            return ProcessorTickState::Completed;
        }
        if self.progress >= self.required_progress() && !self.output_space_available() {
            return ProcessorTickState::Backpressured;
        }
        if self.powered() {
            ProcessorTickState::Working
        } else {
            ProcessorTickState::Stalled
        }
    }
}

// ---------------------------------------------------------------------------
// Mechanical Arm target selection and reservation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmDistributionMode {
    /// Skip currently unavailable targets while scanning in circular order.
    RoundRobin,
    /// Do not skip the next target: if it cannot accept the stack, the arm
    /// waits instead of re-ordering the distribution.
    ForcedRoundRobin,
    /// Always use the earliest selected target that can accept the stack.
    PreferFirstTarget,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArmTargetSnapshot {
    pub capacity: u32,
    pub held: u32,
    pub reserved: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmError {
    EmptyTargetList,
    InvalidCount,
    MissingTarget(usize),
    NoTransferInFlight,
}

#[derive(Clone, Copy, Debug)]
struct ArmTarget {
    capacity: u32,
    held: u32,
    reserved: u32,
}

/// Deterministic mechanical-arm target selector. A reservation is part of a
/// target's occupied capacity while the arm is in flight, preventing two
/// dispatches from overfilling a nearly full inventory.
pub struct CreateMechanicalArm {
    mode: ArmDistributionMode,
    targets: Vec<ArmTarget>,
    next_target: usize,
    in_flight: Option<(usize, u32)>,
}

impl CreateMechanicalArm {
    pub fn new(mode: ArmDistributionMode, target_capacities: &[u32]) -> Self {
        Self {
            mode,
            targets: target_capacities
                .iter()
                .map(|&capacity| ArmTarget {
                    capacity,
                    held: 0,
                    reserved: 0,
                })
                .collect(),
            next_target: 0,
            in_flight: None,
        }
    }

    pub fn target(&self, index: usize) -> Option<ArmTargetSnapshot> {
        self.targets.get(index).copied().map(|target| ArmTargetSnapshot {
            capacity: target.capacity,
            held: target.held,
            reserved: target.reserved,
        })
    }

    pub fn next_target(&self) -> usize {
        self.next_target
    }

    pub fn in_flight(&self) -> Option<(usize, u32)> {
        self.in_flight
    }

    fn available(target: ArmTarget, count: u32) -> bool {
        target
            .held
            .saturating_add(target.reserved)
            .saturating_add(count)
            <= target.capacity
    }

    pub fn begin_transfer(&mut self, count: u32) -> Result<Option<usize>, ArmError> {
        if self.targets.is_empty() {
            return Err(ArmError::EmptyTargetList);
        }
        if count == 0 {
            return Err(ArmError::InvalidCount);
        }
        if self.in_flight.is_some() {
            return Ok(None);
        }
        let chosen = match self.mode {
            ArmDistributionMode::RoundRobin => (0..self.targets.len())
                .map(|offset| (self.next_target + offset) % self.targets.len())
                .find(|&index| Self::available(self.targets[index], count)),
            ArmDistributionMode::ForcedRoundRobin => {
                let index = self.next_target;
                Self::available(self.targets[index], count).then_some(index)
            }
            ArmDistributionMode::PreferFirstTarget => (0..self.targets.len())
                .find(|&index| Self::available(self.targets[index], count)),
        };
        if let Some(index) = chosen {
            self.targets[index].reserved += count;
            self.in_flight = Some((index, count));
        }
        Ok(chosen)
    }

    pub fn complete_transfer(&mut self) -> Result<usize, ArmError> {
        let Some((index, count)) = self.in_flight.take() else {
            return Err(ArmError::NoTransferInFlight);
        };
        let target = self
            .targets
            .get_mut(index)
            .ok_or(ArmError::MissingTarget(index))?;
        target.reserved -= count;
        target.held += count;
        self.next_target = (index + 1) % self.targets.len();
        Ok(index)
    }

    pub fn cancel_transfer(&mut self) -> Result<(), ArmError> {
        let Some((index, count)) = self.in_flight.take() else {
            return Err(ArmError::NoTransferInFlight);
        };
        let target = self
            .targets
            .get_mut(index)
            .ok_or(ArmError::MissingTarget(index))?;
        target.reserved -= count;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Client BER descriptors: pure, GPU-ready kinetic animation evaluation
// ---------------------------------------------------------------------------
//
// Every block entity Create animates (shaft, cogwheel, large cogwheel, water
// wheel, mechanical press, belt, depot) shares one renderer shape: a rotation
// or translation evaluated from live kinetic state, followed by a model
// translate. The evaluators below are that shape, with no block id anywhere —
// which block renders which part is declared by the mod manifest and read by
// [`create_native_manifest_summary`], and the live per-block values arrive from
// the served kinetic state, so an addon's shaft spins with zero extra code.

/// Create's kinetic animation rate: the block entity angle advances by
/// `speed * 3 / 10` degrees per game tick, i.e. `rpm * 0.3` — the same rate
/// [`crate::contraption_adapter::ContraptionKind::Bearing`] uses for
/// `angular_deg_per_tick`.
pub const KINETIC_DEG_PER_RPM_TICK: f32 = 0.3;

/// Client sample rate of that animation clock.
pub const KINETIC_TICKS_PER_SECOND: f32 = 20.0;

/// Mechanical press head travel: the head renders `12/16` of a block below its
/// rest height at the bottom of the press and returns to rest by the end of the
/// cycle.
pub const CREATE_PRESS_STROKE_BLOCKS: f32 = 0.75;

/// Fraction of one press cycle spent descending; the remainder returns.
pub const CREATE_PRESS_DOWN_FRACTION: f32 = 0.4;

/// Tooth count of Create's small cogwheel model. The meshing half-tooth phase
/// is `180° / teeth`, so the small rim shifts `11.25°`.
pub const CREATE_COGWHEEL_SMALL_TEETH: u32 = 16;

/// Tooth count of Create's large cogwheel model — `180° / 8` = `22.5°`, exactly
/// twice the small wheel's shift, so a small/large mesh stays interlocked.
pub const CREATE_COGWHEEL_LARGE_TEETH: u32 = 8;

/// Ticks a belt segment needs to carry one item across one whole block at
/// [`CREATE_MAX_RPM`]. Only the partial-tick remainder is extrapolated on the
/// client; the served offset stays authoritative.
pub const BELT_SEGMENT_TICKS_AT_MAX_RPM: f32 = 20.0;

/// The animated part a Create block entity renders. Every payload field is live
/// runtime state, so one evaluator covers every block and addon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KineticBerPart {
    /// Shaft: pure rotation about its `axis`.
    Shaft,
    /// Cogwheel (small or large): rotation plus the meshing half-tooth phase.
    Cogwheel { large: bool },
    /// Water wheel: rotation about the axle the wheel is mounted on.
    WaterWheel,
    /// Mechanical press head: vertical stroke, `progress` anywhere in one
    /// [`CREATE_PRESS_CYCLE_TICKS`] cycle (wrapped into `[0, 1)`).
    MechanicalPressHead { progress: f32 },
    /// Item riding a belt: `offset_along_belt` in `[0, 1)` of one segment plus
    /// a horizontal `facing` (`0` north, `1` east, `2` south, `3` west).
    BeltItem { offset_along_belt: f32, facing: u8 },
    /// Item resting on a depot: a static display transform.
    DepotItem,
}

impl KineticBerPart {
    /// `true` for parts whose animation is a rotation about the part axis.
    pub fn is_rotating(self) -> bool {
        matches!(self, Self::Shaft | Self::Cogwheel { .. } | Self::WaterWheel)
    }

    /// `true` for parts that translate instead of rotating.
    pub fn is_translating(self) -> bool {
        matches!(
            self,
            Self::MechanicalPressHead { .. } | Self::BeltItem { .. }
        )
    }
}

/// Declarative part a manifest entry selects for a block. The press/belt runtime
/// values are deliberately absent: they are per-block state, supplied through
/// [`KineticBerRuntime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KineticBerKind {
    Shaft,
    Cogwheel { large: bool },
    WaterWheel,
    MechanicalPressHead,
    BeltItem,
    DepotItem,
}

impl KineticBerKind {
    /// Schema token a `META-INF/megu-mod.toml` `part = "…"` line carries.
    pub fn token(self) -> &'static str {
        match self {
            Self::Shaft => "shaft",
            Self::Cogwheel { .. } => "cogwheel",
            Self::WaterWheel => "water_wheel",
            Self::MechanicalPressHead => "mechanical_press_head",
            Self::BeltItem => "belt_item",
            Self::DepotItem => "depot_item",
        }
    }

    /// Resolve a manifest token. `large` only refines `cogwheel`; unknown tokens
    /// return `None` so the caller can report the manifest entry instead of
    /// guessing a part.
    pub fn from_token(token: &str, large: bool) -> Option<Self> {
        match token.trim() {
            "shaft" => Some(Self::Shaft),
            "cogwheel" => Some(Self::Cogwheel { large }),
            "water_wheel" => Some(Self::WaterWheel),
            "mechanical_press_head" => Some(Self::MechanicalPressHead),
            "belt_item" => Some(Self::BeltItem),
            "depot_item" => Some(Self::DepotItem),
            _ => None,
        }
    }

    /// This kind's evaluator part with the block's live runtime values applied.
    pub fn part(self, runtime: KineticBerRuntime) -> KineticBerPart {
        match self {
            Self::Shaft => KineticBerPart::Shaft,
            Self::Cogwheel { large } => KineticBerPart::Cogwheel { large },
            Self::WaterWheel => KineticBerPart::WaterWheel,
            Self::MechanicalPressHead => KineticBerPart::MechanicalPressHead {
                progress: runtime.press_progress,
            },
            Self::BeltItem => KineticBerPart::BeltItem {
                offset_along_belt: runtime.belt_offset,
                facing: runtime.belt_facing,
            },
            Self::DepotItem => KineticBerPart::DepotItem,
        }
    }
}

/// Live per-block values a declared part needs at render time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KineticBerRuntime {
    /// Press cycle progress in `[0, 1)` from
    /// [`press_cycle_progress`] (ignored by every other kind).
    pub press_progress: f32,
    /// Belt item offset in `[0, 1)` of one segment (ignored by every other kind).
    pub belt_offset: f32,
    /// Horizontal belt travel direction (ignored by every other kind).
    pub belt_facing: u8,
}

/// One declared animated part of a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KineticBerDescriptor {
    /// Canonical block id the part belongs to, exactly as the manifest declares.
    pub block: String,
    pub kind: KineticBerKind,
    /// Fallback rotation axis; the blockstate `axis` property wins when present.
    pub axis: Option<Axis>,
}

impl KineticBerDescriptor {
    /// Declared part with live runtime values applied.
    pub fn part(&self, runtime: KineticBerRuntime) -> KineticBerPart {
        self.kind.part(runtime)
    }
}

/// Kinetic/BER capability summary read from a declarative
/// `META-INF/megu-mod.toml` manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateNativeManifestSummary {
    /// Manifest `schema` string (`megu-mod/1`), when declared.
    pub schema: Option<String>,
    /// `[mod] id`.
    pub mod_id: Option<String>,
    /// `[mod] version`.
    pub version: Option<String>,
    /// `[mod] mc_version_range`.
    pub mc_version_range: Option<String>,
    /// `[capabilities]` grants in sorted key order (`false` = an explicit deny).
    pub capabilities: BTreeMap<String, bool>,
    /// Declared animated parts, declaration order, first entry per block wins.
    pub parts: Vec<KineticBerDescriptor>,
    /// Non-fatal reasons an entry was dropped. Empty for a clean manifest, so a
    /// silently missing part is always explained here instead of vanishing.
    pub diagnostics: Vec<String>,
}

impl CreateNativeManifestSummary {
    /// `true` when every declared entry resolved.
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Declared part for `block`, if the manifest names one.
    pub fn part_for(&self, block: &str) -> Option<&KineticBerDescriptor> {
        self.parts.iter().find(|part| part.block == block)
    }
}

/// Read the declarative kinetic/BER capability section out of a
/// `META-INF/megu-mod.toml` manifest.
///
/// Declared shape (every `[[kinetic_part]]` entry is one animated block):
///
/// ```toml
/// schema = "megu-mod/1"
/// [mod]
/// id = "create"
/// version = "6.0.10"
/// mc_version_range = "[1.21.1,)"
/// [capabilities]
/// read_blocks = true
/// [[kinetic_part]]
/// block = "create:shaft"
/// part = "shaft"
/// axis = "x"
/// ```
///
/// Nothing here knows a vanilla id: which block renders which part, and the
/// fallback axis, come entirely from the manifest. Malformed entries are
/// reported in [`CreateNativeManifestSummary::diagnostics`] and dropped, so an
/// unreadable manifest never fabricates a renderer.
pub fn create_native_manifest_summary(manifest_text: &str) -> CreateNativeManifestSummary {
    let (tables, mut diagnostics) = parse_manifest_tables(manifest_text);
    let mut summary = CreateNativeManifestSummary::default();
    for table in &tables {
        match table.header.as_str() {
            "" => {
                if let Some(schema) = table.string("schema") {
                    summary.schema = Some(schema.to_string());
                }
            }
            "mod" => {
                summary.mod_id = table.string("id").map(str::to_string);
                summary.version = table.string("version").map(str::to_string);
                summary.mc_version_range = table.string("mc_version_range").map(str::to_string);
            }
            "capabilities" => {
                for (key, value) in &table.values {
                    match value.trim() {
                        "true" => {
                            summary.capabilities.insert(key.clone(), true);
                        }
                        "false" => {
                            summary.capabilities.insert(key.clone(), false);
                        }
                        other => diagnostics.push(format!(
                            "capabilities: `{key}` is not a boolean grant ({other})"
                        )),
                    }
                }
            }
            "kinetic_part" => {
                let Some(block) = table.string("block") else {
                    diagnostics.push("kinetic_part: missing string `block`".to_string());
                    continue;
                };
                let Some(token) = table.string("part") else {
                    diagnostics.push(format!("kinetic_part `{block}`: missing string `part`"));
                    continue;
                };
                let large = table.values.get("large").map(|v| v.trim()) == Some("true");
                let Some(kind) = KineticBerKind::from_token(token, large) else {
                    diagnostics.push(format!("kinetic_part `{block}`: unknown part `{token}`"));
                    continue;
                };
                let axis = match table.values.get("axis") {
                    None => None,
                    Some(raw) => match table.string("axis").and_then(Axis::from_name) {
                        Some(axis) => Some(axis),
                        None => {
                            diagnostics.push(format!(
                                "kinetic_part `{block}`: axis `{}` is not x/y/z",
                                raw.trim()
                            ));
                            None
                        }
                    },
                };
                if summary.part_for(block).is_some() {
                    diagnostics.push(format!("kinetic_part `{block}`: duplicate declaration"));
                    continue;
                }
                summary.parts.push(KineticBerDescriptor {
                    block: block.to_string(),
                    kind,
                    axis,
                });
            }
            // Other manifest sections belong to their own facets; this summary
            // only owns the kinetic/BER surface.
            _ => {}
        }
    }
    summary.diagnostics = diagnostics;
    summary
}

/// One parsed `megu-mod.toml` table (`[[array]]` headers repeat).
struct ManifestTable {
    header: String,
    values: BTreeMap<String, String>,
}

impl ManifestTable {
    /// Unquoted value of `key` when it is a TOML basic string.
    fn string(&self, key: &str) -> Option<&str> {
        let raw = self.values.get(key)?.trim();
        raw.strip_prefix('"')?.strip_suffix('"')
    }
}

/// Line-oriented reader for the `megu-mod.toml` subset the capability section
/// needs: `[table]`/`[[array]]` headers plus scalar `key = value` lines. Array
/// and inline-table values are kept verbatim — they are never evaluated.
fn parse_manifest_tables(text: &str) -> (Vec<ManifestTable>, Vec<String>) {
    let mut tables = vec![ManifestTable {
        header: String::new(),
        values: BTreeMap::new(),
    }];
    let mut diagnostics = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = strip_manifest_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("[[") {
            match rest.strip_suffix("]]") {
                Some(header) => {
                    let table = ManifestTable {
                        header: header.trim().to_string(),
                        values: BTreeMap::new(),
                    };
                    tables.push(table);
                }
                None => diagnostics.push(format!("line {}: unterminated `[[`", index + 1)),
            }
        } else if let Some(rest) = line.strip_prefix('[') {
            match rest.strip_suffix(']') {
                Some(header) => {
                    let table = ManifestTable {
                        header: header.trim().to_string(),
                        values: BTreeMap::new(),
                    };
                    tables.push(table);
                }
                None => diagnostics.push(format!("line {}: unterminated `[`", index + 1)),
            }
        } else if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim();
            if key.is_empty() || value.is_empty() {
                diagnostics.push(format!("line {}: incomplete `key = value`", index + 1));
                continue;
            }
            // The root table is pushed before the loop, so this only trips on a
            // future rewrite that drops it; report it as a diagnostic instead
            // of panicking the manifest reader.
            let Some(table) = tables.last_mut() else {
                diagnostics.push(format!("line {}: no table for `{key}`", index + 1));
                continue;
            };
            if table
                .values
                .insert(key.to_string(), value.to_string())
                .is_some()
            {
                diagnostics.push(format!(
                    "line {}: duplicate `{key}` in [{}]",
                    index + 1,
                    table.header
                ));
            }
        } else {
            diagnostics.push(format!("line {}: unknown manifest syntax", index + 1));
        }
    }
    (tables, diagnostics)
}

/// Drop a `#` comment that is not inside a quoted string.
fn strip_manifest_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// GPU-ready local transform for one animated part, in the block-local frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KineticBerTransform {
    /// Axis `angle_deg` rotates about.
    pub axis: Axis,
    /// Rotation about `axis`, degrees in `[0, 360)`.
    pub angle_deg: f32,
    /// Translation in blocks, block-local frame.
    pub translation: [f32; 3],
    /// Uniform scale multiplier (`1.0` = untouched).
    pub scale: f32,
}

impl KineticBerTransform {
    /// A transform that leaves the part where the block model puts it.
    pub fn identity(axis: Axis) -> Self {
        Self {
            axis,
            angle_deg: 0.0,
            translation: [0.0; 3],
            scale: 1.0,
        }
    }

    /// `true` when this sample does not move the part.
    pub fn is_identity(self) -> bool {
        self.angle_deg == 0.0
            && self.translation == [0.0; 3]
            && (self.scale - 1.0).abs() <= f32::EPSILON
    }
}

/// Half-tooth phase a meshing cogwheel is shifted by: `180° / teeth`.
pub fn cogwheel_half_tooth_deg(large: bool) -> f32 {
    let teeth = if large {
        CREATE_COGWHEEL_LARGE_TEETH
    } else {
        CREATE_COGWHEEL_SMALL_TEETH
    };
    180.0 / teeth as f32
}

/// Mechanical-press stroke curve for one cycle: `0.0` at rest, `1.0` at the
/// bottom of the press, smoothstepped on both the descent
/// ([`CREATE_PRESS_DOWN_FRACTION`] of the cycle) and the return, so the head
/// never snaps at the reversal.
pub fn press_stroke_curve(progress: f32) -> f32 {
    let progress = if progress.is_finite() {
        progress.rem_euclid(1.0)
    } else {
        0.0
    };
    if progress <= CREATE_PRESS_DOWN_FRACTION {
        smoothstep(progress / CREATE_PRESS_DOWN_FRACTION)
    } else {
        smoothstep((1.0 - progress) / (1.0 - CREATE_PRESS_DOWN_FRACTION))
    }
}

/// Cycle progress in `[0, 1)` for a mechanical press that has run
/// `running_ticks` of its [`CREATE_PRESS_CYCLE_TICKS`]-tick animation.
pub fn press_cycle_progress(running_ticks: u64) -> f32 {
    let ticks = running_ticks % CREATE_PRESS_CYCLE_TICKS;
    ticks as f32 / CREATE_PRESS_CYCLE_TICKS as f32
}

/// Belt offset fraction one segment advances per tick at `rpm`: a belt at
/// [`CREATE_MAX_RPM`] crosses one block in
/// [`BELT_SEGMENT_TICKS_AT_MAX_RPM`] ticks, and the rate scales linearly with
/// speed.
pub fn belt_offset_per_tick(rpm: f32) -> f32 {
    if !rpm.is_finite() {
        return 0.0;
    }
    let ceiling = CREATE_MAX_RPM as f32 * BELT_SEGMENT_TICKS_AT_MAX_RPM;
    rpm.abs() / ceiling
}

/// Evaluate one animated part from live kinetic state.
///
/// * `axis` — grid axis the block's state declares (`x`/`y`/`z`).
/// * `rpm` — the served kinetic speed for this block; sign carries direction.
/// * `elapsed_secs` — seconds since the client animation clock started.
/// * `partial_tick` — `[0, 1]` sub-tick remainder for smooth interpolation.
///
/// Rotating parts integrate Create's `rpm * 0.3` degrees per tick, sampled at
/// [`KINETIC_TICKS_PER_SECOND`]; a cogwheel additionally carries its meshing
/// half-tooth phase in its own rotation direction, so a meshing pair — which
/// necessarily spins opposite ways — receives mirrored offsets and their teeth
/// fall into each other's gaps. Non-finite input degrades to the identity
/// transform instead of poisoning GPU matrices.
pub fn evaluate_kinetic_ber_transform(
    part: KineticBerPart,
    axis: Axis,
    rpm: f32,
    elapsed_secs: f32,
    partial_tick: f32,
) -> KineticBerTransform {
    let rpm = if rpm.is_finite() { rpm } else { 0.0 };
    let elapsed_secs = if elapsed_secs.is_finite() {
        elapsed_secs.max(0.0)
    } else {
        0.0
    };
    let partial_tick = if partial_tick.is_finite() {
        partial_tick.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ticks = elapsed_secs * KINETIC_TICKS_PER_SECOND + partial_tick;
    let ticks = if ticks.is_finite() { ticks } else { 0.0 };
    let base_deg = (ticks * rpm * KINETIC_DEG_PER_RPM_TICK).rem_euclid(360.0);

    let mut transform = KineticBerTransform::identity(axis);
    match part {
        KineticBerPart::Shaft | KineticBerPart::WaterWheel => {
            transform.angle_deg = base_deg;
        }
        KineticBerPart::Cogwheel { large } => {
            // Mirror the half-tooth phase so an interlocking pair never lands
            // tooth-on-tooth at the contact line.
            let direction = if rpm > 0.0 {
                1.0
            } else if rpm < 0.0 {
                -1.0
            } else {
                0.0
            };
            transform.angle_deg =
                (base_deg + cogwheel_half_tooth_deg(large) * direction).rem_euclid(360.0);
        }
        KineticBerPart::MechanicalPressHead { progress } => {
            transform.translation[1] = -CREATE_PRESS_STROKE_BLOCKS * press_stroke_curve(progress);
        }
        KineticBerPart::BeltItem {
            offset_along_belt,
            facing,
        } => {
            let base = if offset_along_belt.is_finite() {
                offset_along_belt
            } else {
                0.0
            };
            let offset = (base + partial_tick * belt_offset_per_tick(rpm)).rem_euclid(1.0);
            let (dx, dz) = belt_facing_unit(facing);
            // `offset` 0 is the trailing face, 1 the leading face, so the item
            // enters at -0.5 and leaves at +0.5 of the block centre.
            transform.translation[0] = dx * (offset - 0.5);
            transform.translation[2] = dz * (offset - 0.5);
        }
        KineticBerPart::DepotItem => {}
    }
    transform
}

/// Unit `(x, z)` travel direction of a horizontal belt facing (`0` north,
/// `1` east, `2` south, `3` west; other values wrap).
pub fn belt_facing_unit(facing: u8) -> (f32, f32) {
    match facing % 4 {
        0 => (0.0, -1.0),
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        _ => (-1.0, 0.0),
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod kinetic_ber_tests {
    use super::*;

    fn close(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-4
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(close(actual, expected), "expected {expected}, got {actual}");
    }

    #[test]
    fn kinetic_ber_shaft_angle_follows_rpm_and_partial_tick() {
        // Zero RPM is a genuinely static part: identity, not a spinning 0.
        let at_rest = evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::X, 0.0, 3.0, 0.5);
        assert_eq!(at_rest.axis, Axis::X);
        assert!(at_rest.is_identity());

        // One second at 32 RPM = 20 ticks * 32 * 0.3 = 192 degrees.
        let one_second =
            evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::X, 32.0, 1.0, 0.0);
        assert_close(one_second.angle_deg, 192.0);

        // The sub-tick remainder advances the angle by 32 * 0.3 * 0.5 = 4.8.
        let partial =
            evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::X, 32.0, 1.0, 0.5);
        assert_close(partial.angle_deg, 196.8);

        // Reversed rotation integrates backwards and wraps into [0, 360).
        let reversed =
            evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::X, -32.0, 1.0, 0.0);
        assert_close(reversed.angle_deg, 168.0);

        // 20 * 256 * 0.3 = 1536 degrees = 4 turns + 96 degrees.
        let fast = evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::Z, 256.0, 1.0, 0.0);
        assert_eq!(fast.axis, Axis::Z);
        assert_close(fast.angle_deg, 96.0);
        assert!(KineticBerPart::Shaft.is_rotating());
        assert!(!KineticBerPart::Shaft.is_translating());
    }

    #[test]
    fn kinetic_ber_cogwheel_meshing_half_tooth_offset_pairs_interlock() {
        // Half-tooth = 180 / teeth: 16 teeth -> 11.25, 8 teeth -> 22.5.
        assert_close(cogwheel_half_tooth_deg(false), 11.25);
        assert_close(cogwheel_half_tooth_deg(true), 22.5);
        assert_close(
            cogwheel_half_tooth_deg(true),
            2.0 * cogwheel_half_tooth_deg(false),
        );

        let base = evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::Y, 32.0, 1.0, 0.0);
        assert_close(base.angle_deg, 192.0);

        let small = evaluate_kinetic_ber_transform(
            KineticBerPart::Cogwheel { large: false },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        let large = evaluate_kinetic_ber_transform(
            KineticBerPart::Cogwheel { large: true },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        assert_close(small.angle_deg, 192.0 + 11.25);
        assert_close(large.angle_deg, 192.0 + 22.5);

        // A meshing partner necessarily spins the other way; its half-tooth
        // phase mirrors instead of landing tooth-on-tooth.
        let small_reverse = evaluate_kinetic_ber_transform(
            KineticBerPart::Cogwheel { large: false },
            Axis::Y,
            -32.0,
            1.0,
            0.0,
        );
        assert_close(small_reverse.angle_deg, 168.0 - 11.25);
        assert_close(small_reverse.angle_deg, 360.0 - small.angle_deg);

        // A parked cogwheel carries no phase at all.
        let parked = evaluate_kinetic_ber_transform(
            KineticBerPart::Cogwheel { large: true },
            Axis::Y,
            0.0,
            4.0,
            0.5,
        );
        assert_close(parked.angle_deg, 0.0);
    }

    #[test]
    fn kinetic_ber_water_wheel_uses_the_shaft_rotation_rate() {
        let wheel =
            evaluate_kinetic_ber_transform(KineticBerPart::WaterWheel, Axis::Z, 8.0, 2.0, 0.25);
        let shaft = evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::Z, 8.0, 2.0, 0.25);
        assert_eq!(wheel, shaft);
        // (2.0 * 20 + 0.25) ticks * 8 RPM * 0.3 = 96.6 degrees.
        assert_close(wheel.angle_deg, 96.6);
        assert!(KineticBerPart::WaterWheel.is_rotating());
        assert!(!KineticBerPart::WaterWheel.is_translating());
    }

    #[test]
    fn kinetic_ber_mechanical_press_head_stroke_curve() {
        // Rest -> bottom -> rest, smoothstepped on both legs.
        assert_close(press_stroke_curve(0.0), 0.0);
        assert_close(press_stroke_curve(0.2), 0.5);
        assert_close(press_stroke_curve(CREATE_PRESS_DOWN_FRACTION), 1.0);
        assert_close(press_stroke_curve(0.7), 0.5);
        assert_close(press_stroke_curve(1.0), 0.0);

        let rest = evaluate_kinetic_ber_transform(
            KineticBerPart::MechanicalPressHead { progress: 0.0 },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        assert_eq!(rest.translation, [0.0, 0.0, 0.0]);
        assert_close(rest.angle_deg, 0.0);

        // Bottom of the press: 0.75 blocks below the rest height.
        let bottom = evaluate_kinetic_ber_transform(
            KineticBerPart::MechanicalPressHead {
                progress: CREATE_PRESS_DOWN_FRACTION,
            },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        assert_close(bottom.translation[1], -CREATE_PRESS_STROKE_BLOCKS);
        assert_eq!(bottom.translation[0], 0.0);
        assert_eq!(bottom.translation[2], 0.0);

        // Halfway back up: 0.75 * smoothstep(0.75) = 0.6328125.
        let returning = evaluate_kinetic_ber_transform(
            KineticBerPart::MechanicalPressHead { progress: 0.55 },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        assert_close(returning.translation[1], -0.632_812_5);

        // Progress wraps into one cycle instead of running off the stroke.
        let wrapped = evaluate_kinetic_ber_transform(
            KineticBerPart::MechanicalPressHead { progress: 1.4 },
            Axis::Y,
            32.0,
            1.0,
            0.0,
        );
        assert_close(wrapped.translation[1], -CREATE_PRESS_STROKE_BLOCKS);

        // The press animation clock feeds the stroke directly.
        assert_close(press_cycle_progress(0), 0.0);
        assert_close(press_cycle_progress(CREATE_PRESS_CYCLE_TICKS / 2), 0.5);
        assert_close(press_cycle_progress(CREATE_PRESS_CYCLE_TICKS), 0.0);
    }

    #[test]
    fn kinetic_ber_belt_item_interpolates_along_facing() {
        let centre = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.5,
                facing: 1,
            },
            Axis::Y,
            0.0,
            1.0,
            0.0,
        );
        assert_close(centre.translation[0], 0.0);
        assert_close(centre.translation[2], 0.0);

        // East: the item slides along +X from the trailing to the leading face.
        let east = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.25,
                facing: 1,
            },
            Axis::Y,
            0.0,
            1.0,
            0.0,
        );
        assert_close(east.translation[0], -0.25);
        assert_close(east.translation[2], 0.0);

        // North travels -Z, south +Z, west -X.
        let north = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.75,
                facing: 0,
            },
            Axis::Y,
            0.0,
            1.0,
            0.0,
        );
        assert_close(north.translation[0], 0.0);
        assert_close(north.translation[2], -0.25);
        let south = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.75,
                facing: 2,
            },
            Axis::Y,
            0.0,
            1.0,
            0.0,
        );
        assert_close(south.translation[2], 0.25);
        let west = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.75,
                facing: 3,
            },
            Axis::Y,
            0.0,
            1.0,
            0.0,
        );
        assert_close(west.translation[0], -0.25);

        // Out-of-range facings wrap to the same four directions.
        assert_eq!(belt_facing_unit(5), belt_facing_unit(1));

        // The sub-tick remainder advances the offset at the belt rate: at
        // 256 RPM one tick is 1 / 20 of a segment.
        let advanced = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.5,
                facing: 1,
            },
            Axis::Y,
            256.0,
            4.0,
            1.0,
        );
        assert_close(advanced.translation[0], 0.05);
        assert_close(belt_offset_per_tick(256.0), 0.05);
        assert_close(belt_offset_per_tick(-256.0), 0.05);

        // A stopped belt extrapolates nothing: the served offset is final.
        let stopped = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: 0.5,
                facing: 1,
            },
            Axis::Y,
            0.0,
            4.0,
            1.0,
        );
        assert_close(stopped.translation[0], 0.0);
    }

    #[test]
    fn kinetic_ber_depot_item_is_static_and_non_finite_input_fails_closed() {
        let depot =
            evaluate_kinetic_ber_transform(KineticBerPart::DepotItem, Axis::Y, 256.0, 5.0, 0.5);
        assert!(depot.is_identity());

        // A poisoned kinetic sample must never reach a GPU matrix.
        let poisoned = evaluate_kinetic_ber_transform(
            KineticBerPart::Shaft,
            Axis::X,
            f32::NAN,
            f32::INFINITY,
            f32::NAN,
        );
        assert!(poisoned.is_identity());

        let negative_elapsed =
            evaluate_kinetic_ber_transform(KineticBerPart::Shaft, Axis::X, 32.0, -4.0, 0.0);
        assert_close(negative_elapsed.angle_deg, 0.0);

        let poisoned_belt = evaluate_kinetic_ber_transform(
            KineticBerPart::BeltItem {
                offset_along_belt: f32::NAN,
                facing: 1,
            },
            Axis::Y,
            f32::NAN,
            1.0,
            f32::NAN,
        );
        assert_close(poisoned_belt.translation[0], -0.5);
    }

    #[test]
    fn create_native_manifest_summary_reads_kinetic_ber_capabilities() {
        let manifest = r#"
# Create 6.0.x declarative kinetic/BER capabilities.
schema = "megu-mod/1"

[mod]
id = "create"
name = "Create"
version = "6.0.10"
mc_version_range = "[1.21.1,)"
authors = ["Create authors"]
license = "MIT"
description = "Kinetic facades, belts and presses."

[bundle]
file = "megu-mod-bundle.json"

[capabilities]
read_blocks = true
write_blocks = true
chat_broadcast = false

[[kinetic_part]]
block = "create:shaft"
part = "shaft"
axis = "x"

[[kinetic_part]]
block = "create:cogwheel"
part = "cogwheel"
large = false

[[kinetic_part]]
block = "create:large_cogwheel"
part = "cogwheel"
large = true
axis = "y"

[[kinetic_part]]
block = "create:water_wheel"
part = "water_wheel"

[[kinetic_part]]
block = "create:mechanical_press"
part = "mechanical_press_head"

[[kinetic_part]]
block = "create:belt"
part = "belt_item"

[[kinetic_part]]
block = "create:depot"
part = "depot_item"
"#;
        let summary = create_native_manifest_summary(manifest);
        assert!(summary.is_clean(), "diagnostics: {:?}", summary.diagnostics);
        assert_eq!(summary.schema.as_deref(), Some("megu-mod/1"));
        assert_eq!(summary.mod_id.as_deref(), Some("create"));
        assert_eq!(summary.version.as_deref(), Some("6.0.10"));
        assert_eq!(summary.mc_version_range.as_deref(), Some("[1.21.1,)"));
        assert_eq!(summary.capabilities.len(), 3);
        assert_eq!(summary.capabilities.get("read_blocks"), Some(&true));
        assert_eq!(summary.capabilities.get("chat_broadcast"), Some(&false));

        assert_eq!(summary.parts.len(), 7);
        let shaft = summary.part_for("create:shaft").expect("shaft declared");
        assert_eq!(shaft.kind, KineticBerKind::Shaft);
        assert_eq!(shaft.axis, Some(Axis::X));
        let cog = summary
            .part_for("create:cogwheel")
            .expect("small cogwheel declared");
        assert_eq!(cog.kind, KineticBerKind::Cogwheel { large: false });
        assert_eq!(cog.axis, None);
        let large = summary
            .part_for("create:large_cogwheel")
            .expect("large cogwheel declared");
        assert_eq!(large.kind, KineticBerKind::Cogwheel { large: true });
        assert_eq!(large.axis, Some(Axis::Y));

        // Declared parts resolve to evaluator parts with live runtime values.
        let press = summary
            .part_for("create:mechanical_press")
            .expect("press declared");
        let runtime = KineticBerRuntime {
            press_progress: 0.4,
            belt_offset: 0.25,
            belt_facing: 3,
        };
        assert_eq!(
            press.part(runtime),
            KineticBerPart::MechanicalPressHead { progress: 0.4 }
        );
        let belt = summary.part_for("create:belt").expect("belt declared");
        assert_eq!(
            belt.part(runtime),
            KineticBerPart::BeltItem {
                offset_along_belt: 0.25,
                facing: 3,
            }
        );
        assert_eq!(
            KineticBerKind::DepotItem.part(runtime),
            KineticBerPart::DepotItem
        );

        // Tokens round-trip through the manifest schema.
        assert_eq!(KineticBerKind::Shaft.token(), "shaft");
        assert_eq!(KineticBerKind::Cogwheel { large: true }.token(), "cogwheel");
        assert_eq!(
            KineticBerKind::from_token("cogwheel", true),
            Some(KineticBerKind::Cogwheel { large: true })
        );
        assert_eq!(KineticBerKind::from_token("boiler", false), None);

        // An unknown part is reported instead of silently rendering nothing.
        let broken = create_native_manifest_summary(
            r#"
[mod]
id = "addon"

[[kinetic_part]]
block = "addon:boiler"
part = "boiler"
"#,
        );
        assert!(!broken.is_clean());
        assert_eq!(broken.parts.len(), 0);
        assert!(
            broken
                .diagnostics
                .iter()
                .any(|d| d.contains("unknown part `boiler`")),
            "diagnostics: {:?}",
            broken.diagnostics
        );
    }
}
