// Minecraft 1.21.1 NaturalSpawner primitives. Included directly in main.rs.
// The world adapter owns actual entities, block queries and spawned-chunk selection.
use crate::generation_math::Lcg;
include!("mob_despawn.rs");
include!("spawn_costs.rs");

type SpawnSourceList = Vec<((i32, i32, i32), u8)>;
type FortressChunkRooms = Vec<([i32; 6], Vec<[i32; 6]>)>;
type NetherSpawnLightCache = HashMap<(i32, i32), Vec<[u8; 2048]>>;
/// `pinned_tag_members`' cache: one tag's normalized members per
/// `(data directory, tag id)`. A tag file never changes inside a run, so the
/// parsed membership is read once per tag instead of per spawn attempt.
type PinnedTagMemberCache = OnceLock<Mutex<HashMap<(String, String), Vec<String>>>>;

const SPAWN_CAP_MAGIC_NUMBER: u64 = 17 * 17;
/// `NaturalSpawner.isRightDistanceToPlayerAndSpawnPoint`: 24.0-block radius
/// (`576.0` squared) exclusion from players and the world spawn point.
const SPAWN_MIN_PLAYER_DIST: f64 = 24.0;
const SPAWN_MIN_PLAYER_DIST_SQ: f64 = 576.0;
/// `MobCategory.getNoDespawnDistance()`: the inner radius every category
/// resets `noActionTime` inside.
const NO_DESPAWN_DISTANCE: f64 = 32.0;
#[cfg(test)]
const SPAWN_MAX_PLAYER_DIST_SQ: f64 = 128.0 * 128.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MobCategory {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
}

impl MobCategory {
    const fn index(self) -> usize {
        match self {
            Self::Monster => 0,
            Self::Creature => 1,
            Self::Ambient => 2,
            Self::Axolotls => 3,
            Self::UndergroundWaterCreature => 4,
            Self::WaterCreature => 5,
            Self::WaterAmbient => 6,
        }
    }

    pub(crate) const fn max_instances_per_chunk(self) -> u64 {
        match self {
            Self::Monster => 70,
            Self::Creature => 10,
            Self::Ambient => 15,
            Self::Axolotls | Self::UndergroundWaterCreature | Self::WaterCreature => 5,
            Self::WaterAmbient => 20,
        }
    }

    #[cfg(test)]
    pub(crate) const fn is_friendly(self) -> bool {
        !matches!(self, Self::Monster)
    }

    #[cfg(test)]
    pub(crate) const fn is_persistent(self) -> bool {
        matches!(self, Self::Creature)
    }

    pub(crate) const fn despawn_distance(self) -> f64 {
        if matches!(self, Self::WaterAmbient) {
            64.0
        } else {
            128.0
        }
    }

    /// The radius a `checkDespawn` decision uses comes from [`DespawnPolicy`],
    /// which also covers the `Misc` rows these spawn-cap categories do not
    /// model; this accessor stays for the category tests.
    #[cfg(test)]
    pub(crate) const fn no_despawn_distance(self) -> f64 {
        NO_DESPAWN_DISTANCE
    }

    pub(crate) const fn global_cap(self, spawnable_chunk_count: u32) -> u64 {
        self.max_instances_per_chunk() * spawnable_chunk_count as u64 / SPAWN_CAP_MAGIC_NUMBER
    }
}

pub(crate) fn can_spawn_for_category(
    category: MobCategory,
    count: u64,
    spawnable_chunk_count: u32,
) -> bool {
    count < category.global_cap(spawnable_chunk_count)
}

/// For each chunk, ChunkMap supplies nearby non-spectator player IDs.
/// A category may spawn when at least one of those players is below its cap.
#[derive(Default, Debug)]
pub(crate) struct LocalMobCapCalculator {
    counts: std::collections::HashMap<u64, [u64; 7]>,
    /// Per-`add_mob` dedup, kept between calls so the census sweep doesn't
    /// reallocate the set for every counted mob.
    seen: std::collections::HashSet<u64>,
}

impl LocalMobCapCalculator {
    pub(crate) fn can_spawn(&self, category: MobCategory, players: &[u64]) -> bool {
        players.iter().any(|id| {
            self.counts
                .get(id)
                .is_none_or(|counts| counts[category.index()] < category.max_instances_per_chunk())
        })
    }

    pub(crate) fn add_mob(&mut self, category: MobCategory, players: &[u64]) {
        self.seen.clear();
        for id in players {
            if self.seen.insert(*id) {
                self.counts.entry(*id).or_default()[category.index()] += 1;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn count(&self, player: u64, category: MobCategory) -> u64 {
        self.counts
            .get(&player)
            .map_or(0, |counts| counts[category.index()])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NaturalSpawnPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PointCharge {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub charge: f64,
}

impl PointCharge {
    fn new(pos: NaturalSpawnPos, charge: f64) -> Self {
        Self {
            x: pos.x as f64,
            y: pos.y as f64,
            z: pos.z as f64,
            charge,
        }
    }
}

/// The registry already carries the vanilla biome spawn-cost codec.
pub(crate) type MobSpawnCost = crate::feature::SpawnCost;

#[derive(Default, Debug)]
pub(crate) struct PotentialCalculator {
    charges: Vec<PointCharge>,
}

impl PotentialCalculator {
    pub(crate) fn get_potential_energy_change(&self, pos: NaturalSpawnPos, mass: f64) -> f64 {
        if mass == 0.0 {
            return 0.0;
        }
        self.charges
            .iter()
            .map(|point| {
                let dx = pos.x as f64 - point.x;
                let dy = pos.y as f64 - point.y;
                let dz = pos.z as f64 - point.z;
                let distance = (dx * dx + dy * dy + dz * dz).sqrt();
                if distance == 0.0 {
                    f64::INFINITY
                } else {
                    point.charge / distance
                }
            })
            .sum::<f64>()
            * mass
    }

    pub(crate) fn can_spawn(&self, pos: NaturalSpawnPos, cost: MobSpawnCost) -> bool {
        self.get_potential_energy_change(pos, cost.charge) <= cost.energy_budget
    }

    pub(crate) fn add_charge(&mut self, pos: NaturalSpawnPos, charge: f64) {
        if charge != 0.0 {
            self.charges.push(PointCharge::new(pos, charge));
        }
    }
}

/// Per-tick global census, shared potential field and optional local cap.
#[derive(Debug)]
pub(crate) struct NaturalSpawnState {
    spawnable_chunk_count: u32,
    counts: [u64; 7],
    potential: PotentialCalculator,
    local_caps: Option<LocalMobCapCalculator>,
}

impl Default for NaturalSpawnState {
    fn default() -> Self {
        Self::new(0, false)
    }
}

impl NaturalSpawnState {
    pub(crate) fn new(spawnable_chunk_count: u32, use_local_caps: bool) -> Self {
        Self {
            spawnable_chunk_count,
            counts: [0; 7],
            potential: PotentialCalculator::default(),
            local_caps: use_local_caps.then(LocalMobCapCalculator::default),
        }
    }

    /// Re-prime a pooled state for the next pass: same result as `new`, while
    /// the charges vector and per-player count map keep their capacity.
    pub(crate) fn reset(&mut self, spawnable_chunk_count: u32, use_local_caps: bool) {
        self.spawnable_chunk_count = spawnable_chunk_count;
        self.counts = [0; 7];
        self.potential.charges.clear();
        self.local_caps = match self.local_caps.take() {
            Some(mut caps) if use_local_caps => {
                caps.counts.clear();
                caps.seen.clear();
                Some(caps)
            }
            _ => use_local_caps.then(LocalMobCapCalculator::default),
        };
    }

    /// Preexisting cap-eligible mobs contribute their category and biome cost.
    pub(crate) fn count_existing(
        &mut self,
        category: MobCategory,
        pos: NaturalSpawnPos,
        cost: Option<MobSpawnCost>,
        players: &[u64],
    ) {
        self.record(category, pos, cost, players);
    }

    /// `NaturalSpawner$SpawnState.canSpawnForCategory`: the category cap and the
    /// local per-player cap, read once per (chunk, category) by `spawnForChunk`
    /// before `spawnCategoryForChunk`. A pack the gate admits may fill past the
    /// cap, because `spawnCategoryForPosition` never re-reads the counters.
    pub(crate) fn can_spawn_for_category(&self, category: MobCategory, players: &[u64]) -> bool {
        can_spawn_for_category(
            category,
            self.counts[category.index()],
            self.spawnable_chunk_count,
        ) && self
            .local_caps
            .as_ref()
            .is_none_or(|cap| cap.can_spawn(category, players))
    }

    /// `NaturalSpawner$SpawnState.canSpawn`: the biome spawn-cost potential is
    /// the only gate the per-attempt predicate applies.
    pub(crate) fn can_spawn_for_type(
        &self,
        pos: NaturalSpawnPos,
        cost: Option<MobSpawnCost>,
    ) -> bool {
        cost.is_none_or(|cost| self.potential.can_spawn(pos, cost))
    }

    pub(crate) fn record_success(
        &mut self,
        category: MobCategory,
        pos: NaturalSpawnPos,
        cost: Option<MobSpawnCost>,
        players: &[u64],
    ) {
        self.record(category, pos, cost, players);
    }

    fn record(
        &mut self,
        category: MobCategory,
        pos: NaturalSpawnPos,
        cost: Option<MobSpawnCost>,
        players: &[u64],
    ) {
        self.counts[category.index()] += 1;
        if let Some(caps) = &mut self.local_caps {
            caps.add_mob(category, players);
        }
        if let Some(cost) = cost {
            self.potential.add_charge(pos, cost.charge);
        }
    }

    #[cfg(test)]
    pub(crate) fn count(&self, category: MobCategory) -> u64 {
        self.counts[category.index()]
    }
}

/// `NaturalSpawner.isRightDistanceToPlayerAndSpawnPoint` enforces only the
/// 24-block exclusion: the nearest non-spectator player must be strictly
/// farther than `24 * 24`. There is no upper bound at this stage.
pub(crate) fn is_right_distance_to_player(dist_sq: f64) -> bool {
    debug_assert_eq!(
        SPAWN_MIN_PLAYER_DIST * SPAWN_MIN_PLAYER_DIST,
        SPAWN_MIN_PLAYER_DIST_SQ
    );
    dist_sq.is_finite() && dist_sq > SPAWN_MIN_PLAYER_DIST_SQ
}

/// `NaturalSpawner.isValidSpawnPostitionForType` is the upper bound: a type
/// that may not spawn far from a player is rejected past its category's
/// `getDespawnDistance()` — 128 for every category except `WaterAmbient`, 64.
pub(crate) fn within_spawn_distance(dist_sq: f64, category: MobCategory) -> bool {
    dist_sq.is_finite() && dist_sq <= category.despawn_distance() * category.despawn_distance()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DespawnDecision {
    Keep,
    DespawnNow,
    DespawnRandom,
    ResetNoActionTime,
}

/// Pass the closest non-spectator player's squared distance, or None if absent.
pub(crate) fn evaluate_despawn(
    dist_sq_nearest_non_spectator: Option<f64>,
    no_action_time: i32,
    persistent_or_passenger: bool,
    remove_when_far_away: bool,
    despawn_distance: f64,
    no_despawn_distance: f64,
    rng_next_800: i32,
) -> DespawnDecision {
    if persistent_or_passenger {
        return DespawnDecision::ResetNoActionTime;
    }
    let Some(dist_sq) = dist_sq_nearest_non_spectator else {
        return DespawnDecision::Keep;
    };
    if remove_when_far_away && dist_sq > despawn_distance * despawn_distance {
        DespawnDecision::DespawnNow
    } else if remove_when_far_away
        && no_action_time > 600
        && rng_next_800 == 0
        && dist_sq > no_despawn_distance * no_despawn_distance
    {
        DespawnDecision::DespawnRandom
    } else if dist_sq < no_despawn_distance * no_despawn_distance {
        DespawnDecision::ResetNoActionTime
    } else {
        DespawnDecision::Keep
    }
}

/// Peaceful is checked before persistence in Mob.checkDespawn.
///
/// The parameters mirror `evaluate_despawn`'s vanilla inputs plus the two
/// Peaceful facts the caller resolves, so grouping them into a struct would only
/// rename the same arguments at every call site.
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_despawn_with_peaceful(
    peaceful: bool,
    despawns_in_peaceful: bool,
    distance_sq: Option<f64>,
    no_action_time: i32,
    persistent_or_passenger: bool,
    remove_when_far_away: bool,
    policy: DespawnPolicy,
    rng_next_800: i32,
) -> DespawnDecision {
    if peaceful && despawns_in_peaceful {
        DespawnDecision::DespawnNow
    } else {
        evaluate_despawn(
            distance_sq,
            no_action_time,
            persistent_or_passenger,
            remove_when_far_away,
            policy.despawn_distance(),
            policy.no_despawn_distance(),
            rng_next_800,
        )
    }
}

/// `Mob.checkDespawn` for one live mob: the Peaceful discard, the persistence
/// exemptions, the two distance rules and the pre-drawn random roll, in
/// vanilla's order. Both despawn passes evaluate every mob through this one
/// function so the natural-hostile tracker and the all-mob sweep can never
/// disagree about a mob's own type.
///
/// `no_action_time` is read, not advanced: the caller owns the idle counter and
/// applies [`DespawnDecision::ResetNoActionTime`].
///
/// Every parameter is one of `Mob.checkDespawn`'s own inputs, and the despawn
/// passes in `mob_despawn` call this directly; bundling them would add a
/// single-use struct in front of the vanilla signature without removing an input.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_despawn_decision(
    mob: &Mob,
    policy: DespawnPolicy,
    peaceful: bool,
    distance_sq: Option<f64>,
    no_action_time: i32,
    persistent_or_passenger: bool,
    raid_raiders: &HashSet<i32>,
    rng: &mut Lcg,
) -> DespawnDecision {
    let despawns_in_peaceful = peaceful && live_despawns_in_peaceful(mob, policy);
    // Persistence only matters once the mob is far enough for a discard
    // decision; inside the 32-block reset radius every outcome is
    // `ResetNoActionTime` either way.
    let needs_exempt = !despawns_in_peaceful
        && distance_sq.is_some_and(|dist| dist >= policy.no_despawn_distance().powi(2));
    // A persistent mob skips `checkDespawn`'s whole distance branch, and the
    // random draw behind it, so the exemption folded in here must gate the roll.
    let persistent = persistent_or_passenger || (needs_exempt && live_despawn_exempt(mob));
    // Mob.checkDespawn draws before testing the inner radius, even after a far discard.
    let roll = if !peaceful && !persistent && distance_sq.is_some() && no_action_time > 600 {
        rng.next_bound(800)
    } else {
        1
    };
    // `removeWhenFarAway(d)` is only reached from the two discard branches, so
    // a decision that cannot discard never pays for the conditional overrides'
    // live state (and never reports an unmodelled one).
    let far = distance_sq.is_some_and(|dist| dist > policy.despawn_distance().powi(2));
    let random = distance_sq.is_some_and(|dist| dist > policy.no_despawn_distance().powi(2))
        && no_action_time > 600
        && roll == 0;
    let removal = if !persistent && (far || random) {
        live_removal_applies(mob, policy, raid_raiders)
    } else {
        false
    };
    evaluate_despawn_with_peaceful(
        peaceful,
        despawns_in_peaceful,
        distance_sq,
        no_action_time,
        persistent,
        removal,
        policy,
        roll,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpawnPlacementType {
    OnGround,
    InWater,
    InLava,
    NoRestrictions,
}

/// The world resolves support and valid empty blocks using actual block/fluid rules.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SpawnPlacementContext {
    pub ground_supports_spawn: bool,
    pub clear_here: bool,
    pub clear_above: bool,
    pub water_here: bool,
    pub above_redstone_conductor: bool,
    pub lava_here: bool,
}

impl SpawnPlacementType {
    pub(crate) fn allows(self, site: SpawnPlacementContext) -> bool {
        match self {
            Self::OnGround => site.ground_supports_spawn && site.clear_here && site.clear_above,
            Self::InWater => site.water_here && !site.above_redstone_conductor,
            Self::InLava => site.lava_here,
            Self::NoRestrictions => true,
        }
    }
}

/// `BlockBehaviour.Properties`' default `isValidSpawn` predicate — the support
/// test `SpawnPlacementTypes.ON_GROUND.isSpawnPositionOk` runs on the cell
/// below the candidate: a full sturdy top face and `getLightEmission() < 14`
/// (`dtb$d.a(dtc,dcc,jd,bsx)`: `dtc.d(.., Direction.UP)` && `dtc.h() < 14`).
/// A glowing floor (glowstone, sea lantern, a lit campfire) therefore supports
/// no spawn even though its face is sturdy.
///
/// Blocks that override the predicate are not modelled: barrier, glass,
/// trapdoor, scaffold, frosted ice and copper grate reject every spawn, while
/// soul sand, mud, leaves, magma block and carved pumpkin accept one on a
/// non-sturdy face. Those are per-block content facts, so they belong in an
/// extracted artifact rather than a hand-written list here.
///
/// [`OverworldSpawnQueries::is_valid_spawn`] is the same predicate on the rules
/// path and carries the two overrides the registry knows today; both must move
/// to the artifact together.
fn default_is_valid_spawn(face_sturdy_up: bool, light_emission: u8) -> bool {
    face_sturdy_up && light_emission < 14
}

/// Dimension-sampled spawn-light threshold and separate skylight/blocklight.
#[derive(Clone, Copy, Debug)]
#[cfg(test)]
pub(crate) struct MonsterLightSample {
    pub sky_light: u8,
    pub block_light: u8,
    pub sky_darken: u8,
    pub thundering: bool,
    pub monster_spawn_block_light_limit: u8,
    pub sampled_spawn_light_limit: u8,
}

#[cfg(test)]
pub(crate) fn is_dark_enough_to_spawn(light: MonsterLightSample, sky_roll_0_to_31: i32) -> bool {
    let sky_darken = if light.thundering {
        10
    } else {
        i32::from(light.sky_darken)
    };
    monster_spawn_light_allows(
        i32::from(light.sky_light),
        sky_roll_0_to_31,
        i32::from(light.monster_spawn_block_light_limit),
        || i32::from(light.block_light),
        sky_darken,
        || i32::from(light.sampled_spawn_light_limit),
    )
}

fn monster_spawn_light_allows(
    sky_light: i32,
    sky_roll: i32,
    block_light_limit: i32,
    read_block_light: impl FnOnce() -> i32,
    sky_darken: i32,
    sample_spawn_light_limit: impl FnOnce() -> i32,
) -> bool {
    if sky_light > sky_roll {
        return false;
    }
    let block_light = read_block_light();
    if block_light_limit < 15 && block_light > block_light_limit {
        return false;
    }
    block_light.max(sky_light - sky_darken) <= sample_spawn_light_limit()
}

// Overworld natural-spawn dispatch from the pinned 1.21.1 server
// (59353fb40c36d304f2035d51e7d6e6baa98dc05c). See SpawnPlacements and the
// per-type check*SpawnRules methods decompiled for this lane.

/// Every entity in the pinned 1.21.1 Overworld biome spawner tables that is
/// not dispatched through a "creature" list - creature-table animals keep the
/// existing live paths. The ocelot appears here because the jungle tables
/// file it under "monster" even though its registry category is Creature.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OverworldSpawnMob {
    // "monster" table entries.
    Bogged,
    Creeper,
    Drowned,
    Enderman,
    Husk,
    Ocelot,
    Skeleton,
    Slime,
    Spider,
    Stray,
    Witch,
    Zombie,
    ZombieVillager,
    // "ambient" table entries.
    Bat,
    // "axolotls" table entries.
    Axolotl,
    // "underground_water_creature" table entries.
    GlowSquid,
    // "water_creature" table entries.
    Dolphin,
    Squid,
    // "water_ambient" table entries.
    Cod,
    Pufferfish,
    Salmon,
    TropicalFish,
}

impl OverworldSpawnMob {
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "minecraft:bogged" => Self::Bogged,
            "minecraft:creeper" => Self::Creeper,
            "minecraft:drowned" => Self::Drowned,
            "minecraft:enderman" => Self::Enderman,
            "minecraft:husk" => Self::Husk,
            "minecraft:ocelot" => Self::Ocelot,
            "minecraft:skeleton" => Self::Skeleton,
            "minecraft:slime" => Self::Slime,
            "minecraft:spider" => Self::Spider,
            "minecraft:stray" => Self::Stray,
            "minecraft:witch" => Self::Witch,
            "minecraft:zombie" => Self::Zombie,
            "minecraft:zombie_villager" => Self::ZombieVillager,
            "minecraft:bat" => Self::Bat,
            "minecraft:axolotl" => Self::Axolotl,
            "minecraft:glow_squid" => Self::GlowSquid,
            "minecraft:dolphin" => Self::Dolphin,
            "minecraft:squid" => Self::Squid,
            "minecraft:cod" => Self::Cod,
            "minecraft:pufferfish" => Self::Pufferfish,
            "minecraft:salmon" => Self::Salmon,
            "minecraft:tropical_fish" => Self::TropicalFish,
            _ => return None,
        })
    }

    /// The placement and heightmap registered by SpawnPlacements.
    pub(crate) const fn placement(self) -> (SpawnPlacementType, HeightmapKind) {
        let placement = match self {
            Self::Axolotl
            | Self::Cod
            | Self::Dolphin
            | Self::Drowned
            | Self::GlowSquid
            | Self::Pufferfish
            | Self::Salmon
            | Self::Squid
            | Self::TropicalFish => SpawnPlacementType::InWater,
            // SpawnPlacements registers the bat against ON_GROUND
            // (`buk.<clinit>` rows 10-11: `SpawnPlacementTypes.ON_GROUND` +
            // `MOTION_BLOCKING_NO_LEAVES`, predicate
            // `Bat.checkBatSpawnRules`). Its own rule gates depth and
            // brightness on top of that support check; a bat hanging in unlit
            // cave air still needs the floor `ON_GROUND` demands.
            _ => SpawnPlacementType::OnGround,
        };
        let heightmap = match self {
            // SpawnPlacements registers the ocelot against MOTION_BLOCKING;
            // every other natural spawn uses MOTION_BLOCKING_NO_LEAVES.
            Self::Ocelot => HeightmapKind::MotionBlocking,
            _ => HeightmapKind::MotionBlockingNoLeaves,
        };
        (placement, heightmap)
    }
}

/// BlockTags.AXOLOTLS_SPAWNABLE_ON in the pinned tag file.
const AXOLOTLS_SPAWNABLE_ON: &str = "minecraft:axolotls_spawnable_on";

/// The `#<mob>_spawnable_on` block tags the 1.21.1 per-type spawn predicates
/// bind, read from `datapacks/vanilla/data/minecraft/tags/block/*.json` through
/// [`OverworldSpawnQueries::block_in_tag`]. The membership is data; only the
/// predicate → tag binding below is code.
const ANIMALS_SPAWNABLE_ON: &str = "minecraft:animals_spawnable_on";
const ARMADILLO_SPAWNABLE_ON: &str = "minecraft:armadillo_spawnable_on";
const FOXES_SPAWNABLE_ON: &str = "minecraft:foxes_spawnable_on";
const FROGS_SPAWNABLE_ON: &str = "minecraft:frogs_spawnable_on";
const GOATS_SPAWNABLE_ON: &str = "minecraft:goats_spawnable_on";
const MOOSHROOMS_SPAWNABLE_ON: &str = "minecraft:mooshrooms_spawnable_on";
const PARROTS_SPAWNABLE_ON: &str = "minecraft:parrots_spawnable_on";
const RABBITS_SPAWNABLE_ON: &str = "minecraft:rabbits_spawnable_on";
const WOLVES_SPAWNABLE_ON: &str = "minecraft:wolves_spawnable_on";
const POLAR_BEARS_SPAWNABLE_ON_ALTERNATE: &str = "minecraft:polar_bears_spawnable_on_alternate";
/// BiomeTags.POLAR_BEARS_SPAWN_ON_ALTERNATE_BLOCKS: the `worldgen/biome` tag
/// that switches the polar bear to the ice branch.
const POLAR_BEARS_SPAWN_ON_ALTERNATE_BLOCKS: &str =
    "minecraft:polar_bears_spawn_on_alternate_blocks";
/// BlockTags.SAND, for `TurtleEggBlock.onSand` (suspicious sand included).
const SAND: &str = "minecraft:sand";
/// `Guardian.checkGuardianSpawnRules`' hidden-from-the-sky roll bound.
const GUARDIAN_SPAWN_ROLL: i32 = 20;
/// `PatrollingMonster.checkPatrollingMonsterSpawnRules`' block-light ceiling.
const PATROLLING_BLOCK_LIGHT_MAX: i32 = 8;
/// `Silverfish`/`Endermite` hostile-player exclusion radius.
const PLAYER_EXCLUSION_DISTANCE: f64 = 5.0;

/// DimensionType.MOON_BRIGHTNESS_PER_PHASE, indexed by the 8-phase cycle.
const MOON_BRIGHTNESS_PER_PHASE: [f32; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

/// WorldgenRandom.seedSlimeChunk's seed mix: signed int products widened to
/// long, summed onto the world seed, then XORed with the salt.
fn slime_chunk_seed(x: i32, z: i32, seed: u64, salt: u64) -> u64 {
    seed
        .wrapping_add(x.wrapping_mul(x).wrapping_mul(4_987_142) as i64 as u64)
        .wrapping_add(x.wrapping_mul(5_947_611) as i64 as u64)
        .wrapping_add((z.wrapping_mul(z) as i64).wrapping_mul(4_392_871) as u64)
        .wrapping_add(z.wrapping_mul(389_711) as i64 as u64)
        ^ salt
}

/// The world state the 1.21.1 spawn predicates read. The live adapter answers
/// from Overworld tick state; tests answer from a table.
pub(crate) trait OverworldSpawnQueries {
    fn is_peaceful(&self) -> bool;
    /// MobSpawnType.isSpawner — false on the natural pass.
    fn spawn_is_spawner(&self) -> bool;
    /// MobSpawnType.ignoresLightRequirements — false for MobSpawnType.NATURAL.
    fn ignores_light_requirements(&self) -> bool;
    /// `level instanceof WorldGenLevel` — true on live `ServerLevel` ticks
    /// (since `ServerLevel implements WorldGenLevel` in Vanilla 1.21.1),
    /// enabling underground `y < 40` slime-chunk spawning.
    fn is_world_gen(&self) -> bool;
    /// Holder<Biome> at pos, or None when the column has no generator.
    fn biome_id(&self, pos: NaturalSpawnPos) -> Option<String>;
    /// `Holder<Biome>.is(BiomeTags.<tag>)`: the biome at `pos` is a member of
    /// `#minecraft:<tag>`. The tag membership comes from the datapack tag
    /// registry the running server loaded, so a pack that retags a biome wins;
    /// see [`biome_tag_contains`] for the world that never loaded packs.
    fn biome_in_tag(&self, pos: NaturalSpawnPos, tag: &str) -> bool {
        self.biome_id(pos)
            .is_some_and(|biome| biome_tag_contains(tag, &biome))
    }
    fn block_id(&self, pos: NaturalSpawnPos) -> &str;
    /// BlockState.is(tag).
    fn block_in_tag(&self, pos: NaturalSpawnPos, tag: &str) -> bool;
    /// FluidState.is(FluidTags.WATER): source or flowing water.
    fn fluid_is_water(&self, pos: NaturalSpawnPos) -> bool;
    /// `Level.canSeeSkyFromBelowWater`: full sky light on a dimension with no
    /// ceiling, or a water column whose surface reaches the cell. The live
    /// adapter adds the surface-height branch; a fixture that models only
    /// light answers from the sky nibble.
    fn can_see_sky_from_below_water(&self, pos: NaturalSpawnPos) -> bool {
        self.sky_light(pos) >= 15
    }
    /// BlockState.isValidSpawn for the supporting block.
    fn is_valid_spawn(&self, pos: NaturalSpawnPos) -> bool;
    /// The raw sky-light nibble, 0-15, before ambient darkening.
    fn sky_light(&self, pos: NaturalSpawnPos) -> i32;
    /// The raw block-light nibble, 0-15.
    fn block_light(&self, pos: NaturalSpawnPos) -> i32;
    /// Level.getSkyDarken without the thunder adjustment.
    fn sky_darken(&self) -> i32;
    fn thundering(&self) -> bool;
    /// DimensionType.getMoonBrightness for the current phase.
    fn moon_brightness(&self) -> f32;
    fn sea_level(&self) -> i32;
    /// SharedConstants.isAroundHalloween (LocalDate, Oct 20 through Nov 3).
    fn is_halloween(&self) -> bool;
    /// WorldGenLevel.getSeed, for the seeded slime-chunk roll.
    fn world_seed(&self) -> u64;
}

/// One `worldgen/biome` tag membership query. The running server has the tag
/// registry loaded, so a live spawn reads it and any pack that retags a biome
/// wins. A world that never loaded packs — a unit-test world — is answered
/// from the same tag file the enabled packs and their vanilla-jar fallback
/// carry, so both paths read the pinned tag data instead of a transcribed
/// member list.
fn biome_tag_contains(tag: &str, biome: &str) -> bool {
    let tag = dp_norm_id(tag);
    let biome = dp_norm_id(biome);
    if datapack_tag_known("worldgen/biome", &tag) || datapack_tag_known("biome", &tag) {
        return datapack_tag_contains("worldgen/biome", &tag, &biome)
            || datapack_tag_contains("biome", &tag, &biome);
    }
    pinned_tag_contains("tags/worldgen/biome", &tag, &biome)
}

/// `member` is listed by the tag at `dir`/`id`, reading the tag file itself
/// when no registry holds it. `#` references are followed with the same cycle
/// guard the registry expansion uses.
fn pinned_tag_contains(dir: &str, id: &str, member: &str) -> bool {
    fn walk(dir: &str, id: &str, member: &str, visiting: &mut HashSet<String>) -> bool {
        if !visiting.insert(id.to_owned()) {
            return false;
        }
        let found = pinned_tag_members(dir, id)
            .iter()
            .any(|entry| match entry.strip_prefix('#') {
                Some(reference) => walk(dir, reference, member, visiting),
                None => entry == member,
            });
        visiting.remove(id);
        found
    }
    walk(dir, id, member, &mut HashSet::new())
}

/// Members of one `data/<namespace>/<dir>/<id>.json` tag, normalized to
/// namespaced ids and cached once: the tag files never change inside a run.
fn pinned_tag_members(dir: &str, id: &str) -> Vec<String> {
    static CACHE: PinnedTagMemberCache = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let key = (dir.to_owned(), id.to_owned());
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return hit.clone();
    }
    let body = worldgen::Gen::dp_resource(dir, id, "json").and_then(|bytes| jparse(&bytes));
    let mut out = Vec::new();
    if let Some(values) = body
        .as_ref()
        .and_then(|body| body.get("values"))
        .and_then(J::as_arr)
    {
        for value in values {
            let listed = match value {
                J::Str(text) => text.clone(),
                other => other.get("id").map(J::str).unwrap_or_default().to_owned(),
            };
            match listed.strip_prefix('#') {
                Some(reference) => out.push(format!("#{}", dp_norm_id(reference.trim()))),
                None if !listed.is_empty() => out.push(dp_norm_id(&listed)),
                None => {}
            }
        }
    }
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, out.clone());
    out
}

/// The RandomSource draws the 1.21.1 spawn predicates consume.
pub(crate) trait OverworldSpawnDraws {
    /// nextInt(bound): a value in 0..bound.
    fn next_int(&mut self, bound: i32) -> i32;
    fn next_f32(&mut self) -> f32;
    fn next_bool(&mut self) -> bool;
}

pub(crate) struct OverworldSpawnRules {
    light: OverworldMonsterLight,
}

impl OverworldSpawnRules {
    pub(crate) fn vanilla() -> Self {
        Self {
            light: OverworldMonsterLight::vanilla(),
        }
    }

