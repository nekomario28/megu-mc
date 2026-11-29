// SPDX-License-Identifier: LGPL-3.0-or-later

//! Generic creature / pet mod primitives — pure `std`, zero new dependencies,
//! 100% declarative, and entirely free of mod-specific code.
//!
//! Seven families live here, each driven by data so that **any** creature,
//! animal, or pet mod works out of the box:
//!
//! 1. [`CreatureSpec`]/[`CreatureState`]/[`PetCommandMode`]: a generic tame
//!    & breed state machine. [`interact_with_item`] deterministically
//!    resolves right-click interactions (taming rolls, healing, love mode,
//!    baby-growth acceleration, and the classic `Follow -> Sit -> Wander`
//!    command cycle) while [`try_breed_pair`] and [`tick_lifecycle`] cover
//!    pair breeding, baby growth, breed cooldowns, owner-follow teleports,
//!    and aquatic air suffocation.
//! 2. [`MovementProfile`]: five declarative movement domains (`Land`,
//!    `Amphibious`, `Aquatic`, `GlidingFlight`, `WallClimb`) integrated by
//!    the deterministic [`step_creature_movement`] tick integrator.
//! 3. [`DynamicEntityMetadata`]: a typed, dirty-tracked entity metadata
//!    table with an exact Protocol 767 `0x58` `SetEntityData` dirty-delta
//!    codec so any mod mob can sync animation ids, variants, poses, and
//!    tamed/sitting bitflags without a line of mod-specific code.
//! 4. [`Locomotion`]: extended locomotion domains layered over
//!    [`MovementProfile`] — powered 3D flight ([`steer_powered_flight`]),
//!    depth-holding 3D swimming ([`step_swim`]), ceiling crawling
//!    ([`step_wall_climb`]), and tunnelling ([`step_burrow`]) — dispatched by
//!    one [`step_locomotion`] integrator.
//! 5. [`SleepSchedule`]/[`ActivityCycle`]: nocturnal, diurnal, crepuscular,
//!    and cathemeral day-clock scheduling over the vanilla `24000`-tick day.
//! 6. [`PredationSpec`]/[`flock_steering`]: shared predation, fleeing, and
//!    boids flocking decisions, plus [`BarterSpec`]/[`NestingSpec`] item
//!    trading and nest incubation.
//! 7. [`parse_biome_spawn_rule`]/[`BiomeSpawnTable`]: real NeoForge
//!    `data/<ns>/neoforge/biome_modifier/*.json` spawn rules
//!    (`neoforge:add_spawns` / `neoforge:remove_spawns`) resolved against a
//!    [`BiomeTagIndex`] built from actual biome tag documents.
//!
//! Clean-room note: every rule here is an original declarative design
//! mirroring vanilla's *contracts* (24000-tick baby growth, 600-tick love
//! mode, 10%-of-remaining feeding acceleration, 8-block breed reach,
//! 12-block follow teleport) — no mod code, constants, or data tables are
//! ported.

use std::collections::{BTreeMap, BTreeSet};

use crate::colossal_and_forge::{look_direction, GrowthStageCurve};
use crate::neoforge_wire::{read_varint, write_varint};
use megu_core::json::{parse_json, JsonValue};

// ===========================================================================
// 1. Tamable & breedable state machine
// ===========================================================================

/// The classic three-mode right-click command cycle used across pet and
/// creature mods.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PetCommandMode {
    /// Follow the owner; teleport close when separated by more than
    /// [`OWNER_TELEPORT_DISTANCE`] blocks.
    Follow,
    /// Sit in place; ignore owner movement entirely.
    Sit,
    /// Wander freely without following (only reachable when the spec sets
    /// `supports_wander_mode`).
    Wander,
}

/// Vanilla love-mode duration in ticks (`AgeableMob` uses 600).
pub const LOVE_TICKS: u32 = 600;

/// Vanilla baby maturation time in ticks (20 minutes).
pub const DEFAULT_BABY_GROWTH_TICKS: u32 = 24_000;

/// Vanilla post-breeding parent cooldown in ticks (5 minutes).
pub const DEFAULT_BREED_COOLDOWN_TICKS: u32 = 6_000;

/// Maximum horizontal distance (squared) between two parents for
/// [`try_breed_pair`] to succeed — 8 blocks, matching vanilla's breed reach.
pub const BREED_RANGE_SQ: f64 = 8.0 * 8.0;

/// Separation (squared) beyond which a `Follow`ing pet teleports to its
/// owner — 12 blocks.
pub const OWNER_TELEPORT_DISTANCE_SQ: f64 = 12.0 * 12.0;

/// How far along +X a teleporting pet is placed relative to its owner so it
/// lands beside rather than inside the player.
pub const OWNER_TELEPORT_OFFSET: [f64; 3] = [1.0, 0.0, 0.0];

/// Suffocation damage applied each time an aquatic creature exhausts its
/// `suffocates_in_air_ticks` budget.
pub const AQUATIC_SUFFOCATION_DAMAGE: f32 = 1.0;

/// Declarative description of one creature type's tame/breed/movement
/// contract. Profiles are plain data — loaders may build them from JSON
/// manifests with no Rust changes per mod.
///
/// Item lists accept both `"namespace:item"` literals and `"#namespace:tag"`
/// tag references, resolved against the caller-supplied tag set of the held
/// item.
#[derive(Clone, Debug, PartialEq)]
pub struct CreatureSpec {
    /// Entity type id (e.g. `"anyzoo:bear"`). Babies spawned by
    /// [`try_breed_pair`] inherit this id, and parents must match it.
    pub entity_type: String,
    /// Maximum health; also the clamp applied to healing.
    pub max_health: f32,
    /// Items (or `#tags`) that trigger a taming roll on an untamed creature.
    pub tame_items: Vec<String>,
    /// Probability in `[0, 1]` that one taming item use succeeds.
    pub tame_chance: f32,
    /// Items (or `#tags`) that put a ready adult into love mode and
    /// accelerate a baby's growth.
    pub breed_items: Vec<String>,
    /// `(item_or_tag, heal_amount)` entries usable on a hurt tamed creature.
    pub heal_items: Vec<(String, f32)>,
    /// Ticks a baby takes to reach adulthood (default
    /// [`DEFAULT_BABY_GROWTH_TICKS`]).
    pub baby_growth_ticks: u32,
    /// Ticks parents must wait before breeding again (default
    /// [`DEFAULT_BREED_COOLDOWN_TICKS`]).
    pub breed_cooldown_ticks: u32,
    /// Whether the command cycle includes `Wander` (`Follow -> Sit -> Wander`
    /// when true, `Follow <-> Sit` when false).
    pub supports_wander_mode: bool,
    /// Informational flag for birds/perch pets that can ride a shoulder;
    /// carried through for profile consumers, not enforced here.
    pub can_shoulder_perch: bool,
    /// Informational flag marking the creature mountable once tamed.
    pub rideable_when_tamed: bool,
    /// Movement domain used by [`step_creature_movement`] and air rules used
    /// by [`tick_lifecycle`].
    pub movement: MovementProfile,
}

/// Per-entity runtime state for the tame/breed/follow lifecycle.
///
/// `age` follows the vanilla convention: negative while a baby (counting up
/// to 0 at adulthood), `0` for an adult.
#[derive(Clone, Debug, PartialEq)]
pub struct CreatureState {
    /// Unique runtime id; breeding requires distinct ids.
    pub entity_id: u64,
    /// Entity type id; must equal the partner's and the spec's to breed.
    pub entity_type: String,
    /// Taming owner's UUID (RFC 4122 byte form), `None` while wild.
    pub owner_uuid: Option<[u8; 16]>,
    /// Current command mode; forced to [`PetCommandMode::Follow`] on tame.
    pub command_mode: PetCommandMode,
    /// Current health, clamped to `spec.max_health` by healing.
    pub health: f32,
    /// Vanilla-style age: `< 0` counts up toward adulthood at `0`.
    pub age: i32,
    /// Remaining love-mode ticks (`> 0` while seeking a partner).
    pub in_love_ticks: u32,
    /// Remaining post-breeding cooldown ticks.
    pub breed_cooldown_ticks: u32,
    /// Current position, used for breed reach and follow teleports.
    pub pos: [f64; 3],
    /// Ticks spent out of water while `Aquatic`; reset on re-submersion.
    pub out_of_water_ticks: u32,
}

impl CreatureState {
    /// A fresh wild adult of `entity_type` at `pos`.
    pub fn new(entity_id: u64, entity_type: impl Into<String>, health: f32, pos: [f64; 3]) -> Self {
        Self {
            entity_id,
            entity_type: entity_type.into(),
            owner_uuid: None,
            command_mode: PetCommandMode::Wander,
            health,
            age: 0,
            in_love_ticks: 0,
            breed_cooldown_ticks: 0,
            pos,
            out_of_water_ticks: 0,
        }
    }

    /// `true` while `age < 0`.
    pub fn is_baby(&self) -> bool {
        self.age < 0
    }

    /// `true` once any owner is recorded.
    pub fn is_tamed(&self) -> bool {
        self.owner_uuid.is_some()
    }

    /// `true` when `uuid` is the recorded owner.
    pub fn owned_by(&self, uuid: &[u8; 16]) -> bool {
        self.owner_uuid.as_ref() == Some(uuid)
    }

    /// Lifetime ticks for growth-curve staging — the bridge into
    /// [`crate::colossal_and_forge::GrowthStageCurve`].
    ///
    /// `age` follows the vanilla convention (negative while a baby, `0`
    /// for a fresh adult); colossal-creature hosts may keep incrementing
    /// `age` past `0` to count lifetime beyond vanilla maturity.
    /// `birth_age_ticks` is the gestation/maturation length encoded as a
    /// negative `age` at spawn (e.g. `spec.baby_growth_ticks`), so the
    /// returned counter is exactly `birth_age_ticks + age` clamped at
    /// `0` — ticks lived since spawn.
    pub fn growth_age_ticks(&self, birth_age_ticks: u32) -> u64 {
        (birth_age_ticks as i64 + i64::from(self.age)).max(0) as u64
    }

    /// `1..=5` growth stage under `curve` for this creature's lifetime.
    pub fn growth_stage(&self, curve: &GrowthStageCurve, birth_age_ticks: u32) -> u8 {
        curve.stage_for_age_ticks(self.growth_age_ticks(birth_age_ticks))
    }

    /// Effective maximum health: `spec.max_health` scaled by the growth
    /// curve's smooth health multiplier at this creature's lifetime.
    pub fn effective_max_health(
        &self,
        spec: &CreatureSpec,
        curve: &GrowthStageCurve,
        birth_age_ticks: u32,
    ) -> f32 {
        (spec.max_health
            * curve.max_health_multiplier_at(self.growth_age_ticks(birth_age_ticks)))
        .max(0.0)
    }

    /// `true` once this creature's growth stage unlocks mounted flight.
    pub fn flight_unlocked(&self, curve: &GrowthStageCurve, birth_age_ticks: u32) -> bool {
        curve.flight_unlocked_at(self.growth_age_ticks(birth_age_ticks))
    }
}

/// One list entry: `#namespace:tag` matches when `held_item_tags` contains
/// `namespace:tag`; anything else requires exact string equality.
fn entry_matches(entry: &str, held_item: &str, held_item_tags: &BTreeSet<String>) -> bool {
    match entry.strip_prefix('#') {
        Some(tag) => held_item_tags.contains(tag),
        None => entry == held_item,
    }
}

/// `true` when any entry in `list` matches the held item or one of its tags.
fn list_matches(list: &[String], held_item: &str, held_item_tags: &BTreeSet<String>) -> bool {
    list.iter()
        .any(|entry| entry_matches(entry, held_item, held_item_tags))
}

/// Outcome of [`interact_with_item`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CreatureInteractResult {
    /// Nothing matched — no item consumed, no state changed.
    Ignored,
    /// The creature is tamed but `actor_uuid` is not the owner: ownership
    /// is never stolen and command mode is never toggled.
    NotOwner,
    /// A tame item was consumed; `succeeded` reports the `rng_roll` verdict.
    TameAttempt {
        /// `rng_roll < tame_chance`: ownership was set and mode is `Follow`.
        succeeded: bool,
    },
    /// A heal item was consumed on a hurt creature.
    Healed {
        /// Health actually restored (clamped to `max_health`).
        healed: f32,
    },
    /// A breed item was consumed; the creature is in love for
    /// [`LOVE_TICKS`].
    LoveModeStarted,
    /// A breed item was consumed by a baby; its remaining growth shrank by
    /// 10% of the remaining time (vanilla `AgeableMob.ageUp` behaviour).
    BabyGrowthAccelerated,
    /// An empty-hand owner click advanced the command cycle.
    CommandModeChanged {
        /// Mode now active.
        new_mode: PetCommandMode,
    },
}

impl CreatureInteractResult {
    /// Whether the interaction consumed one of the held item.
    pub fn consumed_item(&self) -> bool {
        matches!(
            self,
            Self::TameAttempt { .. }
                | Self::Healed { .. }
                | Self::LoveModeStarted
                | Self::BabyGrowthAccelerated
        )
    }
}

/// Deterministic right-click resolution shared by every pet mod:
///
/// * **Untamed** + matching `tame_items` — consumes 1 item, succeeds when
///   `rng_roll < spec.tame_chance`; on success the actor becomes owner and
///   the mode is forced to `Follow`.
/// * **Owner** + matching `heal_items` while `health < max_health` — heals
///   and consumes 1 item (checked before breed items, so a hurt creature is
///   patched up before it can breed, mirroring vanilla priority).
/// * **Owner** + matching `breed_items` — a baby consumes the item to shed
///   10% of its remaining growth; a ready adult (`age >= 0`, no love
///   active, cooldown elapsed) consumes it and enters love mode.
/// * **Owner** + empty hand — cycles `Follow -> Sit -> Wander -> Follow`,
///   or `Follow <-> Sit` when `!spec.supports_wander_mode`.
/// * **Non-owner** — always [`CreatureInteractResult::NotOwner`]: nothing
///   is consumed, ownership and command mode are never touched.
///
/// `held_item` is `None` for an empty hand; `held_item_tags` is the set of
/// item-tag ids (`"namespace:tag"`) the held item belongs to.
pub fn interact_with_item(
    state: &mut CreatureState,
    spec: &CreatureSpec,
    actor_uuid: &[u8; 16],
    held_item: Option<&str>,
    held_item_tags: &BTreeSet<String>,
    rng_roll: f32,
) -> CreatureInteractResult {
    let Some(owner) = state.owner_uuid else {
        // Wild creature: only a matching tame item does anything.
        if let Some(item) = held_item {
            if list_matches(&spec.tame_items, item, held_item_tags) {
                let succeeded = rng_roll < spec.tame_chance;
                if succeeded {
                    state.owner_uuid = Some(*actor_uuid);
                    state.command_mode = PetCommandMode::Follow;
                }
                return CreatureInteractResult::TameAttempt { succeeded };
            }
        }
        return CreatureInteractResult::Ignored;
    };

    if owner != *actor_uuid {
        return CreatureInteractResult::NotOwner;
    }

    let Some(item) = held_item else {
        let new_mode = match state.command_mode {
            PetCommandMode::Follow => PetCommandMode::Sit,
            PetCommandMode::Sit if spec.supports_wander_mode => PetCommandMode::Wander,
            PetCommandMode::Sit | PetCommandMode::Wander => PetCommandMode::Follow,
        };
        state.command_mode = new_mode;
        return CreatureInteractResult::CommandModeChanged { new_mode };
    };

    // A hurt creature is healed before it can breed, matching vanilla's
    // food-heals-injured-pet priority.
    if state.health < spec.max_health {
        if let Some((_, amount)) = spec
            .heal_items
            .iter()
            .find(|(entry, _)| entry_matches(entry, item, held_item_tags))
        {
            let healed = amount.min(spec.max_health - state.health);
            state.health += healed;
            return CreatureInteractResult::Healed { healed };
        }
    }

    if list_matches(&spec.breed_items, item, held_item_tags) {
        if state.is_baby() {
            let boost = (-state.age / 10).max(1);
            state.age = (state.age + boost).min(0);
            return CreatureInteractResult::BabyGrowthAccelerated;
        }
        if state.in_love_ticks == 0 && state.breed_cooldown_ticks == 0 {
            state.in_love_ticks = LOVE_TICKS;
            return CreatureInteractResult::LoveModeStarted;
        }
    }

    CreatureInteractResult::Ignored
}

/// Everything needed to spawn the baby produced by [`try_breed_pair`].
#[derive(Clone, Debug, PartialEq)]
pub struct BabySpawnSpec {
    /// Inherited entity type id.
    pub entity_type: String,
    /// Preserved when both parents share one owner; `None` otherwise.
    pub owner_uuid: Option<[u8; 16]>,
    /// Initial vanilla-style age: `-baby_growth_ticks`.
    pub age: i32,
    /// Midpoint between the parents.
    pub pos: [f64; 3],
    /// Baby's health, equal to the spec's `max_health`.
    pub health: f32,
}

/// Attempt to breed `a` with `b` under `spec`.
///
/// Both parents must be adults (`age >= 0`) in love (`in_love_ticks > 0`),
/// have distinct `entity_id`s, share `spec.entity_type`, and stand within 8
/// blocks of each other. On success both parents leave love mode and start
/// `spec.breed_cooldown_ticks`; the baby keeps the owner only when both
/// parents are owned by the same player.
pub fn try_breed_pair(
    a: &mut CreatureState,
    b: &mut CreatureState,
    spec: &CreatureSpec,
) -> Option<BabySpawnSpec> {
    let breedable = a.entity_id != b.entity_id
        && a.entity_type == spec.entity_type
        && b.entity_type == spec.entity_type
        && a.in_love_ticks > 0
        && b.in_love_ticks > 0
        && !a.is_baby()
        && !b.is_baby()
        && dist_sq(a.pos, b.pos) <= BREED_RANGE_SQ;
    if !breedable {
        return None;
    }

    a.in_love_ticks = 0;
    b.in_love_ticks = 0;
    a.breed_cooldown_ticks = spec.breed_cooldown_ticks;
    b.breed_cooldown_ticks = spec.breed_cooldown_ticks;

    let owner_uuid = match (a.owner_uuid, b.owner_uuid) {
        (Some(oa), Some(ob)) if oa == ob => Some(oa),
        _ => None,
    };
    Some(BabySpawnSpec {
        entity_type: spec.entity_type.clone(),
        owner_uuid,
        age: -(spec.baby_growth_ticks as i32),
        pos: [
            (a.pos[0] + b.pos[0]) * 0.5,
            (a.pos[1] + b.pos[1]) * 0.5,
            (a.pos[2] + b.pos[2]) * 0.5,
        ],
        health: spec.max_health,
    })
}

/// Per-tick environmental inputs to [`tick_lifecycle`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LifecycleInput {
    /// Owner's position when the owner is loaded in the same dimension;
    /// `None` disables follow teleports this tick.
    pub owner_pos: Option<[f64; 3]>,
    /// Whether the creature's head is currently submerged.
    pub in_water: bool,
}

/// Events produced by one [`tick_lifecycle`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LifecycleEvents {
    /// The creature teleported to its owner this tick.
    pub teleported_to_owner: bool,
    /// Suffocation damage dealt this tick (aquatic profiles only).
    pub suffocation_damage: f32,
    /// `age` reached `0` this tick — the baby just became an adult.
    pub grew_up: bool,
}

/// Advance one creature one tick: baby maturation, love-mode and breed
/// cooldown countdowns, aquatic air suffocation, and the `Follow`-mode
/// owner teleport.
///
/// * `age < 0` increments toward `0`; reaching `0` sets
///   [`LifecycleEvents::grew_up`].
/// * `in_love_ticks` and `breed_cooldown_ticks` saturate-decrement.
/// * `Aquatic` profiles accumulate `out_of_water_ticks` while dry; each
///   full `suffocates_in_air_ticks` budget deals
///   [`AQUATIC_SUFFOCATION_DAMAGE`] and restarts the timer.
/// * A `Follow`ing owned creature more than 12 blocks from `owner_pos`
///   teleports to `owner_pos + `[`OWNER_TELEPORT_OFFSET`]; `Sit` and
///   `Wander` never teleport.
pub fn tick_lifecycle(
    state: &mut CreatureState,
    spec: &CreatureSpec,
    input: &LifecycleInput,
) -> LifecycleEvents {
    let mut events = LifecycleEvents::default();

    if state.age < 0 {
        state.age += 1;
        events.grew_up = state.age == 0;
    }
    state.in_love_ticks = state.in_love_ticks.saturating_sub(1);
    state.breed_cooldown_ticks = state.breed_cooldown_ticks.saturating_sub(1);

    if let MovementProfile::Aquatic {
        suffocates_in_air_ticks,
        ..
    } = spec.movement
    {
        if input.in_water {
            state.out_of_water_ticks = 0;
        } else {
            state.out_of_water_ticks += 1;
            if state.out_of_water_ticks >= suffocates_in_air_ticks {
                state.out_of_water_ticks = 0;
                state.health = (state.health - AQUATIC_SUFFOCATION_DAMAGE).max(0.0);
                events.suffocation_damage = AQUATIC_SUFFOCATION_DAMAGE;
            }
        }
    } else {
        state.out_of_water_ticks = 0;
    }

    if state.command_mode == PetCommandMode::Follow && state.is_tamed() {
        if let Some(owner_pos) = input.owner_pos {
            if dist_sq(state.pos, owner_pos) > OWNER_TELEPORT_DISTANCE_SQ {
                state.pos = [
                    owner_pos[0] + OWNER_TELEPORT_OFFSET[0],
                    owner_pos[1] + OWNER_TELEPORT_OFFSET[1],
                    owner_pos[2] + OWNER_TELEPORT_OFFSET[2],
                ];
                events.teleported_to_owner = true;
            }
        }
    }

    events
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

// ===========================================================================
// 2. Movement profiles
// ===========================================================================

/// Per-tick gravity acceleration applied to airborne creatures (blocks per
/// tick squared, matching vanilla's `0.08`).
pub const GRAVITY_PER_TICK: f64 = 0.08;

/// Terminal downward speed for non-gliding creatures (vanilla `~3.92`).
pub const TERMINAL_FALL_SPEED: f64 = 3.92;

/// Reduced gravity used while submerged (blocks per tick squared).
pub const WATER_GRAVITY_PER_TICK: f64 = 0.02;

/// Downward speed cap for submerged non-swimmers.
pub const WATER_SINK_SPEED: f64 = 0.5;

/// Declarative movement domain of a [`CreatureSpec`]. Each variant carries
/// the speeds [`step_creature_movement`] integrates per tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MovementProfile {
    /// Ordinary terrestrial locomotion at `ground_speed`.
    Land {
        /// Horizontal control speed on solid ground (blocks/tick).
        ground_speed: f64,
    },
    /// Split-domain locomotion: `land_speed` dry, `swim_speed` submerged.
    Amphibious {
        /// Horizontal speed on land.
        land_speed: f64,
        /// Full 3-axis speed in water.
        swim_speed: f64,
    },
    /// Water-only locomotion; helpless and suffocating in air.
    Aquatic {
        /// Full 3-axis speed in water.
        swim_speed: f64,
        /// Out-of-water tick budget between
        /// [`AQUATIC_SUFFOCATION_DAMAGE`] hits (enforced by
        /// [`tick_lifecycle`]).
        suffocates_in_air_ticks: u32,
    },
    /// Flying/gliding locomotion: full fly control off the ground, ordinary
    /// walk speed while grounded, gravity scaled by `glide_fall_scale`
    /// whenever the creature is not actively climbing.
    GlidingFlight {
        /// Horizontal speed while on the ground.
        ground_speed: f64,
        /// Horizontal and climb speed while airborne.
        fly_speed: f64,
        /// Gravity multiplier while gliding (`1.0` = normal fall, `0.0` =
        /// hover, typical birds `0.1..=0.4`).
        glide_fall_scale: f64,
    },
    /// Terrestrial locomotion that converts wall contact into vertical
    /// climb speed.
    WallClimb {
        /// Horizontal speed on the ground.
        ground_speed: f64,
        /// Upward speed while pressed against a wall.
        climb_speed: f64,
    },
}

/// Advance one creature's motion by one tick under its [`MovementProfile`].
///
/// `desired_dir` is the controller's intent: its `x`/`z` components scale
/// the horizontal speed directly and its `y` component expresses climb /
/// dive / flap intent. The integrator is deterministic and mirrors
/// vanilla's domain split:
///
/// * `Land` — horizontal control at `ground_speed`; ordinary gravity in
///   air, slowed sinking while submerged (a `desired_dir.y > 0` input
///   paddles upward).
/// * `Amphibious` — `land_speed` rules dry ground exactly like `Land`;
///   while `in_water` the creature has full 3-axis authority at
///   `swim_speed`.
/// * `Aquatic` — full 3-axis `swim_speed` while submerged; out of water it
///   has no horizontal control and simply falls.
/// * `GlidingFlight` — `ground_speed` walk while `on_ground`; otherwise
///   `fly_speed` horizontal control, `desired_dir.y > 0` flaps upward, and
///   otherwise gravity is damped by `glide_fall_scale`.
/// * `WallClimb` — walks like `Land`, but while `against_wall` any upward
///   or horizontal intent produces `climb_speed` ascent, a downward intent
///   produces a controlled descent, and no intent clings in place.
///
/// Returns `(new_pos, new_vel)` where `new_pos = pos + new_vel`.
pub fn step_creature_movement(
    profile: &MovementProfile,
    pos: [f64; 3],
    vel: [f64; 3],
    desired_dir: [f64; 3],
    in_water: bool,
    on_ground: bool,
    against_wall: bool,
) -> ([f64; 3], [f64; 3]) {
    let horizontal_intent = desired_dir[0] != 0.0 || desired_dir[2] != 0.0;
    let new_vel = match *profile {
        MovementProfile::Land { ground_speed } => [
            desired_dir[0] * ground_speed,
            land_vertical(vel[1], desired_dir[1], ground_speed, in_water, on_ground),
            desired_dir[2] * ground_speed,
        ],
        MovementProfile::Amphibious {
            land_speed,
            swim_speed,
        } => {
            if in_water {
                [
                    desired_dir[0] * swim_speed,
                    desired_dir[1] * swim_speed,
                    desired_dir[2] * swim_speed,
                ]
            } else {
                [
                    desired_dir[0] * land_speed,
                    land_vertical(vel[1], desired_dir[1], land_speed, in_water, on_ground),
                    desired_dir[2] * land_speed,
                ]
            }
        }
        MovementProfile::Aquatic { swim_speed, .. } => {
            if in_water {
                [
                    desired_dir[0] * swim_speed,
                    desired_dir[1] * swim_speed,
                    desired_dir[2] * swim_speed,
                ]
            } else if on_ground {
                [0.0, 0.0, 0.0]
            } else {
                [
                    0.0,
                    (vel[1] - GRAVITY_PER_TICK).max(-TERMINAL_FALL_SPEED),
                    0.0,
                ]
            }
        }
        MovementProfile::GlidingFlight {
            ground_speed,
            fly_speed,
            glide_fall_scale,
        } => {
            if on_ground {
                [
                    desired_dir[0] * ground_speed,
                    0.0,
                    desired_dir[2] * ground_speed,
                ]
            } else {
                let vy = if desired_dir[1] > 0.0 {
                    desired_dir[1] * fly_speed
                } else {
                    let sink = if in_water {
                        WATER_GRAVITY_PER_TICK
                    } else {
                        GRAVITY_PER_TICK
                    } * glide_fall_scale;
                    (vel[1] - sink).max(-TERMINAL_FALL_SPEED * glide_fall_scale)
                };
                [desired_dir[0] * fly_speed, vy, desired_dir[2] * fly_speed]
            }
        }
        MovementProfile::WallClimb {
            ground_speed,
            climb_speed,
        } => {
            let vy = if against_wall {
                if desired_dir[1] < 0.0 {
                    desired_dir[1] * climb_speed
                } else if desired_dir[1] > 0.0 || horizontal_intent {
                    climb_speed
                } else {
                    0.0
                }
            } else {
                land_vertical(vel[1], desired_dir[1], ground_speed, in_water, on_ground)
            };
            [
                desired_dir[0] * ground_speed,
                vy,
                desired_dir[2] * ground_speed,
            ]
        }
    };
    (
        [
            pos[0] + new_vel[0],
            pos[1] + new_vel[1],
            pos[2] + new_vel[2],
        ],
        new_vel,
    )
}