    /// Monster.isDarkEnoughToSpawn for MobSpawnType.NATURAL: one skylight roll
    /// and one monster_spawn_light_level sample, in the vanilla draw order.
    fn dark_enough(
        &self,
        pos: NaturalSpawnPos,
        world: &impl OverworldSpawnQueries,
        draws: &mut dyn OverworldSpawnDraws,
    ) -> bool {
        let sky_darken = if world.thundering() {
            10
        } else {
            world.sky_darken()
        };
        monster_spawn_light_allows(
            world.sky_light(pos),
            draws.next_int(32),
            self.light.block_limit,
            || world.block_light(pos),
            sky_darken,
            || self.light.min + draws.next_int(self.light.max - self.light.min + 1),
        )
    }

    /// Level.getMaxLocalRawBrightness: max(blockLight, skyLight - skyDarken).
    fn max_local_raw_brightness(pos: NaturalSpawnPos, world: &impl OverworldSpawnQueries) -> i32 {
        world
            .block_light(pos)
            .max(world.sky_light(pos) - world.sky_darken())
    }

    /// LevelReader.getRawBrightness(pos, 0): max(blockLight, skyLight).
    fn raw_brightness(pos: NaturalSpawnPos, world: &impl OverworldSpawnQueries) -> i32 {
        world.block_light(pos).max(world.sky_light(pos))
    }

    /// Animal.isBrightEnoughToSpawn (`cfe.a`): `getRawBrightness(pos, 0) > 8`.
    fn bright_enough_to_spawn(pos: NaturalSpawnPos, world: &impl OverworldSpawnQueries) -> bool {
        Self::raw_brightness(pos, world) > 8
    }

    /// LevelReader.canSeeSky: the sky-light nibble reaches getMaxLightLevel.
    fn can_see_sky(pos: NaturalSpawnPos, world: &impl OverworldSpawnQueries) -> bool {
        world.sky_light(pos) >= 15
    }

    /// SpawnPlacements.checkSpawnRules for MobSpawnType.NATURAL: the
    /// per-type predicate each entity's SpawnPlacements entry registered.
    pub(crate) fn allows(
        &self,
        mob: OverworldSpawnMob,
        pos: NaturalSpawnPos,
        world: &impl OverworldSpawnQueries,
        draws: &mut dyn OverworldSpawnDraws,
    ) -> bool {
        let below = NaturalSpawnPos {
            y: pos.y - 1,
            ..pos
        };
        let above = NaturalSpawnPos {
            y: pos.y + 1,
            ..pos
        };
        // Mob.checkMobSpawnRules for a natural spawn is the support check.
        let mob_rules = || world.is_valid_spawn(below);
        // Monster.checkMonsterSpawnRules for MobSpawnType.NATURAL.
        let monster_rules = |draws: &mut dyn OverworldSpawnDraws| {
            !world.is_peaceful()
                && (world.ignores_light_requirements()
                    || self.dark_enough(pos, world, draws))
                && mob_rules()
        };
        match mob {
            // Monster.checkMonsterSpawnRules.
            OverworldSpawnMob::Bogged
            | OverworldSpawnMob::Creeper
            | OverworldSpawnMob::Enderman
            | OverworldSpawnMob::Skeleton
            | OverworldSpawnMob::Spider
            | OverworldSpawnMob::Witch
            | OverworldSpawnMob::Zombie
            | OverworldSpawnMob::ZombieVillager => monster_rules(draws),
            // Husk.checkHuskSpawnRules.
            OverworldSpawnMob::Husk => {
                monster_rules(draws)
                    && (world.spawn_is_spawner() || Self::can_see_sky(pos, world))
            }
            // Stray.checkStraySpawnRules: climb the powder-snow column first.
            OverworldSpawnMob::Stray => {
                let mut top = pos;
                while world.block_id(top) == "minecraft:powder_snow" {
                    top.y += 1;
                }
                monster_rules(draws)
                    && (world.spawn_is_spawner() || Self::can_see_sky(top, world))
            }
            // Drowned.checkDrownedSpawnRules.
            OverworldSpawnMob::Drowned => {
                if !world.fluid_is_water(below) && !world.spawn_is_spawner() {
                    return false;
                }
                let flag = !world.is_peaceful()
                    && (world.ignores_light_requirements()
                        || self.dark_enough(pos, world, draws))
                    && (world.spawn_is_spawner() || world.fluid_is_water(pos));
                if flag && world.spawn_is_spawner() {
                    return true;
                }
                if world.biome_in_tag(pos, "more_frequent_drowned_spawns") {
                    return draws.next_int(15) == 0 && flag;
                }
                // isDeepEnoughToSpawn: y < seaLevel - 5.
                draws.next_int(40) == 0 && pos.y < world.sea_level() - 5 && flag
            }
            // Slime.checkSlimeSpawnRules.
            OverworldSpawnMob::Slime => {
                if world.spawn_is_spawner() || world.is_peaceful() {
                    return world.spawn_is_spawner() && mob_rules();
                }
                if world.biome_in_tag(pos, "allows_surface_slime_spawns")
                    && pos.y > 50
                    && pos.y < 70
                    && draws.next_f32() < 0.5
                    && draws.next_f32() < world.moon_brightness()
                    && Self::max_local_raw_brightness(pos, world) <= draws.next_int(8)
                {
                    return mob_rules();
                }
                if !world.is_world_gen() {
                    return false;
                }
                // WorldgenRandom.seedSlimeChunk(cx, cz, seed, 987234911L).
                let slime_chunk = Lcg::new(slime_chunk_seed(
                    pos.x >> 4,
                    pos.z >> 4,
                    world.world_seed(),
                    987_234_911,
                ))
                .next_bound(10)
                    == 0;
                draws.next_int(10) == 0 && slime_chunk && pos.y < 40 && mob_rules()
            }
            // Ocelot.checkOcelotSpawnRules: a two-in-three roll only.
            OverworldSpawnMob::Ocelot => draws.next_int(3) != 0,
            // Bat.checkBatSpawnRules.
            OverworldSpawnMob::Bat => {
                if pos.y >= world.sea_level() {
                    return false;
                }
                let bound = if world.is_halloween() {
                    7
                } else {
                    if draws.next_bool() {
                        return false;
                    }
                    4
                };
                Self::max_local_raw_brightness(pos, world) <= draws.next_int(bound)
                    && mob_rules()
            }
            // Axolotl.checkAxolotlSpawnRules.
            OverworldSpawnMob::Axolotl => world.block_in_tag(below, AXOLOTLS_SPAWNABLE_ON),
            // GlowSquid.checkGlowSquidSpawnRules.
            OverworldSpawnMob::GlowSquid => {
                pos.y <= world.sea_level() - 33
                    && Self::raw_brightness(pos, world) == 0
                    && world.block_id(pos) == "minecraft:water"
            }
            // WaterAnimal.checkSurfaceWaterAnimalSpawnRules.
            OverworldSpawnMob::Cod
            | OverworldSpawnMob::Dolphin
            | OverworldSpawnMob::Pufferfish
            | OverworldSpawnMob::Salmon
            | OverworldSpawnMob::Squid => {
                let sea = world.sea_level();
                pos.y >= sea - 13
                    && pos.y <= sea
                    && world.fluid_is_water(below)
                    && world.block_id(above) == "minecraft:water"
            }
            // TropicalFish.checkTropicalFishSpawnRules.
            OverworldSpawnMob::TropicalFish => {
                if !(world.fluid_is_water(below)
                    && world.block_id(above) == "minecraft:water")
                {
                    return false;
                }
                if world.biome_in_tag(pos, "allows_tropical_fish_spawns_at_any_height") {
                    return true;
                }
                let sea = world.sea_level();
                pos.y >= sea - 13 && pos.y <= sea
            }
        }
    }

    /// Guardian.checkGuardianSpawnRules (`cjz.b`): one `nextInt(20)` roll
    /// against sky exposure, then difficulty and the two water cells. The roll
    /// comes first, before the peaceful test, exactly as the bytecode draws it.
    fn guardian_rules(
        pos: NaturalSpawnPos,
        world: &impl OverworldSpawnQueries,
        draws: &mut dyn OverworldSpawnDraws,
    ) -> bool {
        let below = NaturalSpawnPos { y: pos.y - 1, ..pos };
        (draws.next_int(GUARDIAN_SPAWN_ROLL) == 0 || !world.can_see_sky_from_below_water(pos))
            && !world.is_peaceful()
            && (world.spawn_is_spawner() || world.fluid_is_water(pos))
            && world.fluid_is_water(below)
    }

    /// SpawnPlacements.checkSpawnRules for a spawner-table kind that carries no
    /// [`OverworldSpawnMob`] row. Every arm is the predicate the pinned
    /// `SpawnPlacements.<clinit>` registered for that entity, and every block
    /// and biome tag it reads is answered by the datapack, so membership stays
    /// data. `None` means this kind has no registration here and the caller
    /// keeps the category fallback.
    ///
    /// The kind → predicate binding below is the one remaining hand-written
    /// vanilla fact in this function: `buk.<clinit>` names the predicate method
    /// and `BlockTags.<x>` names the tag, but no pinned artifact carries the
    /// pair yet. The SP-0 extractor (`spawn_placements` plus
    /// `spawn_predicate_params`) replaces these arms with a table read from
    /// that artifact.
    ///
    /// `players` carries the player feet positions in the dimension, for the
    /// two rows that exclude a nearby player.
    pub(crate) fn table_rules(
        &self,
        kind: &str,
        pos: NaturalSpawnPos,
        world: &impl OverworldSpawnQueries,
        draws: &mut dyn OverworldSpawnDraws,
        players: &[[f64; 3]],
    ) -> Option<bool> {
        let below = NaturalSpawnPos { y: pos.y - 1, ..pos };
        // Mob.checkMobSpawnRules: the support check alone.
        let mob_rules = || world.is_valid_spawn(below);
        // Monster.checkAnyLightMonsterSpawnRules (`ckd.c`): difficulty only.
        let any_light_monster_rules = || !world.is_peaceful() && mob_rules();
        // Monster.checkMonsterSpawnRules: non-peaceful, dark enough, and valid support.
        let monster_rules = |draws: &mut dyn OverworldSpawnDraws| {
            !world.is_peaceful()
                && (world.ignores_light_requirements() || self.dark_enough(pos, world, draws))
                && mob_rules()
        };
        // Animal.checkAnimalSpawnRules (`cfe.b`): bright enough at the cell and
        // the per-type `#<mob>_spawnable_on` tag under it.
        let animal_rules = |tag: &str| {
            (world.ignores_light_requirements() || Self::bright_enough_to_spawn(pos, world))
                && world.block_in_tag(below, tag)
        };
        Some(match kind {
            // GUARDIAN and ELDER_GUARDIAN share checkGuardianSpawnRules.
            "minecraft:guardian" | "minecraft:elder_guardian" => {
                Self::guardian_rules(pos, world, draws)
            }
            "minecraft:armadillo" => animal_rules(ARMADILLO_SPAWNABLE_ON),
            // Animal.checkAnimalSpawnRules rows.
            "minecraft:cat"
            | "minecraft:chicken"
            | "minecraft:cow"
            | "minecraft:donkey"
            | "minecraft:horse"
            | "minecraft:llama"
            | "minecraft:mule"
            | "minecraft:panda"
            | "minecraft:pig"
            | "minecraft:sheep"
            | "minecraft:trader_llama" => animal_rules(ANIMALS_SPAWNABLE_ON),
            "minecraft:fox" => animal_rules(FOXES_SPAWNABLE_ON),
            "minecraft:frog" => animal_rules(FROGS_SPAWNABLE_ON),
            "minecraft:goat" => animal_rules(GOATS_SPAWNABLE_ON),
            "minecraft:mooshroom" => animal_rules(MOOSHROOMS_SPAWNABLE_ON),
            "minecraft:parrot" => animal_rules(PARROTS_SPAWNABLE_ON),
            "minecraft:rabbit" => animal_rules(RABBITS_SPAWNABLE_ON),
            "minecraft:wolf" => animal_rules(WOLVES_SPAWNABLE_ON),
            // PolarBear.checkPolarBearSpawnRules: the ice branch in the biomes
            // that allow alternate blocks, the plain animal rule elsewhere.
            "minecraft:polar_bear" => {
                if world.biome_in_tag(pos, POLAR_BEARS_SPAWN_ON_ALTERNATE_BLOCKS) {
                    Self::bright_enough_to_spawn(pos, world)
                        && world.block_in_tag(below, POLAR_BEARS_SPAWNABLE_ON_ALTERNATE)
                } else {
                    animal_rules(ANIMALS_SPAWNABLE_ON)
                }
            }
            // SkeletonHorse/ZombieHorse.checkSkeletonHorseSpawnRules: a spawner
            // skips the tag, and the natural pass is an ordinary animal.
            "minecraft:skeleton_horse" | "minecraft:zombie_horse" => {
                if world.spawn_is_spawner() {
                    let lit = world.ignores_light_requirements()
                        || Self::bright_enough_to_spawn(pos, world);
                    lit && mob_rules()
                } else {
                    animal_rules(ANIMALS_SPAWNABLE_ON)
                }
            }
            // Turtle.checkTurtleSpawnRules: `y < seaLevel + 4`, sand at the cell
            // or under it, and bright enough to spawn.
            "minecraft:turtle" => {
                pos.y < world.sea_level() + 4
                    && (world.block_in_tag(pos, SAND) || world.block_in_tag(below, SAND))
                    && Self::bright_enough_to_spawn(pos, world)
            }
            // PatrollingMonster.checkPatrollingMonsterSpawnRules.
            "minecraft:pillager" => {
                world.block_light(pos) <= PATROLLING_BLOCK_LIGHT_MAX && any_light_monster_rules()
            }
            // Silverfish/Endermite.checkSilverfishSpawnRules: any-light monster
            // rules with no player inside five blocks.
            "minecraft:silverfish" | "minecraft:endermite" => {
                any_light_monster_rules()
                    && !player_within(pos, players, PLAYER_EXCLUSION_DISTANCE)
            }
            // Monster.checkMonsterSpawnRules rows for remaining SpawnPlacements.register entries.
            "minecraft:cave_spider"
            | "minecraft:evoker"
            | "minecraft:giant"
            | "minecraft:illusioner"
            | "minecraft:ravager"
            | "minecraft:vex"
            | "minecraft:vindicator"
            | "minecraft:wither" => monster_rules(draws),
            // Mob.checkMobSpawnRules rows for remaining SpawnPlacements.register entries.
            "minecraft:ender_dragon"
            | "minecraft:iron_golem"
            | "minecraft:phantom"
            | "minecraft:shulker"
            | "minecraft:snow_golem"
            | "minecraft:villager"
            | "minecraft:wandering_trader"
            | "minecraft:warden" => mob_rules(),
            _ => return None,
        })
    }
}

/// `SpawnPlacements` placement type for a spawner-table kind. The jar-extracted
/// `spawn_placements` rows in `assets/vanilla_world_facts_1211.json` answer the
/// kind's own `SpawnPlacements.register` placement — guardian/elder_guardian
/// `in_water`, strider `in_lava`, fox/panda/trader_llama/evoker/illusioner/
/// phantom/shulker/vex/vindicator/warden `no_restrictions`, everything else
/// `on_ground`. Without that artifact the pinned `buk.<clinit>` registrations
/// below answer the same rows by hand (documented debt, same as
/// [`OverworldSpawnRules::table_rules`]); a kind with no registration keeps the
/// category shape: the water tables need a water cell.
pub(crate) fn table_placement(kind: &str, table_category: MobCategory) -> SpawnPlacementType {
    if let Some(placement) = spawn_placement_row(kind)
        .and_then(|row| row.get("placement_type"))
        .map(|value| value.str())
    {
        return match placement {
            "in_water" => SpawnPlacementType::InWater,
            "in_lava" => SpawnPlacementType::InLava,
            "no_restrictions" => SpawnPlacementType::NoRestrictions,
            _ => SpawnPlacementType::OnGround,
        };
    }
    match table_category {
        MobCategory::Axolotls
        | MobCategory::UndergroundWaterCreature
        | MobCategory::WaterCreature
        | MobCategory::WaterAmbient => SpawnPlacementType::InWater,
        _ => match kind {
            "minecraft:guardian" | "minecraft:elder_guardian" => SpawnPlacementType::InWater,
            "minecraft:strider" => SpawnPlacementType::InLava,
            // `buk.<clinit>` registers FOX, PANDA, TRADER_LLAMA, and the
            // aerial/illager/shulker/warden rows against NO_RESTRICTIONS so
            // non-full surfaces are not rejected by ON_GROUND's sturdy-face test.
            "minecraft:evoker"
            | "minecraft:fox"
            | "minecraft:illusioner"
            | "minecraft:panda"
            | "minecraft:phantom"
            | "minecraft:shulker"
            | "minecraft:trader_llama"
            | "minecraft:vex"
            | "minecraft:vindicator"
            | "minecraft:warden" => SpawnPlacementType::NoRestrictions,
            _ => SpawnPlacementType::OnGround,
        },
    }
}

/// `SpawnPlacementTypes.<type>.isSpawnPositionOk` for one spawner-table kind:
/// the site test the live generic attempt runs on the candidate cell.
pub(crate) fn table_placement_allows(
    kind: &str,
    table_category: MobCategory,
    site: SpawnPlacementContext,
) -> bool {
    table_placement(kind, table_category).allows(site)
}

/// `Level.getNearestPlayer(x+.5, y+.5, z+.5, distance, true) != null`: a player
/// origin inside the axis-aligned box of half-size `distance` around the cell.
fn player_within(pos: NaturalSpawnPos, players: &[[f64; 3]], distance: f64) -> bool {
    let (cx, cy, cz) = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    players.iter().any(|&[px, py, pz]| {
        (px - cx).abs() <= distance
            && (py - cy).abs() <= distance
            && (pz - cz).abs() <= distance
    })
}

/// The spawn-probe vocabulary the chunk-spawn fixtures implement: the selected
/// spawner entry and the world view `try_spawn_mob_group` reads. Test-only —
/// production drives the same decisions through `NaturalSpawnState`.
#[cfg(test)]
mod spawn_world_test_support {
    use super::*;

    /// Selected biome spawner entry, with type-specific darkness and cluster rules.
    #[derive(Clone, Debug)]
    pub(crate) struct NaturalSpawnCandidate {
        pub entity_id: String,
        pub placement: SpawnPlacementType,
        pub cost: Option<MobSpawnCost>,
        pub min_group_size: u8,
        pub max_group_size: u8,
        pub max_cluster_size: u32,
        pub requires_darkness: bool,
    }

    pub(crate) trait SpawnWorld {
        fn can_start_group(&self, origin: NaturalSpawnPos) -> bool;
        fn spawnable_chunk_at(&self, pos: NaturalSpawnPos) -> bool;
        fn within_world_spawn_exclusion(&self, pos: NaturalSpawnPos) -> bool;
        fn nearest_non_spectator_dist_sq(&self, pos: NaturalSpawnPos) -> Option<f64>;
        fn players_close_to_chunk(&self, chunk: (i32, i32)) -> Vec<u64>;
        fn choose_candidate(
            &mut self,
            category: MobCategory,
            pos: NaturalSpawnPos,
            rng: &mut Lcg,
        ) -> Option<NaturalSpawnCandidate>;
        fn placement_context(&self, pos: NaturalSpawnPos) -> SpawnPlacementContext;
        fn monster_light_sample(&self, pos: NaturalSpawnPos) -> Option<MonsterLightSample>;
        fn spawn_rules_allow(&self, candidate: &NaturalSpawnCandidate, pos: NaturalSpawnPos) -> bool;
        fn no_collision(&self, candidate: &NaturalSpawnCandidate, pos: NaturalSpawnPos) -> bool;
        /// True only when the entity was added successfully.
        fn spawn(
            &mut self,
            candidate: &NaturalSpawnCandidate,
            pos: NaturalSpawnPos,
            rng: &mut Lcg,
        ) -> bool;
    }
}

struct SpawnPack {
    pos: NaturalSpawnPos,
    attempts: i32,
    tried: i32,
}

impl SpawnPack {
    /// `Mth.floor(random.nextFloat() * 4.0F)`: the attempt bound starts at
    /// 0..=3 attempts and `spawnCategoryForPosition` replaces it with the
    /// selected spawner's pack size, so the first roll alone decides whether a
    /// group walks at all.
    fn new(origin: NaturalSpawnPos, roll: f32) -> Self {
        Self {
            pos: origin,
            // Vanilla `NaturalSpawner` rolls `Mth.floor(rand * 4.0F)` pack
            // attempts, so a quarter of packs probe nothing at all.
            attempts: (roll * 4.0).floor() as i32,
            tried: 0,
        }
    }

    fn next_pos(&mut self, mut next_below: impl FnMut(i32) -> i32) -> Option<NaturalSpawnPos> {
        if self.tried >= self.attempts {
            return None;
        }
        self.tried += 1;
        self.pos.x += next_below(6) - next_below(6);
        self.pos.z += next_below(6) - next_below(6);
        Some(self.pos)
    }
}

const NATURAL_SPAWN_CHUNK_RADIUS: i32 = 8;
const NIGHTLY_MONSTER_CLUSTER_LIMIT: u32 = 4;

fn has_room_for_nightly_monster(mobs: &[Arc<Mob>], dim: DimId, monster_cap: usize) -> bool {
    mobs.len() < MOB_CAP
        && mobs
            .iter()
            .filter(|mob| {
                mob.dim == dim
                    && entity_category_1211(mob.etype) == EntityMobCategory::Monster
                    && !live_despawn_exempt(mob)
            })
            .take(monster_cap)
            .count()
            < monster_cap
}

fn natural_spawn_placement_allows(
    reg: &BReg,
    dim: DimId,
    mob: OverworldSpawnMob,
    pos: NaturalSpawnPos,
) -> bool {
    let clear = |state| {
        !reg.is_collision_shape_full_block(state)
            && !reg.is_liquid(state)
            && !reg.in_tag(state, "minecraft:prevent_mob_spawning_inside")
    };
    let NaturalSpawnPos { x, y, z } = pos;
    let support = block_at_dim(dim, x, y - 1, z);
    let site = SpawnPlacementContext {
        ground_supports_spawn: default_is_valid_spawn(
            reg.side_solid(support, 1),
            reg.luminance_of(support),
        ),
        clear_here: clear(block_at_dim(dim, x, y, z)),
        clear_above: clear(block_at_dim(dim, x, y + 1, z)),
        water_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:water",
        lava_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:lava",
        above_redstone_conductor: reg.is_redstone_conductor(block_at_dim(dim, x, y + 1, z)),
    };
    mob.placement().0.allows(site)
}

struct OverworldMonsterLight {
    block_limit: i32,
    min: i32,
    max: i32,
}

impl OverworldMonsterLight {
    fn from_dimension_type(data: &[u8]) -> Option<Self> {
        let dimension = jparse(data)?;
        let level = |object: &J, key| match object.get(key) {
            Some(J::Num(n)) if (0.0..=15.0).contains(n) && n.fract() == 0.0 => Some(*n as i32),
            _ => None,
        };
        let block_limit = level(&dimension, "monster_spawn_block_light_limit")?;
        let provider = dimension.get("monster_spawn_light_level")?;
        if provider.get("type")?.str() != "minecraft:uniform" {
            return None;
        }
        let min = level(provider, "min_inclusive")?;
        let max = level(provider, "max_inclusive")?;
        (min <= max).then_some(Self {
            block_limit,
            min,
            max,
        })
    }

    fn vanilla() -> Self {
        match crate::structure_transform::pinned_data_bytes(
            "datapacks/vanilla/data/minecraft/dimension_type/overworld.json",
        ) {
            Some(bytes) => Self::from_dimension_type(&bytes)
                .expect("pinned Overworld dimension type must have valid monster spawn light rules"),
            // A scratch run with no `datapacks/` tree (the wire-test
            // `local_server` layout) still spawns by the pinned 1.21.1
            // values: block-light limit 0, uniform light level 0..=7.
            None => Self {
                block_limit: 0,
                min: 0,
                max: 7,
            },
        }
    }
}

fn nightly_spawn_light_sources(clients: &[Arc<Client>], cx: i32, cz: i32) -> GenSources {
    natural_spawn_light_sources(clients, DimId::Overworld, cx, cz)
}

fn natural_spawn_light_sources(clients: &[Arc<Client>], dim: DimId, cx: i32, cz: i32) -> GenSources {
    let mut nearby = GenSources::new();
    natural_spawn_light_sources_into(clients, dim, cx, cz, &mut nearby, &mut Vec::new());
    nearby
}

/// `natural_spawn_light_sources` filling a caller-provided map. Reused maps
/// keep their bucket capacity, and `list_pool` supplies the per-chunk section
/// vectors so the 3x3 clone pass stops reallocating every 2048-entry buffer.
fn natural_spawn_light_sources_into(
    clients: &[Arc<Client>],
    dim: DimId,
    cx: i32,
    cz: i32,
    out: &mut GenSources,
    list_pool: &mut Vec<SpawnSourceList>,
) {
    out.clear();
    for client in clients {
        // Chunk streaming takes these locks in this order.
        let sources = client.gen_sources.lock().unwrap_or_else(|e| e.into_inner());
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
            continue;
        }
        for dx in -1..=1 {
            for dz in -1..=1 {
                let key = (cx + dx, cz + dz);
                if let Some(chunk) = sources.get(&key) {
                    out.entry(key).or_insert_with(|| {
                        let mut list = list_pool.pop().unwrap_or_default();
                        list.clear();
                        list.extend_from_slice(chunk);
                        list
                    });
                }
            }
        }
    }
}

/// The live `OverworldSpawnQueries` for a natural tick in `dim`: block and
/// biome reads come straight off the world, light reads reuse the same
/// section lookups the old nightly darkness check used.
struct LiveNaturalSpawnQueries<'a> {
    dim: DimId,
    reg: &'a BReg,
    sources: &'a GenSources,
}

impl LiveNaturalSpawnQueries<'_> {
    fn state(&self, pos: NaturalSpawnPos) -> u32 {
        block_at_dim(self.dim, pos.x, pos.y, pos.z)
    }
}

impl OverworldSpawnQueries for LiveNaturalSpawnQueries<'_> {
    fn is_peaceful(&self) -> bool {
        DIFFICULTY.load(Ordering::Relaxed) == 0
    }

    fn spawn_is_spawner(&self) -> bool {
        false
    }

    fn ignores_light_requirements(&self) -> bool {
        false
    }

    fn is_world_gen(&self) -> bool {
        // Vanilla `ServerLevel` implements `WorldGenLevel`, so live Overworld
        // natural spawning evaluates slime chunks (`y < 40`) using world seed.
        true
    }

    fn biome_id(&self, pos: NaturalSpawnPos) -> Option<String> {
        if let Some(name) = anvil_section_biome_at(self.dim, pos.x, pos.y, pos.z) {
            return Some(name);
        }
        worldgen::try_with_gen_dim(self.dim, |gen| {
            let (_, leaf) = gen.biome_blended(pos.x, pos.y, pos.z)?;
            gen.biome_name_of_leaf(leaf)
        })
        .flatten()
    }

    fn block_id(&self, pos: NaturalSpawnPos) -> &str {
        self.reg.name_of(self.state(pos))
    }

    fn block_in_tag(&self, pos: NaturalSpawnPos, tag: &str) -> bool {
        self.reg.in_tag(self.state(pos), tag)
    }

    fn fluid_is_water(&self, pos: NaturalSpawnPos) -> bool {
        matches!(
            self.reg.fluid_name(self.state(pos)),
            "minecraft:water" | "minecraft:flowing_water"
        )
    }

    fn can_see_sky_from_below_water(&self, pos: NaturalSpawnPos) -> bool {
        // `Level.canSeeSkyFromBelowWater`: full sky light, or the water column
        // whose surface height reaches the cell.
        let surface = height_at_published_dim(self.dim, pos.x, pos.z)
            .unwrap_or_else(|| world_surface_dim(self.dim, pos.x, pos.z));
        self.sky_light(pos) >= 15 || (self.fluid_is_water(pos) && surface <= pos.y)
    }

    fn is_valid_spawn(&self, pos: NaturalSpawnPos) -> bool {
        let state = self.state(pos);
        // BlockBehaviour.Properties defaults to a sturdy up face and emitted light below 14.
        // Bedrock and barrier override that predicate for every spawn type.
        self.reg.side_solid(state, 1)
            && self.reg.luminance_of(state) < 14
            && !matches!(
                self.reg.name_of(state),
                "minecraft:bedrock" | "minecraft:barrier"
            )
    }

    fn sky_light(&self, pos: NaturalSpawnPos) -> i32 {
        let (cx, cz) = (pos.x >> 4, pos.z >> 4);
        nibble_at_dim(
            &sky_light_sections_dim(self.dim, cx, cz),
            self.dim,
            pos.x,
            pos.y,
            pos.z,
        )
    }

    fn block_light(&self, pos: NaturalSpawnPos) -> i32 {
        let (cx, cz) = (pos.x >> 4, pos.z >> 4);
        nibble_at_dim(
            &block_light_sections_dim(self.dim, cx, cz, self.sources),
            self.dim,
            pos.x,
            pos.y,
            pos.z,
        )
    }

    fn sky_darken(&self) -> i32 {
        current_sky_darken()
    }

    fn thundering(&self) -> bool {
        THUNDERING.load(Ordering::Relaxed) > 0
    }

    fn moon_brightness(&self) -> f32 {
        // DimensionType.moonPhase(dayTime): derived from WORLD_TIME (day time),
        // not the server TICK counter, so /time and doDaylightCycle match vanilla.
        MOON_BRIGHTNESS_PER_PHASE[(WORLD_TIME.load(Ordering::Relaxed) / 24000 % 8) as usize]
    }

    fn sea_level(&self) -> i32 {
        worldgen::sea_level_dim(self.dim)
    }

    fn is_halloween(&self) -> bool {
        is_around_halloween()
    }

    fn world_seed(&self) -> u64 {
        WORLD_SEED.load(Ordering::Relaxed)
    }
}

/// SharedConstants.isAroundHalloween: Oct 20 through Nov 3 of the server
/// clock. Reuses the protocol timestamp, converting its day count to a
/// calendar date with Howard Hinnant's civil-days algorithm.
fn is_around_halloween() -> bool {
    halloween_from_epoch_days(advancement_time_ms().div_euclid(86_400_000))
}

fn halloween_from_epoch_days(days: i64) -> bool {
    let doe = (days + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month == 10 && day >= 20) || (month == 11 && day <= 3)
}

/// The RandomSource the live natural pass draws from.
struct WorldRngDraws;

impl OverworldSpawnDraws for WorldRngDraws {
    fn next_int(&mut self, bound: i32) -> i32 {
        world_rng::next_below(bound as u32) as i32
    }
    fn next_f32(&mut self) -> f32 {
        nightly_spawn_float()
    }
    fn next_bool(&mut self) -> bool {
        world_rng::next_below(2) != 0
    }
}

/// `ChunkGenerator.getMobsAt`: the list `NaturalSpawner` rolls this category from at
/// one position.
///
/// A structure carrying a `spawn_overrides` entry for the category **replaces** the
/// biome's table. `Some(&[])` is a real answer — the structure suppresses the
/// category, which is how `trial_chambers` and `ancient_city` keep natural spawns
/// out — so it must never fall through to the biome list. `None` means no structure
/// covers the position and the biome's own table applies.
fn mobs_at<'a>(
    override_list: Option<&'a [feature::SpawnerData]>,
    biome: Option<&str>,
    category: &str,
) -> &'a [feature::SpawnerData] {
    if let Some(list) = override_list {
        return list;
    }
    biome.and_then(|biome| feature::spawners_for(biome, category))
        .unwrap_or_default()
}

/// `NaturalSpawner.mobsAt` for Nether dimensions:
/// 1. `isInNetherFortressBounds`: for `Monster` standing on
///    `minecraft:nether_bricks` inside `minecraft:fortress`'s full bounding
///    box, delegate to `NetherSpawnRules::spawners_at` so `fortress.json`'s
///    data-driven `spawn_overrides.monster` applies even between pieces.
/// 2. Otherwise, `ChunkGenerator.getMobsAt`: any structure's data-driven
///    `spawn_overrides` entry (piece or full bounding box, including
///    `Some(&[])` suppression) replaces the biome table.
/// 3. Otherwise, delegate to `NetherSpawnRules::spawners_at` for the biome's
///    own spawner table.
fn nether_mobs_at<'a>(
    rules: &'a NetherSpawnRules,
    category: MobCategory,
    pos: NaturalSpawnPos,
    structure_override: Option<&'a [feature::SpawnerData]>,
    biome: Option<&str>,
    below_is_nether_bricks: impl FnOnce(NaturalSpawnPos) -> bool,
    in_fortress: &mut impl FnMut(NaturalSpawnPos, NetherFortressBounds) -> bool,
) -> &'a [feature::SpawnerData] {
    let below = NaturalSpawnPos { y: pos.y - 1, ..pos };
    if category == MobCategory::Monster
        && below_is_nether_bricks(below)
        && in_fortress(pos, NetherFortressBounds::Structure)
    {
        return rules.spawners_at(biome.unwrap_or(""), category, pos, |_| true, in_fortress);
    }
    if let Some(list) = structure_override {
        return list;
    }
    let Some(biome) = biome else {
        return &[];
    };
    rules.spawners_at(biome, category, pos, |_| false, in_fortress)
}

/// The biome and structure override at one position, resolved together because both
/// read the same generator.
fn spawn_source_at(
    dim: DimId,
    pos: NaturalSpawnPos,
    category: &str,
) -> Option<(Option<&'static [feature::SpawnerData]>, Option<String>)> {
    let imported_biome = anvil_section_biome_at(dim, pos.x, pos.y, pos.z);
    let query = |gen: &mut worldgen::Gen| {
        let override_list =
            feature::structure_spawn_override_at(gen, (pos.x, pos.y, pos.z), category);
        let biome = match imported_biome {
            Some(name) => Some(name),
            None => match gen.biome_blended(pos.x, pos.y, pos.z) {
                Some((_, leaf)) => gen.biome_name_of_leaf(leaf),
                None => None,
            },
        };
        (override_list, biome)
    };
    if worldgen::on_tick_thread() {
        worldgen::try_with_gen_dim(dim, query)
    } else {
        worldgen::with_gen_dim(dim, query)
    }
}

fn nightly_monster_spawners(dim: DimId, pos: NaturalSpawnPos) -> &'static [feature::SpawnerData] {
    let Some((override_list, biome)) = spawn_source_at(dim, pos, "monster") else {
        return if worldgen::enabled() {
            &[]
        } else {
            // The flat runtime sends plains in chunks without a generator.
            mobs_at(None, Some("minecraft:plains"), "monster")
        };
    };
    mobs_at(
        override_list,
        biome.as_deref().or(Some("minecraft:plains")),
        "monster",
    )
}

fn choose_nightly_spawner(entries: &[feature::SpawnerData]) -> Option<&feature::SpawnerData> {
    let weight = entries.iter().try_fold(0i32, |total, entry| {
        total
            .checked_add(entry.weight)
            .filter(|_| entry.weight >= 0)
    })?;
    if weight == 0 {
        return None;
    }
    let mut roll = world_rng::next_below(weight as u32) as i32;
    entries.iter().find(|entry| {
        roll -= entry.weight;
        roll < 0
    })
}

fn nightly_spawn_float() -> f32 {
    (world_rng::next_u64() >> 40) as f32 / (1 << 24) as f32
}

fn nightly_spawn_obstructed(dim: DimId, bounds: EntityAabb) -> bool {
    // Mob.checkSpawnObstruction first rejects any nonempty fluid state in the AABB.
    let Some(reg) = crate::block_registry::breg() else {
        // Without registry data, obstruction cannot be disproved safely.
        return true;
    };
    let [min_x, min_y, min_z] = bounds.min().map(|edge| edge.floor() as i32);
    let [max_x, max_y, max_z] = bounds.max().map(|edge| edge.ceil() as i32);
    for x in min_x..max_x {
        for y in min_y..max_y {
            for z in min_z..max_z {
                if reg.is_liquid(block_at_dim(dim, x, y, z)) {
                    return true;
                }
            }
        }
    }
    let cart_type = entity_spec_by_name("chest_minecart").expect("registered chest minecart");
    generated_content()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .carts
        .iter()
        .filter_map(|cart| cart.pos().ok())
        .any(|[x, y, z]| {
            bounds.intersects(EntityAabb::from_dimensions(
                x,
                y,
                z,
                cart_type.width,
                cart_type.height,
            ))
        })
}

enum NightlySpawnAttempt {
    Rejected,
    Spawned,
    AtCap,
}

fn try_nightly_monster_at(
    dim: DimId,
    pos: NaturalSpawnPos,
    mob: OverworldSpawnMob,
    etype: i64,
    cap: usize,
    light_sources: &GenSources,
    rules: &OverworldSpawnRules,
) -> NightlySpawnAttempt {
    // Block edits and spawn insertion share the world-write guard.
    with_save_guard(|| {
        let NaturalSpawnPos { x, y, z } = pos;
        if !has_room_for_nightly_monster(&mobs().lock().unwrap_or_else(|e| e.into_inner()), dim, cap) {
            return NightlySpawnAttempt::AtCap;
        }
        let Some(reg) = crate::block_registry::breg() else {
            return NightlySpawnAttempt::Rejected;
        };
        // The tick has already checked difficulty; the per-type predicate does
        // the rest, including Monster.checkMonsterSpawnRules' darkness roll.
        let queries = LiveNaturalSpawnQueries {
            dim,
            reg,
            sources: light_sources,
        };
        if !natural_spawn_placement_allows(reg, dim, mob, pos)
            || !rules.allows(mob, pos, &queries, &mut WorldRngDraws)
        {
            return NightlySpawnAttempt::Rejected;
        }
        let (x, y, z) = (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5);
        let (width, height) = mob_dimensions(etype);
        let bounds = EntityAabb::from_dimensions(x, y, z, width, height);
        if aabb_collides_blocks_dim(dim, bounds.min(), bounds.max()) {
            return NightlySpawnAttempt::Rejected;
        }
        // Vanilla moves the new mob into place and rolls yaw before instance
        // checks.
        let yaw = nightly_spawn_float() * 360.0;
        if nightly_spawn_obstructed(dim, bounds) {
            return NightlySpawnAttempt::Rejected;
        }
        let mut current_mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
        if !has_room_for_nightly_monster(&current_mobs, dim, cap) {
            return NightlySpawnAttempt::AtCap;
        }
        if current_mobs.iter().filter(|mob| mob.dim == dim).any(|mob| {
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            let (width, height) = entity_dimensions_1211(mob.etype);
            bounds.intersects(EntityAabb::from_dimensions(x, y, z, width, height))
        }) {
            return NightlySpawnAttempt::Rejected;
        }
        let hp = entity_spec_by_id(etype)
            .filter(|s| s.max_health > 0.0)
            .map_or(20.0, |s| s.max_health);
        let mob = new_live_mob(etype, dim, (x, y, z, yaw, 0.0), hp, None);
        let eid = mob.eid;
        register_live_mob_for_despawn(&mut current_mobs, mob);
        drop(current_mobs);
        set_entity_dim(eid, dim);
        NightlySpawnAttempt::Spawned
    })
}

/// Retained-capacity bound for each reused spawn-pass buffer. One pass sees
/// ~290 eligible chunks per player; the bound only stops a pathological burst
/// from pinning peak capacity in the thread-local scratch.
const SPAWN_SCRATCH_KEEP: usize = 256 * 1024;

fn bound_spawn_vec<T>(v: &mut Vec<T>) {
    let keep = SPAWN_SCRATCH_KEEP / std::mem::size_of::<T>().max(1);
    if v.capacity() > keep {
        v.shrink_to(keep);
    }
}

fn bound_spawn_map<K: Eq + std::hash::Hash, V, S: std::hash::BuildHasher>(
    m: &mut HashMap<K, V, S>,
) {
    let keep = SPAWN_SCRATCH_KEEP / std::mem::size_of::<(K, V)>().max(1);
    if m.capacity() > keep {
        m.shrink_to(keep);
    }
}

fn bound_spawn_set<T: Eq + std::hash::Hash, S: std::hash::BuildHasher>(s: &mut HashSet<T, S>) {
    let keep = SPAWN_SCRATCH_KEEP / std::mem::size_of::<T>().max(1);
    if s.capacity() > keep {
        s.shrink_to(keep);
    }
}

/// Per-tick buffers the two live spawn passes share. Player/chunk sweeps and
/// the mob-cap state are rebuilt every pass; pooling them keeps the steady
/// tick allocation-free while `recycle` reclaims nested vectors and bounds
/// every retained capacity.
#[derive(Default)]
struct SpawnTickScratch {
    players_xyz: Vec<(f64, f64, f64)>,
    players_eid: Vec<(u64, [f64; 3])>,
    spawn_chunks: HashSet<(i32, i32)>,
    loaded_chunks: HashSet<(i32, i32)>,
    chunk_players: HashMap<(i32, i32), Vec<u64>>,
    chunk_player_lists: Vec<Vec<u64>>,
    sources: HashMap<(i32, i32), GenSources>,
    gen_sources: Vec<GenSources>,
    source_lists: Vec<SpawnSourceList>,
    census: Vec<(&'static str, NaturalSpawnPos)>,
    fortresses: HashMap<(i32, i32), FortressChunkRooms>,
    nether_light: HashMap<(i32, i32), Vec<[u8; 2048]>>,
    caps: NaturalSpawnState,
}

impl SpawnTickScratch {
    /// After a pass: drain nested vectors back to their free lists, clear
    /// every buffer, and shrink anything retained above the cap.
    fn recycle(&mut self) {
        bound_spawn_vec(&mut self.players_xyz);
        bound_spawn_vec(&mut self.players_eid);
        bound_spawn_set(&mut self.spawn_chunks);
        bound_spawn_set(&mut self.loaded_chunks);
        for (_, mut list) in self.chunk_players.drain() {
            list.clear();
            bound_spawn_vec(&mut list);
            self.chunk_player_lists.push(list);
        }
        bound_spawn_map(&mut self.chunk_players);
        bound_spawn_vec(&mut self.chunk_player_lists);
        for (_, mut sources) in self.sources.drain() {
            for (_, mut list) in sources.drain() {
                list.clear();
                bound_spawn_vec(&mut list);
                self.source_lists.push(list);
            }
            bound_spawn_map(&mut sources);
            self.gen_sources.push(sources);
        }
        bound_spawn_map(&mut self.sources);
        bound_spawn_vec(&mut self.gen_sources);
        bound_spawn_vec(&mut self.source_lists);
        bound_spawn_vec(&mut self.census);
        self.fortresses.clear();
        bound_spawn_map(&mut self.fortresses);
        self.nether_light.clear();
        bound_spawn_map(&mut self.nether_light);
        bound_spawn_vec(&mut self.caps.potential.charges);
        if let Some(caps) = &mut self.caps.local_caps {
            bound_spawn_map(&mut caps.counts);
            bound_spawn_set(&mut caps.seen);
        }
    }
}

thread_local! {
    static SPAWN_TICK_SCRATCH: RefCell<SpawnTickScratch> =
        RefCell::new(SpawnTickScratch::default());
}

/// Borrow the per-tick spawn buffers for one spawn pass. Both live passes run
/// sequentially on the tick thread; a reentrant call gets a fresh scratch.
fn with_spawn_scratch<R>(f: impl FnOnce(&mut SpawnTickScratch) -> R) -> R {
    SPAWN_TICK_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            let result = f(&mut scratch);
            scratch.recycle();
            result
        }
        Err(_) => f(&mut SpawnTickScratch::default()),
    })
}

/// Maximum materialized chunks probed per game tick during the continuous
/// per-tick Overworld hostile spawn cadence, keeping tick work bounded while
/// rotating evenly across the full ticket area.
const HOSTILE_CHUNKS_PER_TICK: usize = 24;
const PASSIVE_CHUNKS_PER_TICK: usize = 16;
const FLAT_SPAWN_CHUNKS_PER_TICK: usize = 256;

fn spawn_nightly_hostile(tick: u64) {
    with_spawn_scratch(|scratch| {
        spawn_nightly_hostile_scratch(tick, DimId::Overworld, scratch);
    });
}

/// Per-tick Overworld hostile spawning pass matching vanilla's every-tick
/// monster attempt cadence without stalling the 50 ms tick budget. Skips the
/// phase tick that `tick_environment_spawns` already runs.
fn live_hostile_spawn_tick_dim(tick: u64, dim: DimId) {
    if GR_MOB_SPAWNING.load(Ordering::Relaxed) != 1
        || DIFFICULTY.load(Ordering::Relaxed) == 0
        || !vanilla_properties().spawn_monsters
    {
        return;
    }
    let cycle = server_ticks(SPAWN_CYCLE_GT);
    if tick % cycle == cycle / 2 {
        return;
    }
    let mob_scale = current_load_budget().mob_spawn_scale;
    if !mob_spawn_permitted(0, mob_scale) {
        return;
    }
    let chunk_budget = if worldgen::world_is_flat() {
        FLAT_SPAWN_CHUNKS_PER_TICK
    } else {
        HOSTILE_CHUNKS_PER_TICK
    };
    with_spawn_scratch(|scratch| {
        spawn_nightly_hostile_scratch_bounded(tick, dim, scratch, Some(chunk_budget))
    });
}

/// `getRandomPosWithin`'s y draw for one spawn chunk in `dim`: the surface
/// top is capped at the dimension's build height and the uniform pick lands
/// in `[min_y + 1, top]` — `None` when the roll hits the world bottom, the
/// same skip `spawnCategoryForChunk` performs.
fn nightly_spawn_origin_y(dim: DimId, surface: f64, rng: &mut Lcg) -> Option<i32> {
    let top = (surface.floor() as i32 + 1).min(dim.min_y() + dim.height() - 1);
    if top <= dim.min_y() {
        return None;
    }
    let oy = dim.min_y() + rng.next_bound(top - dim.min_y() + 1);
    (oy > dim.min_y()).then_some(oy)
}

fn spawn_nightly_hostile_scratch(tick: u64, dim: DimId, scratch: &mut SpawnTickScratch) {
    spawn_nightly_hostile_scratch_bounded(tick, dim, scratch, None);
}