/// Shared vertical integrator for ground-bound profiles: zero velocity on
/// solid ground, gravity-limited fall in air, capped sinking in water with
/// a `desired_y > 0` paddle.
fn land_vertical(vel_y: f64, desired_y: f64, speed: f64, in_water: bool, on_ground: bool) -> f64 {
    if in_water {
        if desired_y > 0.0 {
            desired_y * speed * 0.5
        } else {
            (vel_y - WATER_GRAVITY_PER_TICK).max(-WATER_SINK_SPEED)
        }
    } else if on_ground {
        0.0
    } else {
        (vel_y - GRAVITY_PER_TICK).max(-TERMINAL_FALL_SPEED)
    }
}

// ===========================================================================
// 3. Dynamic entity metadata (Protocol 767 `0x58` SetEntityData)
// ===========================================================================

/// Clientbound Play `SetEntityData` packet id for protocol 767 (1.21.1).
pub const SET_ENTITY_DATA_PACKET_ID_767: u8 = 0x58;

/// Entry-stream terminator byte appended after the last metadata entry.
pub const METADATA_TERMINATOR: u8 = 0xFF;

/// Highest usable slot index — `0xFF` is the wire terminator.
pub const METADATA_MAX_SLOT: u8 = 0xFE;

/// Maximum UTF-8 length a `MetaValue::String` may carry, matching the
/// vanilla `FriendlyByteBuf` cap.
pub const MAX_METADATA_STRING_LEN: usize = 32_767;

// Wire type ids for protocol 767 entity metadata serializers.
const META_TYPE_BYTE: u8 = 0;
const META_TYPE_VARINT: u8 = 1;
const META_TYPE_FLOAT: u8 = 3;
const META_TYPE_STRING: u8 = 4;
const META_TYPE_BOOL: u8 = 8;
const META_TYPE_OPTIONAL_UUID: u8 = 13;
const META_TYPE_POSE: u8 = 21;

/// A typed entity-metadata value covering the serializers creature mods
/// actually need: flag bytes, counters, animation id floats, variant name
/// strings, booleans, owner UUIDs, and entity poses.
#[derive(Clone, Debug, PartialEq)]
pub enum MetaValue {
    /// Serializer `0` — one signed byte (tamed/sitting/bitflag masks).
    Byte(i8),
    /// Serializer `1` — VarInt (variant ordinals, counters).
    VarInt(i32),
    /// Serializer `3` — big-endian `f32` (animation phase, scale).
    Float(f32),
    /// Serializer `4` — VarInt-length UTF-8 (variant names, custom keys).
    String(String),
    /// Serializer `8` — one byte `0`/`1`.
    Bool(bool),
    /// Serializer `13` — presence byte + optional 16-byte UUID (owner id).
    OptionalUuid(Option<[u8; 16]>),
    /// Serializer `21` — VarInt pose ordinal (`0` = standing, `2` =
    /// sleeping, `7` = sitting, ...).
    Pose(u8),
}

impl MetaValue {
    fn type_id(&self) -> u8 {
        match self {
            Self::Byte(_) => META_TYPE_BYTE,
            Self::VarInt(_) => META_TYPE_VARINT,
            Self::Float(_) => META_TYPE_FLOAT,
            Self::String(_) => META_TYPE_STRING,
            Self::Bool(_) => META_TYPE_BOOL,
            Self::OptionalUuid(_) => META_TYPE_OPTIONAL_UUID,
            Self::Pose(_) => META_TYPE_POSE,
        }
    }

    fn encode_value(&self, out: &mut Vec<u8>) {
        match self {
            Self::Byte(v) => out.push(*v as u8),
            Self::VarInt(v) => write_varint(out, *v as u32),
            Self::Float(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
            Self::String(s) => {
                write_varint(out, s.len() as u32);
                out.extend_from_slice(s.as_bytes());
            }
            Self::Bool(v) => out.push(u8::from(*v)),
            Self::OptionalUuid(uuid) => match uuid {
                Some(bytes) => {
                    out.push(1);
                    out.extend_from_slice(bytes);
                }
                None => out.push(0),
            },
            Self::Pose(v) => write_varint(out, u32::from(*v)),
        }
    }

    fn decode_value(type_id: u8, bytes: &[u8], cursor: &mut usize) -> Option<Self> {
        match type_id {
            META_TYPE_BYTE => {
                let v = *bytes.get(*cursor)? as i8;
                *cursor += 1;
                Some(Self::Byte(v))
            }
            META_TYPE_VARINT => Some(Self::VarInt(read_varint(bytes, cursor)? as i32)),
            META_TYPE_FLOAT => {
                let bits = u32::from_be_bytes(bytes.get(*cursor..*cursor + 4)?.try_into().ok()?);
                *cursor += 4;
                Some(Self::Float(f32::from_bits(bits)))
            }
            META_TYPE_STRING => {
                let len = read_varint(bytes, cursor)? as usize;
                if len > MAX_METADATA_STRING_LEN {
                    return None;
                }
                let slice = bytes.get(*cursor..*cursor + len)?;
                *cursor += len;
                std::str::from_utf8(slice)
                    .ok()
                    .map(|s| Self::String(s.to_string()))
            }
            META_TYPE_BOOL => match *bytes.get(*cursor)? {
                0 => {
                    *cursor += 1;
                    Some(Self::Bool(false))
                }
                1 => {
                    *cursor += 1;
                    Some(Self::Bool(true))
                }
                _ => None,
            },
            META_TYPE_OPTIONAL_UUID => match *bytes.get(*cursor)? {
                0 => {
                    *cursor += 1;
                    Some(Self::OptionalUuid(None))
                }
                1 => {
                    let uuid: [u8; 16] = bytes.get(*cursor + 1..*cursor + 17)?.try_into().ok()?;
                    *cursor += 17;
                    Some(Self::OptionalUuid(Some(uuid)))
                }
                _ => None,
            },
            META_TYPE_POSE => {
                let v = read_varint(bytes, cursor)?;
                u8::try_from(v).ok().map(Self::Pose)
            }
            _ => None,
        }
    }
}

/// Typed entity-metadata table with dirty tracking.
///
/// Slots `0..=`[`METADATA_MAX_SLOT`] hold one [`MetaValue`] each;
/// [`set`](Self::set) marks a slot dirty only when the value actually
/// changes, so [`encode_dirty_delta`](Self::encode_dirty_delta) emits the
/// minimal `0x58` delta.
#[derive(Clone, Debug, Default)]
pub struct DynamicEntityMetadata {
    slots: BTreeMap<u8, MetaValue>,
    dirty: BTreeSet<u8>,
}

impl DynamicEntityMetadata {
    /// An empty, clean table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current value at `slot`, if any.
    pub fn get(&self, slot: u8) -> Option<&MetaValue> {
        self.slots.get(&slot)
    }

    /// Store `value` at `slot`, marking it dirty only when it differs from
    /// the current value.
    ///
    /// Returns `false` (no store, no dirty mark) when `slot` is the
    /// reserved `0xFF` terminator, when an oversized `String` would exceed
    /// [`MAX_METADATA_STRING_LEN`], or when the slot already holds an equal
    /// value.
    pub fn set(&mut self, slot: u8, value: MetaValue) -> bool {
        if slot > METADATA_MAX_SLOT {
            return false;
        }
        if let MetaValue::String(s) = &value {
            if s.len() > MAX_METADATA_STRING_LEN {
                return false;
            }
        }
        if self.slots.get(&slot) == Some(&value) {
            return false;
        }
        self.slots.insert(slot, value);
        self.dirty.insert(slot);
        true
    }

    /// `true` when at least one slot has unsent changes.
    pub fn has_dirty_slots(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// `true` when `slot` has an unsent change.
    pub fn is_dirty(&self, slot: u8) -> bool {
        self.dirty.contains(&slot)
    }

    /// Dirty slot indices in ascending order.
    pub fn dirty_slots(&self) -> impl Iterator<Item = u8> + '_ {
        self.dirty.iter().copied()
    }

    /// Forget every dirty mark without emitting a packet.
    pub fn clear_dirty(&mut self) {
        self.dirty.clear();
    }

    /// Encode the dirty entries as a Protocol 767 `0x58` entry stream —
    /// `index | type | value` tuples in ascending slot order followed by
    /// the `0xFF` terminator — and clear the dirty set.
    pub fn encode_dirty_delta(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        for slot in self.dirty.iter().copied() {
            if let Some(value) = self.slots.get(&slot) {
                out.push(slot);
                write_varint(&mut out, u32::from(value.type_id()));
                value.encode_value(&mut out);
            }
        }
        out.push(METADATA_TERMINATOR);
        self.dirty.clear();
        out
    }
}

/// Build a complete clientbound `0x58` `SetEntityData` body for protocol
/// 767: `VarInt(packet_id) | VarInt(entity_id) | dirty entries | 0xFF`.
/// Clears `meta`'s dirty set.
pub fn build_set_entity_data_0x58(entity_id: i32, meta: &mut DynamicEntityMetadata) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, u32::from(SET_ENTITY_DATA_PACKET_ID_767));
    write_varint(&mut out, entity_id as u32);
    out.extend_from_slice(&meta.encode_dirty_delta());
    out
}

/// Decode a Protocol 767 `0x58` entry stream (`index | type | value`
/// tuples terminated by `0xFF`) into a slot table.
///
/// Fail-closed: returns `None` on a missing terminator, truncation,
/// unknown type id, oversized or non-UTF-8 string, out-of-range pose, or
/// trailing bytes after the terminator.
pub fn decode_metadata_entries(bytes: &[u8]) -> Option<BTreeMap<u8, MetaValue>> {
    let mut cursor = 0usize;
    let mut slots = BTreeMap::new();
    loop {
        let index = *bytes.get(cursor)?;
        cursor += 1;
        if index == METADATA_TERMINATOR {
            // Strict frame: the terminator must be the last byte.
            return (cursor == bytes.len()).then_some(slots);
        }
        let type_id = u8::try_from(read_varint(bytes, &mut cursor)?).ok()?;
        let value = MetaValue::decode_value(type_id, bytes, &mut cursor)?;
        slots.insert(index, value);
    }
}

// ===========================================================================
// 4. Extended locomotion domains — powered flight, 3D swim, ceilings, burrows
// ===========================================================================

/// Additional locomotion domains layered *on top of* [`MovementProfile`].
///
/// [`MovementProfile`] stays a closed five-variant enum: `unified_bundle`
/// exhaustively matches it when serializing a creature spec, so new domains
/// arrive through this additive wrapper instead of breaking that consumer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Locomotion {
    /// Exactly the classic [`MovementProfile`] behaviour.
    Profile(MovementProfile),
    /// Powered 3D flight — the `GlidingFlight` upgrade.
    PoweredFlight(PoweredFlightSpec),
    /// 3D aquatic swimming with depth-band buoyancy.
    Swim3d(SwimSpec),
    /// Wall and ceiling climbing.
    WallClimb(WallClimbSpec),
    /// Terrestrial walking that can also tunnel under the surface.
    Burrow {
        /// Surface locomotion used whenever the creature is not tunnelling.
        profile: MovementProfile,
        /// Tunnelling parameters.
        burrow: BurrowSpec,
    },
}

/// Environmental facts one [`step_locomotion`] call needs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocomotionEnv {
    /// Submerged in water.
    pub in_water: bool,
    /// Standing on solid ground.
    pub on_ground: bool,
    /// Pressed against a climbable wall.
    pub against_wall: bool,
    /// Hanging from a ceiling.
    pub on_ceiling: bool,
    /// Currently tunnelling below the surface.
    pub underground: bool,
    /// Water or terrain surface height above the creature, when known.
    pub surface_y: Option<f64>,
    /// Steering target for domains that chase a point.
    pub target: Option<[f64; 3]>,
}

fn sane_positive(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// Powered-flight parameters for 3D aerial locomotion (dragons, birds, bats,
/// flying insects).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoweredFlightSpec {
    /// Cruise speed in blocks per tick.
    pub cruise_speed: f64,
    /// Hard speed cap, in blocks per tick.
    pub max_speed: f64,
    /// Largest upward speed while climbing.
    pub climb_speed: f64,
    /// Largest downward speed while diving.
    pub dive_speed: f64,
    /// Largest yaw/pitch change per tick, in radians.
    pub turn_rate_per_tick: f64,
    /// Absolute pitch limit, in radians.
    pub max_pitch: f64,
    /// Roll (radians) generated per radian of yaw change.
    pub bank_per_yaw: f64,
}

impl Default for PoweredFlightSpec {
    fn default() -> Self {
        Self {
            cruise_speed: 0.28,
            max_speed: 0.6,
            climb_speed: 0.25,
            dive_speed: 0.45,
            turn_rate_per_tick: 0.12,
            max_pitch: 0.9,
            bank_per_yaw: 1.2,
        }
    }
}