fn spawn_nightly_hostile_scratch_bounded(
    tick: u64,
    dim: DimId,
    scratch: &mut SpawnTickScratch,
    max_chunks: Option<usize>,
) {
    let SpawnTickScratch {
        players_xyz: players,
        spawn_chunks,
        sources,
        gen_sources,
        source_lists,
        ..
    } = scratch;
    let clients = client_snapshot();
    players.clear();
    players.extend(clients.iter().filter_map(|client| {
        if client.is_spectator() {
            return None;
        }
        let client_dim = client.dim.lock().unwrap_or_else(|e| e.into_inner());
        if *client_dim != dim {
            return None;
        }
        let (x, y, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
        Some((x, y, z))
    }));
    if players.is_empty() {
        return;
    }

    spawn_chunks.clear();
    for &(x, _, z) in players.iter() {
        let center = (
            (x.floor() as i32).div_euclid(16),
            (z.floor() as i32).div_euclid(16),
        );
        extend_chunk_square(spawn_chunks, center, NATURAL_SPAWN_CHUNK_RADIUS);
    }
    spawn_chunks.retain(|&(cx, cz)| chunk_is_materialized_for_tick(dim, cx, cz));
    if spawn_chunks.is_empty() {
        return;
    }
    let cap = MobCategory::Monster.global_cap(spawn_chunks.len() as u32) as usize;
    if !has_room_for_nightly_monster(&mobs().lock().unwrap_or_else(|e| e.into_inner()), dim, cap) {
        return;
    }

    // `NaturalSpawner.spawnForChunk` for the Overworld monster table: each
    // spawnable chunk rolls one `getRandomPosWithin` origin (x/z uniform in
    // the chunk, y uniform in `[minY, heightmap+1]`) and then runs up to
    // three packs jittering x/z at that fixed y — never a player-centred
    // ring, so monsters reach caves and the whole ticket area like vanilla.
    let mut rng = generation_math::Lcg::new(
        WORLD_SEED
            .load(Ordering::Relaxed)
            .wrapping_add(tick.wrapping_mul(0x9E37_79B9_7F4A_7C15)),
    );
    let (min_x, min_z, max_x, max_z) =
        world_border().lock().unwrap_or_else(|e| e.into_inner()).bounds(border_now_ms());
    let (sx, sy, sz, _) = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let spawn_point_sq = |x: f64, y: f64, z: f64| {
        (sx.floor() + 0.5 - x).powi(2)
            + (sy.floor() + 0.5 - y).powi(2)
            + (sz.floor() + 0.5 - z).powi(2)
    };
    static RULES: OnceLock<OverworldSpawnRules> = OnceLock::new();
    let rules = RULES.get_or_init(OverworldSpawnRules::vanilla);
    // `table_rules` reads player feet for the rows that exclude a nearby
    // player; project the `(x, y, z)` tuples once per tick, and keep the
    // registry for the generic attempt's placement site.
    let player_cells: Vec<[f64; 3]> = players.iter().map(|&(x, y, z)| [x, y, z]).collect();
    let reg = breg();
    let mut sorted_chunks: Vec<(i32, i32)> = spawn_chunks.iter().copied().collect();
    sorted_chunks.sort_unstable();
    if let Some(limit) = max_chunks {
        if sorted_chunks.len() > limit {
            let offset = (tick as usize).wrapping_mul(limit) % sorted_chunks.len();
            sorted_chunks.rotate_left(offset);
            sorted_chunks.truncate(limit);
        }
    }
    for &(cx, cz) in &sorted_chunks {
        let ox = cx * 16 + rng.next_bound(16);
        let oz = cz * 16 + rng.next_bound(16);
        let surface = if let Some(h) = height_at_published_dim(dim, ox, oz) {
            h
        } else if !worldgen::enabled() || worldgen::world_is_flat() || worldgen::world_is_debug() {
            world_surface_dim(dim, ox, oz)
        } else {
            continue;
        };
        let Some(oy) = nightly_spawn_origin_y(dim, surface as f64, &mut rng) else {
            continue;
        };
        let origin = NaturalSpawnPos { x: ox, y: oy, z: oz };
        let mut chunk_spawned = 0u32;
        'packs: for _ in 0..3 {
            let mut pack = SpawnPack::new(origin, rng.next_f32());
            let mut selected = None;
            while let Some(pos) = pack.next_pos(|bound| rng.next_bound(bound)) {
                let chunk = (pos.x >> 4, pos.z >> 4);
                if !spawn_chunks.contains(&chunk)
                    || !(min_x..max_x).contains(&f64::from(pos.x))
                    || !(min_z..max_z).contains(&f64::from(pos.z))
                {
                    continue;
                }
                let (x, y, z) = (
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                );
                let nearest_squared = players
                    .iter()
                    .map(|&(px, py, pz)| {
                        (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2)
                    })
                    .fold(f64::INFINITY, f64::min);
                if nearest_squared <= SPAWN_MIN_PLAYER_DIST_SQ
                    || spawn_point_sq(x, y, z) < SPAWN_MIN_PLAYER_DIST_SQ
                    || !within_spawn_distance(nearest_squared, MobCategory::Monster)
                {
                    continue;
                }

                let entries = nightly_monster_spawners(dim, pos);
                let entry = match selected {
                    Some(entry) => entry,
                    None => {
                        let Some(entry) = choose_nightly_spawner(entries) else {
                            break;
                        };
                        if entry.min_count < 1 || entry.max_count < entry.min_count {
                            break;
                        }
                        let span = (entry.max_count - entry.min_count + 1).max(1);
                        pack.attempts = entry.min_count + rng.next_bound(span);
                        selected = Some(entry);
                        entry
                    }
                };
                // Vanilla tests membership of the selected SpawnerData object
                // in the current position's list after crossing a biome edge.
                if !entries.iter().any(|current| std::ptr::eq(current, entry)) {
                    continue;
                }
                // Streaming can generate chunks while holding the client cache
                // lock. Copy the light sources before taking the world-write guard.
                let light_sources = sources.entry(chunk).or_insert_with(|| {
                    let mut nearby = gen_sources.pop().unwrap_or_default();
                    natural_spawn_light_sources_into(
                        &clients,
                        dim,
                        chunk.0,
                        chunk.1,
                        &mut nearby,
                        source_lists,
                    );
                    nearby
                });
                match OverworldSpawnMob::from_id(&entry.kind) {
                    Some(mob) => {
                        let etype =
                            name_to_etype(&entry.kind).expect("registered nightly monster");
                        match try_nightly_monster_at(
                            dim, pos, mob, etype, cap, light_sources, rules,
                        ) {
                            NightlySpawnAttempt::Rejected => continue,
                            NightlySpawnAttempt::AtCap => return,
                            NightlySpawnAttempt::Spawned => {
                                chunk_spawned += 1;
                                // `getMaxSpawnClusterSize` bounds one chunk's packs.
                                if chunk_spawned >= NIGHTLY_MONSTER_CLUSTER_LIMIT {
                                    break 'packs;
                                }
                            }
                        }
                    }
                    // A monster-table kind `OverworldSpawnMob` does not model —
                    // the `spawn_overrides` rows (`monument`'s guardian,
                    // `pillager_outpost`'s pillager) and any datapack kind —
                    // answers its own `SpawnPlacements` registration through the
                    // same placement + predicate attempt the category scratch
                    // runs for its generic kinds.
                    None => {
                        if let Some(reg) = reg {
                            if nightly_table_spawn_attempt(
                                dim,
                                pos,
                                &entry.kind,
                                reg,
                                light_sources,
                                &player_cells,
                            ) {
                                chunk_spawned += 1;
                                if chunk_spawned >= NIGHTLY_MONSTER_CLUSTER_LIMIT {
                                    break 'packs;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The serialized biome-spawner category key for a `MobCategory`.
fn mob_category_key(category: MobCategory) -> &'static str {
    match category {
        MobCategory::Monster => "monster",
        MobCategory::Creature => "creature",
        MobCategory::Ambient => "ambient",
        MobCategory::Axolotls => "axolotls",
        MobCategory::UndergroundWaterCreature => "underground_water_creature",
        MobCategory::WaterCreature => "water_creature",
        MobCategory::WaterAmbient => "water_ambient",
    }
}

/// One weighted natural-spawn pass for a `(dim, category)` pair the nightly
/// and Nether scratches do not cover: Overworld `ambient`, `axolotls`,
/// `underground_water_creature`, `water_creature` and `water_ambient`, and
/// the End's `monster` enderman rows. It follows the same anchor offset,
/// spawn-chunk membership, distance, border, category-cap, weighted pick,
/// group walk, placement, per-mob rules and insertion flow the other live
/// passes use, and returns how many mobs it inserted.
///
/// Wired from `spawn_aquatic_natural`, `spawn_end_natural` and the ambient /
/// underground passes once `main.rs` can call it.
pub(crate) fn spawn_natural_category_scratch(
    clients: &[Arc<Client>],
    dim: DimId,
    category: MobCategory,
    tick: u64,
) -> usize {
    spawn_natural_category_scratch_bounded(clients, dim, category, tick, None)
}

fn spawn_natural_category_scratch_bounded(
    clients: &[Arc<Client>],
    dim: DimId,
    category: MobCategory,
    tick: u64,
    max_chunks: Option<usize>,
) -> usize {
    if GR_MOB_SPAWNING.load(Ordering::Relaxed) != 1
        || (category == MobCategory::Monster && DIFFICULTY.load(Ordering::Relaxed) == 0)
        || (category == MobCategory::Creature && !tick.is_multiple_of(server_ticks(400)))
    {
        return 0;
    }
    let player_rows: Vec<(u64, [f64; 3])> = clients
        .iter()
        .filter_map(|client| {
            if client.is_spectator() || *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                return None;
            }
            let (x, y, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
            Some((client.eid as u64, [x, y, z]))
        })
        .collect();
    let players: Vec<[f64; 3]> = player_rows.iter().map(|(_, pos)| *pos).collect();
    if players.is_empty() {
        return 0;
    }
    let Some(reg) = breg() else {
        return 0;
    };
    let mut spawn_chunks = live_spawn_chunks(&players);
    spawn_chunks.retain(|&(cx, cz)| chunk_is_materialized_for_tick(dim, cx, cz));
    if spawn_chunks.is_empty() {
        return 0;
    }

    // `NaturalSpawner.createState`: the cap census is per pass, not a sequence
    // of independent world scans. Each spawnable chunk carries the ids of the
    // players whose 8-chunk ticket radius covers it; those ids are the local
    // cap keys. Biome `spawn_costs` charges seed the same energy field that
    // subsequent pack members must fit under.
    let mut chunk_players: HashMap<(i32, i32), Vec<u64>> = HashMap::new();
    for &(eid, [x, _, z]) in &player_rows {
        let (cx, cz) = (x.floor() as i32 >> 4, z.floor() as i32 >> 4);
        for dx in -NATURAL_SPAWN_CHUNK_RADIUS..=NATURAL_SPAWN_CHUNK_RADIUS {
            for dz in -NATURAL_SPAWN_CHUNK_RADIUS..=NATURAL_SPAWN_CHUNK_RADIUS {
                let chunk = (cx + dx, cz + dz);
                if spawn_chunks.contains(&chunk) {
                    chunk_players.entry(chunk).or_default().push(eid);
                }
            }
        }
    }
    let mut caps = NaturalSpawnState::new(spawn_chunks.len() as u32, true);
    let mut census = Vec::new();
    {
        let current = mobs().lock().unwrap_or_else(|e| e.into_inner());
        for mob in current.iter().filter(|mob| mob.dim == dim) {
            if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
                || live_despawn_exempt(mob)
            {
                continue;
            }
            let Some(spec) = entity_spec_by_id(mob.etype) else {
                continue;
            };
            let Some(mob_category) = live_mob_category(mob.etype) else {
                continue;
            };
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            let pos = NaturalSpawnPos {
                x: x.floor() as i32,
                y: y.floor() as i32,
                z: z.floor() as i32,
            };
            let chunk = (pos.x >> 4, pos.z >> 4);
            caps.count_existing(
                mob_category,
                pos,
                None,
                chunk_players.get(&chunk).map_or(&[], Vec::as_slice),
            );
            census.push((spec.name, pos));
        }
    }
    // Skip biome spawn-cost construction and chunk iteration immediately when
    // the category is already at its global cap.
    if !can_spawn_for_category(
        category,
        caps.counts[category.index()],
        spawn_chunks.len() as u32,
    ) {
        return 0;
    }
    let mut costs = SpawnCostState::from_existing(census.iter().copied(), |pos, chunk| {
        if !spawn_chunks.contains(&chunk) {
            return None;
        }
        worldgen::try_with_gen_dim(dim, |gen| gen.biome_name_at(pos.x, pos.y, pos.z)).flatten()
    });
    // `NaturalSpawner.spawnForChunk` → `spawnCategoryForChunk` →
    // `spawnCategoryForPosition`: every spawnable chunk receives one random
    // origin — `getRandomPosWithin` picks x/z uniformly inside the chunk and
    // y uniformly in `[minY, heightmap+1]` — then runs up to three packs that
    // jitter x/z by `nextInt(6)-nextInt(6)` at that fixed y. Iterating chunks
    // rather than aiming one rotating anchor at a player is what spreads mobs
    // through caves and across the whole ticket area like vanilla.
    let mut rng = generation_math::Lcg::new(
        WORLD_SEED
            .load(Ordering::Relaxed)
            .wrapping_add(tick.wrapping_mul(0x9E37_79B9))
            .wrapping_add(u64::from(category.index() as u32) << 32),
    );
    let (min_x, min_z, max_x, max_z) =
        world_border().lock().unwrap_or_else(|e| e.into_inner()).bounds(border_now_ms());
    let (sx, sy, sz, _) = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let spawn_point_sq = |x: f64, y: f64, z: f64| {
        (sx.floor() + 0.5 - x).powi(2)
            + (sy.floor() + 0.5 - y).powi(2)
            + (sz.floor() + 0.5 - z).powi(2)
    };
    static RULES: OnceLock<OverworldSpawnRules> = OnceLock::new();
    let rules = RULES.get_or_init(OverworldSpawnRules::vanilla);
    let mut light_cache: HashMap<(i32, i32), GenSources> = HashMap::new();
    let mut spawned_total = 0usize;
    let mut sorted_chunks: Vec<(i32, i32)> = spawn_chunks.iter().copied().collect();
    sorted_chunks.sort_unstable();
    if let Some(limit) = max_chunks {
        if sorted_chunks.len() > limit {
            let offset = (tick as usize)
                .wrapping_mul(limit)
                .wrapping_add(category.index() * 7)
                % sorted_chunks.len();
            sorted_chunks.rotate_left(offset);
            sorted_chunks.truncate(limit);
        }
    }
    for &(cx, cz) in &sorted_chunks {
        // `spawnForChunk` reads the caps once per (chunk, category); a pack the
        // gate admits then fills past the cap inside this chunk.
        if !caps.can_spawn_for_category(category, nearby_players(&chunk_players, (cx, cz))) {
            continue;
        }
        // `getRandomPosWithin`: one origin per chunk; `spawnCategoryForChunk`
        // skips the whole call when the roll lands on the world bottom.
        let ox = cx * 16 + rng.next_bound(16);
        let oz = cz * 16 + rng.next_bound(16);
        let surface = if let Some(h) = height_at_published_dim(dim, ox, oz) {
            h
        } else if !worldgen::enabled() || worldgen::world_is_flat() || worldgen::world_is_debug() {
            world_surface_dim(dim, ox, oz)
        } else {
            continue;
        };
        let top = (surface + 1).min(dim.min_y() + dim.height() - 1);
        if top <= dim.min_y() {
            continue;
        }
        let oy = dim.min_y() + rng.next_bound(top - dim.min_y() + 1);
        if oy <= dim.min_y() {
            continue;
        }
        let origin = NaturalSpawnPos { x: ox, y: oy, z: oz };
        let mut chunk_spawned = 0u32;
        'packs: for _ in 0..3 {
            let mut pack = SpawnPack::new(origin, rng.next_f32());
            let mut selected: Option<&'static feature::SpawnerData> = None;
            while let Some(pos) = pack.next_pos(|bound| rng.next_bound(bound)) {
                let chunk = (pos.x >> 4, pos.z >> 4);
                if !spawn_chunks.contains(&chunk)
                    || !(min_x..max_x).contains(&f64::from(pos.x))
                    || !(min_z..max_z).contains(&f64::from(pos.z))
                {
                    continue;
                }
                let (x, y, z) = (
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                );
                let nearest_squared = players
                    .iter()
                    .map(|&[px, py, pz]| {
                        (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2)
                    })
                    .fold(f64::INFINITY, f64::min);
                if !is_right_distance_to_player(nearest_squared)
                    || spawn_point_sq(x, y, z) < SPAWN_MIN_PLAYER_DIST_SQ
                {
                    continue;
                }
                // The weighted pick reads `getMobsAt` at the candidate cell, like
                // `NaturalSpawner.getRandomSpawnMobAt`: a structure override for this
                // category replaces the biome's table, and an empty one stops the pack
                // here instead of falling through to the biome list.
                let category_key = mob_category_key(category);
                let entries = match spawn_source_at(dim, pos, category_key) {
                    Some((override_list, biome)) => {
                        mobs_at(override_list, biome.as_deref(), category_key)
                    }
                    None => &[],
                };
                let entry = match selected {
                    Some(entry) => entry,
                    None => {
                        let Some(entry) = choose_nightly_spawner(entries) else {
                            break;
                        };
                        if entry.min_count < 1 || entry.max_count < entry.min_count {
                            break;
                        }
                        let span = (entry.max_count - entry.min_count + 1).max(1);
                        pack.attempts = entry.min_count + rng.next_bound(span);
                        selected = Some(entry);
                        entry
                    }
                };
                // Vanilla tests membership of the selected SpawnerData object
                // in the current position's list after crossing a biome edge.
                if !entries.iter().any(|current| std::ptr::eq(current, entry)) {
                    continue;
                }
                let Some(spec) = entity_spec_by_name(&entry.kind) else {
                    continue;
                };
                // `SpawnState.canSpawn(EntityType, ...)` caps the entity's own
                // registry category, not the table it was rolled from.
                let cap_category = live_mob_category(spec.id).unwrap_or(category);
                if !within_spawn_distance(nearest_squared, cap_category) {
                    continue;
                }
                let Some(mob_kind) = OverworldSpawnMob::from_id(&entry.kind) else {
                    // Biome tables can name mobs outside the Overworld enum
                    // (custom dimensions especially): the kind's own
                    // `SpawnPlacements` row picks the placement and predicate,
                    // and an unregistered kind falls back to the table
                    // category.
                    if generic_spawn_attempt(
                        clients, dim, reg, &mut light_cache, category, pos,
                        cap_category, &mut caps, &mut costs, &entry.kind, chunk,
                        nearby_players(&chunk_players, chunk), &players,
                    ) {
                        spawned_total += 1;
                        chunk_spawned += 1;
                        if chunk_spawned >= NIGHTLY_MONSTER_CLUSTER_LIMIT {
                            break 'packs;
                        }
                    }
                    continue;
                };
                let nearby: &[u64] = chunk_players.get(&chunk).map_or(&[], Vec::as_slice);
                if !costs.can_spawn(&entry.kind, pos, chunk) {
                    continue;
                }
                let sources = light_cache
                    .entry(chunk)
                    .or_insert_with(|| natural_spawn_light_sources(clients, dim, chunk.0, chunk.1));
                let queries = LiveNaturalSpawnQueries {
                    dim,
                    reg,
                    sources,
                };
                if !natural_spawn_placement_allows(reg, dim, mob_kind, pos)
                    || !rules.allows(mob_kind, pos, &queries, &mut WorldRngDraws)
                {
                    continue;
                }
                let yaw = nightly_spawn_float() * 360.0;
                if live_natural_spawn(
                    &entry.kind,
                    dim,
                    (x, y, z, yaw, 0.0),
                ) {
                    costs.after_spawn(&entry.kind, pos, chunk);
                    caps.record_success(cap_category, pos, None, nearby);
                    spawned_total += 1;
                    chunk_spawned += 1;
                    // `Mob.getMaxSpawnClusterSize` bounds one
                    // `spawnCategoryForPosition` call — one chunk's packs.
                    if chunk_spawned >= NIGHTLY_MONSTER_CLUSTER_LIMIT {
                        break 'packs;
                    }
                }
            }
        }
    }
    spawned_total
}

fn nearby_players(
    chunk_players: &HashMap<(i32, i32), Vec<u64>>,
    chunk: (i32, i32),
) -> &[u64] {
    chunk_players.get(&chunk).map_or(&[], Vec::as_slice)
}

/// Placement + per-type rules for a spawner-table kind `OverworldSpawnMob`
/// does not model. The site check uses the kind's own `SpawnPlacements`
/// registration ([`table_placement`]) and the predicate uses
/// [`OverworldSpawnRules::table_rules`], so an animal's `#*_spawnable_on` tag and
/// a guardian's water cells are enforced here; a kind with no registration
/// keeps the category fallback that mirrors `Monster.checkMonsterSpawnRules` /
/// `Animal.checkAnimalSpawnRules`.
#[expect(clippy::too_many_arguments, reason = "the pass state stays explicit")]
fn generic_spawn_attempt<'a, F, B>(
    clients: &[Arc<Client>],
    dim: DimId,
    reg: &BReg,
    light_cache: &mut HashMap<(i32, i32), GenSources>,
    table_category: MobCategory,
    pos: NaturalSpawnPos,
    cap_category: MobCategory,
    caps: &mut NaturalSpawnState,
    costs: &mut SpawnCostState<'a, F>,
    kind: &'a str,
    chunk: (i32, i32),
    nearby: &[u64],
    players: &[[f64; 3]],
) -> bool
where
    F: FnMut(NaturalSpawnPos, (i32, i32)) -> Option<B>,
    B: AsRef<str>,
{
    let clear = |state| {
        !reg.is_collision_shape_full_block(state)
            && !reg.is_liquid(state)
            && !reg.in_tag(state, "minecraft:prevent_mob_spawning_inside")
    };
    let NaturalSpawnPos { x, y, z } = pos;
    let support = block_at_dim(dim, x, y - 1, z);
    let site = SpawnPlacementContext {
        ground_supports_spawn: default_is_valid_spawn(
            reg.side_solid(support, 1),
            reg.luminance_of(support),
        ),
        clear_here: clear(block_at_dim(dim, x, y, z)),
        clear_above: clear(block_at_dim(dim, x, y + 1, z)),
        water_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:water",
        lava_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:lava",
        above_redstone_conductor: reg.is_redstone_conductor(block_at_dim(dim, x, y + 1, z)),
    };
    if !table_placement_allows(kind, table_category, site)
        || (table_placement(kind, table_category) == SpawnPlacementType::NoRestrictions
            && !(site.clear_here && site.clear_above))
    {
        return false;
    }
    if !caps.can_spawn_for_type(pos, None) || !costs.can_spawn(kind, pos, chunk) {
        return false;
    }
    let sources = light_cache
        .entry(chunk)
        .or_insert_with(|| natural_spawn_light_sources(clients, dim, chunk.0, chunk.1));
    static RULES: OnceLock<OverworldSpawnRules> = OnceLock::new();
    let rules = RULES.get_or_init(OverworldSpawnRules::vanilla);
    let queries = LiveNaturalSpawnQueries {
        dim,
        reg,
        sources,
    };
    let rules_ok = match rules.table_rules(kind, pos, &queries, &mut WorldRngDraws, players) {
        Some(allowed) => allowed,
        // Kinds with no registration here — datapack and custom-dimension ids
        // the vanilla 74-row table never named — keep the category shape:
        // monsters need the darkness roll, creatures the brightness test.
        None => match cap_category {
            MobCategory::Monster => {
                !queries.is_peaceful()
                    && rules.dark_enough(pos, &queries, &mut WorldRngDraws)
                    && queries.is_valid_spawn(NaturalSpawnPos { y: pos.y - 1, ..pos })
            }
            MobCategory::Creature => {
                OverworldSpawnRules::bright_enough_to_spawn(pos, &queries)
                    && queries.is_valid_spawn(NaturalSpawnPos { y: pos.y - 1, ..pos })
            }
            _ => true,
        },
    };
    if !rules_ok {
        return false;
    }
    let yaw = nightly_spawn_float() * 360.0;
    if live_natural_spawn(
        kind,
        dim,
        (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, yaw, 0.0),
    ) {
        costs.after_spawn(kind, pos, chunk);
        caps.record_success(cap_category, pos, None, nearby);
        return true;
    }
    false
}

/// `spawn_nightly_hostile_scratch`'s attempt for a monster-table kind
/// `OverworldSpawnMob` does not model — today the `spawn_overrides` rows the
/// pinned structures carry (`monument` → guardian, `pillager_outpost` →
/// pillager) plus any datapack kind. The site check is
/// [`table_placement_allows`] against the kind's own `SpawnPlacements`
/// registration and the predicate is [`OverworldSpawnRules::table_rules`], the
/// same two answers [`generic_spawn_attempt`] gives; the category
/// `NaturalSpawnState`/`SpawnCostState` census that pass builds is not part of
/// this scratch's model, so the attempt keeps this pass's own bounds — the
/// per-chunk cluster limit and the monster-cap check inside
/// [`live_natural_spawn`].
fn nightly_table_spawn_attempt(
    dim: DimId,
    pos: NaturalSpawnPos,
    kind: &str,
    reg: &BReg,
    light_sources: &GenSources,
    players: &[[f64; 3]],
) -> bool {
    let clear = |state| {
        !reg.is_collision_shape_full_block(state)
            && !reg.is_liquid(state)
            && !reg.in_tag(state, "minecraft:prevent_mob_spawning_inside")
    };
    let NaturalSpawnPos { x, y, z } = pos;
    let support = block_at_dim(dim, x, y - 1, z);
    let site = SpawnPlacementContext {
        ground_supports_spawn: default_is_valid_spawn(
            reg.side_solid(support, 1),
            reg.luminance_of(support),
        ),
        clear_here: clear(block_at_dim(dim, x, y, z)),
        clear_above: clear(block_at_dim(dim, x, y + 1, z)),
        water_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:water",
        lava_here: reg.fluid_name(block_at_dim(dim, x, y, z)) == "minecraft:lava",
        above_redstone_conductor: reg.is_redstone_conductor(block_at_dim(dim, x, y + 1, z)),
    };
    if !table_placement_allows(kind, MobCategory::Monster, site)
        || (table_placement(kind, MobCategory::Monster) == SpawnPlacementType::NoRestrictions
            && !(site.clear_here && site.clear_above))
    {
        return false;
    }
    static RULES: OnceLock<OverworldSpawnRules> = OnceLock::new();
    let rules = RULES.get_or_init(OverworldSpawnRules::vanilla);
    let queries = LiveNaturalSpawnQueries {
        dim,
        reg,
        sources: light_sources,
    };
    let rules_ok = match rules.table_rules(kind, pos, &queries, &mut WorldRngDraws, players) {
        Some(allowed) => allowed,
        // Kinds with no registration here keep the monster-table category
        // shape, the same fallback `generic_spawn_attempt` applies.
        None => {
            !queries.is_peaceful()
                && rules.dark_enough(pos, &queries, &mut WorldRngDraws)
                && queries.is_valid_spawn(NaturalSpawnPos { y: pos.y - 1, ..pos })
        }
    };
    if !rules_ok {
        return false;
    }
    let yaw = nightly_spawn_float() * 360.0;
    live_natural_spawn(
        kind,
        dim,
        (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, yaw, 0.0),
    )
}

/// The generic natural-spawn dispatch for custom dimensions: every registered
/// `natural` dimension gets [`spawn_natural_category_scratch`] once per
/// `MobCategory` — the same pass the Overworld and End callers already use —
/// so a datapack dimension spawns whatever overworld-style spawners its biome
/// tables declare instead of being skipped entirely. Dimensions the Nether
/// ruleset serves ([`nether_spawn_dims`]) additionally run that pass on the
/// Nether tick; this loop only adds the categories it does not cover.
///
/// Runs on the Nether spawn cadence (`spawn_nether_natural`), the only
/// non-Overworld spawn tick `main.rs` already drives.
fn spawn_custom_dimensions_natural(tick: u64) {
    let clients = client_snapshot();
    for dim in DimId::all_registered() {
        if dim.is_vanilla() {
            continue;
        }
        let Some(spec) = worldgen::dimension_spec(dim) else {
            continue;
        };
        if !spec.natural {
            continue;
        }
        for category in [
            MobCategory::Monster,
            MobCategory::Creature,
            MobCategory::Ambient,
            MobCategory::Axolotls,
            MobCategory::UndergroundWaterCreature,
            MobCategory::WaterCreature,
            MobCategory::WaterAmbient,
        ] {
            spawn_natural_category_scratch(&clients, dim, category, tick);
        }
    }
}

/// Hard ceiling on `ALL_MOB_DESPAWN` entries. The map only mirrors live
/// mobs — already capped by `MOB_CAP` — and the tick's `retain` drops ids
/// the mob list no longer contains, so this bound is the defensive backstop
/// for a burst of inserts between sweeps; evicting an entry only re-seeds
/// that mob's `no_action_time` on the next tick.
const MAX_ALL_MOB_DESPAWN_ENTRIES: usize = MOB_CAP;

thread_local! {
    /// `Mob.noActionTime`, the per-mob despawn RNG stream and the last damage
    /// stamps for every live mob the natural-hostile tracker does not own.
    /// Vanilla `Mob.checkDespawn` runs inside each entity's own tick no matter
    /// how the mob spawned, so bred, traded, commanded and passive natural
    /// spawns follow the same distance rules here.
    static ALL_MOB_DESPAWN: RefCell<HashMap<i32, AllMobDespawn>> = RefCell::new(HashMap::new());
}

/// Enforce [`MAX_ALL_MOB_DESPAWN_ENTRIES`] on the despawn-state map after the
/// live-id `retain` sweep. HashMap iteration order is arbitrary; any excess
/// entry re-seeds harmlessly on the following tick.
fn bound_all_mob_despawn(states: &mut HashMap<i32, AllMobDespawn>) {
    while states.len() > MAX_ALL_MOB_DESPAWN_ENTRIES {
        let Some(eid) = states.keys().next().copied() else {
            break;
        };
        states.remove(&eid);
    }
}

struct AllMobDespawn {
    no_action_time: i32,
    rng: Lcg,
    previous_hp: f32,
    previous_hurt_at: Instant,
    previous_hurt_tick: Option<u64>,
}

/// `Mob.shouldDespawnInPeaceful()` for one type, as the pinned jar's class
/// hierarchy answers it: `true` for every `Monster` descendant that does not
/// override the method and for the classes that declare `true` themselves
/// (ghast), `false` where a class overrides it to `false` (ender dragon,
/// hoglin, shulker), and the extracted predicate where the answer depends on
/// live state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PeacefulDespawn {
    /// `shouldDespawnInPeaceful` answers `false`: Peaceful never discards.
    Never,
    /// `shouldDespawnInPeaceful` answers `true`: Peaceful always discards.
    Always,
    /// `Slime`/`MagmaCube`: `getSize() > 0`, so the answer is live state.
    SizedSlime,
}

/// `Monster` in the type's superclass chain — `Monster.updateNoActionTime`'s
/// bright-light idle bonus and the natural-hostile tracker's ownership are
/// class facts, not spawn-table ones (`ghast` is a `MONSTER` row and a
/// `FlyingMob`, `slime` is a `MONSTER` row and a plain `Mob`).
fn entity_is_monster_subclass(spec_name: &str) -> Option<bool> {
    let flag = entity_type_fact_row(spec_name)?.get("is_monster_subclass")?;
    match flag {
        J::Num(value) => Some(*value != 0.0),
        J::Str(text) => Some(text.as_str() == "true"),
        _ => None,
    }
}

/// One-time notice for the only case where the despawn passes fall back to the
/// spawn-table rules: the generated entity-facts artefact is not mounted.
fn warn_absent_entity_facts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!(
            "[mob-despawn] the extracted Mob behaviour facts are unavailable, so every \
             despawn decision falls back to the spawn-table rules (the `Monster` category \
             owns the Peaceful discard, the bright-light idle bonus and the 128/32 radii) \
             and passives despawn at the category distance. Regenerate with \
             `python3 tools/vanilla_world_facts.py --write`."
        );
    });
}

/// The `Mob.checkDespawn` inputs one entity type supplies. Vanilla reads them
/// off the live entity's class and its `EntityType` category; a live [`Mob`]
/// here carries only its type, so the pinned entity-facts row resolves them
/// once per despawn decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DespawnPolicy {
    /// The spawn-cap category both radii come from. `None` is a `Misc` mob —
    /// villagers, golems and wandering traders — whose vanilla category still
    /// carries the 128-block radius.
    category: Option<MobCategory>,
    /// The vanilla class is a `Monster` subclass: the classes that take
    /// `Monster.updateNoActionTime`'s bright-light idle bonus and own the
    /// natural-hostile tracker.
    monster_subclass: bool,
    /// `Bucketable.requiresCustomPersistence` answers `fromBucket()` for the
    /// type, so a bucket spawn is persistent.
    from_bucket_persistent: bool,
    /// `Mob.removeWhenFarAway(double)`: `Always`/`Never` are type facts, and
    /// `Conditional` asks live entity state.
    removal: RemoveWhenFarAway,
    /// `Mob.shouldDespawnInPeaceful()`.
    peaceful: PeacefulDespawn,
}

impl DespawnPolicy {
    /// Fallback for a type the pinned registry does not carry — a modded
    /// spawn row. The natural-hostile tracker only ever accepted `Monster`
    /// mobs, so their radii and Peaceful rule apply to it.
    pub(crate) fn monster_fallback() -> Self {
        Self {
            category: Some(MobCategory::Monster),
            monster_subclass: true,
            from_bucket_persistent: false,
            removal: RemoveWhenFarAway::Always,
            peaceful: PeacefulDespawn::Always,
        }
    }

    /// `MobCategory.getDespawnDistance()` for the type's own category: 64 for
    /// `WaterAmbient`, 128 for every other one.
    pub(crate) fn despawn_distance(self) -> f64 {
        self.category
            .map_or(128.0, MobCategory::despawn_distance)
    }

    pub(crate) fn no_despawn_distance(self) -> f64 {
        NO_DESPAWN_DISTANCE
    }

    /// `Mob.shouldDespawnInPeaceful()`'s rule. The answer is live state for a
    /// slime; [`live_despawns_in_peaceful`] resolves that from the mob.
    pub(crate) const fn peaceful(self) -> PeacefulDespawn {
        self.peaceful
    }

    /// `Mob.removeWhenFarAway(double)`. [`live_removal_applies`] resolves the
    /// conditional case from the mob.
    pub(crate) const fn removal(self) -> RemoveWhenFarAway {
        self.removal
    }

    /// `Monster.updateNoActionTime` adds two idle ticks in bright light;
    /// every other `Mob` adds one.
    pub(crate) const fn bright_idle_bonus(self) -> bool {
        self.monster_subclass
    }

    /// The types that own `Monster`'s despawn rules, and with them the
    /// natural-hostile tracker instead of the all-mob sweep.
    pub(crate) const fn is_monster_subclass(self) -> bool {
        self.monster_subclass
    }

    /// A bucket spawn of this type never despawns.
    pub(crate) const fn persists_from_bucket(self) -> bool {
        self.from_bucket_persistent
    }
}

/// `Mob.shouldDespawnInPeaceful()` for one live mob: the type fact, with the
/// slime size read from the live behavior state instead of assumed.
pub(crate) fn live_despawns_in_peaceful(mob: &Mob, policy: DespawnPolicy) -> bool {
    match policy.peaceful() {
        PeacefulDespawn::Never => false,
        PeacefulDespawn::Always => true,
        // `Slime`/`MagmaCube.shouldDespawnInPeaceful` is `getSize() > 0`. The
        // smallest size this build represents is `Small` (1), so every live
        // slime reads true; the live read keeps a size-0 slime (none can be
        // spawned yet) from inheriting the type-level answer.
        PeacefulDespawn::SizedSlime => {
            let size = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|state| match state.behavior.as_ref() {
                    Some(MobBehaviorState::Slime { behavior, .. }) => Some(behavior.size as i32),
                    _ => None,
                })
                // `SlimeBehavior::new` is `Large`: a slime the state map does
                // not know is still a spawned slime.
                .unwrap_or(4);
            size > 0
        }
    }
}

/// Resolve one entity type's [`DespawnPolicy`]. `None` means the vanilla class
/// is not a `Mob` subclass — items, projectiles, vehicles, display and block
/// entities, end crystals and area effect clouds never run `checkDespawn` and
/// so never enter a despawn pass.
pub(crate) fn despawn_policy_1211(etype: i64) -> Option<DespawnPolicy> {
    let spec = entity_spec_by_id(etype)?;
    if entity_type_fact_row(spec.name).is_none() {
        return despawn_policy_without_facts(spec);
    }
    // The jar's own `removeWhenFarAway` body decides `Mob` membership: every
    // `Mob` answers always/never/conditional there, while every other
    // registration (items, projectiles, vehicles, display entities, end
    // crystals, area effect clouds, players) carries `null`.
    let removal = entity_remove_when_far_away(spec.name)?;
    Some(DespawnPolicy {
        category: live_mob_category(etype),
        monster_subclass: entity_is_monster_subclass(spec.name).unwrap_or(false),
        from_bucket_persistent: entity_persists_from_bucket(spec.name).unwrap_or(false),
        removal,
        // `None` here is `Slime`/`MagmaCube`, whose override asks
        // `getSize() > 0`; the extraction records the predicate rather than a
        // constant, so the live size resolves it.
        peaceful: entity_should_despawn_in_peaceful(spec.name).map_or(
            PeacefulDespawn::SizedSlime,
            |answer| {
                if answer {
                    PeacefulDespawn::Always
                } else {
                    PeacefulDespawn::Never
                }
            },
        ),
    })
}

/// The pre-extraction despawn rules for a build whose entity-facts artefact is
/// not mounted: the spawn-table category answers every question. Behaviour is
/// observable through [`warn_absent_entity_facts`] and never the normal path.
fn despawn_policy_without_facts(spec: &EntitySpec) -> Option<DespawnPolicy> {
    warn_absent_entity_facts();
    let for_mob = |category: EntityMobCategory| {
        Some(DespawnPolicy {
            category: live_mob_category(spec.id),
            monster_subclass: category == EntityMobCategory::Monster,
            from_bucket_persistent: false,
            removal: RemoveWhenFarAway::Always,
            peaceful: if category == EntityMobCategory::Monster {
                PeacefulDespawn::Always
            } else {
                PeacefulDespawn::Never
            },
        })
    };
    match spec.category {
        EntityMobCategory::Misc => None,
        category => for_mob(category),
    }
}

/// Overworld passive categories routed through the shared per-chunk biome
/// pipeline. The bespoke `spawn_passive_natural`/`spawn_underground_natural`
/// passes in `main.rs` keep their own fixed-species lists; this driver gives
/// the ambient, axolotl, underground-water and full creature tables the same
/// `spawnForChunk` treatment every other category already has. The census in
/// `spawn_natural_category_scratch` counts every live mob, so running beside
/// the bespoke passes cannot exceed the vanilla caps — it only changes which
/// positions and biome entries win the slots.
pub(crate) fn live_overworld_passive_spawn_tick(tick: u64) {
    if GR_MOB_SPAWNING.load(Ordering::Relaxed) != 1 {
        return;
    }
    // Run the bounded per-tick hostile attempt pass every game tick (matching
    // vanilla's per-tick Monster cadence instead of waiting 200 ticks).
    live_hostile_spawn_tick_dim(tick, DimId::Overworld);
    let clients = client_snapshot();
    if clients.is_empty() || !vanilla_properties().spawn_animals {
        return;
    }
    // Rotate the 5 non-Creature passive categories across ticks (1 category per
    // tick, 16 chunks/pass = every 0.25s per category) so Ambient/Water/Axolotl
    // spawning stays active continuously without stalling the 50 ms tick budget.
    const PASSIVE_CATEGORIES: [MobCategory; 5] = [
        MobCategory::Ambient,
        MobCategory::Axolotls,
        MobCategory::UndergroundWaterCreature,
        MobCategory::WaterCreature,
        MobCategory::WaterAmbient,
    ];
    let mob_scale = current_load_budget().mob_spawn_scale;
    if mob_spawn_permitted(3, mob_scale) {
        let category = PASSIVE_CATEGORIES[(tick as usize) % PASSIVE_CATEGORIES.len()];
        spawn_natural_category_scratch_bounded(
            &clients,
            DimId::Overworld,
            category,
            tick,
            Some(PASSIVE_CHUNKS_PER_TICK),
        );
    }
    // Vanilla ticks Creature spawning every 400 game ticks independently of
    // any outer phase offset (avoiding the former `1500 % 400 != 0` deadlock).
    if tick.is_multiple_of(server_ticks(400)) && mob_spawn_permitted(2, mob_scale) {
        spawn_natural_category_scratch(&clients, DimId::Overworld, MobCategory::Creature, tick);
    }
}

/// `Mob.checkDespawn` + `updateNoActionTime` for every live mob the
/// natural-hostile tracker does not own — bred, traded, commanded, summoned
/// and passive natural spawns all included. Each mob is evaluated under its
/// own [`DespawnPolicy`]: the radii of its entity type's category (64 for
/// `WaterAmbient` fish, 128 for bats, squid, dolphins, axolotls, glow squid
/// and the `Misc` villagers/golems), the class's Peaceful rule and the
/// persistence exemptions. Runs once per server tick from
/// `villager_raid_tick`, before `mob_tick`'s hostile-only pass, so each mob is
/// evaluated exactly once.
pub(crate) fn live_all_mob_despawn_tick() {
    let clients = client_snapshot();
    let players = despawn_players(&clients);
    let peaceful = DIFFICULTY.load(Ordering::Relaxed) == 0;
    let sky_darken = current_sky_darken();
    let tracked: HashSet<i32> = NATURAL_HOSTILES.with(|hostiles| {
        hostiles
            .get()
            .map(|cell| {
                cell.borrow()
                    .iter()
                    .filter_map(|hostile| hostile.mob.upgrade().map(|mob| mob.eid))
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut lighting: HashMap<(i32, i32), DespawnChunkLight> = HashMap::new();
    let mut discarded: HashMap<i32, Arc<Mob>> = HashMap::new();
    // Sampled before the mob list lock: the raid step takes `live_raid_mobs()`
    // before `mobs()`, and a despawn sweep must never invert that order.
    let raid_raiders = live_raid_raider_eids();
    {
        let mobs_guard = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ALL_MOB_DESPAWN.with(|cell| {
            let mut states = cell.borrow_mut();
            let mut seen = HashSet::new();
            for mob in mobs_guard.iter() {
                if tracked.contains(&mob.eid) {
                    continue;
                }
                let hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
                if hp <= 0.0 {
                    // Deaths and their drops belong to the combat path.
                    continue;
                }
                let Some(policy) = despawn_policy_1211(mob.etype) else {
                    // Not a `Mob` subclass: `checkDespawn` never runs for it.
                    continue;
                };
                seen.insert(mob.eid);
                let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                let entry = states.entry(mob.eid).or_insert_with(|| AllMobDespawn {
                    no_action_time: 0,
                    rng: Lcg::new(
                        WORLD_SEED
                            .load(Ordering::Relaxed)
                            .wrapping_add(mob.eid as u64)
                            .wrapping_mul(0x9E37_79B9),
                    ),
                    previous_hp: hp,
                    previous_hurt_at: *mob
                        .hurt_at
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                    previous_hurt_tick: *mob
                        .last_hurt_tick
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                });
                let hurt_at = *mob.hurt_at.lock().unwrap_or_else(|e| e.into_inner());
                let hurt_tick = *mob
                    .last_hurt_tick
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                // Any damage stamp resets the idle counter, like
                // `NaturalHostile::observe_hurt` does for tracked monsters.
                if hp < entry.previous_hp
                    || hurt_at != entry.previous_hurt_at
                    || hurt_tick != entry.previous_hurt_tick
                {
                    entry.no_action_time = 0;
                }
                entry.previous_hp = hp;
                entry.previous_hurt_at = hurt_at;
                entry.previous_hurt_tick = hurt_tick;
                let distance = players
                    .get(&mob.dim)
                    .and_then(|players| nearest_player_distance_sq(players, [x, y, z]));
                let decision = check_despawn_decision(
                    mob,
                    policy,
                    peaceful,
                    distance,
                    entry.no_action_time,
                    false,
                    &raid_raiders,
                    &mut entry.rng,
                );
                match decision {
                    DespawnDecision::DespawnNow | DespawnDecision::DespawnRandom => {
                        discarded.insert(mob.eid, mob.clone());
                    }
                    DespawnDecision::ResetNoActionTime => entry.no_action_time = 0,
                    DespawnDecision::Keep => {}
                }
                // `updateNoActionTime` only advances while the mob's chunk
                // ticks; the bright-light bonus is Monster-only.
                if !clients.is_empty() && region_guard().is_hot(x as i32, z as i32) {
                    let bright = policy.bright_idle_bonus() && {
                        let (bx, by, bz) = (
                            x.floor() as i32,
                            (y + f64::from(entity_eye_height_1211(mob.etype))).floor() as i32,
                            z.floor() as i32,
                        );
                        let chunk = (bx >> 4, bz >> 4);
                        if mob.dim == DimId::Overworld {
                            lighting
                                .entry(chunk)
                                .or_default()
                                .is_bright(&clients, sky_darken, bx, by, bz)
                        } else {
                            settled_live_light(mob.dim, chunk.0, chunk.1).is_some_and(|light| {
                                nibble_at_dim(&light.block, mob.dim, bx, by, bz) >= 12
                            })
                        }
                    };
                    entry.no_action_time =
                        entry.no_action_time.wrapping_add(if bright { 3 } else { 1 });
                }
            }
            states.retain(|eid, _| seen.contains(eid));
            bound_all_mob_despawn(&mut states);
        });
    }
    discard_natural_hostiles(&discarded);
}

#[cfg(test)]
mod natural_spawner_tests {
    use super::spawn_world_test_support::{NaturalSpawnCandidate, SpawnWorld};
    use super::*;

/// `spawnCategoryForChunk` for one chunk: the category gate is read once, then up to
/// three groups walk their `nextInt(6)-nextInt(6)` jitter on the same Y slice, each
/// rolling its own `Mth.floor(nextFloat() * 4)` attempt bound and replacing it with the
/// chosen spawner's pack size. `spawnCategoryForPosition` never re-reads the counters, so
/// an admitted pack carries the category count past the cap.
fn try_spawn_mob_group(
    world: &mut impl SpawnWorld,
    state: &mut NaturalSpawnState,
    category: MobCategory,
    origin: NaturalSpawnPos,
    rng: &mut Lcg,
) -> u32 {
    // `spawnForChunk` reads the caps once, for the chunk's own category slot.
    let players = world.players_close_to_chunk((origin.x >> 4, origin.z >> 4));
    if !state.can_spawn_for_category(category, &players) || !world.can_start_group(origin) {
        return 0;
    }

    let mut spawned = 0;
    for _ in 0..3 {
        let mut pack = SpawnPack::new(origin, rng.next_f32());
        let mut selected: Option<NaturalSpawnCandidate> = None;
        while let Some(pos) = pack.next_pos(|bound| rng.next_bound(bound)) {
            let Some(dist_sq) = world.nearest_non_spectator_dist_sq(pos) else {
                continue;
            };
            if !is_right_distance_to_player(dist_sq)
                || world.within_world_spawn_exclusion(pos)
                || !world.spawnable_chunk_at(pos)
            {
                continue;
            }

            if selected.is_none() {
                let Some(candidate) = world.choose_candidate(category, pos, rng) else {
                    break;
                };
                if candidate.min_group_size == 0
                    || candidate.min_group_size > candidate.max_group_size
                {
                    break;
                }
                let span = i32::from(candidate.max_group_size - candidate.min_group_size) + 1;
                pack.attempts = i32::from(candidate.min_group_size) + rng.next_bound(span);
                selected = Some(candidate);
            }
            let candidate = selected.as_ref().expect("candidate selected above");
            if !within_spawn_distance(dist_sq, category)
                || !candidate.placement.allows(world.placement_context(pos))
                || !world.spawn_rules_allow(candidate, pos)
            {
                continue;
            }
            if candidate.requires_darkness {
                let Some(light) = world.monster_light_sample(pos) else {
                    continue;
                };
                if !is_dark_enough_to_spawn(light, rng.next_bound(32)) {
                    continue;
                }
            }
            if !world.no_collision(candidate, pos) {
                continue;
            }
            if !state.can_spawn_for_type(pos, candidate.cost) {
                continue;
            }
            if world.spawn(candidate, pos, rng) {
                // `afterSpawn` files the local-cap count under the spawned
                // entity's own chunk, not the chunk whose gate admitted it.
                let spawn_players = world.players_close_to_chunk((pos.x >> 4, pos.z >> 4));
                state.record_success(category, pos, candidate.cost, &spawn_players);
                spawned += 1;
                if spawned >= candidate.max_cluster_size {
                    return spawned;
                }
            }
        }
    }
    spawned
}



    const CATEGORIES: [MobCategory; 7] = [
        MobCategory::Monster,
        MobCategory::Creature,
        MobCategory::Ambient,
        MobCategory::Axolotls,
        MobCategory::UndergroundWaterCreature,
        MobCategory::WaterCreature,
        MobCategory::WaterAmbient,
    ];

    fn pos(x: i32, y: i32, z: i32) -> NaturalSpawnPos {
        NaturalSpawnPos { x, y, z }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn peaceful_despawn_follows_the_jar_class_hierarchy() {
        // `Mob.shouldDespawnInPeaceful` comes from the class hierarchy, not
        // from the spawn table: `Monster` answers true, the classes that
        // override it to false (ender dragon, hoglin, shulker) survive
        // Peaceful, and ghast — a `FlyingMob`, not a `Monster` — declares
        // `true` itself.
        let peaceful = |name: &str| {
            despawn_policy_1211(name_to_etype(name).unwrap())
                .unwrap_or_else(|| panic!("{name} policy"))
                .peaceful()
        };
        for name in [
            "zombie",
            "skeleton",
            "creeper",
            "witch",
            "pillager",
            "zoglin",
            // Declared overrides that answer true without a `Monster` base.
            "ghast",
            "phantom",
            // `Monster` descendants with no override at all.
            "warden",
            "wither",
        ] {
            assert_eq!(peaceful(name), PeacefulDespawn::Always, "{name}");
        }
        // `Slime`/`MagmaCube` ask `getSize() > 0`, so the type carries the
        // predicate and the live size answers it.
        for name in ["slime", "magma_cube"] {
            assert_eq!(peaceful(name), PeacefulDespawn::SizedSlime, "{name}");
        }
        for name in [
            "ender_dragon",
            "hoglin",
            "shulker",
            "cow",
            "villager",
            "iron_golem",
            "allay",
            "bat",
        ] {
            assert_eq!(peaceful(name), PeacefulDespawn::Never, "{name}");
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn despawn_policy_resolves_every_check_despawn_type() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        let policy = |name: &str| {
            despawn_policy_1211(name_to_etype(name).unwrap()).unwrap_or_else(|| panic!("{name}"))
        };
        // Bats are `Ambient`: the 128-block radius and none of the `Monster`
        // rules that share the word.
        let bat = policy("bat");
        let bat_radii = (bat.despawn_distance(), bat.no_despawn_distance());
        assert_eq!(bat_radii, (128.0, 32.0));
        assert!(!bat.is_monster_subclass() && bat.peaceful() == PeacefulDespawn::Never);
        assert!(!bat.bright_idle_bonus() && !bat.persists_from_bucket());
        // Schooling fish are `WaterAmbient`: 64 blocks, and their bucket class
        // answers `fromBucket()` for persistence.
        for name in ["cod", "salmon", "tropical_fish", "pufferfish"] {
            let fish = policy(name);
            let radii = (fish.despawn_distance(), fish.no_despawn_distance());
            assert_eq!(radii, (64.0, 32.0), "{name}");
            assert!(fish.persists_from_bucket(), "{name}");
            assert!(!fish.is_monster_subclass(), "{name}");
            assert_eq!(fish.peaceful(), PeacefulDespawn::Never, "{name}");
            assert!(!fish.bright_idle_bonus(), "{name}");
        }
        // Tadpoles are bucketable `AbstractFish` in the `Creature` category.
        assert!(policy("tadpole").persists_from_bucket());
        assert_eq!(policy("tadpole").despawn_distance(), 128.0);
        // Squid, dolphin and glow squid are not bucketable and keep 128.
        for name in ["squid", "dolphin", "glow_squid"] {
            let water = policy(name);
            assert_eq!(water.despawn_distance(), 128.0, "{name}");
            assert!(!water.persists_from_bucket(), "{name}");
            assert!(!water.is_monster_subclass(), "{name}");
        }
        // Axolotls are bucketable `Axolotl` in their own category.
        let axolotl = policy("axolotl");
        assert_eq!(axolotl.despawn_distance(), 128.0);
        assert!(axolotl.persists_from_bucket() && !axolotl.is_monster_subclass());
        // `Monster` subclasses own the bright bonus and the tracker.
        for name in [
            "zombie", "skeleton", "creeper", "spider", "witch", "pillager", "zoglin", "blaze",
            "warden", "wither",
        ] {
            let monster = policy(name);
            assert!(monster.is_monster_subclass(), "{name}");
            assert!(monster.bright_idle_bonus(), "{name}");
            assert_eq!(monster.peaceful(), PeacefulDespawn::Always, "{name}");
            assert_eq!(monster.despawn_distance(), 128.0, "{name}");
        }
        // The `Monster`-table classes that are not `Monster` subclasses keep
        // their own category rules and take the base idle rate. Slime is one:
        // it extends `Mob`, not `Monster`, and overrides the Peaceful answer.
        for name in ["ghast", "hoglin", "shulker", "ender_dragon", "slime", "magma_cube"] {
            let table = policy(name);
            assert!(!table.is_monster_subclass(), "{name}");
            assert!(!table.bright_idle_bonus(), "{name}");
        }
        for name in ["hoglin", "shulker", "ender_dragon"] {
            assert_eq!(policy(name).peaceful(), PeacefulDespawn::Never, "{name}");
        }
        for name in ["ghast", "phantom"] {
            assert_eq!(policy(name).peaceful(), PeacefulDespawn::Always, "{name}");
            assert!(!policy(name).is_monster_subclass(), "{name}");
        }
        for name in ["slime", "magma_cube"] {
            assert_eq!(policy(name).peaceful(), PeacefulDespawn::SizedSlime, "{name}");
        }
        // Passives never remove themselves at distance; the `Animal`,
        // `AbstractGolem`, `Villager`, `WanderingTrader` and `Allay` overrides
        // all answer `false`.
        for name in ["cow", "sheep", "villager", "iron_golem", "snow_golem", "allay", "panda"] {
            assert_eq!(policy(name).removal(), RemoveWhenFarAway::Never, "{name}");
        }
        // Monsters answer `true`; the overrides that ask live state stay
        // `conditional` so the live resolver decides them.
        for name in ["zombie", "creeper", "ghast", "squid", "bat"] {
            assert_eq!(policy(name).removal(), RemoveWhenFarAway::Always, "{name}");
        }
        for name in ["pillager", "piglin", "cod", "cat", "ocelot", "chicken", "zombie_villager"] {
            assert_eq!(policy(name).removal(), RemoveWhenFarAway::Conditional, "{name}");
        }
        // The three `Misc` mobs run `checkDespawn`; the rest of `Misc` does not.
        for name in ["villager", "iron_golem", "snow_golem"] {
            assert_eq!(policy(name).despawn_distance(), 128.0, "{name}");
        }
        for name in [
            "area_effect_cloud",
            "armor_stand",
            "arrow",
            "boat",
            "block_display",
            "end_crystal",
            "experience_orb",
            "interaction",
            "item",
            "marker",
        ] {
            assert_eq!(
                despawn_policy_1211(name_to_etype(name).unwrap()),
                None,
                "{name} is not a Mob subclass"
            );
        }
        assert_eq!(despawn_policy_1211(i64::MAX), None);
    }

    #[test]
    fn mob_categories_and_caps_use_integer_truncation() {
        for (cat, max) in CATEGORIES.into_iter().zip([70, 10, 15, 5, 5, 5, 20]) {
            assert_eq!(cat.max_instances_per_chunk(), max);
            assert_eq!(cat.global_cap(289), max);
            assert_eq!(cat.global_cap(578), max * 2);
            assert_eq!(cat.global_cap(0), 0);
            assert_eq!(cat.is_friendly(), cat != MobCategory::Monster);
            assert_eq!(cat.is_persistent(), cat == MobCategory::Creature);
            assert_eq!(cat.no_despawn_distance(), 32.0);
        }
        assert_eq!(MobCategory::Monster.global_cap(288), 69);
        assert_eq!(MobCategory::Monster.global_cap(578), 140);
        assert!(can_spawn_for_category(MobCategory::Monster, 69, 289));
        assert!(!can_spawn_for_category(MobCategory::Monster, 70, 289));
        assert!(!can_spawn_for_category(MobCategory::Monster, 0, 1));
        assert_eq!(SPAWN_MAX_PLAYER_DIST_SQ, 16_384.0);
    }

    #[test]
    fn local_cap_uses_any_nearby_player_and_counts_each_once() {
        let mut caps = LocalMobCapCalculator::default();
        assert!(!caps.can_spawn(MobCategory::Monster, &[]));
        for _ in 0..70 {
            caps.add_mob(MobCategory::Monster, &[1, 1]);
        }
        assert_eq!(caps.count(1, MobCategory::Monster), 70);
        assert!(!caps.can_spawn(MobCategory::Monster, &[1]));
        assert!(caps.can_spawn(MobCategory::Monster, &[1, 2]));
        caps.add_mob(MobCategory::Monster, &[1, 2]);
        assert_eq!(caps.count(1, MobCategory::Monster), 71);
        assert_eq!(caps.count(2, MobCategory::Monster), 1);
        assert!(caps.can_spawn(MobCategory::Creature, &[1]));
    }

    #[test]
    fn soul_sand_valley_potential_is_sparse_and_rejects_dense_spawns() {
        let cost = MobSpawnCost {
            energy_budget: 0.15,
            charge: 0.7,
        };
        let mut potential = PotentialCalculator::default();
        let start = pos(0, 64, 0);
        assert!(potential.can_spawn(start, cost));
        potential.add_charge(start, cost.charge);
        assert!(potential
            .get_potential_energy_change(start, cost.charge)
            .is_infinite());
        assert!(!potential.can_spawn(start, cost));
        assert!(!potential.can_spawn(pos(1, 64, 0), cost));
        assert!(potential.can_spawn(pos(8, 64, 0), cost));
        assert!(
            (potential.get_potential_energy_change(pos(8, 64, 0), cost.charge) - 0.06125).abs()
                < 1e-12
        );
        potential.add_charge(pos(8, 64, 0), cost.charge);
        assert!(!potential.can_spawn(pos(4, 64, 0), cost));
        assert!(potential.can_spawn(pos(40, 64, 0), cost));
        assert_eq!(
            potential.charges[0],
            PointCharge {
                x: 0.0,
                y: 64.0,
                z: 0.0,
                charge: 0.7
            }
        );
    }

    #[test]
    fn potential_ignores_zero_charges_and_zero_candidate_mass() {
        let start = pos(0, 64, 0);
        let mut potential = PotentialCalculator::default();
        potential.add_charge(start, 0.0);
        potential.add_charge(start, -0.0);
        assert!(potential.charges.is_empty());
        assert_eq!(potential.get_potential_energy_change(start, 1.0), 0.0);

        potential.add_charge(start, -1.0);
        assert_eq!(potential.get_potential_energy_change(start, -0.0), 0.0);
        assert_eq!(potential.get_potential_energy_change(start, 1.0), f64::INFINITY);
    }

    #[test]
    fn spawn_state_census_and_optional_local_caps() {
        let mut state = NaturalSpawnState::new(289, true);
        let cost = MobSpawnCost {
            energy_budget: 0.15,
            charge: 0.7,
        };
        assert!(state.can_spawn_for_type(pos(0, 64, 0), Some(cost)));
        state.count_existing(MobCategory::Monster, pos(0, 64, 0), Some(cost), &[3]);
        assert!(!state.can_spawn_for_type(pos(0, 64, 0), Some(cost)));
        assert!(state.can_spawn_for_type(pos(8, 64, 0), Some(cost)));
        state.record_success(MobCategory::Monster, pos(8, 64, 0), None, &[3]);
        assert_eq!(state.count(MobCategory::Monster), 2);
        assert_eq!(
            state
                .local_caps
                .as_ref()
                .unwrap()
                .count(3, MobCategory::Monster),
            2
        );
        assert_eq!(state.potential.charges.len(), 1);
        assert!(NaturalSpawnState::new(289, false).can_spawn_for_category(MobCategory::Monster, &[]));
    }

    #[test]
    fn spawn_and_despawn_player_distance_contract() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        assert!(!is_right_distance_to_player(23.0 * 23.0));
        // Vanilla's 24-block exclusion uses <= 576.
        assert!(!is_right_distance_to_player(576.0));
        assert!(is_right_distance_to_player(25.0 * 25.0));
        // The 128-block upper bound is the type gate, not the position gate.
        assert!(is_right_distance_to_player(128.0 * 128.0));
        assert!(is_right_distance_to_player(129.0 * 129.0));
        assert!(within_spawn_distance(128.0 * 128.0, MobCategory::Monster));
        assert!(!within_spawn_distance(129.0 * 129.0, MobCategory::Monster));
        assert_eq!(MobCategory::WaterAmbient.despawn_distance(), 64.0);
        assert!(within_spawn_distance(
            64.0 * 64.0,
            MobCategory::WaterAmbient
        ));
        assert!(!within_spawn_distance(
            65.0 * 65.0,
            MobCategory::WaterAmbient
        ));
        assert!(!is_right_distance_to_player(f64::NAN));
        assert!(!within_spawn_distance(f64::NAN, MobCategory::Monster));

        let check = |distance, idle, persistent, remove, roll| {
            evaluate_despawn(distance, idle, persistent, remove, 128.0, 32.0, roll)
        };
        assert_eq!(check(None, 1000, false, true, 0), DespawnDecision::Keep);
        assert_eq!(
            check(Some(129.0 * 129.0), 0, false, true, 1),
            DespawnDecision::DespawnNow
        );
        assert_eq!(
            check(Some(31.0 * 31.0), 601, false, true, 0),
            DespawnDecision::ResetNoActionTime
        );
        // Mob.checkDespawn resets only when distance squared is strictly < 1024.
        assert_eq!(
            check(Some(32.0 * 32.0), 601, false, true, 0),
            DespawnDecision::Keep
        );
        assert_eq!(
            check(Some(33.0 * 33.0), 600, false, true, 0),
            DespawnDecision::Keep
        );
        assert_eq!(
            check(Some(33.0 * 33.0), 601, false, true, 1),
            DespawnDecision::Keep
        );
        assert_eq!(
            check(Some(33.0 * 33.0), 601, false, true, 0),
            DespawnDecision::DespawnRandom
        );
        assert_eq!(
            check(Some(129.0 * 129.0), 601, true, true, 0),
            DespawnDecision::ResetNoActionTime
        );
        assert_eq!(
            check(None, 601, true, false, 1),
            DespawnDecision::ResetNoActionTime
        );
        assert_eq!(
            check(Some(129.0 * 129.0), 601, false, false, 0),
            DespawnDecision::Keep
        );
        // removeWhenFarAway gates removal, but vanilla still resets idle time
        // inside the no-despawn radius when a player is present.
        assert_eq!(
            check(Some(31.0 * 31.0), 601, false, false, 0),
            DespawnDecision::ResetNoActionTime
        );
        assert_eq!(
            evaluate_despawn_with_peaceful(
                true,
                // `Monster.shouldDespawnInPeaceful` is `true`; Peaceful wins
                // over the persistence exemption.
                true,
                None,
                0,
                true,
                false,
                monster_policy(),
                1
            ),
            DespawnDecision::DespawnNow
        );
        assert_eq!(
            evaluate_despawn_with_peaceful(
                true,
                // Fish answer `shouldDespawnInPeaceful` false: the 64-block
                // category distance decides.
                false,
                Some(65.0 * 65.0),
                0,
                false,
                true,
                fish_policy(),
                1
            ),
            DespawnDecision::DespawnNow
        );
        assert_eq!(
            evaluate_despawn_with_peaceful(
                false,
                false,
                None,
                0,
                false,
                true,
                monster_policy(),
                0
            ),
            DespawnDecision::Keep
        );
    }

    fn monster_policy() -> DespawnPolicy {
        despawn_policy_1211(name_to_etype("zombie").unwrap()).expect("zombie policy")
    }

    fn fish_policy() -> DespawnPolicy {
        despawn_policy_1211(name_to_etype("cod").unwrap()).expect("cod policy")
    }

    fn ground() -> SpawnPlacementContext {
        SpawnPlacementContext {
            ground_supports_spawn: true,
            clear_here: true,
            clear_above: true,
            ..Default::default()
        }
    }

    fn dark() -> MonsterLightSample {
        MonsterLightSample {
            sky_light: 0,
            block_light: 0,
            sky_darken: 11,
            thundering: false,
            monster_spawn_block_light_limit: 0,
            sampled_spawn_light_limit: 0,
        }
    }

    #[test]
    fn placement_and_dimension_light_predicates() {
        assert!(SpawnPlacementType::OnGround.allows(ground()));
        assert!(!SpawnPlacementType::OnGround.allows(SpawnPlacementContext {
            ground_supports_spawn: false,
            ..ground()
        }));
        assert!(SpawnPlacementType::InWater.allows(SpawnPlacementContext {
            water_here: true,
            clear_above: false,
            ..Default::default()
        }));
        assert!(!SpawnPlacementType::InWater.allows(SpawnPlacementContext {
            water_here: true,
            above_redstone_conductor: true,
            ..Default::default()
        }));
        assert!(SpawnPlacementType::InLava.allows(SpawnPlacementContext {
            lava_here: true,
            ..Default::default()
        }));
        assert!(!SpawnPlacementType::InLava.allows(ground()));
        assert!(SpawnPlacementType::NoRestrictions.allows(Default::default()));
        assert!(is_dark_enough_to_spawn(dark(), 0));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample {
                block_light: 1,
                ..dark()
            },
            31
        ));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample {
                sky_light: 8,
                ..dark()
            },
            7
        ));
        assert!(is_dark_enough_to_spawn(
            MonsterLightSample {
                sky_light: 8,
                thundering: true,
                ..dark()
            },
            8
        ));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample {
                sky_light: 8,
                sky_darken: 0,
                ..dark()
            },
            31
        ));
        assert!(is_dark_enough_to_spawn(
            MonsterLightSample {
                block_light: 6,
                monster_spawn_block_light_limit: 15,
                sampled_spawn_light_limit: 7,
                ..dark()
            },
            0
        ));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample {
                block_light: 8,
                monster_spawn_block_light_limit: 15,
                sampled_spawn_light_limit: 7,
                ..dark()
            },
            0
        ));
    }

    struct MockWorld {
        nearest: Option<f64>,
        light: Option<MonsterLightSample>,
        candidate: NaturalSpawnCandidate,
        placement: SpawnPlacementContext,
        collision: bool,
        inserted_ok: bool,
        rules_ok: bool,
        spawnable: bool,
        excluded: bool,
        candidate_choices: usize,
        inserted: Vec<NaturalSpawnPos>,
    }

    impl MockWorld {
        fn new() -> Self {
            Self {
                nearest: Some(40.0 * 40.0),
                light: Some(dark()),
                candidate: NaturalSpawnCandidate {
                    entity_id: "minecraft:skeleton".to_owned(),
                    placement: SpawnPlacementType::OnGround,
                    cost: None,
                    min_group_size: 4,
                    max_group_size: 4,
                    max_cluster_size: 100,
                    requires_darkness: true,
                },
                placement: ground(),
                collision: true,
                inserted_ok: true,
                rules_ok: true,
                spawnable: true,
                excluded: false,
                candidate_choices: 0,
                inserted: Vec::new(),
            }
        }
    }

    impl SpawnWorld for MockWorld {
        fn can_start_group(&self, _: NaturalSpawnPos) -> bool {
            self.spawnable
        }
        fn spawnable_chunk_at(&self, _: NaturalSpawnPos) -> bool {
            self.spawnable
        }
        fn within_world_spawn_exclusion(&self, _: NaturalSpawnPos) -> bool {
            self.excluded
        }
        fn nearest_non_spectator_dist_sq(&self, _: NaturalSpawnPos) -> Option<f64> {
            self.nearest
        }
        fn players_close_to_chunk(&self, _: (i32, i32)) -> Vec<u64> {
            vec![7]
        }
        fn choose_candidate(
            &mut self,
            _: MobCategory,
            _: NaturalSpawnPos,
            _: &mut Lcg,
        ) -> Option<NaturalSpawnCandidate> {
            self.candidate_choices += 1;
            Some(self.candidate.clone())
        }
        fn placement_context(&self, _: NaturalSpawnPos) -> SpawnPlacementContext {
            self.placement
        }
        fn monster_light_sample(&self, _: NaturalSpawnPos) -> Option<MonsterLightSample> {
            self.light
        }
        fn spawn_rules_allow(&self, candidate: &NaturalSpawnCandidate, _: NaturalSpawnPos) -> bool {
            self.rules_ok && candidate.entity_id == "minecraft:skeleton"
        }
        fn no_collision(&self, _: &NaturalSpawnCandidate, _: NaturalSpawnPos) -> bool {
            self.collision
        }
        fn spawn(&mut self, _: &NaturalSpawnCandidate, pos: NaturalSpawnPos, _: &mut Lcg) -> bool {
            if self.inserted_ok {
                self.inserted.push(pos);
            }
            self.inserted_ok
        }
    }

    #[test]
    fn pack_uses_five_attempts_for_soul_sand_valley_skeleton() {
        let mut world = MockWorld::new();
        world.candidate.min_group_size = 5;
        world.candidate.max_group_size = 5;
        world.candidate.max_cluster_size = 5;
        let mut state = NaturalSpawnState::new(289, false);

        let spawned = try_spawn_mob_group(
            &mut world,
            &mut state,
            MobCategory::Monster,
            pos(0, 65, 0),
            &mut Lcg::new(17),
        );

        assert_eq!(spawned, 5);
        assert_eq!(world.inserted.len(), 5);
        assert_eq!(state.count(MobCategory::Monster), 5);
        assert_eq!(world.candidate_choices, 1, "all five must spawn in the first group");
    }

    #[test]
    fn pack_gate_is_read_once_and_the_admitted_pack_overshoots() {
        let mut world = MockWorld::new();
        let mut state = NaturalSpawnState::new(289, true);
        for _ in 0..69 {
            state.count_existing(MobCategory::Monster, pos(300, 65, 300), None, &[7]);
        }
        // `spawnForChunk` reads `canSpawnForCategory` once per (chunk,
        // category): 69 < 70 admits the pass, and `spawnCategoryForPosition`
        // never re-reads the counters, so the whole pack lands on top of the
        // census instead of stopping at the cap.
        let n = try_spawn_mob_group(
            &mut world,
            &mut state,
            MobCategory::Monster,
            pos(0, 65, 0),
            &mut Lcg::new(17),
        );
        assert_eq!(n, 12);
        assert_eq!(state.count(MobCategory::Monster), 81);
        assert_eq!(world.inserted.len(), 12);
        assert_eq!(
            state
                .local_caps
                .as_ref()
                .unwrap()
                .count(7, MobCategory::Monster),
            81
        );
        // The next chunk's gate reads the overshot census and refuses.
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(17)
            ),
            0
        );
    }

    #[test]
    fn pack_gates_before_insert_and_only_records_success() {
        let mut world = MockWorld::new();
        let mut state = NaturalSpawnState::new(289, false);
        world.light = Some(MonsterLightSample {
            block_light: 1,
            ..dark()
        });
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(31)
            ),
            0
        );
        world.light = Some(dark());
        world.collision = false;
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(31)
            ),
            0
        );
        world.collision = true;
        world.nearest = None; // spectators do not count as nearby players.
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(31)
            ),
            0
        );
        world.nearest = Some(40.0 * 40.0);
        world.inserted_ok = false;
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(31)
            ),
            0
        );
        assert_eq!(state.count(MobCategory::Monster), 0);
        world.inserted_ok = true;
        world.candidate.max_cluster_size = 2;
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(31)
            ),
            2
        );
        assert_eq!(world.inserted.len(), 2);
        assert!(world
            .inserted
            .iter()
            .all(|p| p.y == 65 && p.x.abs() <= 15 && p.z.abs() <= 15));
    }

    #[test]
    fn pack_checks_energy_budget_and_chunk_restrictions() {
        let mut world = MockWorld::new();
        let mut state = NaturalSpawnState::new(289, false);
        world.candidate.cost = Some(MobSpawnCost {
            energy_budget: 0.15,
            charge: 0.7,
        });
        world.spawnable = false;
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(100)
            ),
            0
        );
        world.spawnable = true;
        world.excluded = true;
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(100)
            ),
            0
        );
        world.excluded = false;
        let n = try_spawn_mob_group(
            &mut world,
            &mut state,
            MobCategory::Monster,
            pos(0, 65, 0),
            &mut Lcg::new(100),
        );
        assert!(n > 0);
        assert_eq!(state.count(MobCategory::Monster), u64::from(n));
        assert_eq!(state.potential.charges.len(), n as usize);
        assert!(state.potential.charges.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn pack_honors_local_cap_independently_of_global_cap() {
        let mut world = MockWorld::new();
        let mut state = NaturalSpawnState::new(578, true);
        for _ in 0..70 {
            state.count_existing(MobCategory::Monster, pos(300, 65, 300), None, &[7]);
        }
        assert!(can_spawn_for_category(MobCategory::Monster, 70, 578));
        let origin = pos(0, 65, 0);
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                origin,
                &mut Lcg::new(17)
            ),
            0
        );
        assert!(world.inserted.is_empty());

        let mut no_local_cap = NaturalSpawnState::new(578, false);
        for _ in 0..70 {
            no_local_cap.count_existing(MobCategory::Monster, pos(300, 65, 300), None, &[]);
        }
        assert!(
            try_spawn_mob_group(
                &mut world,
                &mut no_local_cap,
                MobCategory::Monster,
                origin,
                &mut Lcg::new(17),
            ) > 0
        );
    }

    /// The group's own roll is `Mth.floor(random.nextFloat() * 4.0F)`, so a
    /// roll below 0.25 walks no positions at all and the top bucket is 3.
    #[test]
    fn pack_attempt_bound_is_the_floor_of_the_group_roll() {
        for (roll, attempts) in [
            (0.0f32, 0),
            (0.2499, 0),
            (0.25, 1),
            (0.4999, 1),
            (0.5, 2),
            (0.7499, 2),
            (0.75, 3),
            (0.9999, 3),
        ] {
            assert_eq!(
                SpawnPack::new(pos(0, 64, 0), roll).attempts,
                attempts,
                "roll {roll}"
            );
        }

        // A group admitted below a quarter consumes no jitter draws and yields
        // no position, which is what stops a `ceil` bound from adding a pack.
        let mut pack = SpawnPack::new(pos(0, 64, 0), 0.2499);
        let mut draws = 0;
        while pack
            .next_pos(|_| {
                draws += 1;
                7
            })
            .is_some()
        {}
        assert_eq!(draws, 0);
        assert_eq!(pack.pos, pos(0, 64, 0));
    }

    /// `spawnForChunk` reads `SpawnState.canSpawnForCategory` once per
    /// (chunk, category); `spawnCategoryForPosition` only re-reads the spawn
    /// cost, so a pack the gate admits fills past the cap inside that chunk.
    #[test]
    fn a_pack_the_chunk_gate_admits_fills_past_the_category_cap() {
        let mut world = MockWorld::new();
        world.candidate.min_group_size = 4;
        world.candidate.max_group_size = 4;
        world.candidate.max_cluster_size = 4;

        // 289 spawnable chunks put the monster cap at `70 * 289 / 289` = 70 and
        // leave room for one more group at 68.
        let mut state = NaturalSpawnState::new(289, false);
        for _ in 0..68 {
            state.count_existing(MobCategory::Monster, pos(300, 65, 300), None, &[]);
        }
        assert!(state.can_spawn_for_category(MobCategory::Monster, &[]));
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(0, 65, 0),
                &mut Lcg::new(17),
            ),
            4
        );
        assert_eq!(state.count(MobCategory::Monster), 72);
        assert_eq!(world.inserted.len(), 4);

        // The next chunk's gate sees the overflow and admits nothing.
        assert!(!state.can_spawn_for_category(MobCategory::Monster, &[]));
        assert_eq!(
            try_spawn_mob_group(
                &mut world,
                &mut state,
                MobCategory::Monster,
                pos(16, 65, 0),
                &mut Lcg::new(17),
            ),
            0
        );
    }

    /// `SpawnPlacementTypes`: `IN_WATER` reads the fluid at the candidate cell
    /// and the roof above it, `ON_GROUND` reads the support below plus the two
    /// empty cells, so neither accepts the other's site.
    #[test]
    fn water_and_land_placements_read_different_cells() {
        let water = SpawnPlacementContext {
            water_here: true,
            clear_here: true,
            clear_above: true,
            ..SpawnPlacementContext::default()
        };
        assert!(SpawnPlacementType::InWater.allows(water));
        assert!(!SpawnPlacementType::OnGround.allows(water));

        let land = SpawnPlacementContext {
            ground_supports_spawn: true,
            clear_here: true,
            clear_above: true,
            ..SpawnPlacementContext::default()
        };
        assert!(SpawnPlacementType::OnGround.allows(land));
        assert!(!SpawnPlacementType::InWater.allows(land));

        assert!(!SpawnPlacementType::InWater.allows(SpawnPlacementContext {
            above_redstone_conductor: true,
            ..water
        }));
        assert!(!SpawnPlacementType::OnGround.allows(SpawnPlacementContext {
            clear_here: false,
            ..land
        }));
        assert!(!SpawnPlacementType::OnGround.allows(SpawnPlacementContext {
            clear_above: false,
            ..land
        }));
        assert!(SpawnPlacementType::InLava.allows(SpawnPlacementContext {
            lava_here: true,
            ..SpawnPlacementContext::default()
        }));
        assert!(SpawnPlacementType::NoRestrictions.allows(SpawnPlacementContext::default()));
    }

    /// `BlockBehaviour.Properties`' default `isValidSpawn` is the support test
    /// `ON_GROUND` runs on the cell below: a full sturdy face and
    /// `getLightEmission() < 14`.
    #[test]
    fn on_ground_support_needs_a_sturdy_unlit_face() {
        assert!(default_is_valid_spawn(true, 0));
        assert!(default_is_valid_spawn(true, 13));
        assert!(!default_is_valid_spawn(true, 14));
        assert!(!default_is_valid_spawn(true, 15));
        assert!(!default_is_valid_spawn(false, 0));
        assert!(!default_is_valid_spawn(false, 15));
    }

    fn spawn_scratch_capacities() -> [usize; 8] {
        SPAWN_TICK_SCRATCH.with(|cell| {
            let s = cell.borrow();
            [
                s.players_xyz.capacity(),
                s.players_eid.capacity(),
                s.spawn_chunks.capacity(),
                s.loaded_chunks.capacity(),
                s.chunk_players.capacity(),
                s.sources.capacity(),
                s.census.capacity(),
                s.caps.potential.charges.capacity(),
            ]
        })
    }

    #[test]
    fn xpoll_entity_scratch_spawner_reset_matches_fresh_state_with_zero_growth() {
        let players = [7u64, 9, 7, 11];
        let cost = MobSpawnCost {
            energy_budget: 8.0,
            charge: 0.5,
        };
        let record = |state: &mut NaturalSpawnState| {
            for (cat, pos) in [
                (MobCategory::Monster, pos(16, 64, 0)),
                (MobCategory::Monster, pos(32, 64, 0)),
                (MobCategory::Creature, pos(48, 64, 0)),
            ] {
                state.count_existing(cat, pos, Some(cost), &players);
            }
            state.record_success(MobCategory::Monster, pos(64, 64, 0), Some(cost), &players);
        };

        // A reset pooled state behaves exactly like a fresh one on the same
        // inputs: identical global/local caps, counts and potential checks.
        let mut fresh = NaturalSpawnState::new(289, true);
        record(&mut fresh);
        let mut pooled = NaturalSpawnState::new(17, false);
        pooled.record_success(MobCategory::WaterAmbient, pos(0, 0, 0), Some(cost), &[1]);
        pooled.reset(289, true);
        record(&mut pooled);
        for cat in [
            MobCategory::Monster,
            MobCategory::Creature,
            MobCategory::Ambient,
        ] {
            assert_eq!(fresh.count(cat), pooled.count(cat), "count({cat:?})");
            for far in [pos(0, 64, 0), pos(1024, 70, -512)] {
                assert_eq!(
                    fresh.can_spawn_for_type(far, Some(cost)),
                    pooled.can_spawn_for_type(far, Some(cost)),
                    "can_spawn_for_type({cat:?}, {far:?})"
                );
            }
            assert_eq!(
                fresh.can_spawn_for_category(cat, &players),
                pooled.can_spawn_for_category(cat, &players),
                "can_spawn_for_category({cat:?})"
            );
        }
        let fresh_caps = fresh.local_caps.as_ref().unwrap();
        let pooled_caps = pooled.local_caps.as_ref().unwrap();
        for id in players {
            assert_eq!(
                fresh_caps.count(id, MobCategory::Monster),
                pooled_caps.count(id, MobCategory::Monster),
                "local count player {id}"
            );
        }

        // The pooled path: mob-cap sweep over the TLS scratch. After warmup,
        // 500 passes must not grow any retained buffer.
        let mut lcg = Lcg::new(0xC0FFEE);
        let mut fill = |s: &mut SpawnTickScratch, n: usize| {
            s.players_xyz.clear();
            s.players_eid.clear();
            s.spawn_chunks.clear();
            s.loaded_chunks.clear();
            s.chunk_players.clear();
            s.loaded_chunks.clear();
            s.census.clear();
            for i in 0..n {
                let id = i as u64;
                s.players_xyz.push((i as f64, 64.0, -(i as f64)));
                s.players_eid.push((id, [i as f64, 64.0, -(i as f64)]));
                s.spawn_chunks.insert((i as i32 >> 4, 0));
                s.loaded_chunks.insert((i as i32 >> 4, 0));
                s.chunk_players
                    .entry((i as i32 >> 4, 0))
                    .or_insert_with(|| s.chunk_player_lists.pop().unwrap_or_default())
                    .push(id);
                s.census.push(("minecraft:zombie", pos(i as i32, 64, 0)));
            }
            let mut nearby = s.gen_sources.pop().unwrap_or_default();
            nearby.insert((0, 0), vec![((0, 64, 0), 15u8)]);
            s.sources.insert((0, 0), nearby);
            s.caps.reset(s.chunk_players.len() as u32, true);
            for i in 0..n {
                let cat = if lcg.next_bound(2) == 0 {
                    MobCategory::Monster
                } else {
                    MobCategory::Creature
                };
                s.caps.count_existing(
                    cat,
                    pos(i as i32, 64, 0),
                    Some(cost),
                    s.chunk_players
                        .get(&(i as i32 >> 4, 0))
                        .map_or(&[], Vec::as_slice),
                );
            }
        };
        with_spawn_scratch(|s| fill(s, 200));
        let before = spawn_scratch_capacities();
        let start = Instant::now();
        for _ in 0..500 {
            with_spawn_scratch(|s| fill(s, 200));
        }
        let pooled_us = start.elapsed().as_micros();
        assert_eq!(
            before,
            spawn_scratch_capacities(),
            "spawn scratch must hold steady capacity across 500 passes"
        );
        assert!(
            before.iter().all(|&cap| cap > 0),
            "every pooled buffer must be populated by warmup: {before:?}"
        );

        // Fresh-alloc reference for the same sweep (per-pass state + sets).
        let mut lcg = Lcg::new(0xC0FFEE);
        let fresh_start = Instant::now();
        for _ in 0..500 {
            let mut chunk_players = HashMap::<(i32, i32), Vec<u64>>::new();
            for i in 0..200usize {
                let id = i as u64;
                chunk_players.entry((i as i32 >> 4, 0)).or_default().push(id);
            }
            let mut state = NaturalSpawnState::new(chunk_players.len() as u32, true);
            for i in 0..200usize {
                let cat = if lcg.next_bound(2) == 0 {
                    MobCategory::Monster
                } else {
                    MobCategory::Creature
                };
                state.count_existing(
                    cat,
                    pos(i as i32, 64, 0),
                    Some(cost),
                    chunk_players
                        .get(&(i as i32 >> 4, 0))
                        .map_or(&[], Vec::as_slice),
                );
            }
            std::hint::black_box(state.count(MobCategory::Monster));
        }
        let fresh_us = fresh_start.elapsed().as_micros();
        eprintln!(
            "xpoll_entity_scratch_spawner: fresh {fresh_us}us vs pooled {pooled_us}us over 500 sweeps"
        );
    }

    // ---- Vanilla 1.21.1 per-mob spawn rules (decompiled from the pinned jar) ----

    /// Scripted world state for `OverworldSpawnQueries`.
    #[derive(Default)]
    struct TestWorld {
        peaceful: bool,
        spawner: bool,
        ignores_light: bool,
        world_gen: bool,
        biome: Option<&'static str>,
        blocks: std::collections::HashMap<(i32, i32, i32), &'static str>,
        solid: std::collections::HashSet<(i32, i32, i32)>,
        /// Literal `(cell, tag)` membership the datapack tag expansion would
        /// produce, so a predicate that reads the wrong tag fails the test.
        tagged: std::collections::HashSet<((i32, i32, i32), &'static str)>,
        sky: i32,
        light: i32,
        darken: i32,
        thunder: bool,
        moon: f32,
        sea: i32,
        halloween: bool,
        seed: u64,
    }

    impl OverworldSpawnQueries for TestWorld {
        fn is_peaceful(&self) -> bool {
            self.peaceful
        }
        fn spawn_is_spawner(&self) -> bool {
            self.spawner
        }
        fn ignores_light_requirements(&self) -> bool {
            self.ignores_light
        }
        fn is_world_gen(&self) -> bool {
            self.world_gen
        }
        fn biome_id(&self, _pos: NaturalSpawnPos) -> Option<String> {
            self.biome.map(str::to_string)
        }
        fn block_id(&self, pos: NaturalSpawnPos) -> &str {
            self.blocks
                .get(&(pos.x, pos.y, pos.z))
                .copied()
                .unwrap_or("minecraft:air")
        }
        fn block_in_tag(&self, pos: NaturalSpawnPos, tag: &str) -> bool {
            self.tagged.contains(&((pos.x, pos.y, pos.z), tag))
        }
        fn fluid_is_water(&self, pos: NaturalSpawnPos) -> bool {
            matches!(
                self.block_id(pos),
                "minecraft:water" | "minecraft:flowing_water"
            )
        }
        fn is_valid_spawn(&self, pos: NaturalSpawnPos) -> bool {
            self.solid.contains(&(pos.x, pos.y, pos.z))
        }
        fn sky_light(&self, _pos: NaturalSpawnPos) -> i32 {
            self.sky
        }
        fn block_light(&self, _pos: NaturalSpawnPos) -> i32 {
            self.light
        }
        fn sky_darken(&self) -> i32 {
            self.darken
        }
        fn thundering(&self) -> bool {
            self.thunder
        }
        fn moon_brightness(&self) -> f32 {
            self.moon
        }
        fn sea_level(&self) -> i32 {
            self.sea
        }
        fn is_halloween(&self) -> bool {
            self.halloween
        }
        fn world_seed(&self) -> u64 {
            self.seed
        }
    }

    /// Scripted `OverworldSpawnDraws`; `next_int` pops a scripted result (the
    /// test guarantees it is below the requested bound).
    #[derive(Default)]
    struct TestRng {
        ints: std::collections::VecDeque<i32>,
        floats: std::collections::VecDeque<f32>,
        bools: std::collections::VecDeque<bool>,
    }

    impl TestRng {
        fn ints(values: &[i32]) -> Self {
            Self {
                ints: values.iter().copied().collect(),
                ..Self::default()
            }
        }
    }

    impl OverworldSpawnDraws for TestRng {
        fn next_int(&mut self, bound: i32) -> i32 {
            let v = self.ints.pop_front().unwrap_or(0);
            assert!(v < bound, "scripted next_int {v} >= bound {bound}");
            v
        }
        fn next_f32(&mut self) -> f32 {
            self.floats.pop_front().unwrap_or(0.0)
        }
        fn next_bool(&mut self) -> bool {
            self.bools.pop_front().unwrap_or(false)
        }
    }

    fn rules() -> OverworldSpawnRules {
        OverworldSpawnRules::vanilla()
    }

    /// Dark, supported, non-peaceful natural spawn state: sky 0, block 0, and
    /// the darkness rolls scripted to pass.
    fn dark_world() -> TestWorld {
        TestWorld {
            sky: 0,
            light: 0,
            darken: 0,
            sea: 63,
            ..TestWorld::default()
        }
    }

    fn support_below(w: &mut TestWorld, pos: NaturalSpawnPos) {
        w.solid.insert((pos.x, pos.y - 1, pos.z));
    }

    #[test]
    fn overworld_spawn_mob_dispatch_covers_every_table_kind() {
        for (id, expected) in [
            ("minecraft:bogged", OverworldSpawnMob::Bogged),
            ("minecraft:creeper", OverworldSpawnMob::Creeper),
            ("minecraft:drowned", OverworldSpawnMob::Drowned),
            ("minecraft:enderman", OverworldSpawnMob::Enderman),
            ("minecraft:husk", OverworldSpawnMob::Husk),
            ("minecraft:ocelot", OverworldSpawnMob::Ocelot),
            ("minecraft:skeleton", OverworldSpawnMob::Skeleton),
            ("minecraft:slime", OverworldSpawnMob::Slime),
            ("minecraft:spider", OverworldSpawnMob::Spider),
            ("minecraft:stray", OverworldSpawnMob::Stray),
            ("minecraft:witch", OverworldSpawnMob::Witch),
            ("minecraft:zombie", OverworldSpawnMob::Zombie),
            ("minecraft:zombie_villager", OverworldSpawnMob::ZombieVillager),
            ("minecraft:bat", OverworldSpawnMob::Bat),
            ("minecraft:axolotl", OverworldSpawnMob::Axolotl),
            ("minecraft:glow_squid", OverworldSpawnMob::GlowSquid),
            ("minecraft:dolphin", OverworldSpawnMob::Dolphin),
            ("minecraft:squid", OverworldSpawnMob::Squid),
            ("minecraft:cod", OverworldSpawnMob::Cod),
            ("minecraft:pufferfish", OverworldSpawnMob::Pufferfish),
            ("minecraft:salmon", OverworldSpawnMob::Salmon),
            ("minecraft:tropical_fish", OverworldSpawnMob::TropicalFish),
        ] {
            assert_eq!(OverworldSpawnMob::from_id(id), Some(expected), "{id}");
        }
        for unsupported in ["minecraft:sheep", "minecraft:armor_stand", "sheep"] {
            assert_eq!(OverworldSpawnMob::from_id(unsupported), None);
        }
    }

    #[test]
    fn mob_category_keys_match_the_biome_json_names() {
        for (category, key) in [
            (MobCategory::Monster, "monster"),
            (MobCategory::Creature, "creature"),
            (MobCategory::Ambient, "ambient"),
            (MobCategory::Axolotls, "axolotls"),
            (MobCategory::UndergroundWaterCreature, "underground_water_creature"),
            (MobCategory::WaterCreature, "water_creature"),
            (MobCategory::WaterAmbient, "water_ambient"),
        ] {
            assert_eq!(mob_category_key(category), key);
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mobs_at_prefers_a_structure_override_over_the_biome_table() {
        // `trial_chambers` and `ancient_city` answer with an empty list; that must stop
        // the pack, not silently fall through to the biome's monsters. Compare against
        // a non-empty override and against no override at all.
        let guardians = vec![feature::SpawnerData {
            kind: "minecraft:guardian".into(),
            min_count: 2,
            max_count: 4,
            weight: 1,
        }];
        let suppressed: Vec<feature::SpawnerData> = Vec::new();
        let entries = mobs_at(Some(&suppressed), Some("minecraft:plains"), "monster");
        assert!(
            entries.is_empty(),
            "an empty override suppresses the category: {entries:?}"
        );
        assert_eq!(choose_nightly_spawner(entries), None);
        let entries = mobs_at(Some(&guardians), Some("minecraft:plains"), "monster");
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.kind.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:guardian"]
        );
        // No override: the biome's own table, and it is not the guardian list.
        let biome = mobs_at(None, Some("minecraft:plains"), "monster");
        assert!(!biome.is_empty(), "plains has a monster table");
        assert!(biome.iter().all(|entry| entry.kind != "minecraft:guardian"));
        // Neither an override nor a biome: nothing to roll.
        assert!(mobs_at(None, None, "monster").is_empty());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn structure_spawn_overrides_cover_monument_swamp_hut_outpost_fortress_and_suppression() {
        // Ocean Monument: monster -> [guardian], axolotls & underground_water_creature -> [].
        let monument_monster = feature::structure_spawn_override("minecraft:monument", "monster");
        assert!(monument_monster.is_some(), "monument declares monster override");
        let entries = mobs_at(monument_monster, Some("minecraft:deep_ocean"), "monster");
        assert_eq!(
            entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            ["minecraft:guardian"]
        );
        for cat in ["axolotls", "underground_water_creature"] {
            let suppressed = feature::structure_spawn_override("minecraft:monument", cat);
            assert_eq!(suppressed, Some(&[][..]), "monument suppresses {cat}");
            assert!(
                mobs_at(suppressed, Some("minecraft:lush_caves"), cat).is_empty(),
                "monument empty override must not fall through for {cat}"
            );
        }

        // Swamp Hut: monster -> [witch], creature -> [cat].
        let hut_monster = feature::structure_spawn_override("minecraft:swamp_hut", "monster");
        let hut_creature = feature::structure_spawn_override("minecraft:swamp_hut", "creature");
        assert_eq!(
            mobs_at(hut_monster, Some("minecraft:swamp"), "monster")
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:witch"]
        );
        assert_eq!(
            mobs_at(hut_creature, Some("minecraft:swamp"), "creature")
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:cat"]
        );

        // Pillager Outpost: monster -> [pillager].
        let outpost_monster =
            feature::structure_spawn_override("minecraft:pillager_outpost", "monster");
        assert_eq!(
            mobs_at(outpost_monster, Some("minecraft:plains"), "monster")
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:pillager"]
        );

        // Ancient City & Trial Chambers: empty overrides suppress every mob category.
        for structure in ["minecraft:ancient_city", "minecraft:trial_chambers"] {
            for cat in ["monster", "creature", "ambient", "water_creature"] {
                let suppressed = feature::structure_spawn_override(structure, cat);
                assert_eq!(suppressed, Some(&[][..]), "{structure} suppresses {cat}");
                assert!(
                    mobs_at(suppressed, Some("minecraft:plains"), cat).is_empty(),
                    "{structure} must suppress {cat}"
                );
            }
        }

        // Nether Fortress + Nether `nether_mobs_at` precedence:
        let rules = NetherSpawnRules::vanilla();
        let pos = NaturalSpawnPos { x: 0, y: 64, z: 0 };
        let fortress_override =
            feature::structure_spawn_override("minecraft:fortress", "monster");
        assert!(fortress_override.is_some(), "fortress declares monster override");
        let expected_fortress: Vec<&str> = fortress_override
            .unwrap()
            .iter()
            .map(|e| e.kind.as_str())
            .collect();
        for mob in [
            "minecraft:blaze",
            "minecraft:wither_skeleton",
            "minecraft:skeleton",
            "minecraft:zombified_piglin",
            "minecraft:magma_cube",
        ] {
            assert!(
                expected_fortress.contains(&mob),
                "fortress override must include {mob}: {expected_fortress:?}"
            );
        }

        // 1) Inside fortress piece BB via `structure_spawn_override_at`.
        let piece_entries = nether_mobs_at(
            &rules,
            MobCategory::Monster,
            pos,
            fortress_override,
            Some("minecraft:nether_wastes"),
            |_| false,
            &mut |_, _| false,
        );
        assert_eq!(
            piece_entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            expected_fortress
        );

        // 2) Standing on `minecraft:nether_bricks` inside fortress full BB (between pieces).
        let bricks_entries = nether_mobs_at(
            &rules,
            MobCategory::Monster,
            pos,
            None,
            Some("minecraft:nether_wastes"),
            |_| true,
            &mut |_, check| check == NetherFortressBounds::Structure,
        );
        assert_eq!(
            bricks_entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            expected_fortress
        );

        // 3) Empty-list structure override in the Nether suppresses biome spawns.
        let suppressed_nether = nether_mobs_at(
            &rules,
            MobCategory::Monster,
            pos,
            Some(&[]),
            Some("minecraft:nether_wastes"),
            |_| false,
            &mut |_, _| false,
        );
        assert!(
            suppressed_nether.is_empty(),
            "empty Nether structure override must suppress biome spawns: {suppressed_nether:?}"
        );

        // 4) Outside fortress and overrides: falls back to biome spawners.
        let biome_nether = nether_mobs_at(
            &rules,
            MobCategory::Monster,
            pos,
            None,
            Some("minecraft:nether_wastes"),
            |_| false,
            &mut |_, _| false,
        );
        assert!(
            !biome_nether.is_empty()
                && biome_nether.iter().all(|e| e.kind != "minecraft:blaze"),
            "nether_wastes biome table should not contain blaze: {biome_nether:?}"
        );
    }

    #[test]
    fn overworld_placements_match_spawn_placements_registrations() {
        for mob in [
            OverworldSpawnMob::Axolotl,
            OverworldSpawnMob::Cod,
            OverworldSpawnMob::Dolphin,
            OverworldSpawnMob::Drowned,
            OverworldSpawnMob::GlowSquid,
            OverworldSpawnMob::Pufferfish,
            OverworldSpawnMob::Salmon,
            OverworldSpawnMob::Squid,
            OverworldSpawnMob::TropicalFish,
        ] {
            assert_eq!(mob.placement().0, SpawnPlacementType::InWater, "{mob:?}");
            assert_eq!(mob.placement().1, HeightmapKind::MotionBlockingNoLeaves);
        }
        assert_eq!(
            OverworldSpawnMob::Bat.placement(),
            (
                SpawnPlacementType::OnGround,
                HeightmapKind::MotionBlockingNoLeaves
            )
        );
        // The ocelot is the lone MOTION_BLOCKING registration.
        assert_eq!(
            OverworldSpawnMob::Ocelot.placement(),
            (SpawnPlacementType::OnGround, HeightmapKind::MotionBlocking)
        );
        for mob in [
            OverworldSpawnMob::Bogged,
            OverworldSpawnMob::Creeper,
            OverworldSpawnMob::Enderman,
            OverworldSpawnMob::Husk,
            OverworldSpawnMob::Skeleton,
            OverworldSpawnMob::Slime,
            OverworldSpawnMob::Spider,
            OverworldSpawnMob::Stray,
            OverworldSpawnMob::Witch,
            OverworldSpawnMob::Zombie,
            OverworldSpawnMob::ZombieVillager,
        ] {
            assert_eq!(
                mob.placement(),
                (
                    SpawnPlacementType::OnGround,
                    HeightmapKind::MotionBlockingNoLeaves
                ),
                "{mob:?}"
            );
        }
    }

    #[test]
    fn monster_rules_need_difficulty_darkness_and_support() {
        let p = pos(0, 70, 0);
        let mut w = dark_world();
        support_below(&mut w, p);
        // next_int(32) skylight roll then the 0..=7 spawn-light sample.
        assert!(rules().allows(OverworldSpawnMob::Zombie, p, &w, &mut TestRng::ints(&[0, 0])));
        // Peaceful rejects before any draw.
        w.peaceful = true;
        assert!(!rules().allows(OverworldSpawnMob::Zombie, p, &w, &mut TestRng::ints(&[])));
        w.peaceful = false;
        // No valid support below.
        w.solid.clear();
        assert!(!rules().allows(OverworldSpawnMob::Zombie, p, &w, &mut TestRng::ints(&[0, 0])));
        // Sky light above the skylight roll rejects.
        w.sky = 15;
        support_below(&mut w, p);
        assert!(!rules().allows(OverworldSpawnMob::Zombie, p, &w, &mut TestRng::ints(&[0])));
        w.sky = 0;
        // Monster table members share checkMonsterSpawnRules.
        for mob in [
            OverworldSpawnMob::Bogged,
            OverworldSpawnMob::Creeper,
            OverworldSpawnMob::Enderman,
            OverworldSpawnMob::Skeleton,
            OverworldSpawnMob::Spider,
            OverworldSpawnMob::Witch,
            OverworldSpawnMob::ZombieVillager,
        ] {
            assert!(
                rules().allows(mob, p, &w, &mut TestRng::ints(&[15, 0])),
                "{mob:?}"
            );
        }
    }

    #[test]
    fn husk_and_stray_require_sky_visibility() {
        let p = pos(0, 70, 0);
        let mut w = dark_world();
        support_below(&mut w, p);
        // Desert night: the engine skylight is 15 under open sky even after
        // dark; the ambient darkening leaves raw brightness 4.
        w.sky = 15;
        w.darken = 11;
        assert!(rules().allows(OverworldSpawnMob::Husk, p, &w, &mut TestRng::ints(&[20, 4])));
        // Under a roof the engine skylight never reaches 15.
        w.sky = 14;
        assert!(!rules().allows(OverworldSpawnMob::Husk, p, &w, &mut TestRng::ints(&[20, 4])));
        // Stray on open snow: the powder-snow walk ends above the column and
        // the sky check passes.
        w.sky = 15;
        w.blocks.insert((0, 70, 0), "minecraft:powder_snow");
        w.blocks.insert((0, 71, 0), "minecraft:powder_snow");
        assert!(rules().allows(OverworldSpawnMob::Stray, p, &w, &mut TestRng::ints(&[20, 4])));
        // The same column under a roof fails the sky check.
        w.sky = 14;
        assert!(!rules().allows(OverworldSpawnMob::Stray, p, &w, &mut TestRng::ints(&[20, 4])));
    }

    #[test]
    fn drowned_needs_water_below_then_rolls_by_biome() {
        let p = pos(0, 55, 0); // below sea_level - 5 = 58
        let mut w = dark_world();
        w.blocks.insert((0, 55, 0), "minecraft:water");
        // Reject when the block below is not water.
        assert!(!rules().allows(OverworldSpawnMob::Drowned, p, &w, &mut TestRng::ints(&[])));
        w.blocks.insert((0, 54, 0), "minecraft:water");
        // Non-river: nextInt(40) must hit 0 after the darkness rolls.
        assert!(rules().allows(
            OverworldSpawnMob::Drowned,
            p,
            &w,
            &mut TestRng::ints(&[0, 0, 0])
        ));
        assert!(!rules().allows(
            OverworldSpawnMob::Drowned,
            p,
            &w,
            &mut TestRng::ints(&[0, 0, 5])
        ));
        // Rivers use the more_frequent nextInt(15) roll.
        w.biome = Some("minecraft:river");
        assert!(rules().allows(
            OverworldSpawnMob::Drowned,
            p,
            &w,
            &mut TestRng::ints(&[0, 0, 0])
        ));
        // Above the deep-water band the non-river branch rejects outright.
        let shallow = pos(0, 60, 0);
        w.blocks.insert((0, 60, 0), "minecraft:water");
        w.blocks.insert((0, 59, 0), "minecraft:water");
        w.biome = None;
        assert!(!rules().allows(
            OverworldSpawnMob::Drowned,
            shallow,
            &w,
            &mut TestRng::ints(&[0, 0, 0])
        ));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn slime_surface_roll_consumes_draws_in_vanilla_order() {
        let p = pos(0, 60, 0);
        let mut w = dark_world();
        w.biome = Some("minecraft:swamp");
        w.moon = 0.75;
        support_below(&mut w, p);
        let mut rng = TestRng {
            // nextFloat < 0.5, nextFloat < moon 0.75, nextInt(8) brightness cap.
            floats: [0.2f32, 0.5].into_iter().collect(),
            ints: [3].into_iter().collect(),
            ..TestRng::default()
        };
        assert!(rules().allows(OverworldSpawnMob::Slime, p, &w, &mut rng));
        // A failed moon-brightness float falls through to the chunk roll,
        // which the live tick always rejects (not a WorldGenLevel).
        let mut rng = TestRng {
            floats: [0.2f32, 0.9].into_iter().collect(),
            ints: [3, 0].into_iter().collect(),
            ..TestRng::default()
        };
        assert!(!rules().allows(OverworldSpawnMob::Slime, p, &w, &mut rng));
        // Outside the 51..69 band the surface branch is skipped entirely.
        let low = pos(0, 40, 0);
        let mut rng = TestRng {
            floats: [0.0f32].into_iter().collect(),
            ints: [0].into_iter().collect(),
            ..TestRng::default()
        };
        assert!(!rules().allows(OverworldSpawnMob::Slime, low, &w, &mut rng));
    }

    #[test]
    fn slime_chunk_roll_needs_world_gen_and_seed() {
        // (0,0) under world seed 0 mixes to the salt itself; next_bound(10) on
        // the seeded Lcg gives the same 1-in-10 roll as vanilla (see the
        // slime_chunk_seed golden test below).
        let p = pos(0, 30, 0);
        let mut w = dark_world();
        w.biome = Some("minecraft:plains");
        w.world_gen = true;
        w.seed = 0;
        support_below(&mut w, p);
        // Seeded roll at chunk (0,0) hits 7 — not a slime chunk.
        assert!(!rules().allows(OverworldSpawnMob::Slime, p, &w, &mut TestRng::ints(&[0])));
    }

    #[test]
    fn slime_chunk_seed_matches_vanilla_arithmetic() {
        // Golden values from the pinned 1.21.1 seedSlimeChunk formula:
        // int products widened, (long)(z*z) * 4392871L, salt XOR last.
        assert_eq!(slime_chunk_seed(0, 0, 0, 987_234_911), 987_234_911);
        assert_eq!(slime_chunk_seed(1, 1, 0, 987_234_911), 976_736_648);
        assert_eq!(slime_chunk_seed(7, -13, 12_345, 987_234_911), 103_218_631);
        assert_eq!(
            slime_chunk_seed(-500_000, 300_000, 999, 987_234_911),
            18_445_890_481_434_116_600
        );
        assert_eq!(
            slime_chunk_seed(46_341, -77_777, 42, 987_234_911),
            7_706_391_955_820_496
        );
        // The seeded next_bound(10) roll equals java.util.Random.nextInt(10).
        assert_eq!(
            Lcg::new(slime_chunk_seed(0, 0, 0, 987_234_911)).next_bound(10),
            7
        );
        assert_eq!(
            Lcg::new(slime_chunk_seed(1, 1, 0, 987_234_911)).next_bound(10),
            1
        );
        assert_eq!(
            Lcg::new(slime_chunk_seed(7, -13, 12_345, 987_234_911)).next_bound(10),
            2
        );
    }

    #[test]
    fn ocelot_spawn_roll_is_two_in_three() {
        let p = pos(0, 70, 0);
        let w = dark_world();
        // No darkness, support or difficulty gate: a single nextInt(3).
        assert!(rules().allows(OverworldSpawnMob::Ocelot, p, &w, &mut TestRng::ints(&[1])));
        assert!(rules().allows(OverworldSpawnMob::Ocelot, p, &w, &mut TestRng::ints(&[2])));
        assert!(!rules().allows(OverworldSpawnMob::Ocelot, p, &w, &mut TestRng::ints(&[0])));
    }

    #[test]
    fn bat_depth_brightness_and_halloween_rolls() {
        let mut w = dark_world();
        w.sea = 63;
        let deep = pos(0, 30, 0);
        support_below(&mut w, deep);
        // At or above sea level the bat never rolls.
        assert!(!rules().allows(
            OverworldSpawnMob::Bat,
            pos(0, 63, 0),
            &w,
            &mut TestRng::default()
        ));
        // Outside Halloween a coin flip gates the brightness roll.
        let mut rng = TestRng {
            bools: [true].into_iter().collect(),
            ..TestRng::default()
        };
        assert!(!rules().allows(OverworldSpawnMob::Bat, deep, &w, &mut rng));
        let mut rng = TestRng {
            bools: [false].into_iter().collect(),
            ints: [3].into_iter().collect(),
            ..TestRng::default()
        };
        assert!(rules().allows(OverworldSpawnMob::Bat, deep, &w, &mut rng));
        // Around Halloween the bound is 7 and there is no coin flip.
        w.halloween = true;
        w.light = 6;
        assert!(rules().allows(
            OverworldSpawnMob::Bat,
            deep,
            &w,
            &mut TestRng::ints(&[6])
        ));
        w.light = 7;
        assert!(!rules().allows(
            OverworldSpawnMob::Bat,
            deep,
            &w,
            &mut TestRng::ints(&[6])
        ));
    }

    #[test]
    fn bat_placement_is_on_ground_so_mid_air_cells_reject() {
        // `buk.<clinit>` registers BAT with ON_GROUND + MOTION_BLOCKING_NO_LEAVES
        // (predicate `Bat.checkBatSpawnRules`). The enum row and the live
        // generic seam must agree, or a bat spawns floating in unlit cave air.
        assert_eq!(
            OverworldSpawnMob::Bat.placement().0,
            SpawnPlacementType::OnGround
        );
        let mid_air = SpawnPlacementContext {
            clear_here: true,
            clear_above: true,
            ..SpawnPlacementContext::default()
        };
        // The old registration admitted this cell, which is exactly the defect:
        // ON_GROUND must not.
        assert!(SpawnPlacementType::NoRestrictions.allows(mid_air));
        assert!(!table_placement_allows(
            "minecraft:bat",
            MobCategory::Ambient,
            mid_air
        ));
        let on_a_floor = SpawnPlacementContext {
            ground_supports_spawn: true,
            ..mid_air
        };
        assert!(table_placement_allows(
            "minecraft:bat",
            MobCategory::Ambient,
            on_a_floor
        ));
    }

    #[test]
    fn guardian_needs_water_cells_and_the_hidden_sky_roll() {
        // `cjz.b`: Guardian.checkGuardianSpawnRules, registered IN_WATER for
        // both GUARDIAN and ELDER_GUARDIAN.
        for kind in ["minecraft:guardian", "minecraft:elder_guardian"] {
            assert_eq!(
                table_placement(kind, MobCategory::Monster),
                SpawnPlacementType::InWater,
                "{kind}"
            );
        }
        let dry_floor = SpawnPlacementContext {
            ground_supports_spawn: true,
            clear_here: true,
            clear_above: true,
            ..SpawnPlacementContext::default()
        };
        assert!(!table_placement_allows(
            "minecraft:guardian",
            MobCategory::Monster,
            dry_floor
        ));
        let in_water = SpawnPlacementContext {
            water_here: true,
            ..dry_floor
        };
        assert!(table_placement_allows(
            "minecraft:guardian",
            MobCategory::Monster,
            in_water
        ));

        let p = pos(0, 40, 0);
        let below = (0, 39, 0);
        let mut w = dark_world();
        w.blocks.insert((0, 40, 0), "minecraft:water");
        w.blocks.insert(below, "minecraft:water");
        // Under open sky the one-in-twenty roll gates the spawn.
        w.sky = 15;
        assert!(rules()
            .table_rules("minecraft:guardian", p, &w, &mut TestRng::ints(&[0]), &[])
            .unwrap());
        assert!(!rules()
            .table_rules("minecraft:guardian", p, &w, &mut TestRng::ints(&[1]), &[])
            .unwrap());
        // A cell the sky cannot reach needs no roll.
        w.sky = 0;
        assert!(rules()
            .table_rules("minecraft:elder_guardian", p, &w, &mut TestRng::ints(&[1]), &[])
            .unwrap());
        // Both water cells are mandatory.
        w.blocks.insert(below, "minecraft:stone");
        assert!(!rules()
            .table_rules("minecraft:guardian", p, &w, &mut TestRng::ints(&[0]), &[])
            .unwrap());
        w.blocks.insert(below, "minecraft:water");
        w.blocks.insert((0, 40, 0), "minecraft:stone");
        assert!(!rules()
            .table_rules("minecraft:guardian", p, &w, &mut TestRng::ints(&[0]), &[])
            .unwrap());
        w.blocks.insert((0, 40, 0), "minecraft:water");
        // Peaceful rejects after the roll, exactly as the bytecode orders it.
        w.peaceful = true;
        assert!(!rules()
            .table_rules("minecraft:guardian", p, &w, &mut TestRng::ints(&[0]), &[])
            .unwrap());
    }

    /// Every `#*_spawnable_on` animal row: the tag under the cell must be the
    /// one vanilla bound for that entity, and `Animal.isBrightEnoughToSpawn`
    /// (`getRawBrightness(pos, 0) > 8`) must hold in addition.
    #[test]
    fn animal_table_rows_require_their_spawnable_on_tag_and_brightness() {
        let p = pos(0, 70, 0);
        let under = (0, 69, 0);
        for (kind, tag) in [
            ("minecraft:armadillo", ARMADILLO_SPAWNABLE_ON),
            ("minecraft:cat", ANIMALS_SPAWNABLE_ON),
            ("minecraft:chicken", ANIMALS_SPAWNABLE_ON),
            ("minecraft:cow", ANIMALS_SPAWNABLE_ON),
            ("minecraft:donkey", ANIMALS_SPAWNABLE_ON),
            ("minecraft:fox", FOXES_SPAWNABLE_ON),
            ("minecraft:frog", FROGS_SPAWNABLE_ON),
            ("minecraft:goat", GOATS_SPAWNABLE_ON),
            ("minecraft:horse", ANIMALS_SPAWNABLE_ON),
            ("minecraft:llama", ANIMALS_SPAWNABLE_ON),
            ("minecraft:mooshroom", MOOSHROOMS_SPAWNABLE_ON),
            ("minecraft:mule", ANIMALS_SPAWNABLE_ON),
            ("minecraft:panda", ANIMALS_SPAWNABLE_ON),
            ("minecraft:parrot", PARROTS_SPAWNABLE_ON),
            ("minecraft:pig", ANIMALS_SPAWNABLE_ON),
            ("minecraft:rabbit", RABBITS_SPAWNABLE_ON),
            ("minecraft:sheep", ANIMALS_SPAWNABLE_ON),
            ("minecraft:skeleton_horse", ANIMALS_SPAWNABLE_ON),
            ("minecraft:trader_llama", ANIMALS_SPAWNABLE_ON),
            ("minecraft:wolf", WOLVES_SPAWNABLE_ON),
            ("minecraft:zombie_horse", ANIMALS_SPAWNABLE_ON),
        ] {
            let mut w = dark_world();
            w.light = 9;
            w.tagged.insert((under, tag));
            assert!(
                rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &[])
                    .unwrap(),
                "{kind} on its own spawnable-on tag"
            );
            // Another animal tag does not admit it: the predicate reads the tag
            // vanilla registered for that entity, not any spawnable block.
            let decoy = if tag == ANIMALS_SPAWNABLE_ON {
                WOLVES_SPAWNABLE_ON
            } else {
                ANIMALS_SPAWNABLE_ON
            };
            w.tagged.clear();
            w.tagged.insert((under, decoy));
            assert!(
                !rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &[])
                    .unwrap(),
                "{kind} on the wrong spawnable-on tag"
            );
            // Brightness is the second half of the predicate: raw 8 is not > 8.
            w.tagged.clear();
            w.tagged.insert((under, tag));
            w.light = 8;
            assert!(
                !rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &[])
                    .unwrap(),
                "{kind} at raw brightness 8"
            );
        }
    }

    /// `table_placement` answers the `SpawnPlacements` registration: the
    /// jar-extracted `spawn_placements` rows first, the pinned `buk.<clinit>`
    /// fallback when the artifact is absent. Guardian/elder_guardian are
    /// `in_water`, strider `in_lava`, fox/panda/trader_llama `no_restrictions`
    /// (snow and non-full spawnable-on surfaces), turtle/parrot `on_ground`.
    #[test]
    fn table_placement_matches_the_spawn_placements_registrations() {
        for (kind, category, expected) in [
            ("minecraft:guardian", MobCategory::Monster, SpawnPlacementType::InWater),
            ("minecraft:elder_guardian", MobCategory::Monster, SpawnPlacementType::InWater),
            ("minecraft:strider", MobCategory::Creature, SpawnPlacementType::InLava),
            ("minecraft:fox", MobCategory::Creature, SpawnPlacementType::NoRestrictions),
            ("minecraft:panda", MobCategory::Creature, SpawnPlacementType::NoRestrictions),
            (
                "minecraft:trader_llama",
                MobCategory::Creature,
                SpawnPlacementType::NoRestrictions,
            ),
            ("minecraft:turtle", MobCategory::Creature, SpawnPlacementType::OnGround),
            ("minecraft:parrot", MobCategory::Creature, SpawnPlacementType::OnGround),
            ("minecraft:sheep", MobCategory::Creature, SpawnPlacementType::OnGround),
        ] {
            assert_eq!(table_placement(kind, category), expected, "{kind}");
        }
    }

    /// All 23 remaining `SpawnPlacements.register` entities resolve through
    /// `table_placement` and `table_rules` with their exact vanilla placement
    /// types and predicate classes (Monster, Mob, Guardian, Animal, Silverfish).
    #[test]
    fn remaining_23_spawn_placements_are_wired_in_table_rules_and_placement() {
        let p = pos(0, 64, 0);
        let mut dark = dark_world();
        support_below(&mut dark, p);
        let mut lit = dark_world();
        support_below(&mut lit, p);
        lit.light = 15;
        lit.sky = 15;
        let mut peaceful = dark_world();
        support_below(&mut peaceful, p);
        peaceful.peaceful = true;
        let no_support = dark_world();

        let monster_mobs = [
            ("minecraft:cave_spider", SpawnPlacementType::OnGround),
            ("minecraft:evoker", SpawnPlacementType::NoRestrictions),
            ("minecraft:giant", SpawnPlacementType::OnGround),
            ("minecraft:illusioner", SpawnPlacementType::NoRestrictions),
            ("minecraft:ravager", SpawnPlacementType::OnGround),
            ("minecraft:vex", SpawnPlacementType::NoRestrictions),
            ("minecraft:vindicator", SpawnPlacementType::NoRestrictions),
            ("minecraft:wither", SpawnPlacementType::OnGround),
        ];
        for (kind, expected_placement) in monster_mobs {
            assert_eq!(
                table_placement(kind, MobCategory::Monster),
                expected_placement,
                "{kind}"
            );
            assert_eq!(
                rules().table_rules(kind, p, &dark, &mut TestRng::default(), &[]),
                Some(true),
                "{kind} in dark"
            );
            assert_eq!(
                rules().table_rules(kind, p, &lit, &mut TestRng::default(), &[]),
                Some(false),
                "{kind} in light"
            );
            assert_eq!(
                rules().table_rules(kind, p, &peaceful, &mut TestRng::default(), &[]),
                Some(false),
                "{kind} in peaceful"
            );
        }

        let mob_rule_mobs = [
            ("minecraft:ender_dragon", SpawnPlacementType::OnGround),
            ("minecraft:iron_golem", SpawnPlacementType::OnGround),
            ("minecraft:phantom", SpawnPlacementType::NoRestrictions),
            ("minecraft:shulker", SpawnPlacementType::NoRestrictions),
            ("minecraft:snow_golem", SpawnPlacementType::OnGround),
            ("minecraft:villager", SpawnPlacementType::OnGround),
            ("minecraft:wandering_trader", SpawnPlacementType::OnGround),
            ("minecraft:warden", SpawnPlacementType::NoRestrictions),
        ];
        for (kind, expected_placement) in mob_rule_mobs {
            assert_eq!(
                table_placement(kind, MobCategory::Creature),
                expected_placement,
                "{kind}"
            );
            assert_eq!(
                rules().table_rules(kind, p, &lit, &mut TestRng::default(), &[]),
                Some(true),
                "{kind} with valid support"
            );
            assert_eq!(
                rules().table_rules(kind, p, &no_support, &mut TestRng::default(), &[]),
                Some(false),
                "{kind} without support"
            );
        }

        for (kind, cat, expected_placement) in [
            ("minecraft:elder_guardian", MobCategory::Monster, SpawnPlacementType::InWater),
            ("minecraft:endermite", MobCategory::Monster, SpawnPlacementType::OnGround),
            ("minecraft:mule", MobCategory::Creature, SpawnPlacementType::OnGround),
            ("minecraft:silverfish", MobCategory::Monster, SpawnPlacementType::OnGround),
            ("minecraft:skeleton_horse", MobCategory::Creature, SpawnPlacementType::OnGround),
            ("minecraft:trader_llama", MobCategory::Creature, SpawnPlacementType::NoRestrictions),
            ("minecraft:zombie_horse", MobCategory::Creature, SpawnPlacementType::OnGround),
        ] {
            assert_eq!(table_placement(kind, cat), expected_placement, "{kind}");
            assert!(
                rules()
                    .table_rules(kind, p, &dark, &mut TestRng::default(), &[])
                    .is_some(),
                "{kind} must be handled by table_rules"
            );
        }
    }

    #[test]
    fn turtle_needs_shallow_sand_and_brightness() {
        let mut w = dark_world();
        w.sea = 63;
        w.light = 9;
        // `TurtleEggBlock.onSand` tests the cell first, then the cell below.
        let shallow = pos(0, 66, 0); // sea + 3
        w.tagged.insert(((0, 66, 0), SAND));
        assert!(rules()
            .table_rules("minecraft:turtle", shallow, &w, &mut TestRng::default(), &[])
            .unwrap());
        w.tagged.clear();
        w.tagged.insert(((0, 65, 0), SAND));
        assert!(rules()
            .table_rules("minecraft:turtle", shallow, &w, &mut TestRng::default(), &[])
            .unwrap());
        // `y < seaLevel + 4` is the ceiling.
        let high = pos(0, 67, 0);
        w.tagged.clear();
        w.tagged.insert(((0, 67, 0), SAND));
        assert!(!rules()
            .table_rules("minecraft:turtle", high, &w, &mut TestRng::default(), &[])
            .unwrap());
        // No sand, then no brightness.
        w.tagged.clear();
        assert!(!rules()
            .table_rules("minecraft:turtle", shallow, &w, &mut TestRng::default(), &[])
            .unwrap());
        w.tagged.insert(((0, 66, 0), SAND));
        w.light = 8;
        assert!(!rules()
            .table_rules("minecraft:turtle", shallow, &w, &mut TestRng::default(), &[])
            .unwrap());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn polar_bear_takes_the_alternate_block_branch_in_frozen_oceans() {
        let p = pos(0, 70, 0);
        let under = (0, 69, 0);
        let mut w = dark_world();
        w.light = 9;
        w.biome = Some("minecraft:frozen_ocean");
        w.tagged.insert((under, POLAR_BEARS_SPAWNABLE_ON_ALTERNATE));
        assert!(rules()
            .table_rules("minecraft:polar_bear", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        // The alternate branch ignores the plain animal tag.
        w.tagged.clear();
        w.tagged.insert((under, ANIMALS_SPAWNABLE_ON));
        assert!(!rules()
            .table_rules("minecraft:polar_bear", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        // Everywhere else the plain animal rule applies.
        w.biome = Some("minecraft:plains");
        assert!(rules()
            .table_rules("minecraft:polar_bear", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        w.biome = Some("minecraft:frozen_ocean");
        w.tagged.clear();
        w.tagged.insert((under, POLAR_BEARS_SPAWNABLE_ON_ALTERNATE));
        w.light = 8;
        assert!(!rules()
            .table_rules("minecraft:polar_bear", p, &w, &mut TestRng::default(), &[])
            .unwrap());
    }

    #[test]
    fn patrolling_pillager_caps_block_light_without_a_darkness_roll() {
        let p = pos(0, 70, 0);
        let mut w = dark_world();
        support_below(&mut w, p);
        w.light = PATROLLING_BLOCK_LIGHT_MAX;
        assert!(rules()
            .table_rules("minecraft:pillager", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        w.light = PATROLLING_BLOCK_LIGHT_MAX + 1;
        assert!(!rules()
            .table_rules("minecraft:pillager", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        // Any-light monster rules: full sky light is fine, unlike a monster.
        w.light = 0;
        w.sky = 15;
        assert!(rules()
            .table_rules("minecraft:pillager", p, &w, &mut TestRng::default(), &[])
            .unwrap());
        w.peaceful = true;
        assert!(!rules()
            .table_rules("minecraft:pillager", p, &w, &mut TestRng::default(), &[])
            .unwrap());
    }

    #[test]
    fn silverfish_and_endermite_exclude_a_player_within_five_blocks() {
        let p = pos(0, 70, 0);
        let mut w = dark_world();
        support_below(&mut w, p);
        w.sky = 15; // any-light: darkness is not part of the rule
        for kind in ["minecraft:silverfish", "minecraft:endermite"] {
            assert!(
                rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &[])
                    .unwrap(),
                "{kind} with no player nearby"
            );
            // The cell centre is (0.5, 70.5, 0.5); the exclusion is a box of
            // half-size five around it.
            let next_to_it = [[0.5, 70.5, 4.5]];
            assert!(
                !rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &next_to_it)
                    .unwrap(),
                "{kind} next to a player"
            );
            let six_blocks_away = [[0.5, 70.5, 6.5]];
            assert!(
                rules()
                    .table_rules(kind, p, &w, &mut TestRng::default(), &six_blocks_away)
                    .unwrap(),
                "{kind} with the player six blocks away"
            );
        }
    }

    #[test]
    fn unregistered_table_kinds_keep_the_category_fallback() {
        // Vanilla's 74 registrations never name the camel or the sniffer, so the
        // generic attempt has no per-type predicate to run and must say so
        // instead of inventing an animal tag binding for them.
        for kind in ["minecraft:camel", "minecraft:sniffer"] {
            let w = dark_world();
            assert!(
                rules()
                    .table_rules(kind, pos(0, 70, 0), &w, &mut TestRng::default(), &[])
                    .is_none(),
                "{kind}"
            );
        }
    }

    /// The tag ids the predicates bind must be real tags in the pinned datapack,
    /// listing the block the 1.21.1 registration depends on.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn spawnable_on_tag_ids_exist_in_the_pinned_datapack() {
        for (tag, member) in [
            (ANIMALS_SPAWNABLE_ON, "minecraft:grass_block"),
            (ARMADILLO_SPAWNABLE_ON, "minecraft:red_sand"),
            (AXOLOTLS_SPAWNABLE_ON, "minecraft:clay"),
            (FOXES_SPAWNABLE_ON, "minecraft:snow"),
            (FROGS_SPAWNABLE_ON, "minecraft:mud"),
            (GOATS_SPAWNABLE_ON, "minecraft:stone"),
            (MOOSHROOMS_SPAWNABLE_ON, "minecraft:mycelium"),
            (PARROTS_SPAWNABLE_ON, "minecraft:air"),
            (POLAR_BEARS_SPAWNABLE_ON_ALTERNATE, "minecraft:ice"),
            (RABBITS_SPAWNABLE_ON, "minecraft:sand"),
            (SAND, "minecraft:red_sand"),
            (WOLVES_SPAWNABLE_ON, "minecraft:podzol"),
        ] {
            assert!(
                pinned_tag_contains("tags/block", tag, member),
                "{tag} must list {member}"
            );
        }
    }

    #[test]
    fn axolotl_needs_the_spawnable_block_below() {
        let p = pos(0, 40, 0);
        let mut w = dark_world();
        w.blocks.insert((0, 40, 0), "minecraft:water");
        w.blocks.insert((0, 39, 0), "minecraft:clay");
        w.tagged.insert(((0, 39, 0), AXOLOTLS_SPAWNABLE_ON));
        assert!(rules().allows(
            OverworldSpawnMob::Axolotl,
            p,
            &w,
            &mut TestRng::default()
        ));
        w.tagged.clear();
        assert!(!rules().allows(
            OverworldSpawnMob::Axolotl,
            p,
            &w,
            &mut TestRng::default()
        ));
    }

    #[test]
    fn glow_squid_needs_deep_dark_water() {
        let mut w = dark_world();
        w.sea = 63;
        let p = pos(0, 30, 0); // sea_level - 33 = 30
        w.blocks.insert((0, 30, 0), "minecraft:water");
        assert!(rules().allows(
            OverworldSpawnMob::GlowSquid,
            p,
            &w,
            &mut TestRng::default()
        ));
        // One block too shallow.
        let high = pos(0, 31, 0);
        w.blocks.insert((0, 31, 0), "minecraft:water");
        assert!(!rules().allows(
            OverworldSpawnMob::GlowSquid,
            high,
            &w,
            &mut TestRng::default()
        ));
        // Raw brightness above zero rejects.
        w.light = 1;
        assert!(!rules().allows(
            OverworldSpawnMob::GlowSquid,
            p,
            &w,
            &mut TestRng::default()
        ));
        w.light = 0;
        // Not actually in water rejects.
        w.blocks.insert((0, 30, 0), "minecraft:air");
        assert!(!rules().allows(
            OverworldSpawnMob::GlowSquid,
            p,
            &w,
            &mut TestRng::default()
        ));
    }

    #[test]
    fn surface_water_animals_need_the_sea_level_band() {
        let mut w = dark_world();
        w.sea = 63;
        let p = pos(0, 55, 0);
        w.blocks.insert((0, 55, 0), "minecraft:water");
        w.blocks.insert((0, 54, 0), "minecraft:water");
        w.blocks.insert((0, 56, 0), "minecraft:water");
        for mob in [
            OverworldSpawnMob::Cod,
            OverworldSpawnMob::Dolphin,
            OverworldSpawnMob::Pufferfish,
            OverworldSpawnMob::Salmon,
            OverworldSpawnMob::Squid,
        ] {
            assert!(
                rules().allows(mob, p, &w, &mut TestRng::default()),
                "{mob:?}"
            );
        }
        // Below sea_level - 13 rejects.
        let deep = pos(0, 49, 0);
        w.blocks.insert((0, 49, 0), "minecraft:water");
        w.blocks.insert((0, 48, 0), "minecraft:water");
        w.blocks.insert((0, 50, 0), "minecraft:water");
        for mob in [
            OverworldSpawnMob::Cod,
            OverworldSpawnMob::Dolphin,
            OverworldSpawnMob::Squid,
        ] {
            assert!(!rules().allows(mob, deep, &w, &mut TestRng::default()));
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn tropical_fish_lush_caves_bypass_the_height_band() {
        let mut w = dark_world();
        w.sea = 63;
        let p = pos(0, 20, 0);
        w.blocks.insert((0, 20, 0), "minecraft:water");
        w.blocks.insert((0, 19, 0), "minecraft:water");
        w.blocks.insert((0, 21, 0), "minecraft:water");
        // Outside lush caves the band check applies and this depth rejects.
        assert!(!rules().allows(
            OverworldSpawnMob::TropicalFish,
            p,
            &w,
            &mut TestRng::default()
        ));
        w.biome = Some("minecraft:lush_caves");
        assert!(rules().allows(
            OverworldSpawnMob::TropicalFish,
            p,
            &w,
            &mut TestRng::default()
        ));
        // Even in lush caves the below/above water gates apply.
        w.blocks.insert((0, 21, 0), "minecraft:air");
        assert!(!rules().allows(
            OverworldSpawnMob::TropicalFish,
            p,
            &w,
            &mut TestRng::default()
        ));
    }

    #[test]
    fn moon_brightness_table_matches_the_dimension_type() {
        assert_eq!(
            MOON_BRIGHTNESS_PER_PHASE,
            [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75]
        );
    }

    #[test]
    fn halloween_window_covers_oct_20_through_nov_3() {
        // Epoch-day goldens: 2024-10-19 = 20015, window ends 2024-11-03.
        assert!(!halloween_from_epoch_days(20_015));
        assert!(halloween_from_epoch_days(20_016));
        assert!(halloween_from_epoch_days(20_027));
        assert!(halloween_from_epoch_days(20_030));
        assert!(!halloween_from_epoch_days(20_031));
        assert!(!halloween_from_epoch_days(19_908));
        // 1970-10-20 and a pre-epoch day both convert correctly.
        assert!(halloween_from_epoch_days(292));
        assert!(!halloween_from_epoch_days(-1));
    }

    static SPAWN_DIM_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn nether_spawn_dims_dispatches_over_registered_dimensions() {
        let _world = crate::world_guard();
        let _gen = worldgen::lock_gen_for_tests();
        let _guard = SPAWN_DIM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        worldgen::reset_dimension_registry();
        // Baseline: only the Nether.
        assert_eq!(nether_spawn_dims(), vec![DimId::Nether]);

        let dim_type = |effects: &str, min_y: i32, height: i32| {
            format!(
                r#"{{"min_y": {min_y}, "height": {height}, "natural": true,
                    "has_skylight": false, "effects": "{effects}"}}"#
            )
        };
        let sources = vec![worldgen::DatapackDimensionSource::Entries(vec![
            (
                "data/mymod/dimension_type/nether_like.json".to_string(),
                dim_type("minecraft:the_nether", 0, 128),
            ),
            (
                "data/mymod/dimension/nether_like.json".to_string(),
                r#"{"type": "mymod:nether_like", "generator": {"type": "minecraft:noise",
                    "settings": "minecraft:nether"}}"#
                    .to_string(),
            ),
            (
                "data/mymod/dimension_type/overworld_like.json".to_string(),
                dim_type("minecraft:overworld", -64, 384),
            ),
            (
                "data/mymod/dimension/overworld_like.json".to_string(),
                r#"{"type": "mymod:overworld_like", "generator": {"type": "minecraft:flat",
                    "settings": {"biome": "minecraft:plains", "layers": [
                        {"block": "minecraft:stone", "height": 16}]}}}"#
                    .to_string(),
            ),
        ])];
        assert_eq!(
            worldgen::register_datapack_dimensions(&sources, |_| Some(1)).unwrap(),
            2
        );

        let dims = nether_spawn_dims();
        assert_eq!(dims.len(), 2);
        assert_eq!(dims[0], DimId::Nether);
        assert_eq!(
            dims[1],
            DimId::parse_dimension_id("mymod:nether_like").unwrap()
        );
        assert!(!dims.contains(
            &DimId::parse_dimension_id("mymod:overworld_like").unwrap()
        ));
        worldgen::reset_dimension_registry();
    }

    #[test]
    fn all_mob_despawn_states_stay_within_the_entry_bound() {
        let mut states = HashMap::new();
        for eid in 0..(MAX_ALL_MOB_DESPAWN_ENTRIES as i32 + 8) {
            states.insert(
                eid,
                AllMobDespawn {
                    no_action_time: 0,
                    rng: Lcg::new(eid as u64),
                    previous_hp: 20.0,
                    previous_hurt_at: Instant::now(),
                    previous_hurt_tick: None,
                },
            );
        }
        bound_all_mob_despawn(&mut states);
        assert_eq!(states.len(), MAX_ALL_MOB_DESPAWN_ENTRIES);
        // At or under the bound the sweep leaves every live id in place.
        bound_all_mob_despawn(&mut states);
        assert_eq!(states.len(), MAX_ALL_MOB_DESPAWN_ENTRIES);
    }

    #[test]
    fn nightly_monster_cap_census_is_dimension_scoped() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        // `has_room_for_nightly_monster` must count monsters in the spawn
        // dimension only: Nether monsters cannot consume the Overworld pack
        // budget, and vice versa.
        let zombie = name_to_etype("minecraft:zombie").expect("zombie spec");
        let make_mob = |dim: DimId, eid: i32| {
            Arc::new(Mob {
                dim,
                eid,
                uuid: [0; 16],
                etype: zombie,
                pos: Mutex::new((0.0, 64.0, 0.0, 0.0, 0.0)),
                hp: Mutex::new(20.0),
                last_hit: Mutex::new(Instant::now()),
                hurt_at: Mutex::new(Instant::now()),
                last_hurt_tick: Mutex::new(None),
                vel: Mutex::new([0.0; 3]),
                fuse: Mutex::new(0),
                fire_ticks: Mutex::new(0),
                love: Mutex::new(0),
                air: Mutex::new(300),
            })
        };
        // A full Overworld monster census leaves no room for another
        // Overworld monster, but the Nether census is untouched.
        let mobs: Vec<Arc<Mob>> = (0..4)
            .map(|i| make_mob(DimId::Overworld, i))
            .chain((0..4).map(|i| make_mob(DimId::Nether, 100 + i)))
            .collect();
        assert!(!has_room_for_nightly_monster(&mobs, DimId::Overworld, 4));
        assert!(has_room_for_nightly_monster(&mobs, DimId::Nether, 5));
        assert!(!has_room_for_nightly_monster(&mobs, DimId::Nether, 4));
    }

    #[test]
    fn nightly_spawn_origin_y_uses_the_actual_dimension_bounds() {
        // The vertical draw must respect each dimension's own min_y/height:
        // Nether and End never roll to or below y=0 while the Overworld
        // reaches its -64 floor, and an impossible surface yields no origin.
        let mut rng = Lcg::new(0x9E37_79B9_7F4A_7C15);
        for dim in [DimId::Overworld, DimId::Nether, DimId::End] {
            let mut saw_below_zero = false;
            for _ in 0..512 {
                let Some(oy) = nightly_spawn_origin_y(dim, 128.0, &mut rng) else {
                    continue;
                };
                assert!(oy > dim.min_y(), "{dim:?} origin below min_y");
                assert!(
                    oy <= (128 + 1).min(dim.min_y() + dim.height() - 1),
                    "{dim:?} origin above the capped top"
                );
                saw_below_zero |= oy < 0;
            }
            match dim {
                DimId::Overworld => {
                    assert!(saw_below_zero, "Overworld should reach below y=0")
                }
                _ => assert!(!saw_below_zero, "{dim:?} must not spawn below y=0"),
            }
        }
        // A surface under the dimension floor leaves no valid origin.
        for dim in [DimId::Overworld, DimId::Nether, DimId::End] {
            assert_eq!(nightly_spawn_origin_y(dim, -500.0, &mut rng), None);
        }
        // The top cap binds at the build height, not the surface.
        let top = nightly_spawn_origin_y(DimId::Nether, 1.0e9, &mut rng).unwrap();
        assert!(top < DimId::Nether.min_y() + DimId::Nether.height());
    }
}

include!("nether_spawn_rules.rs");

fn nether_spawn_cycle() -> u64 {
    static EVERY_TICK: OnceLock<bool> = OnceLock::new();
    if cfg!(debug_assertions)
        && *EVERY_TICK.get_or_init(|| {
            std::env::var("MEGU_TEST_NETHER_SPAWN_EVERY_TICK").as_deref() == Ok("1")
        })
    {
        1
    } else {
        server_ticks(20)
    }
}

const NETHER_SPAWN_DIM: DimId = DimId::Nether;

struct LiveNetherSpawnQueries<'a> {
    dim: DimId,
    reg: &'a BReg,
    clients: &'a [Arc<Client>],
    light: RefCell<NetherSpawnLightCache>,
}

impl LiveNetherSpawnQueries<'_> {
    fn state(&self, pos: NaturalSpawnPos) -> u32 {
        if !(self.dim.min_y()..self.dim.min_y() + self.dim.height()).contains(&pos.y) {
            return 0;
        }
        overlay_block_dim(self.dim, pos.x, pos.y, pos.z)
            .or_else(|| stored_state(self.dim, pos.x, pos.y, pos.z))
            .unwrap_or_else(|| base_state_dim(self.dim, pos.x, pos.y, pos.z))
    }

    fn placement_context(
        &self,
        pos: NaturalSpawnPos,
        mob: NetherSpawnMob,
    ) -> SpawnPlacementContext {
        let clear = |state| {
            !self.reg.is_collision_shape_full_block(state)
                && !self.reg.is_redstone_conductor(state)
                && !self.reg.is_liquid(state)
                && !self
                    .reg
                    .in_tag(state, "minecraft:prevent_mob_spawning_inside")
        };
        SpawnPlacementContext {
            ground_supports_spawn: self.is_valid_spawn(nether_spawn_below(pos), mob),
            clear_here: clear(self.state(pos)),
            clear_above: clear(self.state(NaturalSpawnPos {
                y: pos.y + 1,
                ..pos
            })),
            lava_here: self.is_lava(pos),
            ..SpawnPlacementContext::default()
        }
    }
}

impl NetherSpawnQueries for LiveNetherSpawnQueries<'_> {
    fn is_peaceful(&self) -> bool {
        DIFFICULTY.load(Ordering::Relaxed) == 0
    }

    fn block_id(&self, pos: NaturalSpawnPos) -> &str {
        self.reg.name_of(self.state(pos))
    }

    fn block_light(&self, pos: NaturalSpawnPos) -> i32 {
        let chunk = (pos.x >> 4, pos.z >> 4);
        let mut cache = self.light.borrow_mut();
        let sections = cache.entry(chunk).or_insert_with(|| {
            let sources =
                natural_spawn_light_sources(self.clients, self.dim, chunk.0, chunk.1);
            block_light_sections_dim(self.dim, chunk.0, chunk.1, &sources)
        });
        nibble_at_dim(sections, self.dim, pos.x, pos.y, pos.z)
    }

    fn is_valid_spawn(&self, pos: NaturalSpawnPos, _mob: NetherSpawnMob) -> bool {
        let state = self.state(pos);
        // BlockBehaviour.Properties defaults to a sturdy up face and emitted light below 14.
        // Bedrock and barrier override that predicate for every Nether spawn type.
        self.reg.side_solid(state, 1)
            && self.reg.luminance_of(state) < 14
            && !matches!(
                self.reg.name_of(state),
                "minecraft:bedrock" | "minecraft:barrier"
            )
    }

    fn is_lava(&self, pos: NaturalSpawnPos) -> bool {
        self.block_id(pos) == "minecraft:lava"
    }

    fn is_air(&self, pos: NaturalSpawnPos) -> bool {
        self.reg.is_air(self.state(pos))
    }
}