/// One powered-flight steering result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightSteer {
    /// Velocity for this tick, in blocks per tick.
    pub vel: [f64; 3],
    /// Resulting yaw in radians (vanilla convention).
    pub yaw: f32,
    /// Resulting pitch in radians (positive looks down).
    pub pitch: f32,
    /// Visual roll into the turn, in radians.
    pub bank: f32,
}

/// Steer a flying creature toward `target`, bounded by its turn rate, pitch
/// limit, and climb/dive speeds. The horizontal cruise speed is held while the
/// vertical component is capped, so a diving mob never outruns its own body.
pub fn steer_powered_flight(
    spec: &PoweredFlightSpec,
    pos: [f64; 3],
    vel: [f64; 3],
    target: [f64; 3],
) -> FlightSteer {
    let cruise = sane_positive(spec.cruise_speed, 0.28);
    let max_speed = sane_positive(spec.max_speed, cruise * 2.0).max(cruise);
    let climb = sane_positive(spec.climb_speed, 0.25);
    let dive = sane_positive(spec.dive_speed, 0.45);
    let turn = sane_positive(spec.turn_rate_per_tick, 0.12);
    let max_pitch = sane_positive(spec.max_pitch, 0.9).min(std::f64::consts::FRAC_PI_2);
    let bank_rate = if spec.bank_per_yaw.is_finite() {
        spec.bank_per_yaw
    } else {
        0.0
    };

    let delta = [target[0] - pos[0], target[1] - pos[1], target[2] - pos[2]];
    let horizontal = delta[0].hypot(delta[2]);
    let desired_yaw = if horizontal > 1e-9 {
        (-delta[0]).atan2(delta[2])
    } else {
        (-vel[0]).atan2(vel[2])
    };
    let current_yaw = (-vel[0]).atan2(vel[2]);
    let mut yaw_delta = wrap_radians_f64(desired_yaw - current_yaw);
    if horizontal <= 1e-9 {
        yaw_delta = 0.0;
    }
    let yaw_step = yaw_delta.clamp(-turn, turn);
    let yaw = current_yaw + yaw_step;

    let speed_now = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
    let current_pitch = if speed_now > 1e-9 {
        (-vel[1] / speed_now).clamp(-1.0, 1.0).asin()
    } else {
        0.0
    };
    let desired_pitch = (-delta[1]).atan2(horizontal.max(1e-9));
    let pitch = (current_pitch + (desired_pitch - current_pitch).clamp(-turn, turn))
        .clamp(-max_pitch, max_pitch);

    let distance = horizontal.hypot(delta[1]);
    let speed = if distance > 8.0 {
        (cruise * 1.5).min(max_speed)
    } else {
        cruise
    };
    let look = look_direction(yaw as f32, pitch as f32);
    let vel_out = [
        look[0] * speed,
        (look[1] * speed).clamp(-dive, climb),
        look[2] * speed,
    ];
    FlightSteer {
        vel: vel_out,
        yaw: yaw as f32,
        pitch: pitch as f32,
        bank: (-yaw_step * bank_rate) as f32,
    }
}

fn wrap_radians_f64(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let wrapped =
        (value + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
    if wrapped == -std::f64::consts::PI {
        std::f64::consts::PI
    } else {
        wrapped
    }
}

/// 3D swimming parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwimSpec {
    /// Full 3-axis swim speed, in blocks per tick.
    pub speed: f64,
    /// Vertical trim applied per tick while outside the depth band.
    pub buoyancy: f64,
    /// Preferred `(shallowest, deepest)` depth below the surface, in blocks.
    pub depth_band: (f64, f64),
}

impl Default for SwimSpec {
    fn default() -> Self {
        Self {
            speed: 0.15,
            buoyancy: 0.03,
            depth_band: (1.0, 3.0),
        }
    }
}

/// Step one 3D swimmer. Inside the depth band the creature has full 3-axis
/// authority; above or below it, buoyancy trims the vertical intent so it
/// drifts back into its band. With no water surface it simply falls.
pub fn step_swim(
    spec: &SwimSpec,
    pos: [f64; 3],
    vel: [f64; 3],
    desired_dir: [f64; 3],
    surface_y: Option<f64>,
) -> ([f64; 3], [f64; 3]) {
    let speed = sane_positive(spec.speed, 0.15);
    let buoyancy = sane_positive(spec.buoyancy, 0.03).min(speed);
    let shallow = if spec.depth_band.0.is_finite() {
        spec.depth_band.0.max(0.0)
    } else {
        0.0
    };
    let deep = if spec.depth_band.1.is_finite() {
        spec.depth_band.1.max(shallow)
    } else {
        shallow
    };
    let Some(surface) = surface_y.filter(|height| height.is_finite()) else {
        let vy = (vel[1] - GRAVITY_PER_TICK).max(-TERMINAL_FALL_SPEED);
        return ([pos[0], pos[1] + vy, pos[2]], [0.0, vy, 0.0]);
    };
    let depth = surface - pos[1];
    let mut vy = desired_dir[1] * speed;
    if depth > deep {
        vy += buoyancy;
    } else if depth < shallow {
        vy -= buoyancy;
    }
    let vel_out = [
        desired_dir[0] * speed,
        vy.clamp(-speed, speed),
        desired_dir[2] * speed,
    ];
    (
        [
            pos[0] + vel_out[0],
            pos[1] + vel_out[1],
            pos[2] + vel_out[2],
        ],
        vel_out,
    )
}

/// Wall and ceiling climbing parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallClimbSpec {
    /// Ground speed in blocks per tick.
    pub ground_speed: f64,
    /// Climb speed in blocks per tick.
    pub climb_speed: f64,
    /// Whether the creature hangs from and crawls along ceilings.
    pub ceiling_crawl: bool,
}

impl Default for WallClimbSpec {
    fn default() -> Self {
        Self {
            ground_speed: 0.2,
            climb_speed: 0.2,
            ceiling_crawl: true,
        }
    }
}

/// Step one wall/ceiling climber. On a ceiling it crawls horizontally while
/// holding its height; against a wall it climbs (or descends on downward
/// intent); otherwise it simply walks. Returns the new position and whether the
/// creature is clinging.
pub fn step_wall_climb(
    spec: &WallClimbSpec,
    pos: [f64; 3],
    desired_dir: [f64; 3],
    against_wall: bool,
    on_ceiling: bool,
) -> ([f64; 3], bool) {
    let ground = sane_positive(spec.ground_speed, 0.2);
    let climb = sane_positive(spec.climb_speed, 0.2);
    if on_ceiling && spec.ceiling_crawl {
        return (
            [
                pos[0] + desired_dir[0] * climb,
                pos[1],
                pos[2] + desired_dir[2] * climb,
            ],
            true,
        );
    }
    if against_wall {
        let vertical = if desired_dir[1] < 0.0 {
            desired_dir[1] * climb
        } else if desired_dir[1] > 0.0 || desired_dir[0] != 0.0 || desired_dir[2] != 0.0 {
            climb
        } else {
            0.0
        };
        return (
            [
                pos[0] + desired_dir[0] * ground,
                pos[1] + vertical,
                pos[2] + desired_dir[2] * ground,
            ],
            true,
        );
    }
    (
        [
            pos[0] + desired_dir[0] * ground,
            pos[1],
            pos[2] + desired_dir[2] * ground,
        ],
        false,
    )
}

/// Burrowing parameters — serpents, worms, mole-rats, and tunnelling beetles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BurrowSpec {
    /// Surface walk speed in blocks per tick.
    pub ground_speed: f64,
    /// Tunnelling speed in blocks per tick.
    pub burrow_speed: f64,
    /// How far below the surface the creature counts as fully buried.
    pub burrow_depth: f64,
}

impl Default for BurrowSpec {
    fn default() -> Self {
        Self {
            ground_speed: 0.2,
            burrow_speed: 0.12,
            burrow_depth: 3.0,
        }
    }
}

/// Step one burrower. Without downward intent the creature walks on the
/// surface at `ground_speed`; with downward intent (or while already
/// underground) it tunnels at `burrow_speed` with full 3-axis control and no
/// gravity, reporting `buried` only once it is below
/// `surface - burrow_depth`. Upward intent at the surface pops it back out.
pub fn step_burrow(
    spec: &BurrowSpec,
    pos: [f64; 3],
    desired_dir: [f64; 3],
    surface_y: Option<f64>,
    underground: bool,
) -> ([f64; 3], [f64; 3], bool) {
    let ground = sane_positive(spec.ground_speed, 0.2);
    let burrow = sane_positive(spec.burrow_speed, 0.12);
    let depth = if spec.burrow_depth.is_finite() {
        spec.burrow_depth.max(0.0)
    } else {
        0.0
    };
    let surface = surface_y.filter(|height| height.is_finite());
    let tunnelling = underground || desired_dir[1] < 0.0;
    if !tunnelling {
        let vel_out = [desired_dir[0] * ground, 0.0, desired_dir[2] * ground];
        let y = surface.unwrap_or(pos[1]);
        return (
            [pos[0] + vel_out[0], y, pos[2] + vel_out[2]],
            vel_out,
            false,
        );
    }
    let vel_out = [
        desired_dir[0] * burrow,
        desired_dir[1] * burrow,
        desired_dir[2] * burrow,
    ];
    let mut new_pos = [
        pos[0] + vel_out[0],
        pos[1] + vel_out[1],
        pos[2] + vel_out[2],
    ];
    let mut buried = true;
    if let Some(surface) = surface {
        if new_pos[1] >= surface {
            new_pos[1] = surface;
            if desired_dir[1] > 0.0 {
                return (new_pos, [vel_out[0], 0.0, vel_out[2]], false);
            }
            buried = false;
        } else if new_pos[1] > surface - depth {
            buried = false;
        }
    }
    (new_pos, vel_out, buried)
}

/// Advance one creature by one tick under its [`Locomotion`] domain.
///
/// Returns `(new_pos, new_vel, buried)`; `buried` is only ever `true` for a
/// [`Locomotion::Burrow`] creature that has tunnel below its `burrow_depth`.
pub fn step_locomotion(
    locomotion: &Locomotion,
    pos: [f64; 3],
    vel: [f64; 3],
    desired_dir: [f64; 3],
    env: &LocomotionEnv,
) -> ([f64; 3], [f64; 3], bool) {
    match locomotion {
        Locomotion::Profile(profile) => {
            let (new_pos, new_vel) = step_creature_movement(
                profile,
                pos,
                vel,
                desired_dir,
                env.in_water,
                env.on_ground,
                env.against_wall,
            );
            (new_pos, new_vel, false)
        }
        Locomotion::PoweredFlight(spec) => {
            let target = env.target.unwrap_or([
                pos[0] + desired_dir[0],
                pos[1] + desired_dir[1],
                pos[2] + desired_dir[2],
            ]);
            let steer = steer_powered_flight(spec, pos, vel, target);
            (
                [
                    pos[0] + steer.vel[0],
                    pos[1] + steer.vel[1],
                    pos[2] + steer.vel[2],
                ],
                steer.vel,
                false,
            )
        }
        Locomotion::Swim3d(spec) => {
            let (new_pos, new_vel) = step_swim(spec, pos, vel, desired_dir, env.surface_y);
            (new_pos, new_vel, false)
        }
        Locomotion::WallClimb(spec) => {
            let (new_pos, _) =
                step_wall_climb(spec, pos, desired_dir, env.against_wall, env.on_ceiling);
            let new_vel = [
                new_pos[0] - pos[0],
                new_pos[1] - pos[1],
                new_pos[2] - pos[2],
            ];
            (new_pos, new_vel, false)
        }
        Locomotion::Burrow { profile, burrow } => {
            let tunnelling = env.underground || desired_dir[1] < 0.0;
            let (new_pos, new_vel, buried) =
                step_burrow(burrow, pos, desired_dir, env.surface_y, env.underground);
            if tunnelling {
                return (new_pos, new_vel, buried);
            }
            // Above ground the creature behaves exactly like its surface
            // profile, which is what makes `Burrow` additive rather than a
            // separate second integrator.
            let (walk_pos, walk_vel) = step_creature_movement(
                profile,
                new_pos,
                new_vel,
                desired_dir,
                env.in_water,
                env.on_ground,
                env.against_wall,
            );
            (walk_pos, walk_vel, false)
        }
    }
}

// ===========================================================================
// 5. Circadian activity and sleep scheduling
// ===========================================================================

/// Daily activity pattern.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivityCycle {
    /// Awake through the day, asleep at night.
    #[default]
    Diurnal,
    /// Awake at night, asleep through the day (owls, cats, raccoons).
    Nocturnal,
    /// Active only around dawn and dusk.
    Crepuscular,
    /// No sleep window at all.
    Cathemeral,
}

/// What a creature is doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepState {
    /// Fully active.
    Awake,
    /// Inside the sleep window but not asleep yet.
    Drowsy,
    /// Asleep.
    Sleeping,
}

/// Declarative circadian schedule driven by the vanilla day clock.
///
/// `day_time` follows vanilla: `0` is sunrise, [`SleepSchedule::day_length_ticks`]
/// `* daylight_fraction` is sunset, and three quarters of the day is midnight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SleepSchedule {
    /// Daily activity pattern.
    pub cycle: ActivityCycle,
    /// Length of one full day in ticks (vanilla `24000`).
    pub day_length_ticks: u64,
    /// Fraction of the day that is daylight (vanilla sunset is `0.5`).
    pub daylight_fraction: f64,
    /// Half-width of each dawn/dusk activity window for
    /// [`ActivityCycle::Crepuscular`].
    pub dusk_fraction: f64,
    /// Ticks of grogginess after a sleep window opens.
    pub grogginess_ticks: u64,
}

impl Default for SleepSchedule {
    fn default() -> Self {
        Self {
            cycle: ActivityCycle::Diurnal,
            day_length_ticks: 24_000,
            daylight_fraction: 0.5,
            dusk_fraction: 0.05,
            grogginess_ticks: 200,
        }
    }
}