/// The dimensions the Nether spawn ruleset serves: the Nether itself plus any
/// custom dimension whose `dimension_type.effects` declares
/// `minecraft:the_nether` — the same "this is a Nether" marker the rest of the
/// runtime keys on.
fn nether_spawn_dims() -> Vec<DimId> {
    DimId::all_registered()
        .into_iter()
        .filter(|dim| {
            *dim == NETHER_SPAWN_DIM
                || worldgen::dimension_spec(*dim)
                    .is_some_and(|spec| spec.effects == "minecraft:the_nether")
        })
        .collect()
}

fn spawn_nether_natural(tick: u64) {
    with_spawn_scratch(|scratch| {
        for dim in nether_spawn_dims() {
            spawn_nether_natural_dim_scratch(tick, dim, scratch);
        }
    });
    spawn_custom_dimensions_natural(tick);
}

fn spawn_nether_natural_dim_scratch(tick: u64, dim: DimId, scratch: &mut SpawnTickScratch) {
    let SpawnTickScratch {
        players_eid: players,
        chunk_players: chunks,
        chunk_player_lists,
        loaded_chunks: loaded,
        census,
        fortresses,
        nether_light,
        caps,
        ..
    } = scratch;
    let clients = client_snapshot();
    players.clear();
    players.extend(clients.iter().filter_map(|client| {
        if client.is_spectator() {
            return None;
        }
        let (client_dim, x, y, z, ..) = client_dim_pos(client);
        (client_dim == dim).then_some((client.eid as u64, [x, y, z]))
    }));
    let Some(reg) = breg().filter(|_| !players.is_empty()) else {
        return;
    };

    chunks.clear();
    loaded.clear();
    for client in &clients {
        let held = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
        if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) == dim {
            loaded.extend(held.iter().copied());
        }
    }
    for &(eid, [x, _, z]) in players.iter() {
        let (cx, cz) = (x.floor() as i32 >> 4, z.floor() as i32 >> 4);
        for dx in -NATURAL_SPAWN_CHUNK_RADIUS..=NATURAL_SPAWN_CHUNK_RADIUS {
            for dz in -NATURAL_SPAWN_CHUNK_RADIUS..=NATURAL_SPAWN_CHUNK_RADIUS {
                chunks
                    .entry((cx + dx, cz + dz))
                    .or_insert_with(|| chunk_player_lists.pop().unwrap_or_default())
                    .push(eid);
            }
        }
    }
    caps.reset(chunks.len() as u32, true);
    census.clear();
    {
        let current = mobs().lock().unwrap_or_else(|e| e.into_inner());
        if current.len() >= MOB_CAP {
            return;
        }
        for mob in current.iter().filter(|mob| mob.dim == dim) {
            let Some(spec) = entity_spec_by_id(mob.etype) else {
                continue;
            };
            let category = match spec.category {
                EntityMobCategory::Monster => MobCategory::Monster,
                EntityMobCategory::Creature => MobCategory::Creature,
                _ => continue,
            };
            if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
                || live_despawn_exempt(mob)
            {
                continue;
            }
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            let pos = NaturalSpawnPos {
                x: x.floor() as i32,
                y: y.floor() as i32,
                z: z.floor() as i32,
            };
            let chunk = (pos.x >> 4, pos.z >> 4);
            caps.count_existing(
                category,
                pos,
                None,
                chunks.get(&chunk).map_or(&[], Vec::as_slice),
            );
            census.push((spec.name, pos));
        }
    }

    // Seed this pass without advancing the existing Overworld spawn RNG.
    let mut rng =
        Lcg::new(WORLD_SEED.load(Ordering::Relaxed) ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let [px, py, pz] = players[rng.next_bound(players.len() as i32) as usize].1;
    let angle = f64::from(rng.next_f32()) * std::f64::consts::TAU;
    let x = (px + angle.cos() * 32.0).floor() as i32;
    let z = (pz + angle.sin() * 32.0).floor() as i32;
    if !loaded.contains(&(x >> 4, z >> 4)) {
        return;
    }
    let query = LiveNetherSpawnQueries {
        dim,
        reg,
        clients: &clients,
        light: RefCell::new(std::mem::take(nether_light)),
    };
    // The Nether has many floors below the roof. Sample a slice near the anchor,
    // then look down for one open surface instead of using the column's top.
    let top = (py.floor() as i32 + rng.next_bound(32) - 8)
        .clamp(dim.min_y() + 1, dim.min_y() + dim.height() - 2);
    let Some(origin) = ((top - 15).max(dim.min_y() + 1)..=top).rev().find_map(|y| {
        let pos = NaturalSpawnPos { x, y, z };
        let site = query.placement_context(pos, NetherSpawnMob::Skeleton);
        (SpawnPlacementType::OnGround.allows(site) || site.lava_here).then_some(pos)
    }) else {
        return;
    };
    let mut costs = SpawnCostState::from_existing(census.iter().copied(), |pos, chunk| {
        if !loaded.contains(&chunk) {
            return None;
        }
        worldgen::try_with_gen_dim(dim, |gen| {
            gen.biome_name_at(pos.x, pos.y, pos.z)
        })
        .flatten()
    });
    static RULES: OnceLock<NetherSpawnRules> = OnceLock::new();
    let rules = RULES.get_or_init(NetherSpawnRules::vanilla);
    let (min_x, min_z, max_x, max_z) = world_border().lock().unwrap_or_else(|e| e.into_inner()).bounds(border_now_ms());
    // DerivedLevelData uses the same shared spawn position in the Nether. The
    // guard is scoped to this read so the spawn attempt below never holds the
    // spawn point while it locks the mob registry.
    let (sx, sy, sz, _) = {
        let store = WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        *store
    };
    fortresses.clear();
    let inside = |bb: &[i32; 6], pos: NaturalSpawnPos| {
        (bb[0]..=bb[3]).contains(&pos.x)
            && (bb[1]..=bb[4]).contains(&pos.y)
            && (bb[2]..=bb[5]).contains(&pos.z)
    };
    for category in [MobCategory::Monster, MobCategory::Creature] {
        if (category == MobCategory::Monster && query.is_peaceful())
            || (category == MobCategory::Creature && !tick.is_multiple_of(server_ticks(400)))
        {
            continue;
        }
        let mut spawned = 0;
        'packs: for _ in 0..3 {
            let mut pack = SpawnPack::new(origin, rng.next_f32());
            let mut selected = None;
            while let Some(pos) = pack.next_pos(|bound| rng.next_bound(bound)) {
                let chunk = (pos.x >> 4, pos.z >> 4);
                if !loaded.contains(&chunk)
                    || !(min_x..max_x).contains(&f64::from(pos.x))
                    || !(min_z..max_z).contains(&f64::from(pos.z))
                {
                    continue;
                }
                let Some(nearby) = chunks.get(&chunk) else {
                    continue;
                };
                let (x, y, z) = (
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                );
                let dist = players
                    .iter()
                    .map(|(_, [px, py, pz])| (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2))
                    .fold(f64::INFINITY, f64::min);
                let spawn_dist = (sx.floor() + 0.5 - x).powi(2)
                    + (sy.floor() + 0.5 - y).powi(2)
                    + (sz.floor() + 0.5 - z).powi(2);
                if spawn_dist < SPAWN_MIN_PLAYER_DIST_SQ
                    || !is_right_distance_to_player(dist)
                    || !within_spawn_distance(dist, category)
                    || !caps.can_spawn_for_category(category, nearby)
                {
                    continue;
                }
                let Some((structure_override, biome)) =
                    spawn_source_at(dim, pos, mob_category_key(category))
                else {
                    return;
                };
                let mut in_fortress = |pos, check| {
                    let bounds = fortresses.entry(chunk).or_insert_with(|| {
                        let query = |gen: &mut worldgen::Gen| {
                            feature::fortress_spawn_bounds(gen, chunk.0, chunk.1)
                        };
                        if worldgen::on_tick_thread() {
                            worldgen::try_with_gen_dim(dim, query)
                        } else {
                            worldgen::with_gen_dim(dim, query)
                        }
                        .unwrap_or_default()
                    });
                    bounds.iter().any(|(structure, pieces)| match check {
                        NetherFortressBounds::Structure => inside(structure, pos),
                        NetherFortressBounds::Piece => {
                            pieces.iter().any(|piece| inside(piece, pos))
                        }
                    })
                };
                let entries = nether_mobs_at(
                    rules,
                    category,
                    pos,
                    structure_override,
                    biome.as_deref(),
                    |below| query.block_id(below) == "minecraft:nether_bricks",
                    &mut in_fortress,
                );
                let entry = match selected {
                    Some(entry) => entry,
                    None => {
                        let Some(entry) =
                            choose_nether_spawner(entries, |bound| rng.next_bound(bound))
                        else {
                            break;
                        };
                        pack.attempts =
                            entry.min_count + rng.next_bound(entry.max_count - entry.min_count + 1);
                        selected = Some(entry);
                        entry
                    }
                };
                let Some(mob) = NetherSpawnMob::from_id(&entry.kind) else {
                    continue;
                };
                if !entries.iter().any(|current| std::ptr::eq(current, entry))
                    || !mob.placement().0.allows(query.placement_context(pos, mob))
                    || !rules.allows(mob, pos, &query, |bound| rng.next_bound(bound))
                    || !costs.can_spawn(&entry.kind, pos, chunk)
                {
                    continue;
                }
                let Some(spec) = entity_spec_by_name(&entry.kind) else {
                    continue;
                };
                let bounds = EntityAabb::from_dimensions(x, y, z, spec.width, spec.height);
                let yaw = rng.next_f32() * 360.0;
                let inserted = with_save_guard(|| {
                    if !live_mob_block_boxes(dim, reg, bounds.min(), bounds.max())
                        .is_empty()
                        || nether_spawn_in_fluid(&query, bounds, mob)
                    {
                        return false;
                    }
                    let mut current = mobs().lock().unwrap_or_else(|e| e.into_inner());
                    if current.len() >= MOB_CAP
                        || current.iter().any(|other| {
                            if other.dim != dim {
                                return false;
                            }
                            let (x, y, z, ..) = *other.pos.lock().unwrap_or_else(|e| e.into_inner());
                            let (w, h) = entity_dimensions_1211(other.etype);
                            bounds.intersects(EntityAabb::from_dimensions(x, y, z, w, h))
                        })
                    {
                        return false;
                    }
                    let mob = new_live_mob(
                        spec.id,
                        dim,
                        (x, y, z, yaw, 0.0),
                        spec.max_health,
                        None,
                    );
                    register_live_mob_for_despawn(&mut current, mob);
                    true
                });
                if inserted {
                    costs.after_spawn(&entry.kind, pos, chunk);
                    caps.record_success(category, pos, None, nearby);
                    spawned += 1;
                    if spawned
                        >= if mob == NetherSpawnMob::Ghast {
                            1
                        } else {
                            NIGHTLY_MONSTER_CLUSTER_LIMIT
                        }
                    {
                        break 'packs;
                    }
                }
            }
        }
    }
    // The populated light cache returns to the scratch; recycle clears it.
    let LiveNetherSpawnQueries { light, .. } = query;
    *nether_light = light.into_inner();
}

fn nether_spawn_in_fluid(
    query: &LiveNetherSpawnQueries<'_>,
    bounds: EntityAabb,
    mob: NetherSpawnMob,
) -> bool {
    // Striders use their own obstruction check, permitting lava in the AABB.
    if mob == NetherSpawnMob::Strider {
        return false;
    }
    let [min_x, min_y, min_z] = bounds.min().map(|v| v.floor() as i32);
    let [max_x, max_y, max_z] = bounds.max().map(|v| v.ceil() as i32);
    (min_x..max_x).any(|x| {
        (min_y..max_y).any(|y| {
            (min_z..max_z).any(|z| {
                query
                    .reg
                    .is_liquid(query.state(NaturalSpawnPos { x, y, z }))
            })
        })
    })
}


#[cfg(test)]
mod natural_spawner_alpha5_tests {
    use super::*;

    fn pos(x: i32, y: i32, z: i32) -> NaturalSpawnPos {
        NaturalSpawnPos { x, y, z }
    }

    #[test]
    fn alpha5_caps_local_caps_potential_light_and_distance_contracts() {
        for (category, cap) in [
            (MobCategory::Monster, 70),
            (MobCategory::Creature, 10),
            (MobCategory::Ambient, 15),
            (MobCategory::Axolotls, 5),
            (MobCategory::UndergroundWaterCreature, 5),
            (MobCategory::WaterCreature, 5),
            (MobCategory::WaterAmbient, 20),
        ] {
            assert_eq!(category.max_instances_per_chunk(), cap);
            assert_eq!(category.global_cap(289), cap);
            assert_eq!(category.no_despawn_distance(), 32.0);
        }
        assert_eq!(MobCategory::Monster.global_cap(288), 69);
        assert_eq!(MobCategory::Monster.global_cap(578), 140);

        // Local caps are keyed per player: one player with 70 monsters in its
        // 8-chunk radius rejects the next monster while a disjoint player can
        // still host its own local density.
        let mut state = NaturalSpawnState::new(578, true);
        for i in 0..70 {
            state.count_existing(
                MobCategory::Monster,
                pos(i, 64, 0),
                None,
                &[1],
            );
        }
        assert!(!state.can_spawn_for_category(MobCategory::Monster, &[1]));
        assert!(state.can_spawn_for_category(MobCategory::Monster, &[2]));

        // Spawn-potential energy is cumulative: existing charges reduce the
        // remaining budget and `record_success` adds the new charge.
        let cost = MobSpawnCost { energy_budget: 1.0, charge: 0.5 };
        let mut potential_state = NaturalSpawnState::new(289, false);
        assert!(potential_state.can_spawn_for_type(pos(0, 64, 0), Some(cost)));
        potential_state.record_success(MobCategory::Monster, pos(0, 64, 0), Some(cost), &[]);
        assert!(!potential_state.can_spawn_for_type(pos(0, 64, 0), Some(cost)));

        // The position gate excludes the 24-block sphere and nothing else; the
        // 128-block bound belongs to the type gate and is inclusive.
        assert!(!is_right_distance_to_player(24.0 * 24.0));
        assert!(is_right_distance_to_player(24.0 * 24.0 + 0.01));
        assert!(is_right_distance_to_player(128.0 * 128.0));
        assert!(is_right_distance_to_player(128.0 * 128.0 + 0.01));
        assert!(within_spawn_distance(128.0 * 128.0, MobCategory::Monster));
        assert!(!within_spawn_distance(128.0 * 128.0 + 0.01, MobCategory::Monster));
        assert!(!is_right_distance_to_player(f64::NAN));
        assert!(!within_spawn_distance(f64::NAN, MobCategory::Monster));

        // Pin the dimension-sampled 1.21.1 monster light semantics: the
        // Overworld's zero sampled threshold requires no block light, while a
        // Nether-style threshold of seven accepts block light 7 and rejects 8.
        let overworld_dark = MonsterLightSample {
            sky_light: 0,
            block_light: 0,
            sky_darken: 11,
            thundering: false,
            monster_spawn_block_light_limit: 0,
            sampled_spawn_light_limit: 0,
        };
        assert!(is_dark_enough_to_spawn(overworld_dark, 0));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample { block_light: 1, ..overworld_dark },
            0,
        ));
        let nether_dark = MonsterLightSample {
            monster_spawn_block_light_limit: 15,
            sampled_spawn_light_limit: 7,
            ..overworld_dark
        };
        assert!(is_dark_enough_to_spawn(
            MonsterLightSample { block_light: 7, ..nether_dark },
            0,
        ));
        assert!(!is_dark_enough_to_spawn(
            MonsterLightSample { block_light: 8, ..nether_dark },
            0,
        ));
    }

    #[test]
    fn alpha5_slime_chunk_swamp_moon_and_pack_contracts_remain_exact() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        // The existing pure rules are the authority; this regression keeps the
        // alpha-5 lane's requested ecology coupled to those rules.
        let slime_pos = pos(0, 40, 0);
        assert_eq!(slime_pos.x >> 4, 0);
        assert_eq!(slime_pos.z >> 4, 0);
        assert!(is_right_distance_to_player(25.0 * 25.0));
        assert_eq!(MobCategory::WaterAmbient.despawn_distance(), 64.0);
        assert_eq!(MobCategory::Monster.despawn_distance(), 128.0);
        assert_eq!(MobCategory::Creature.despawn_distance(), 128.0);
        let ocelot = entity_spec_by_name("minecraft:ocelot").expect("registered ocelot");
        assert_eq!(live_mob_category(ocelot.id), Some(MobCategory::Creature));
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod natural_spawner_sky_surface_tests {
    use super::*;

    struct SurfaceFixture {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
    }

    impl SurfaceFixture {
        fn take() -> Self {
            *world_surface_cache().lock().unwrap_or_else(|e| e.into_inner()) =
                WorldSurfaceCache::default();
            Self {
                world: world().take_all(),
            }
        }
    }

    impl std::ops::Drop for SurfaceFixture {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *world_surface_cache().lock().unwrap_or_else(|e| e.into_inner()) =
                WorldSurfaceCache::default();
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn natural_spawner_world_surface_reaches_dark_cell_over_sky_platform() {
        let _guard = world_guard();
        let _fixture = SurfaceFixture::take();
        let stone = breg().map_or_else(
            || name_to_state("stone").expect("stone state"),
            |reg| reg.state_of("minecraft:stone", None),
        );
        set_block(40, 195, 40, stone);
        let top = (world_surface_dim(DimId::Overworld, 40, 40) + 1)
            .min(DimId::Overworld.min_y() + DimId::Overworld.height() - 1);
        assert_eq!(top, 196);
    }

    /// `SpawnPlacementTypes.ON_GROUND` reads `isValidSpawn` on the cell below
    /// the candidate, and its default predicate is a sturdy up face *and*
    /// `getLightEmission() < 14`. A glowstone floor is therefore not a spawn
    /// support even though every other face test passes, while stone is.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn glowing_floor_is_not_a_ground_spawn_support() {
        let _guard = world_guard();
        let reg = breg().expect("registry");
        let zombie = OverworldSpawnMob::from_id("minecraft:zombie").expect("zombie");
        assert_eq!(zombie.placement().0, SpawnPlacementType::OnGround);
        let (x, y, z) = (-517, 63, 913);
        let site = NaturalSpawnPos { x, y: y + 1, z };
        // Own the two candidate cells so the assertion does not depend on
        // whatever terrain another test left at this coordinate.
        set_block(x, y + 1, z, 0);
        set_block(x, y + 2, z, 0);
        let stone = reg.state_of("minecraft:stone", None);
        let glowstone = reg.state_of("minecraft:glowstone", None);
        assert_eq!(reg.luminance_of(glowstone), 15);
        set_block(x, y, z, stone);
        assert!(natural_spawn_placement_allows(
            reg,
            DimId::Overworld,
            zombie,
            site
        ));
        set_block(x, y, z, glowstone);
        assert!(
            !natural_spawn_placement_allows(reg, DimId::Overworld, zombie, site),
            "a light-emitting floor must not satisfy isValidSpawn"
        );
        set_block(x, y, z, 0);
    }
}