impl SleepSchedule {
    /// Fraction of the day in `[0, 1)` for `day_time`.
    pub fn day_phase(&self, day_time: u64) -> f64 {
        let length = if self.day_length_ticks == 0 {
            24_000
        } else {
            self.day_length_ticks
        };
        (day_time % length) as f64 / length as f64
    }

    /// `true` while the sun is up.
    pub fn is_daytime(&self, day_time: u64) -> bool {
        let daylight = if self.daylight_fraction.is_finite() {
            self.daylight_fraction.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.day_phase(day_time) < daylight
    }

    /// `true` while the creature should be asleep.
    pub fn is_sleep_window(&self, day_time: u64) -> bool {
        let dusk = if self.dusk_fraction.is_finite() {
            self.dusk_fraction.clamp(0.0, 0.5)
        } else {
            0.0
        };
        match self.cycle {
            ActivityCycle::Diurnal => !self.is_daytime(day_time),
            ActivityCycle::Nocturnal => self.is_daytime(day_time),
            ActivityCycle::Cathemeral => false,
            ActivityCycle::Crepuscular => {
                let phase = self.day_phase(day_time);
                let to_transition = phase.min((phase - 0.5).abs()).min(1.0 - phase);
                to_transition > dusk
            }
        }
    }

    /// Resolve the creature's [`SleepState`] this tick. `since_wake_ticks` is
    /// how long it has been awake, which gates the groggy transition.
    pub fn state(&self, day_time: u64, since_wake_ticks: u64) -> SleepState {
        if !self.is_sleep_window(day_time) {
            return SleepState::Awake;
        }
        if since_wake_ticks < self.grogginess_ticks {
            SleepState::Drowsy
        } else {
            SleepState::Sleeping
        }
    }
}

// ===========================================================================
// 6. Predation, fleeing, and flocking steering
// ===========================================================================

/// One creature a mob can perceive this tick.
#[derive(Clone, Debug, PartialEq)]
pub struct PerceivedCreature {
    /// Entity type id.
    pub entity_type: String,
    /// Entity-type tags the perception layer resolved (`ns:tag` entries).
    pub tags: Vec<String>,
    /// World position.
    pub pos: [f64; 3],
    /// Distance from the perceiver in blocks.
    pub distance: f64,
}

impl PerceivedCreature {
    fn matches(&self, types: &[String], tags: &[String]) -> bool {
        if types.iter().any(|kind| kind == &self.entity_type) {
            return true;
        }
        tags.iter().any(|tag| {
            let needle = tag.strip_prefix('#').unwrap_or(tag);
            self.tags
                .iter()
                .any(|own| own.strip_prefix('#').unwrap_or(own) == needle)
        })
    }
}

/// Prey/predator relationship knobs for the shared predation chain.
#[derive(Clone, Debug, PartialEq)]
pub struct PredationSpec {
    /// Entity types that hunt this creature.
    pub predator_types: Vec<String>,
    /// Entity types this creature hunts.
    pub prey_types: Vec<String>,
    /// Entity-type tags this creature hunts (`#ns:tag` accepted).
    pub prey_tags: Vec<String>,
    /// Distance at which a prey is chased.
    pub chase_range: f64,
    /// Distance at which a predator triggers flight.
    pub flee_range: f64,
    /// `0..=1`; `0` disables chasing entirely.
    pub aggressiveness: f32,
}

impl Default for PredationSpec {
    fn default() -> Self {
        Self {
            predator_types: Vec::new(),
            prey_types: Vec::new(),
            prey_tags: Vec::new(),
            chase_range: 12.0,
            flee_range: 8.0,
            aggressiveness: 1.0,
        }
    }
}

/// What a creature decided to do this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreatureDecision {
    /// Nothing in range.
    Idle,
    /// Escape the perceived creature at `threat`.
    Flee {
        /// Index into the perceived list.
        threat: usize,
    },
    /// Hunt the perceived creature at `prey`.
    Chase {
        /// Index into the perceived list.
        prey: usize,
    },
}

/// Pick the tick's behaviour: fleeing always outranks hunting, and hunting is
/// gated by `aggressiveness` and `chase_range`.
pub fn decide_predation(
    spec: &PredationSpec,
    candidates: &[PerceivedCreature],
) -> CreatureDecision {
    let flee_range = sane_positive(spec.flee_range, 8.0);
    let chase_range = sane_positive(spec.chase_range, 12.0);
    let mut threat: Option<(usize, f64)> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        if !candidate.distance.is_finite() || candidate.distance > flee_range {
            continue;
        }
        if !candidate.matches(&spec.predator_types, &[]) {
            continue;
        }
        if threat.is_none_or(|(_, best)| candidate.distance < best) {
            threat = Some((index, candidate.distance));
        }
    }
    if let Some((index, _)) = threat {
        return CreatureDecision::Flee { threat: index };
    }
    if !spec.aggressiveness.is_finite() || spec.aggressiveness <= 0.0 {
        return CreatureDecision::Idle;
    }
    let mut prey: Option<(usize, f64)> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        if !candidate.distance.is_finite() || candidate.distance > chase_range {
            continue;
        }
        if !candidate.matches(&spec.prey_types, &spec.prey_tags) {
            continue;
        }
        if prey.is_none_or(|(_, best)| candidate.distance < best) {
            prey = Some((index, candidate.distance));
        }
    }
    match prey {
        Some((index, _)) => CreatureDecision::Chase { prey: index },
        None => CreatureDecision::Idle,
    }
}

/// One neighbour sample for flocking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlockMember {
    /// Neighbour position.
    pub pos: [f64; 3],
    /// Neighbour velocity.
    pub vel: [f64; 3],
}

/// Boids-style flocking weights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlockSpec {
    /// Neighbours closer than this push the creature away.
    pub separation_radius: f64,
    /// Weight of the separation term.
    pub separation_weight: f64,
    /// Weight of the velocity-matching term.
    pub alignment_weight: f64,
    /// Weight of the flock-centre term.
    pub cohesion_weight: f64,
    /// Hard cap on the returned steering magnitude, per tick.
    pub max_steer: f64,
    /// Neighbours considered per tick.
    pub max_neighbours: usize,
}

impl Default for FlockSpec {
    fn default() -> Self {
        Self {
            separation_radius: 1.6,
            separation_weight: 1.4,
            alignment_weight: 0.6,
            cohesion_weight: 0.5,
            max_steer: 0.08,
            max_neighbours: 12,
        }
    }
}

/// Combine separation, alignment, and cohesion into one bounded steering
/// vector for a flocking creature.
pub fn flock_steering(
    spec: &FlockSpec,
    self_pos: [f64; 3],
    self_vel: [f64; 3],
    neighbours: &[FlockMember],
) -> [f64; 3] {
    let radius = sane_positive(spec.separation_radius, 1.6);
    let max_neighbours = spec.max_neighbours.clamp(1, 64);
    let mut separation = [0.0f64; 3];
    let mut alignment = [0.0f64; 3];
    let mut cohesion = [0.0f64; 3];
    let mut counted = 0usize;
    for member in neighbours.iter().take(max_neighbours) {
        if !member.pos.iter().all(|v| v.is_finite()) || !member.vel.iter().all(|v| v.is_finite()) {
            continue;
        }
        counted += 1;
        let away = [
            self_pos[0] - member.pos[0],
            self_pos[1] - member.pos[1],
            self_pos[2] - member.pos[2],
        ];
        let distance = (away[0] * away[0] + away[1] * away[1] + away[2] * away[2]).sqrt();
        if distance > 1e-9 && distance < radius {
            let push = (radius - distance) / (radius * distance);
            separation[0] += away[0] * push;
            separation[1] += away[1] * push;
            separation[2] += away[2] * push;
        }
        alignment[0] += member.vel[0] - self_vel[0];
        alignment[1] += member.vel[1] - self_vel[1];
        alignment[2] += member.vel[2] - self_vel[2];
        cohesion[0] += member.pos[0] - self_pos[0];
        cohesion[1] += member.pos[1] - self_pos[1];
        cohesion[2] += member.pos[2] - self_pos[2];
    }
    if counted == 0 {
        return [0.0; 3];
    }
    let inv = 1.0 / counted as f64;
    let sep_weight = if spec.separation_weight.is_finite() {
        spec.separation_weight
    } else {
        0.0
    };
    let align_weight = if spec.alignment_weight.is_finite() {
        spec.alignment_weight
    } else {
        0.0
    };
    let cohere_weight = if spec.cohesion_weight.is_finite() {
        spec.cohesion_weight
    } else {
        0.0
    };
    let mut steer = [
        separation[0] * sep_weight
            + (alignment[0] * inv) * align_weight
            + (cohesion[0] * inv) * cohere_weight,
        separation[1] * sep_weight
            + (alignment[1] * inv) * align_weight
            + (cohesion[1] * inv) * cohere_weight,
        separation[2] * sep_weight
            + (alignment[2] * inv) * align_weight
            + (cohesion[2] * inv) * cohere_weight,
    ];
    let magnitude = (steer[0] * steer[0] + steer[1] * steer[1] + steer[2] * steer[2]).sqrt();
    let cap = sane_positive(spec.max_steer, 0.08);
    if magnitude > cap && magnitude > 0.0 {
        let scale = cap / magnitude;
        steer = [steer[0] * scale, steer[1] * scale, steer[2] * scale];
    }
    steer
}

// ===========================================================================
// 7. Item barter and nesting
// ===========================================================================

/// One weighted barter reward.
#[derive(Clone, Debug, PartialEq)]
pub struct BarterReward {
    /// Reward item id.
    pub item: String,
    /// Relative weight among the reward table.
    pub weight: u32,
}

/// Item-barter contract (raccoon/sprite/imp style trades).
#[derive(Clone, Debug, PartialEq)]
pub struct BarterSpec {
    /// Items (or `#tags`) the creature will trade for.
    pub accepted_items: Vec<String>,
    /// Weighted reward table.
    pub rewards: Vec<BarterReward>,
    /// Ticks the creature refuses to trade after one barter.
    pub cooldown_ticks: u32,
    /// Barters allowed per day.
    pub max_trades_per_day: u32,
}

/// Live barter bookkeeping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarterState {
    /// Ticks remaining before another barter is allowed.
    pub cooldown_remaining: u32,
    /// Barters completed since the last reset.
    pub trades_today: u32,
}

impl BarterState {
    /// Advance one tick.
    pub fn tick(&mut self) {
        self.cooldown_remaining = self.cooldown_remaining.saturating_sub(1);
    }

    /// Reset the daily budget (called at dawn).
    pub fn reset_day(&mut self) {
        self.trades_today = 0;
    }
}

/// Resolve one barter attempt. `roll` in `[0, 1)` selects a reward by weight,
/// so hosts stay deterministic and testable. Returns the reward item when the
/// trade happens.
pub fn try_barter(
    spec: &BarterSpec,
    state: &mut BarterState,
    held_item: &str,
    roll: f64,
) -> Option<String> {
    if state.cooldown_remaining > 0 || state.trades_today >= spec.max_trades_per_day {
        return None;
    }
    if !spec.accepted_items.iter().any(|item| item == held_item) {
        return None;
    }
    let total: u32 = spec.rewards.iter().map(|reward| reward.weight).sum();
    if total == 0 {
        return None;
    }
    let roll = if roll.is_finite() {
        roll.clamp(0.0, 0.999_999_9)
    } else {
        0.0
    };
    let target = (roll * f64::from(total)).floor() as u32;
    let mut cursor = 0u32;
    let mut chosen: Option<&BarterReward> = None;
    for reward in &spec.rewards {
        cursor += reward.weight;
        if target < cursor {
            chosen = Some(reward);
            break;
        }
    }
    let reward = chosen?;
    state.trades_today += 1;
    state.cooldown_remaining = spec.cooldown_ticks;
    Some(reward.item.clone())
}

/// Nesting contract (birds, turtles, and nest-builder mobs).
#[derive(Clone, Debug, PartialEq)]
pub struct NestingSpec {
    /// Item that places the nest.
    pub nest_item: String,
    /// Items that must be gathered before an egg can be laid.
    pub required_items: Vec<String>,
    /// Item produced by a ripe nest.
    pub egg_item: String,
    /// Ticks an egg incubates before hatching.
    pub incubation_ticks: u32,
    /// Eggs a nest may hold at once.
    pub max_eggs: u32,
}

/// Live nesting bookkeeping.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NestState {
    /// Whether the nest block has been placed.
    pub built: bool,
    /// Items gathered for the nest.
    pub stored: Vec<String>,
    /// Eggs currently incubating.
    pub eggs: u32,
    /// Ticks left before the next egg hatches.
    pub incubation_remaining: u32,
}

/// Something that happened to a nest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NestEvent {
    /// The nest block was placed.
    NestBuilt,
    /// Gathering material was accepted.
    ItemStored,
    /// An egg was laid and started incubating.
    EggLaid,
    /// An egg finished incubating.
    EggHatched,
}

impl NestState {
    fn has_all_materials(&self, required: &[String]) -> bool {
        required
            .iter()
            .all(|want| self.stored.iter().any(|have| have == want))
    }
}

/// Deposit one item into a nest, returning what changed. Laying the egg item
/// only succeeds once every `required_items` entry has been gathered.
pub fn deposit_nest_item(
    spec: &NestingSpec,
    state: &mut NestState,
    item: &str,
) -> Option<NestEvent> {
    if item == spec.nest_item {
        if state.built {
            return None;
        }
        state.built = true;
        return Some(NestEvent::NestBuilt);
    }
    if !state.built {
        return None;
    }
    if item == spec.egg_item {
        if !state.has_all_materials(&spec.required_items) || state.eggs >= spec.max_eggs {
            return None;
        }
        state.eggs += 1;
        state.incubation_remaining = spec.incubation_ticks;
        return Some(NestEvent::EggLaid);
    }
    if spec.required_items.iter().any(|want| want == item) {
        state.stored.push(item.to_string());
        return Some(NestEvent::ItemStored);
    }
    None
}

/// Advance one nest tick, hatching an egg when its incubation expires.
pub fn tick_nest(spec: &NestingSpec, state: &mut NestState) -> Option<NestEvent> {
    if state.incubation_remaining == 0 {
        return None;
    }
    state.incubation_remaining -= 1;
    if state.incubation_remaining == 0 && state.eggs > 0 {
        state.eggs -= 1;
        if state.eggs > 0 {
            state.incubation_remaining = spec.incubation_ticks;
        }
        return Some(NestEvent::EggHatched);
    }
    None
}
// ===========================================================================
// 8. NeoForge `biome_modifier` spawn rules and biome-tag matching
// ===========================================================================

/// Why a `neoforge/biome_modifier` spawn rule was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BiomeRuleError {
    reason: String,
}

impl BiomeRuleError {
    /// Human-readable, fail-closed rejection reason.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl std::fmt::Display for BiomeRuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for BiomeRuleError {}

fn biome_rule_err(msg: impl Into<String>) -> BiomeRuleError {
    BiomeRuleError { reason: msg.into() }
}

/// One `SpawnerData` entry of a `neoforge:add_spawns` modifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnerEntry {
    /// Entity type id (`examplemod:firefly`).
    pub entity_type: String,
    /// Spawn weight within the biome's list.
    pub weight: u32,
    /// Smallest group size.
    pub min_count: u32,
    /// Largest group size.
    pub max_count: u32,
}

/// The `biome_modifier` operations this ecosystem engine applies itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeSpawnOperation {
    /// `neoforge:add_spawns`
    AddSpawns,
    /// `neoforge:remove_spawns`
    RemoveSpawns,
}

/// A parsed `data/<ns>/neoforge/biome_modifier/<name>.json` spawn rule.
#[derive(Clone, Debug, PartialEq)]
pub struct BiomeSpawnRule {
    /// `ns:name` of the document.
    pub id: String,
    /// Which spawn operation it performs.
    pub operation: BiomeSpawnOperation,
    /// Raw `biomes` selector terms, `#tag` prefixes preserved.
    pub biomes: Vec<String>,
    /// Spawners an `add_spawns` rule appends.
    pub spawners: Vec<SpawnerEntry>,
    /// Entity types a `remove_spawns` rule drops.
    pub removed_types: Vec<String>,
}

fn parse_terms(value: &JsonValue, ctx: &str, key: &str) -> Result<Vec<String>, BiomeRuleError> {
    match value {
        JsonValue::String(term) => Ok(vec![term.clone()]),
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let term = item.as_str().ok_or_else(|| {
                    biome_rule_err(format!("{ctx}: '{key}' entries must be strings"))
                })?;
                out.push(term.to_string());
            }
            Ok(out)
        }
        _ => Err(biome_rule_err(format!(
            "{ctx}: '{key}' must be a string or an array of strings"
        ))),
    }
}

fn parse_u32(obj: &[(String, JsonValue)], keys: &[&str], ctx: &str) -> Result<u32, BiomeRuleError> {
    let (key, value) = keys
        .iter()
        .find_map(|key| obj.iter().find(|(k, _)| k == key).map(|(_, v)| (*key, v)))
        .ok_or_else(|| biome_rule_err(format!("{ctx}: missing '{keys:?}'")))?;
    let number = value
        .as_f64()
        .ok_or_else(|| biome_rule_err(format!("{ctx}: '{key}' must be a number")))?;
    if !number.is_finite() || number < 0.0 || number > f64::from(u32::MAX) {
        return Err(biome_rule_err(format!(
            "{ctx}: '{key}' must be a non-negative integer"
        )));
    }
    Ok(number as u32)
}

fn parse_spawner_entry(value: &JsonValue, ctx: &str) -> Result<SpawnerEntry, BiomeRuleError> {
    let obj = value
        .as_object()
        .ok_or_else(|| biome_rule_err(format!("{ctx}: spawners entries must be objects")))?;
    let entity_type = obj
        .iter()
        .find(|(key, _)| key == "type" || key == "entity_type")
        .and_then(|(_, value)| value.as_str())
        .ok_or_else(|| biome_rule_err(format!("{ctx}: spawner needs a 'type' entity id")))?
        .to_string();
    let weight = parse_u32(obj, &["weight"], ctx)?;
    let min_count = parse_u32(obj, &["minCount", "min_count"], ctx)?;
    let max_count = parse_u32(obj, &["maxCount", "max_count"], ctx)?;
    if min_count > max_count {
        return Err(biome_rule_err(format!(
            "{ctx}: minCount {min_count} exceeds maxCount {max_count}"
        )));
    }
    Ok(SpawnerEntry {
        entity_type,
        weight,
        min_count,
        max_count,
    })
}

/// Parse one `neoforge/biome_modifier` document.
///
/// Returns `Ok(None)` for a well-formed modifier of any other kind
/// (`add_features`, `add_carvers`, mod-defined serializers, …) so the caller can
/// route those elsewhere without treating them as errors. Spawn rules are
/// validated fail-closed: a missing `weight`, `minCount`, or `maxCount`, a
/// `minCount` above `maxCount`, or a spawner without an entity id rejects the
/// whole document.
pub fn parse_biome_spawn_rule(
    id: &str,
    json: &str,
) -> Result<Option<BiomeSpawnRule>, BiomeRuleError> {
    let root = parse_json(json).map_err(|error| biome_rule_err(format!("{id}: {error}")))?;
    let obj = root
        .as_object()
        .ok_or_else(|| biome_rule_err(format!("{id}: root must be an object")))?;
    let kind = obj
        .iter()
        .find(|(key, _)| key == "type")
        .and_then(|(_, value)| value.as_str())
        .ok_or_else(|| biome_rule_err(format!("{id}: missing 'type'")))?;
    let operation = match kind {
        "neoforge:add_spawns" => BiomeSpawnOperation::AddSpawns,
        "neoforge:remove_spawns" => BiomeSpawnOperation::RemoveSpawns,
        _ => return Ok(None),
    };
    let biomes = obj
        .iter()
        .find(|(key, _)| key == "biomes")
        .map(|(_, value)| parse_terms(value, id, "biomes"))
        .transpose()?
        .unwrap_or_default();
    if biomes.is_empty() {
        return Err(biome_rule_err(format!("{id}: spawn rules need 'biomes'")));
    }
    let raw_spawners = obj
        .iter()
        .find(|(key, _)| key == "spawners")
        .map(|(_, value)| value)
        .ok_or_else(|| biome_rule_err(format!("{id}: missing 'spawners'")))?;
    let mut spawners = Vec::new();
    let mut removed_types = Vec::new();
    match operation {
        BiomeSpawnOperation::AddSpawns => match raw_spawners {
            JsonValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    spawners.push(parse_spawner_entry(
                        item,
                        &format!("{id}: spawners[{index}]"),
                    )?);
                }
            }
            single => spawners.push(parse_spawner_entry(single, &format!("{id}: spawners"))?),
        },
        BiomeSpawnOperation::RemoveSpawns => {
            removed_types = parse_terms(raw_spawners, id, "spawners")?;
        }
    }
    if spawners.is_empty() && removed_types.is_empty() {
        return Err(biome_rule_err(format!("{id}: 'spawners' is empty")));
    }
    Ok(Some(BiomeSpawnRule {
        id: id.to_string(),
        operation,
        biomes,
        spawners,
        removed_types,
    }))
}

/// Biome-tag membership built from real `tags/worldgen/biome/*.json` documents.
///
/// Nothing here hardcodes vanilla tag content: the caller loads the tag files it
/// ships with, and nested `#tag` entries are expanded on demand with a bounded
/// cycle guard.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BiomeTagIndex {
    tags: BTreeMap<String, BTreeSet<String>>,
}

/// Deepest nested tag chain [`BiomeTagIndex`] expands.
pub const MAX_BIOME_TAG_DEPTH: usize = 8;

impl BiomeTagIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load one `data/<ns>/tags/worldgen/biome/<name>.json` document under the
    /// tag id `tag_id` (`ns:name`). `#nested` values are stored verbatim and
    /// expanded when matching.
    pub fn parse_tag_document(
        &mut self,
        tag_id: &str,
        json: &str,
    ) -> Result<usize, BiomeRuleError> {
        let root =
            parse_json(json).map_err(|error| biome_rule_err(format!("tag {tag_id}: {error}")))?;
        let values = root
            .get("values")
            .ok_or_else(|| biome_rule_err(format!("tag {tag_id}: missing 'values'")))?
            .as_array()
            .ok_or_else(|| biome_rule_err(format!("tag {tag_id}: 'values' must be an array")))?;
        let mut members = BTreeSet::new();
        for value in values {
            let term = match value {
                // 1.21 tag entries may be `{"id": "...", "required": false}`.
                JsonValue::String(term) => term.as_str(),
                JsonValue::Object(_) => value.get_str("id").ok_or_else(|| {
                    biome_rule_err(format!("tag {tag_id}: object entries need an 'id'"))
                })?,
                _ => {
                    return Err(biome_rule_err(format!(
                        "tag {tag_id}: entries must be strings or objects"
                    )))
                }
            };
            members.insert(term.to_string());
        }
        let count = members.len();
        self.tags.insert(tag_id.to_string(), members);
        Ok(count)
    }

    /// Raw (unexpanded) members of `tag_id`.
    pub fn members(&self, tag_id: &str) -> Option<&BTreeSet<String>> {
        self.tags.get(tag_id)
    }

    /// Number of loaded tags.
    pub fn len(&self) -> usize {
        self.tags.len()
    }

    /// `true` when no tag has been loaded.
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    fn expand(&self, tag_id: &str, out: &mut BTreeSet<String>, depth: usize) {
        if depth > MAX_BIOME_TAG_DEPTH {
            return;
        }
        let bare = tag_id.strip_prefix('#').unwrap_or(tag_id);
        let Some(members) = self.tags.get(bare) else {
            return;
        };
        for member in members {
            match member.strip_prefix('#') {
                Some(nested) => self.expand(nested, out, depth + 1),
                None => {
                    out.insert(member.clone());
                }
            }
        }
    }

    /// Fully expanded biome ids of `tag_id`.
    pub fn expanded(&self, tag_id: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.expand(tag_id, &mut out, 0);
        out
    }

    /// Does `term` select `biome`? `#tag` terms expand through the index; a bare
    /// term matches its biome id, and also matches a same-named loaded tag so
    /// documents that omit the `#` prefix still resolve.
    pub fn matches(&self, biome: &str, term: &str) -> bool {
        if let Some(tag) = term.strip_prefix('#') {
            return self.expanded(tag).contains(biome);
        }
        if term == biome {
            return true;
        }
        self.expanded(term).contains(biome)
    }

    /// Expand a rule's `biomes` selector into the concrete biome ids it covers.
    pub fn resolve_terms(&self, terms: &[String]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for term in terms {
            if let Some(tag) = term.strip_prefix('#') {
                self.expand(tag, &mut out, 0);
            } else if self.tags.contains_key(term) {
                self.expand(term, &mut out, 0);
            } else {
                out.insert(term.clone());
            }
        }
        out
    }
}

/// Per-biome spawn lists that `neoforge/biome_modifier` rules mutate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BiomeSpawnTable {
    spawns: BTreeMap<String, Vec<SpawnerEntry>>,
}

impl BiomeSpawnTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawners currently registered for `biome`.
    pub fn spawners(&self, biome: &str) -> &[SpawnerEntry] {
        self.spawns.get(biome).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Append a spawner to one biome directly.
    pub fn insert(&mut self, biome: &str, entry: SpawnerEntry) {
        self.spawns
            .entry(biome.to_string())
            .or_default()
            .push(entry);
    }

    /// Apply one parsed rule to every biome it selects, returning how many
    /// biome entries changed. `add_spawns` appends; `remove_spawns` drops every
    /// entry whose entity type is listed.
    pub fn apply(&mut self, rule: &BiomeSpawnRule, tags: &BiomeTagIndex) -> usize {
        let selected = tags.resolve_terms(&rule.biomes);
        let mut touched = 0;
        for biome in selected {
            match rule.operation {
                BiomeSpawnOperation::AddSpawns => {
                    let list = self.spawns.entry(biome).or_default();
                    list.extend(rule.spawners.iter().cloned());
                    touched += 1;
                }
                BiomeSpawnOperation::RemoveSpawns => {
                    let Some(list) = self.spawns.get_mut(&biome) else {
                        continue;
                    };
                    let before = list.len();
                    list.retain(|entry| {
                        !rule
                            .removed_types
                            .iter()
                            .any(|kind| kind == &entry.entity_type)
                    });
                    if list.len() != before {
                        touched += 1;
                    }
                }
            }
        }
        touched
    }

    /// Deterministically pick a spawn for one attempt.
    ///
    /// `weight_roll` in `[0, 1)` chooses among the biome's spawners by weight;
    /// `count_roll` in `[0, 1)` picks the group size inside
    /// `[min_count, max_count]`. Hosts get their rolls from their own RNG, so
    /// tests can pin exact outcomes.
    pub fn roll(
        &self,
        biome: &str,
        weight_roll: f64,
        count_roll: f64,
    ) -> Option<(&SpawnerEntry, u32)> {
        let entries = self.spawns.get(biome)?;
        if entries.is_empty() {
            return None;
        }
        let total: u64 = entries.iter().map(|entry| u64::from(entry.weight)).sum();
        if total == 0 {
            return None;
        }
        let weight_roll = if weight_roll.is_finite() {
            weight_roll.clamp(0.0, 0.999_999_9)
        } else {
            0.0
        };
        let target = (weight_roll * total as f64).floor() as u64;
        let mut cursor = 0u64;
        let mut chosen = None;
        for entry in entries {
            cursor += u64::from(entry.weight);
            if target < cursor {
                chosen = Some(entry);
                break;
            }
        }
        let entry = chosen?;
        let span = entry.max_count.saturating_sub(entry.min_count);
        let count_roll = if count_roll.is_finite() {
            count_roll.clamp(0.0, 0.999_999_9)
        } else {
            0.0
        };
        let extra = (count_roll * f64::from(span + 1)).floor() as u32;
        Some((entry, entry.min_count + extra.min(span)))
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn bear_spec() -> CreatureSpec {
        CreatureSpec {
            entity_type: "anyzoo:bear".to_string(),
            max_health: 30.0,
            tame_items: Vec::new(),
            tame_chance: 0.5,
            breed_items: Vec::new(),
            heal_items: Vec::new(),
            baby_growth_ticks: DEFAULT_BABY_GROWTH_TICKS,
            breed_cooldown_ticks: DEFAULT_BREED_COOLDOWN_TICKS,
            supports_wander_mode: true,
            can_shoulder_perch: false,
            rideable_when_tamed: true,
            movement: MovementProfile::Land { ground_speed: 0.25 },
        }
    }

    #[test]
    fn growth_age_ticks_counts_lifetime_since_spawn() {
        let mut c = CreatureState::new(1, "anyzoo:bear", 30.0, [0.0; 3]);
        c.age = -24_000; // just hatched
        assert_eq!(c.growth_age_ticks(DEFAULT_BABY_GROWTH_TICKS), 0);
        c.age = -1; // one tick before vanilla adulthood
        assert_eq!(c.growth_age_ticks(DEFAULT_BABY_GROWTH_TICKS), 23_999);
        c.age = 0; // fresh adult
        assert_eq!(c.growth_age_ticks(DEFAULT_BABY_GROWTH_TICKS), 24_000);
        // Hosts may drive `age` positive to count lifetime past maturity.
        c.age = 96_000;
        assert_eq!(c.growth_age_ticks(DEFAULT_BABY_GROWTH_TICKS), 120_000);
    }

    #[test]
    fn growth_stage_and_flight_unlock_bridge_the_curve() {
        let curve = GrowthStageCurve::default(); // flight at stage 3
        let spec = bear_spec();
        let mut c = CreatureState::new(1, "anyzoo:bear", 30.0, [0.0; 3]);
        c.age = -24_000;
        assert_eq!(c.growth_stage(&curve, DEFAULT_BABY_GROWTH_TICKS), 1);
        assert!(!c.flight_unlocked(&curve, DEFAULT_BABY_GROWTH_TICKS));
        c.age = 48_000; // 72_000 lifetime ticks -> stage 3 exactly
        assert_eq!(c.growth_stage(&curve, DEFAULT_BABY_GROWTH_TICKS), 3);
        assert!(c.flight_unlocked(&curve, DEFAULT_BABY_GROWTH_TICKS));
        // effective_max_health tracks the curve multiplier (stage 3 = 1.0).
        assert!((c.effective_max_health(&spec, &curve, DEFAULT_BABY_GROWTH_TICKS) - 30.0).abs() < 0.01);
        // A hatchling (stage 1, multiplier 0.4) is much frailer.
        c.age = -24_000;
        assert!((c.effective_max_health(&spec, &curve, DEFAULT_BABY_GROWTH_TICKS) - 12.0).abs() < 0.01);
    }

    // ---- Extended locomotion ------------------------------------------

    #[test]
    fn powered_flight_steers_toward_a_three_dimensional_target() {
        let spec = PoweredFlightSpec::default();
        // Climbing: the pitch is capped by the turn rate, never by a teleport.
        let climb =
            steer_powered_flight(&spec, [0.0, 64.0, 0.0], [0.0, 0.0, 0.2], [0.0, 84.0, 0.0]);
        assert!((f64::from(climb.pitch) + spec.turn_rate_per_tick).abs() < 1e-6);
        assert!(climb.vel[1] > 0.0);
        assert!(climb.vel[1] <= spec.climb_speed + 1e-9);
        // Turning toward +X banks into the turn and never exceeds the rate.
        let turn =
            steer_powered_flight(&spec, [0.0, 64.0, 0.0], [0.0, 0.0, 0.2], [20.0, 64.0, 0.0]);
        assert!((f64::from(turn.yaw) + spec.turn_rate_per_tick).abs() < 1e-5);
        assert!((f64::from(turn.bank) - spec.turn_rate_per_tick * spec.bank_per_yaw).abs() < 1e-5);
        assert!(
            turn.vel[0] > 0.0,
            "should head toward the target: {:?}",
            turn.vel
        );
        // Level and close: cruise speed is held exactly.
        let level =
            steer_powered_flight(&spec, [0.0, 64.0, 0.0], [0.0, 0.0, 0.2], [0.0, 64.0, 4.0]);
        assert!((level.vel[2] - spec.cruise_speed).abs() < 1e-6);
        assert!(level.vel[0].abs() < 1e-9);
        // Diving is capped by dive speed even when the target is far below.
        let dive = steer_powered_flight(&spec, [0.0, 64.0, 0.0], [0.0, 0.0, 0.2], [0.0, 24.0, 4.0]);
        assert!(dive.pitch > 0.0);
        assert!(dive.vel[1] < 0.0);
        assert!(dive.vel[1] >= -spec.dive_speed);
        // Trash input cannot poison the pose.
        let broken = steer_powered_flight(
            &PoweredFlightSpec {
                cruise_speed: f64::NAN,
                max_speed: f64::INFINITY,
                climb_speed: -1.0,
                dive_speed: f64::NAN,
                turn_rate_per_tick: f64::NAN,
                max_pitch: f64::NAN,
                bank_per_yaw: f64::NAN,
            },
            [0.0; 3],
            [0.0; 3],
            [0.0, 64.0, 0.0],
        );
        assert!(broken.vel.iter().all(|v| v.is_finite()));
        assert!(f64::from(broken.yaw).is_finite() && f64::from(broken.pitch).is_finite());
    }

    #[test]
    fn swim_holds_the_depth_band_and_burrow_tunnels_then_surfaces() {
        let swim = SwimSpec::default();
        // Too deep: buoyancy trims the vertical velocity upward.
        let (pos, vel) = step_swim(&swim, [0.0, 50.0, 0.0], [0.0; 3], [0.0; 3], Some(64.0));
        assert!(vel[1] > 0.0);
        assert!((pos[1] - (50.0 + swim.buoyancy)).abs() < 1e-9);
        // Breaching: buoyancy pushes it back under.
        let (_, vel) = step_swim(&swim, [0.0, 65.0, 0.0], [0.0; 3], [0.0; 3], Some(64.0));
        assert!(vel[1] < 0.0);
        // Inside the band it has full 3-axis authority at swim speed.
        let (_, vel) = step_swim(
            &swim,
            [0.0, 62.0, 0.0],
            [0.0; 3],
            [1.0, 1.0, 0.0],
            Some(64.0),
        );
        assert!((vel[0] - swim.speed).abs() < 1e-9);
        assert!((vel[1] - swim.speed).abs() < 1e-9);
        // Out of water it falls instead of swimming.
        let (_, vel) = step_swim(&swim, [0.0, 62.0, 0.0], [0.0; 3], [1.0, 0.0, 0.0], None);
        assert_eq!(vel[0], 0.0);
        assert!((vel[1] + GRAVITY_PER_TICK).abs() < 1e-9);

        let burrow = BurrowSpec::default();
        // Surface walking tracks the terrain height.
        let (pos, vel, buried) = step_burrow(
            &burrow,
            [0.0, 70.0, 0.0],
            [1.0, 0.0, 0.0],
            Some(64.0),
            false,
        );
        assert!(!buried);
        assert_eq!(pos[1], 64.0);
        assert!((vel[0] - burrow.ground_speed).abs() < 1e-9);
        // Downward intent digs at burrow speed with no gravity.
        let (pos, vel, buried) = step_burrow(
            &burrow,
            [0.0, 64.0, 0.0],
            [0.0, -1.0, 0.0],
            Some(64.0),
            false,
        );
        assert!(!buried, "still in the entry shaft");
        assert!((vel[1] + burrow.burrow_speed).abs() < 1e-9);
        assert!((pos[1] - (64.0 - burrow.burrow_speed)).abs() < 1e-9);
        // Below the roof it is fully buried and holds its depth.
        let (pos, _, buried) =
            step_burrow(&burrow, [0.0, 60.0, 0.0], [1.0, 0.0, 0.0], Some(64.0), true);
        assert!(buried);
        assert_eq!(pos[1], 60.0);
        // Surfacing intent at the surface pops it back out.
        let (pos, vel, buried) =
            step_burrow(&burrow, [0.0, 64.0, 0.0], [0.0, 1.0, 0.0], Some(64.0), true);
        assert!(!buried);
        assert_eq!(pos[1], 64.0);
        assert_eq!(vel[1], 0.0);
    }

    #[test]
    fn wall_climb_reaches_the_ceiling_and_crawls_along_it() {
        let spec = WallClimbSpec::default();
        let (pos, clinging) =
            step_wall_climb(&spec, [0.0, 64.0, 0.0], [1.0, 0.0, 0.0], false, false);
        assert!(!clinging);
        assert_eq!(pos[1], 64.0);
        assert!((pos[0] - spec.ground_speed).abs() < 1e-9);
        // Horizontal intent on a wall converts into ascent.
        let (pos, clinging) =
            step_wall_climb(&spec, [0.0, 64.0, 0.0], [1.0, 0.0, 0.0], true, false);
        assert!(clinging);
        assert!((pos[1] - (64.0 + spec.climb_speed)).abs() < 1e-9);
        // Downward intent descends instead.
        let (pos, _) = step_wall_climb(&spec, [0.0, 66.0, 0.0], [0.0, -1.0, 0.0], true, false);
        assert!((pos[1] - (66.0 - spec.climb_speed)).abs() < 1e-9);
        // On a ceiling it crawls horizontally and holds its height.
        let (pos, clinging) =
            step_wall_climb(&spec, [0.0, 70.0, 0.0], [1.0, 0.0, 0.0], false, true);
        assert!(clinging);
        assert_eq!(pos[1], 70.0);
        assert!((pos[0] - spec.climb_speed).abs() < 1e-9);
        // A non-ceiling climber falls back to walking.
        let grounded = WallClimbSpec {
            ceiling_crawl: false,
            ..WallClimbSpec::default()
        };
        let (pos, clinging) =
            step_wall_climb(&grounded, [0.0, 70.0, 0.0], [1.0, 0.0, 0.0], false, true);
        assert!(!clinging);
        assert_eq!(pos[1], 70.0);
    }

    #[test]
    fn step_locomotion_routes_every_domain() {
        let ground = LocomotionEnv {
            on_ground: true,
            surface_y: Some(64.0),
            ..LocomotionEnv::default()
        };
        let (pos, _, buried) = step_locomotion(
            &Locomotion::Profile(MovementProfile::Land { ground_speed: 0.25 }),
            [0.0, 64.0, 0.0],
            [0.0; 3],
            [1.0, 0.0, 0.0],
            &ground,
        );
        assert_eq!(pos, [0.25, 64.0, 0.0]);
        assert!(!buried);
        let flying = LocomotionEnv {
            target: Some([0.0, 68.0, 0.0]),
            ..LocomotionEnv::default()
        };
        let (pos, vel, _) = step_locomotion(
            &Locomotion::PoweredFlight(PoweredFlightSpec::default()),
            [0.0; 3],
            [0.0, 0.0, 0.2],
            [0.0; 3],
            &flying,
        );
        assert!(vel[1] > 0.0);
        assert!(pos[1] > 0.0);
        let water = LocomotionEnv {
            in_water: true,
            surface_y: Some(64.0),
            ..LocomotionEnv::default()
        };
        let (_, vel, _) = step_locomotion(
            &Locomotion::Swim3d(SwimSpec::default()),
            [0.0, 50.0, 0.0],
            [0.0; 3],
            [0.0; 3],
            &water,
        );
        assert!(vel[1] > 0.0);
        let tunnel = LocomotionEnv {
            underground: true,
            surface_y: Some(64.0),
            ..LocomotionEnv::default()
        };
        let (pos, _, buried) = step_locomotion(
            &Locomotion::Burrow {
                profile: MovementProfile::Land { ground_speed: 0.2 },
                burrow: BurrowSpec::default(),
            },
            [0.0, 60.0, 0.0],
            [0.0; 3],
            [1.0, 0.0, 0.0],
            &tunnel,
        );
        assert!(buried);
        assert!(pos[0] > 0.0);
    }

    // ---- Circadian schedule -------------------------------------------

    #[test]
    fn nocturnal_and_diurnal_sleep_windows_invert() {
        let diurnal = SleepSchedule::default();
        assert!(diurnal.is_daytime(6_000));
        assert!(!diurnal.is_sleep_window(6_000));
        assert!(diurnal.is_sleep_window(18_000));
        assert_eq!(diurnal.state(6_000, 10_000), SleepState::Awake);
        assert_eq!(diurnal.state(18_000, 10_000), SleepState::Sleeping);
        assert_eq!(diurnal.state(18_000, 0), SleepState::Drowsy);
        // The clock wraps across days.
        assert_eq!(diurnal.day_phase(30_000), diurnal.day_phase(6_000));

        let nocturnal = SleepSchedule {
            cycle: ActivityCycle::Nocturnal,
            ..SleepSchedule::default()
        };
        assert!(!nocturnal.is_sleep_window(18_000));
        assert!(nocturnal.is_sleep_window(6_000));
        assert_eq!(nocturnal.state(18_000, 0), SleepState::Awake);

        let crepuscular = SleepSchedule {
            cycle: ActivityCycle::Crepuscular,
            dusk_fraction: 0.02,
            ..SleepSchedule::default()
        };
        assert!(!crepuscular.is_sleep_window(0));
        assert!(!crepuscular.is_sleep_window(12_000));
        assert!(crepuscular.is_sleep_window(6_000));
        assert!(crepuscular.is_sleep_window(18_000));

        let cathemeral = SleepSchedule {
            cycle: ActivityCycle::Cathemeral,
            ..SleepSchedule::default()
        };
        for time in [0u64, 6_000, 12_000, 18_000, 23_999] {
            assert!(!cathemeral.is_sleep_window(time));
            assert_eq!(cathemeral.state(time, 10_000), SleepState::Awake);
        }
    }

    // ---- Predation and flocking ---------------------------------------

    #[test]
    fn predation_flees_first_and_only_chases_when_aggressive() {
        let spec = PredationSpec {
            predator_types: vec!["anyzoo:wolf".to_string()],
            prey_types: vec!["anyzoo:rabbit".to_string()],
            prey_tags: vec!["#anyzoo:small_prey".to_string()],
            chase_range: 12.0,
            flee_range: 8.0,
            aggressiveness: 1.0,
        };
        let wolf = PerceivedCreature {
            entity_type: "anyzoo:wolf".to_string(),
            tags: Vec::new(),
            pos: [5.0, 64.0, 0.0],
            distance: 5.0,
        };
        let fox = PerceivedCreature {
            entity_type: "anyzoo:fox".to_string(),
            tags: vec!["anyzoo:small_prey".to_string()],
            pos: [6.0, 64.0, 0.0],
            distance: 6.0,
        };
        assert_eq!(
            decide_predation(&spec, &[wolf.clone(), fox.clone()]),
            CreatureDecision::Flee { threat: 0 }
        );
        // Beyond the fear range the tagged prey is hunted instead.
        let calm = [
            PerceivedCreature {
                distance: 20.0,
                ..wolf
            },
            fox,
        ];
        assert_eq!(
            decide_predation(&spec, &calm),
            CreatureDecision::Chase { prey: 1 }
        );
        let pacifist = PredationSpec {
            aggressiveness: 0.0,
            ..spec.clone()
        };
        assert_eq!(decide_predation(&pacifist, &calm), CreatureDecision::Idle);
        assert_eq!(decide_predation(&spec, &[]), CreatureDecision::Idle);
    }

    #[test]
    fn flock_steering_separates_aligns_and_coheres() {
        let spec = FlockSpec::default();
        let neighbours = [
            FlockMember {
                pos: [0.5, 0.0, 0.0],
                vel: [0.0, 0.0, 0.2],
            },
            FlockMember {
                pos: [0.0, 0.0, 10.0],
                vel: [0.0, 0.0, 0.2],
            },
        ];
        let steer = flock_steering(&spec, [0.0; 3], [0.0, 0.0, 0.2], &neighbours);
        assert!(steer[0] < 0.0, "separation must push away: {steer:?}");
        assert!(steer[2] > 0.0, "cohesion must pull inward: {steer:?}");
        let magnitude = (steer[0] * steer[0] + steer[1] * steer[1] + steer[2] * steer[2]).sqrt();
        assert!(magnitude <= spec.max_steer + 1e-9);
        // Nothing perceived means nothing to steer by.
        assert_eq!(flock_steering(&spec, [0.0; 3], [0.0; 3], &[]), [0.0; 3]);
        // Alignment alone would match the neighbours' heading.
        let aligned = [FlockMember {
            pos: [0.0, 0.0, 5.0],
            vel: [0.0, 0.0, 0.4],
        }];
        let steer = flock_steering(&spec, [0.0; 3], [0.0, 0.0, 0.2], &aligned);
        assert!(steer[2] > 0.0);
        // The neighbour budget is bounded and stays finite.
        let crowd: Vec<FlockMember> = (0..40)
            .map(|index| FlockMember {
                pos: [f64::from(index) * 0.2, 0.0, 0.0],
                vel: [0.0; 3],
            })
            .collect();
        let bounded = flock_steering(&spec, [0.0; 3], [0.0; 3], &crowd);
        assert!(bounded.iter().all(|value| value.is_finite()));
    }

    // ---- Barter and nesting -------------------------------------------

    #[test]
    fn barter_trades_once_per_cooldown_and_nesting_hatches() {
        let spec = BarterSpec {
            accepted_items: vec!["minecraft:gold_nugget".to_string()],
            rewards: vec![
                BarterReward {
                    item: "anyzoo:shiny_pebble".to_string(),
                    weight: 1,
                },
                BarterReward {
                    item: "anyzoo:feather".to_string(),
                    weight: 3,
                },
            ],
            cooldown_ticks: 2,
            max_trades_per_day: 2,
        };
        let mut state = BarterState::default();
        assert_eq!(try_barter(&spec, &mut state, "minecraft:dirt", 0.0), None);
        assert_eq!(
            try_barter(&spec, &mut state, "minecraft:gold_nugget", 0.2).as_deref(),
            Some("anyzoo:shiny_pebble")
        );
        assert_eq!(state.cooldown_remaining, 2);
        assert_eq!(
            try_barter(&spec, &mut state, "minecraft:gold_nugget", 0.2),
            None
        );
        state.tick();
        state.tick();
        assert_eq!(
            try_barter(&spec, &mut state, "minecraft:gold_nugget", 0.9).as_deref(),
            Some("anyzoo:feather")
        );
        assert_eq!(state.trades_today, 2);
        state.tick();
        state.tick();
        assert_eq!(
            try_barter(&spec, &mut state, "minecraft:gold_nugget", 0.0),
            None
        );
        state.reset_day();
        assert!(try_barter(&spec, &mut state, "minecraft:gold_nugget", 0.0).is_some());

        let nesting = NestingSpec {
            nest_item: "anyzoo:twig_nest".to_string(),
            required_items: vec![
                "minecraft:stick".to_string(),
                "minecraft:string".to_string(),
            ],
            egg_item: "anyzoo:speckled_egg".to_string(),
            incubation_ticks: 3,
            max_eggs: 2,
        };
        let mut nest = NestState::default();
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:speckled_egg"),
            None
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:twig_nest"),
            Some(NestEvent::NestBuilt)
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:twig_nest"),
            None
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "minecraft:stick"),
            Some(NestEvent::ItemStored)
        );
        // Materials are incomplete, so no egg yet.
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:speckled_egg"),
            None
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "minecraft:string"),
            Some(NestEvent::ItemStored)
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:speckled_egg"),
            Some(NestEvent::EggLaid)
        );
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:speckled_egg"),
            Some(NestEvent::EggLaid)
        );
        assert_eq!(nest.eggs, 2);
        assert_eq!(
            deposit_nest_item(&nesting, &mut nest, "anyzoo:speckled_egg"),
            None,
            "the nest is full"
        );
        assert_eq!(tick_nest(&nesting, &mut nest), None);
        assert_eq!(tick_nest(&nesting, &mut nest), None);
        assert_eq!(tick_nest(&nesting, &mut nest), Some(NestEvent::EggHatched));
        assert_eq!(nest.eggs, 1);
        assert_eq!(nest.incubation_remaining, nesting.incubation_ticks);
    }

    // ---- NeoForge biome modifiers -------------------------------------

    const IS_FOREST_TAG: &str = r##"{"replace":false,"values":["minecraft:forest","minecraft:birch_forest","#mymod:deep_temperate"]}"##;

    #[test]
    fn biome_modifier_add_spawns_matches_biome_tags() {
        let json = r##"{
            "type": "neoforge:add_spawns",
            "biomes": "#minecraft:is_forest",
            "spawners": { "type": "examplemod:firefly", "weight": 10, "minCount": 2, "maxCount": 4 }
        }"##;
        let rule = parse_biome_spawn_rule("examplemod:add_fireflies", json)
            .expect("document parses")
            .expect("add_spawns is a spawn rule");
        assert_eq!(rule.operation, BiomeSpawnOperation::AddSpawns);
        assert_eq!(rule.biomes, ["#minecraft:is_forest"]);
        assert_eq!(
            rule.spawners,
            vec![SpawnerEntry {
                entity_type: "examplemod:firefly".to_string(),
                weight: 10,
                min_count: 2,
                max_count: 4,
            }]
        );

        let mut tags = BiomeTagIndex::new();
        assert_eq!(
            tags.parse_tag_document("minecraft:is_forest", IS_FOREST_TAG)
                .expect("tag parses"),
            3
        );
        tags.parse_tag_document(
            "mymod:deep_temperate",
            r#"{"values":["mymod:mossy_woods"]}"#,
        )
        .expect("nested tag parses");
        assert!(tags.matches("minecraft:birch_forest", "#minecraft:is_forest"));
        assert!(
            tags.matches("mymod:mossy_woods", "#minecraft:is_forest"),
            "nested tags expand"
        );
        assert!(!tags.matches("minecraft:desert", "#minecraft:is_forest"));
        assert_eq!(tags.expanded("#minecraft:is_forest").len(), 3);

        let mut table = BiomeSpawnTable::new();
        assert_eq!(
            table.apply(&rule, &tags),
            3,
            "forest + birch_forest + the nested mossy woods"
        );
        assert_eq!(table.spawners("minecraft:forest").len(), 1);
        assert_eq!(table.spawners("minecraft:birch_forest").len(), 1);
        assert_eq!(table.spawners("mymod:mossy_woods").len(), 1);
        assert!(table.spawners("minecraft:desert").is_empty());

        let (entry, count) = table
            .roll("minecraft:forest", 0.0, 0.99)
            .expect("a spawn roll");
        assert_eq!(entry.entity_type, "examplemod:firefly");
        assert_eq!(count, 4);
        let (_, count) = table
            .roll("minecraft:forest", 0.5, 0.0)
            .expect("a spawn roll");
        assert_eq!(count, 2);
        assert!(table.roll("minecraft:desert", 0.0, 0.0).is_none());
    }

    #[test]
    fn biome_modifier_remove_spawns_and_fail_closed_entries() {
        let firefly = SpawnerEntry {
            entity_type: "examplemod:firefly".to_string(),
            weight: 10,
            min_count: 2,
            max_count: 4,
        };
        let bat = SpawnerEntry {
            entity_type: "minecraft:bat".to_string(),
            weight: 5,
            min_count: 1,
            max_count: 2,
        };
        let mut table = BiomeSpawnTable::new();
        table.insert("minecraft:forest", firefly.clone());
        table.insert("minecraft:forest", bat);
        let mut tags = BiomeTagIndex::new();
        tags.parse_tag_document("minecraft:is_forest", IS_FOREST_TAG)
            .expect("tag parses");
        let removal = r#"{"type":"neoforge:remove_spawns","biomes":"minecraft:forest","spawners":"minecraft:bat"}"#;
        let rule = parse_biome_spawn_rule("examplemod:no_bats", removal)
            .expect("document parses")
            .expect("remove_spawns is a spawn rule");
        assert_eq!(rule.operation, BiomeSpawnOperation::RemoveSpawns);
        assert_eq!(rule.removed_types, ["minecraft:bat"]);
        assert_eq!(table.apply(&rule, &tags), 1);
        assert_eq!(table.spawners("minecraft:forest"), &[firefly]);
        // A biome list is matched just like a tag.
        let list = r#"{"type":"neoforge:add_spawns","biomes":["mymod:grove","minecraft:plains"],"spawners":{"type":"examplemod:moth","weight":1,"minCount":1,"maxCount":1}}"#;
        let rule = parse_biome_spawn_rule("examplemod:moths", list)
            .expect("document parses")
            .expect("add_spawns is a spawn rule");
        assert_eq!(table.apply(&rule, &tags), 2);
        assert_eq!(table.spawners("mymod:grove").len(), 1);

        // Other modifier kinds belong to other engines, not to this one.
        assert!(parse_biome_spawn_rule(
            "examplemod:ore",
            r#"{"type":"neoforge:add_features","biomes":"minecraft:plains","features":"examplemod:ore","step":"underground_ores"}"#
        )
        .expect("features modifiers are not spawn rules")
        .is_none());
        // Malformed spawn rules fail closed.
        for bad in [
            r#"{"type":"neoforge:add_spawns","biomes":"minecraft:plains","spawners":{"type":"examplemod:x","minCount":1,"maxCount":2}}"#,
            r#"{"type":"neoforge:add_spawns","biomes":"minecraft:plains","spawners":{"type":"examplemod:x","weight":1,"minCount":9,"maxCount":2}}"#,
            r#"{"type":"neoforge:add_spawns","biomes":"minecraft:plains","spawners":{"weight":1,"minCount":1,"maxCount":2}}"#,
            r#"{"type":"neoforge:add_spawns","biomes":"minecraft:plains"}"#,
            r#"{"type":"neoforge:add_spawns","spawners":{"type":"examplemod:x","weight":1,"minCount":1,"maxCount":2}}"#,
            r#"{"biomes":"minecraft:plains","spawners":{"type":"examplemod:x","weight":1,"minCount":1,"maxCount":2}}"#,
            r#"{"type":"neoforge:add_spawns","biomes":"minecraft:plains","spawners":7}"#,
        ] {
            assert!(
                parse_biome_spawn_rule("bad:rule", bad).is_err(),
                "must reject {bad}"
            );
        }
        // An unknown tag selects nothing rather than everything.
        let unknown = r##"{"type":"neoforge:add_spawns","biomes":"#mymod:missing","spawners":{"type":"examplemod:x","weight":1,"minCount":1,"maxCount":1}}"##;
        let rule = parse_biome_spawn_rule("examplemod:x", unknown)
            .expect("document parses")
            .expect("add_spawns is a spawn rule");
        let mut empty = BiomeSpawnTable::new();
        assert_eq!(empty.apply(&rule, &BiomeTagIndex::new()), 0);
        assert!(empty.spawners("any:where").is_empty());
    }
}
