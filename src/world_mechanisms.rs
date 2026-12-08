// R7 GP-7 evaluators. Included by main.rs alongside BlockPos and the wire helpers.

/// Resolve a fluid reaction to the block-registry state used by the world writer.
fn fluid_solidification_state(reaction: flowing_fluid::Solidification) -> Option<u32> {
    let name = match reaction {
        flowing_fluid::Solidification::Obsidian => "minecraft:obsidian",
        flowing_fluid::Solidification::Cobblestone => "minecraft:cobblestone",
        flowing_fluid::Solidification::Stone => "minecraft:stone",
        flowing_fluid::Solidification::Basalt => "minecraft:basalt",
    };
    crate::block_registry::breg().map(|registry| registry.state_of(name, None))
}

/// Empty-collision hosts that water replaces instead of waterlogging. Rails and other
/// SimpleWaterloggedBlocks retain their host and therefore stay out of this set.
fn fluid_washes_away(reg: &crate::block_registry::BReg, state: u32) -> bool {
    if reg.is_air(state) || reg.get_prop(state, "waterlogged").is_some() {
        return false;
    }
    let name = reg.name_of(state);
    if matches!(
        name,
        "minecraft:ladder"
            | "minecraft:sugar_cane"
            | "minecraft:bubble_column"
            | "minecraft:nether_portal"
            | "minecraft:end_portal"
            | "minecraft:end_gateway"
            | "minecraft:structure_void"
    ) || reg.in_tag(state, "minecraft:signs")
    {
        return false;
    }
    // The non-waterloggable 1.21.1 blocks a fluid spread destroys outright —
    // cave plants, vines, carpets, webs and redstone parts. Named explicitly
    // so a state whose collision metadata does not report an empty shape
    // still classifies `Passable` instead of stalling the spring tick.
    //
    // DEBT (AGENTS.md exception): the vanilla owner is `FlowingFluid`'s
    // spread/replace path (`canSpreadTo` + `BlockState.canBeReplaced(Fluid)`), and
    // the list itself is only half of it — the other half is this file's `Passable`
    // classification, which is Megu's own vocabulary. The missing extractor is a fluid
    // sprite/spread oracle that exports "water replaces this state" per state id; no
    // current artifact carries it and the reachability half cannot be read from one.
    if matches!(
        name,
        "minecraft:vine"
            | "minecraft:cave_vines"
            | "minecraft:cave_vines_plant"
            | "minecraft:weeping_vines"
            | "minecraft:weeping_vines_plant"
            | "minecraft:twisting_vines"
            | "minecraft:twisting_vines_plant"
            | "minecraft:spore_blossom"
            | "minecraft:moss_carpet"
            | "minecraft:pink_petals"
            | "minecraft:cobweb"
            | "minecraft:redstone_wire"
            | "minecraft:lever"
            | "minecraft:tripwire"
            | "minecraft:tripwire_hook"
            | "minecraft:dead_bush"
            | "minecraft:fern"
            | "minecraft:large_fern"
            | "minecraft:short_grass"
            | "minecraft:tall_grass"
    ) {
        return true;
    }
    reg.is_collision_empty(state) && !reg.blocks_motion(state)
}

/// One live mob as the tick's block-entity passes see it. The conduit's hunt
/// scan needs three things a bare `(etype, pos)` cannot answer: the entity id
/// to damage *that* mob, whether it is still alive (`Entity.isAlive`), and
/// whether it is in water or rain (`Entity.isInWaterOrRain`).
struct LiveMobSnapshot {
    eid: i32,
    etype: i64,
    pos: [f64; 3],
    alive: bool,
    in_water_or_rain: bool,
}

/// Per-tick scratch for [`tick_world_block_entities`]: the mob snapshot and
/// the crafter re-poll list are rebuilt every tick but never escape the
/// pass, so they ride one bounded thread-local instead of two fresh `Vec`s
/// per tick. The whole struct is taken out for the pass so re-entrant use
/// still sees empty buffers. The sorted position list moved to the
/// fingerprint-keyed [`BE_TICK_POSITIONS`] cache — it persists across ticks
/// instead of being rebuilt.
#[derive(Default)]
struct BeTickScratch {
    live_mobs: Vec<LiveMobSnapshot>,
    crafter_power: Vec<(BlockPos, bool)>,
}

thread_local! {
    static BE_TICK_SCRATCH: std::cell::RefCell<BeTickScratch> =
        std::cell::RefCell::new(BeTickScratch::default());
}

/// Per-dimension dispatch observability for [`tick_world_block_entities`].
/// Counts live behind their own map (not inside the position entry) so a
/// cache rebuild cannot reset them, and per-dim so concurrent ticks of
/// other dimensions — including other tests — cannot pollute a fixture's
/// numbers. `dispatched` counts entities that reached a machine arm;
/// `skipped` counts registered ticking entities idled out before dispatch;
/// `rebuilds`/`hits` count sorted-position cache misses and matches.
#[derive(Default)]
struct BeDimCounts {
    dispatched: AtomicU64,
    skipped: AtomicU64,
    rebuilds: AtomicU64,
    hits: AtomicU64,
}

fn be_dim_counts() -> &'static Mutex<HashMap<DimId, Arc<BeDimCounts>>> {
    static COUNTS: OnceLock<Mutex<HashMap<DimId, Arc<BeDimCounts>>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn be_counts_for(dim: DimId) -> Arc<BeDimCounts> {
    be_dim_counts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(dim)
        .or_insert_with(|| Arc::new(BeDimCounts::default()))
        .clone()
}

/// One dimension's cached sorted position list. `fingerprint` covers every
/// `(pos, kind)` pair of the ticking-capable entities in the dimension, so a
/// match proves the sorted list is still exact.
struct BeTickPositions {
    fingerprint: u128,
    /// Sorted `(x, y, z)` of ticking-capable entities only — lecterns,
    /// chiseled bookshelves and decorated pots match the tick's `_` arm and
    /// are excluded, which also keeps them out of the fingerprint so their
    /// churn cannot invalidate the list.
    positions: Arc<Vec<(i32, i32, i32)>>,
}

fn be_tick_positions() -> &'static Mutex<HashMap<DimId, BeTickPositions>> {
    static CACHE: OnceLock<Mutex<HashMap<DimId, BeTickPositions>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The tick loop's machine arms, as a discriminant for the position
/// fingerprint. `0` marks the families that fall through to `_`.
fn be_tick_kind(entity: &VanillaBlockEntity) -> u8 {
    match entity {
        VanillaBlockEntity::Campfire(_) => 1,
        VanillaBlockEntity::BrewingStand(_) => 2,
        VanillaBlockEntity::MobSpawner(_) => 3,
        VanillaBlockEntity::Jukebox(_) => 4,
        VanillaBlockEntity::Crafter(_) => 5,
        VanillaBlockEntity::Beacon(_) => 6,
        VanillaBlockEntity::Conduit(_) => 7,
        VanillaBlockEntity::Beehive(_) => 8,
        _ => 0,
    }
}

/// splitmix64-style lane mixer for the position fingerprint — order-free
/// (per-key lanes are summed), deterministic, and far cheaper than a
/// cryptographic hash over what is only a cache key, not a security check.
fn be_fp_mix(a: u64, b: u64) -> (u64, u64) {
    let finish = |mut x: u64| {
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    };
    (
        finish(a ^ 0x9E37_79B9_7F4A_7C15),
        finish(b ^ 0xC2B2_AE3D_27D4_EB4F),
    )
}

/// Order-independent 128-bit fingerprint of the dimension's ticking
/// `(pos, kind)` set. The registry is a plain `Mutex<HashMap>` that
/// `save_v2`'s footer restore rewrites directly, so no mutation hook exists
/// to hang a version counter on — folding the keys each tick catches every
/// writer, including ones outside `register_world_block_entity`, while a
/// steady world pays one hash pass and no `Vec` copy or sort. The same pass
/// detects any armed spawner whose delay has expired.
fn be_dim_tick_state(
    store: &HashMap<DimBlockPos, VanillaBlockEntity>,
    dim: DimId,
    players: &[[f64; 3]],
) -> (u128, bool) {
    let mut lo = 0u64;
    let mut hi = 0u64;
    let mut n = 0u64;
    let mut needs_mobs = false;
    for (&(d, x, y, z), entity) in store {
        if d != dim {
            continue;
        }
        let kind = be_tick_kind(entity);
        if kind == 0 {
            continue;
        }
        if !needs_mobs {
            needs_mobs = match entity {
                VanillaBlockEntity::MobSpawner(spawner) => {
                    !players.is_empty()
                        && spawner.delay == 0
                        && spawner_has_player(spawner, (x, y, z), players)
                }
                // A hunting conduit's target scan reads the same snapshot;
                // it does not depend on players being nearby.
                VanillaBlockEntity::Conduit(conduit) => conduit.hunting,
                // A hive with room admits an incoming bee from the same
                // snapshot (`BeeEnterHiveGoal`).
                VanillaBlockEntity::Beehive(hive) => hive.occupants.len() < BEEHIVE_MAX_OCCUPANTS,
                _ => false,
            };
        }
        n += 1;
        let a = (x as u32 as u64) | ((y as u32 as u64) << 32);
        let b = (z as u32 as u64) | ((u64::from(kind)) << 32);
        let (ma, mb) = be_fp_mix(a, b);
        lo = lo.wrapping_add(ma);
        hi = hi.wrapping_add(mb);
    }
    lo ^= n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    hi ^= n.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    // A trial spawner's wave counts its own mobs from the same snapshot
    // (`TrialSpawnerData.currentMobs`), so a detected one needs the scan just
    // like an armed spawner does.
    if !needs_mobs && !players.is_empty() {
        needs_mobs = live_trial_spawners()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&(spawner_dim, x, y, z)| {
                spawner_dim == dim
                    && players.iter().any(|player| {
                        squared_distance(
                            *player,
                            [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
                        ) <= TRIAL_SPAWNER_PLAYER_RANGE.powi(2)
                    })
            });
    }
    ((u128::from(hi) << 64) | u128::from(lo), needs_mobs)
}

fn spawner_has_player(
    spawner: &MobSpawnerBlockEntity,
    (x, y, z): BlockPos,
    players: &[[f64; 3]],
) -> bool {
    players.iter().any(|p| {
        spawner.player_in_range(
            p[0] - (f64::from(x) + 0.5),
            p[1] - (f64::from(y) + 0.5),
            p[2] - (f64::from(z) + 0.5),
        )
    })
}

const WORLD_BORDER_MAX_SIZE: f64 = 59_999_968.0;

const WORLD_BORDER_MAX_CENTER: i32 = 29_999_984;

#[derive(Debug, Clone, Copy, PartialEq)]
struct WorldBorderState {
    center_x: f64,
    center_z: f64,
    old_size: f64,
    new_size: f64,
    lerp_start_ms: u64,
    lerp_duration_ms: i64,
    damage_per_block: f64,
    damage_safe_zone: f64,
    warning_blocks: i32,
    warning_time_secs: i32,
    absolute_max_size: i32,
}

impl Default for WorldBorderState {
    fn default() -> Self {
        Self {
            center_x: 0.0,
            center_z: 0.0,
            old_size: WORLD_BORDER_MAX_SIZE,
            new_size: WORLD_BORDER_MAX_SIZE,
            lerp_start_ms: 0,
            lerp_duration_ms: 0,
            damage_per_block: 0.2,
            damage_safe_zone: 5.0,
            warning_blocks: 5,
            warning_time_secs: 15,
            absolute_max_size: WORLD_BORDER_MAX_CENTER,
        }
    }
}

impl WorldBorderState {
    // The caller supplies monotonic milliseconds so interpolation is independent of tick rate.
    fn lerp_to(&mut self, new_size: f64, now_ms: u64, duration_ms: i64) {
        if new_size.is_nan() {
            return;
        }
        self.old_size = self.current_size(now_ms);
        self.new_size = new_size.clamp(1.0, WORLD_BORDER_MAX_SIZE);
        self.lerp_start_ms = now_ms;
        self.lerp_duration_ms = if self.old_size == self.new_size {
            0
        } else {
            duration_ms.max(0)
        };
    }

    fn elapsed_ms(&self, now_ms: u64) -> i64 {
        now_ms
            .saturating_sub(self.lerp_start_ms)
            .min(i64::MAX as u64) as i64
    }

    fn lerp_remaining_ms(&self, now_ms: u64) -> i64 {
        if self.lerp_duration_ms == 0 {
            return 0;
        }
        self.lerp_duration_ms - self.elapsed_ms(now_ms)
    }

    // Vanilla keeps the moving extent until the next border tick, even after its deadline.
    fn finish_lerp(&mut self, now_ms: u64) {
        if self.lerp_remaining_ms(now_ms) <= 0 {
            self.lerp_duration_ms = 0;
        }
    }

    fn current_size(&self, now_ms: u64) -> f64 {
        let elapsed = self.elapsed_ms(now_ms);
        let target = self.new_size.clamp(1.0, WORLD_BORDER_MAX_SIZE);
        if elapsed >= self.lerp_duration_ms {
            return target;
        }
        let start = self.old_size.clamp(1.0, WORLD_BORDER_MAX_SIZE);
        let fraction = elapsed as f64 / self.lerp_duration_ms as f64;
        start + (target - start) * fraction
    }

    fn bounds(&self, now_ms: u64) -> (f64, f64, f64, f64) {
        let radius = self.current_size(now_ms) * 0.5;
        let limit = f64::from(self.absolute_max_size.max(0));
        (
            (self.center_x - radius).clamp(-limit, limit),
            (self.center_z - radius).clamp(-limit, limit),
            (self.center_x + radius).clamp(-limit, limit),
            (self.center_z + radius).clamp(-limit, limit),
        )
    }

    /// `WorldBorder.getDistanceToBorder`.
    fn distance_to_border(&self, x: f64, z: f64, now_ms: u64) -> f64 {
        let (min_x, min_z, max_x, max_z) = self.bounds(now_ms);
        (x - min_x).min(max_x - x).min(z - min_z).min(max_z - z)
    }

    #[cfg(test)]
    fn border_damage_for_pos(&self, x: f64, z: f64, now_ms: u64) -> f32 {
        let distance = self.distance_to_border(x, z, now_ms);
        if distance < -self.damage_safe_zone && self.damage_per_block > 0.0 {
            let damage = (-distance - self.damage_safe_zone) * self.damage_per_block;
            (damage.floor() as i32).max(1) as f32
        } else {
            0.0
        }
    }
}

// Protocol 767 clientbound IDs follow the vanilla 1.21.1 GameProtocols registration.

type WorldMechanismsPacket = (i64, Vec<u8>);

impl WorldBorderState {
    fn initialize_packet(&self, now_ms: u64) -> WorldMechanismsPacket {
        let mut out = Vec::new();
        write_doubles(&mut out, [self.center_x, self.center_z]);
        write_doubles(&mut out, [self.current_size(now_ms), self.new_size]);
        write_border_duration(&mut out, self.lerp_remaining_ms(now_ms));
        write_varint(&mut out, i64::from(self.absolute_max_size));
        write_varint(&mut out, i64::from(self.warning_blocks));
        write_varint(&mut out, i64::from(self.warning_time_secs));
        (0x25, out)
    }
}

enum WorldBorderUpdate {
    Center(f64, f64),
    LerpSize {
        from: f64,
        to: f64,
        duration_ms: i64,
    },
    Size(f64),
    WarningDelay(i32),
    WarningDistance(i32),
}

impl WorldBorderUpdate {
    fn into_packet(self) -> WorldMechanismsPacket {
        let mut out = Vec::new();
        let id = match self {
            Self::Center(x, z) => {
                write_doubles(&mut out, [x, z]);
                0x4d
            }
            Self::LerpSize {
                from,
                to,
                duration_ms,
            } => {
                write_doubles(&mut out, [from, to]);
                write_border_duration(&mut out, duration_ms);
                0x4e
            }
            Self::Size(size) => {
                out.extend_from_slice(&size.to_be_bytes());
                0x4f
            }
            Self::WarningDelay(seconds) => {
                write_varint(&mut out, i64::from(seconds));
                0x50
            }
            Self::WarningDistance(blocks) => {
                write_varint(&mut out, i64::from(blocks));
                0x51
            }
        };
        (id, out)
    }
}

fn write_border_duration(out: &mut Vec<u8>, ms: i64) {
    if ms < 0 {
        // write_varint uses five bytes for i32-range negatives. VarLong retains all 64 bits.
        out.push((ms as u8 & 0x7f) | 0x80);
        write_varint(out, ((ms as u64) >> 7) as i64);
    } else {
        write_varint(out, ms);
    }
}

fn write_doubles(out: &mut Vec<u8>, values: [f64; 2]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

#[derive(Debug, PartialEq, Eq)]
struct WorldBorderFeedback {
    key: &'static str,
    arguments: Vec<String>,
}

impl WorldBorderFeedback {
    fn new(key: &'static str, arguments: impl IntoIterator<Item = String>) -> Self {
        Self {
            key,
            arguments: arguments.into_iter().collect(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WorldBorderCommandError {
    Syntax,
    MixedCoordinates,
    ExpectedNumber(&'static str),
    InvalidNumber(&'static str, String),
    NumberTooLow {
        kind: &'static str,
        minimum: String,
        found: String,
    },
    NumberTooHigh {
        kind: &'static str,
        maximum: String,
        found: String,
    },
    Rejected(WorldBorderFeedback),
}

#[derive(Debug, PartialEq, Eq)]
struct WorldBorderCommandResult {
    result: i32,
    feedback: WorldBorderFeedback,
    broadcast_feedback: bool,
    packet: Option<WorldMechanismsPacket>,
}

#[derive(Debug, PartialEq)]
enum WorldBorderCommand {
    Set(f64, i32),
    Add(f64, Option<i32>),
    Center(f64, f64),
    DamageAmount(f32),
    DamageBuffer(f32),
    WarningDistance(i32),
    WarningTime(i32),
    Get,
}

impl WorldBorderCommand {
    /// Parse the arguments following the worldborder literal, using the command source's X/Z.
    fn parse(args: &[&str], source_x: f64, source_z: f64) -> Result<Self, WorldBorderCommandError> {
        let distance_range = -WORLD_BORDER_MAX_SIZE..=WORLD_BORDER_MAX_SIZE;
        let nonnegative_int = |arg| border_number(arg, "integer", Some(0..=i32::MAX));
        let nonnegative_float = |arg| border_number(arg, "float", Some(0.0..=f32::MAX));
        Ok(match args {
            ["set", size] => Self::Set(border_number(size, "double", Some(distance_range))?, 0),
            ["set", size, time] => Self::Set(
                border_number(size, "double", Some(distance_range))?,
                nonnegative_int(time)?,
            ),
            ["add", distance] => Self::Add(
                border_number(distance, "double", Some(distance_range))?,
                None,
            ),
            ["add", distance, time] => Self::Add(
                border_number(distance, "double", Some(distance_range))?,
                Some(nonnegative_int(time)?),
            ),
            ["center", x, z] => Self::Center(
                border_coordinate(x, source_x)?,
                border_coordinate(z, source_z)?,
            ),
            ["damage", "amount", amount] => Self::DamageAmount(nonnegative_float(amount)?),
            ["damage", "buffer", buffer] => Self::DamageBuffer(nonnegative_float(buffer)?),
            ["warning", "distance", distance] => Self::WarningDistance(nonnegative_int(distance)?),
            ["warning", "time", time] => Self::WarningTime(nonnegative_int(time)?),
            ["get"] => Self::Get,
            _ => return Err(WorldBorderCommandError::Syntax),
        })
    }

    /// Apply to the overworld border. Supply a source border for add in another dimension.
    fn execute(
        self,
        border: &mut WorldBorderState,
        source_border: Option<&WorldBorderState>,
        now_ms: u64,
    ) -> Result<WorldBorderCommandResult, WorldBorderCommandError> {
        let (result, feedback, update) = match self {
            Self::Set(size, seconds) => {
                return set_border_size(border, size, now_ms, i64::from(seconds) * 1_000)
            }
            Self::Add(distance, seconds) => {
                let source = source_border.unwrap_or(border);
                let size = source.current_size(now_ms) + distance;
                let duration = seconds.map_or(0, |seconds| {
                    source
                        .lerp_remaining_ms(now_ms)
                        .wrapping_add(i64::from(seconds) * 1_000)
                });
                return set_border_size(border, size, now_ms, duration);
            }
            Self::Center(x, z) => {
                if (x, z) == (border.center_x, border.center_z) {
                    return Err(border_rejected("commands.worldborder.center.failed", []));
                }
                let limit = f64::from(WORLD_BORDER_MAX_CENTER);
                if x.abs() > limit || z.abs() > limit {
                    return Err(border_rejected(
                        "commands.worldborder.set.failed.far",
                        [format!("{limit:E}")],
                    ));
                }
                border.center_x = x;
                border.center_z = z;
                (
                    0,
                    WorldBorderFeedback::new(
                        "commands.worldborder.center.success",
                        [border_decimal(x, 2), border_decimal(z, 2)],
                    ),
                    Some(WorldBorderUpdate::Center(x, z)),
                )
            }
            Self::DamageAmount(value) => {
                if border.damage_per_block == f64::from(value) {
                    return Err(border_rejected(
                        "commands.worldborder.damage.amount.failed",
                        [],
                    ));
                }
                border.damage_per_block = f64::from(value);
                (
                    value as i32,
                    WorldBorderFeedback::new(
                        "commands.worldborder.damage.amount.success",
                        [border_decimal(f64::from(value), 2)],
                    ),
                    None,
                )
            }
            Self::DamageBuffer(value) => {
                if border.damage_safe_zone == f64::from(value) {
                    return Err(border_rejected(
                        "commands.worldborder.damage.buffer.failed",
                        [],
                    ));
                }
                border.damage_safe_zone = f64::from(value);
                (
                    value as i32,
                    WorldBorderFeedback::new(
                        "commands.worldborder.damage.buffer.success",
                        [border_decimal(f64::from(value), 2)],
                    ),
                    None,
                )
            }
            Self::WarningDistance(value) => {
                if border.warning_blocks == value {
                    return Err(border_rejected(
                        "commands.worldborder.warning.distance.failed",
                        [],
                    ));
                }
                border.warning_blocks = value;
                (
                    value,
                    WorldBorderFeedback::new(
                        "commands.worldborder.warning.distance.success",
                        [value.to_string()],
                    ),
                    Some(WorldBorderUpdate::WarningDistance(value)),
                )
            }
            Self::WarningTime(value) => {
                if border.warning_time_secs == value {
                    return Err(border_rejected(
                        "commands.worldborder.warning.time.failed",
                        [],
                    ));
                }
                border.warning_time_secs = value;
                (
                    value,
                    WorldBorderFeedback::new(
                        "commands.worldborder.warning.time.success",
                        [value.to_string()],
                    ),
                    Some(WorldBorderUpdate::WarningDelay(value)),
                )
            }
            Self::Get => {
                let size = border.current_size(now_ms);
                return Ok(WorldBorderCommandResult {
                    result: (size + 0.5).floor() as i32,
                    feedback: WorldBorderFeedback::new(
                        "commands.worldborder.get",
                        [border_decimal(size, 0)],
                    ),
                    broadcast_feedback: false,
                    packet: None,
                });
            }
        };
        Ok(WorldBorderCommandResult {
            result,
            feedback,
            broadcast_feedback: true,
            packet: update.map(WorldBorderUpdate::into_packet),
        })
    }
}

fn border_rejected(
    key: &'static str,
    arguments: impl IntoIterator<Item = String>,
) -> WorldBorderCommandError {
    WorldBorderCommandError::Rejected(WorldBorderFeedback::new(key, arguments))
}

fn set_border_size(
    border: &mut WorldBorderState,
    size: f64,
    now_ms: u64,
    duration_ms: i64,
) -> Result<WorldBorderCommandResult, WorldBorderCommandError> {
    let previous = border.current_size(now_ms);
    if size == previous {
        return Err(border_rejected(
            "commands.worldborder.set.failed.nochange",
            [],
        ));
    }
    if size < 1.0 {
        return Err(border_rejected("commands.worldborder.set.failed.small", []));
    }
    if size > WORLD_BORDER_MAX_SIZE {
        return Err(border_rejected(
            "commands.worldborder.set.failed.big",
            [format!("{WORLD_BORDER_MAX_SIZE:E}")],
        ));
    }

    border.lerp_to(size, now_ms, duration_ms);
    let mut arguments = vec![border_decimal(size, 1)];
    let (key, update) = if duration_ms > 0 {
        arguments.push((duration_ms / 1_000).to_string());
        let key = if size > previous {
            "commands.worldborder.set.grow"
        } else {
            "commands.worldborder.set.shrink"
        };
        (
            key,
            WorldBorderUpdate::LerpSize {
                from: previous,
                to: size,
                duration_ms,
            },
        )
    } else {
        (
            "commands.worldborder.set.immediate",
            WorldBorderUpdate::Size(size),
        )
    };
    Ok(WorldBorderCommandResult {
        result: (size - previous) as i32,
        feedback: WorldBorderFeedback::new(key, arguments),
        broadcast_feedback: true,
        packet: Some(update.into_packet()),
    })
}

fn border_number<T: std::str::FromStr + PartialOrd + std::fmt::Display>(
    token: &str,
    kind: &'static str,
    range: Option<std::ops::RangeInclusive<T>>,
) -> Result<T, WorldBorderCommandError> {
    // Brigadier's numeric reader consumes only decimal digits, dots and minus signs.
    let numeric_len = token
        .bytes()
        .take_while(|&byte| matches!(byte, b'0'..=b'9' | b'.' | b'-'))
        .count();
    if numeric_len == 0 {
        return Err(WorldBorderCommandError::ExpectedNumber(kind));
    }
    let found = token[..numeric_len]
        .parse::<T>()
        .map_err(|_| WorldBorderCommandError::InvalidNumber(kind, token[..numeric_len].into()))?;
    if let Some(range) = range {
        if &found < range.start() {
            return Err(WorldBorderCommandError::NumberTooLow {
                kind,
                minimum: range.start().to_string(),
                found: found.to_string(),
            });
        }
        if &found > range.end() {
            return Err(WorldBorderCommandError::NumberTooHigh {
                kind,
                maximum: range.end().to_string(),
                found: found.to_string(),
            });
        }
    }
    if numeric_len != token.len() {
        return Err(WorldBorderCommandError::Syntax);
    }
    Ok(found)
}

fn border_coordinate(token: &str, origin: f64) -> Result<f64, WorldBorderCommandError> {
    if token.starts_with('^') {
        return Err(WorldBorderCommandError::MixedCoordinates);
    }
    let coord = match token.strip_prefix('~') {
        Some("") => 0.0 + origin,
        Some(offset) => border_number::<f64>(offset, "double", None)? + origin,
        None => {
            let absolute = border_number::<f64>(token, "double", None)?;
            if token.contains('.') {
                absolute
            } else {
                absolute + 0.5
            }
        }
    };
    // The 2D command argument resolves world coordinates as a Vec2 of Java floats.
    Ok(f64::from(coord as f32))
}

fn border_decimal(value: f64, places: usize) -> String {
    // Vanilla uses Java Formatter with a fixed precision and decimal half-up rounding.
    let decimal = value.abs().to_string();
    let (whole, fraction) = decimal.split_once('.').unwrap_or((&decimal, ""));
    let mut digits = whole.as_bytes().to_vec();
    digits.extend(fraction.bytes().chain(std::iter::repeat(b'0')).take(places));
    if fraction
        .as_bytes()
        .get(places)
        .is_some_and(|&digit| digit >= b'5')
    {
        if let Some(index) = digits.iter().rposition(|&digit| digit != b'9') {
            digits[index] += 1;
            digits[index + 1..].fill(b'0');
        } else {
            digits.fill(b'0');
            digits.insert(0, b'1');
        }
    }
    if places != 0 {
        digits.insert(digits.len() - places, b'.');
    }
    if value.is_sign_negative() {
        digits.insert(0, b'-');
    }
    digits.into_iter().map(char::from).collect()
}

fn parse_mechanism_number<T: std::str::FromStr>(token: &str, field: &str) -> Result<T, String> {
    if token
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
    {
        if let Ok(value) = token.parse() {
            return Ok(value);
        }
    }
    Err(format!("Invalid {field}: {token}"))
}

fn parse_nonnegative_mechanism_int(token: &str, field: &str) -> Result<i32, String> {
    let value = parse_mechanism_number(token, field)?;
    if value < 0 {
        return Err(format!("{field} must be nonnegative"));
    }
    Ok(value)
}

/// Vanilla `AdvancementType`: the frame an advancement renders with.
/// Declaration order is the 1.21.1 network id `FriendlyByteBuf.writeEnum` emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdvancementFrame {
    Task,
    Challenge,
    Goal,
}

impl AdvancementFrame {
    fn wire_id(self) -> i64 {
        match self {
            Self::Task => 0,
            Self::Challenge => 1,
            Self::Goal => 2,
        }
    }
}

/// A vanilla `DisplayInfo`: the components, icon and frame the advancements
/// screen, the toast popup and the tree layout read.
///
/// The type models what 1.21.1 puts on the wire. `announce_to_chat` is
/// server-side data the network codec never sends — the client decodes it as
/// false whatever the JSON said — and `x`/`y` are tree coordinates the client's
/// own layout pass computes, so the encoder writes 0.0 for both.
#[derive(Clone, Copy, Debug)]
struct AdvancementDisplay {
    /// `display.title.translate`, an `advancements.<tab>.<name>.title` key.
    title: &'static str,
    /// `display.description.translate`.
    description: &'static str,
    /// `display.icon.id`: an item registry name.
    icon: &'static str,
    frame: AdvancementFrame,
    /// `display.background`: root tabs only; every other display is `None`.
    background: Option<&'static str>,
    /// `display.show_toast`, true when the JSON omits it.
    show_toast: bool,
    /// `display.hidden`, false when the JSON omits it.
    hidden: bool,
}

impl AdvancementDisplay {
    /// `DisplayInfo.getFlags`: the three bits a 1.21.1 client decodes.
    fn flags(&self) -> i32 {
        let mut flags = 0;
        if self.background.is_some() {
            flags |= 0x01;
        }
        if self.show_toast {
            flags |= 0x02;
        }
        if self.hidden {
            flags |= 0x04;
        }
        flags
    }

    /// `DisplayInfo.serializeToNetwork`: title, description, icon, frame type,
    /// flags, the background texture when the flags announce one, then the tree
    /// coordinates the server always leaves at the origin.
    fn write_network(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&translate_component_nbt(self.title));
        out.extend_from_slice(&translate_component_nbt(self.description));
        write_display_icon(out, self.icon);
        write_varint(out, self.frame.wire_id());
        out.extend_from_slice(&self.flags().to_be_bytes());
        if let Some(background) = self.background {
            write_str(out, background);
        }
        out.extend_from_slice(&0.0f32.to_be_bytes());
        out.extend_from_slice(&0.0f32.to_be_bytes());
    }
}

/// `ItemStack.STREAM_CODEC` for a display icon: item count (0 for an empty
/// stack), the registry id, then the empty data-component patch. An icon the
/// registry does not know degrades to an empty slot so every field after it
/// stays byte-aligned.
fn write_display_icon(out: &mut Vec<u8>, item: &str) {
    let Some(id) = name_to_item(item).and_then(|id| i32::try_from(id).ok()) else {
        write_varint(out, 0);
        return;
    };
    write_varint(out, 1);
    write_varint(out, i64::from(id));
    write_varint(out, 0); // No added components.
    write_varint(out, 0); // No removed components.
}

#[derive(Debug)]
struct AdvancementDefinition {
    id: &'static str,
    parent: Option<&'static str>,
    // All groups must pass. Any one criterion satisfies its group.
    requirements: &'static [&'static [&'static str]],
    /// The `display` block. A datapack advancement may ship criteria only, so
    /// an absent display stays representable.
    display: Option<AdvancementDisplay>,
    /// The `rewards` block; `None` when completing the advancement pays
    /// nothing.
    rewards: Option<AdvancementRewardSpec>,
}

impl AdvancementDefinition {
    /// `Advancement.performRewards`: a definition's typed rewards execute once
    /// per false->true completion edge, and only when it carries a `rewards`
    /// block. Regranting an already completed advancement, or completing one
    /// that declares no rewards, pays nothing.
    fn pays_on_completion(&self, was_complete: bool, complete_now: bool) -> bool {
        !was_complete && complete_now && self.rewards.is_some()
    }
}

// DEBT (AGENTS.md exception): the `requirements` lists below are vanilla advancement
// JSON (`data/minecraft/advancement/**`), compiled into Rust instead of read from data.
// `minecraft:adventure/adventuring_time` enumerates every biome and
// `minecraft:husbandry/balanced_diet` every eatable item, so both are copies of jar
// datapack content. The missing extractor is an advancement export from the pinned jar
// (the resource tier `tools/vanilla_world_facts.py` already uses for jar JSON) plus a
// loader here; no artifact in `assets/` carries advancement criteria today.
const CORE_ADVANCEMENTS: &[AdvancementDefinition] = &[
    AdvancementDefinition {
        id: "minecraft:story/root",
        parent: None,
        requirements: &[&["crafting_table"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.root.title",
            description: "advancements.story.root.description",
            icon: "minecraft:grass_block",
            frame: AdvancementFrame::Task,
            background: Some("minecraft:textures/gui/advancements/backgrounds/stone.png"),
            show_toast: false,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/mine_stone",
        parent: Some("minecraft:story/root"),
        requirements: &[&["get_stone"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.mine_stone.title",
            description: "advancements.story.mine_stone.description",
            icon: "minecraft:wooden_pickaxe",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/upgrade_tools",
        parent: Some("minecraft:story/mine_stone"),
        requirements: &[&["stone_pickaxe"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.upgrade_tools.title",
            description: "advancements.story.upgrade_tools.description",
            icon: "minecraft:stone_pickaxe",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/smelt_iron",
        parent: Some("minecraft:story/upgrade_tools"),
        requirements: &[&["iron"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.smelt_iron.title",
            description: "advancements.story.smelt_iron.description",
            icon: "minecraft:iron_ingot",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/obtain_armor",
        parent: Some("minecraft:story/smelt_iron"),
        requirements: &[&[
            "iron_helmet",
            "iron_chestplate",
            "iron_leggings",
            "iron_boots",
        ]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.obtain_armor.title",
            description: "advancements.story.obtain_armor.description",
            icon: "minecraft:iron_chestplate",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/lava_bucket",
        parent: Some("minecraft:story/smelt_iron"),
        requirements: &[&["lava_bucket"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.lava_bucket.title",
            description: "advancements.story.lava_bucket.description",
            icon: "minecraft:lava_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/iron_tools",
        parent: Some("minecraft:story/smelt_iron"),
        requirements: &[&["iron_pickaxe"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.iron_tools.title",
            description: "advancements.story.iron_tools.description",
            icon: "minecraft:iron_pickaxe",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/deflect_arrow",
        parent: Some("minecraft:story/obtain_armor"),
        requirements: &[&["deflected_projectile"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.deflect_arrow.title",
            description: "advancements.story.deflect_arrow.description",
            icon: "minecraft:shield",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/form_obsidian",
        parent: Some("minecraft:story/lava_bucket"),
        requirements: &[&["obsidian"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.form_obsidian.title",
            description: "advancements.story.form_obsidian.description",
            icon: "minecraft:obsidian",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/mine_diamond",
        parent: Some("minecraft:story/iron_tools"),
        requirements: &[&["diamond"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.mine_diamond.title",
            description: "advancements.story.mine_diamond.description",
            icon: "minecraft:diamond",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/enter_the_nether",
        parent: Some("minecraft:story/form_obsidian"),
        requirements: &[&["entered_nether"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.enter_the_nether.title",
            description: "advancements.story.enter_the_nether.description",
            icon: "minecraft:flint_and_steel",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/shiny_gear",
        parent: Some("minecraft:story/mine_diamond"),
        requirements: &[&[
            "diamond_helmet",
            "diamond_chestplate",
            "diamond_leggings",
            "diamond_boots",
        ]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.shiny_gear.title",
            description: "advancements.story.shiny_gear.description",
            icon: "minecraft:diamond_chestplate",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/enchant_item",
        parent: Some("minecraft:story/mine_diamond"),
        requirements: &[&["enchanted_item"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.enchant_item.title",
            description: "advancements.story.enchant_item.description",
            icon: "minecraft:enchanted_book",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/cure_zombie_villager",
        parent: Some("minecraft:story/enter_the_nether"),
        requirements: &[&["cured_zombie"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.cure_zombie_villager.title",
            description: "advancements.story.cure_zombie_villager.description",
            icon: "minecraft:golden_apple",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/follow_ender_eye",
        parent: Some("minecraft:story/enter_the_nether"),
        requirements: &[&["in_stronghold"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.follow_ender_eye.title",
            description: "advancements.story.follow_ender_eye.description",
            icon: "minecraft:ender_eye",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:story/enter_the_end",
        parent: Some("minecraft:story/follow_ender_eye"),
        requirements: &[&["entered_end"]],
        display: Some(AdvancementDisplay {
            title: "advancements.story.enter_the_end.title",
            description: "advancements.story.enter_the_end.description",
            icon: "minecraft:end_stone",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/root",
        parent: None,
        requirements: &[&["entered_nether"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.root.title",
            description: "advancements.nether.root.description",
            icon: "minecraft:red_nether_bricks",
            frame: AdvancementFrame::Task,
            background: Some("minecraft:textures/gui/advancements/backgrounds/nether.png"),
            show_toast: false,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/root",
        parent: None,
        requirements: &[&["entered_end"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.root.title",
            description: "advancements.end.root.description",
            icon: "minecraft:end_stone",
            frame: AdvancementFrame::Task,
            background: Some("minecraft:textures/gui/advancements/backgrounds/end.png"),
            show_toast: false,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/kill_dragon",
        parent: Some("minecraft:end/root"),
        requirements: &[&["killed_dragon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.kill_dragon.title",
            description: "advancements.end.kill_dragon.description",
            icon: "minecraft:dragon_head",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/root",
        parent: None,
        requirements: &[&["killed_something", "killed_by_something"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.root.title",
            description: "advancements.adventure.root.description",
            icon: "minecraft:map",
            frame: AdvancementFrame::Task,
            background: Some("minecraft:textures/gui/advancements/backgrounds/adventure.png"),
            show_toast: false,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/salvage_sherd",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["desert_pyramid", "desert_well", "ocean_ruin_cold", "ocean_ruin_warm", "trail_ruins_rare", "trail_ruins_common"], &["has_sherd"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.salvage_sherd.title",
            description: "advancements.adventure.salvage_sherd.description",
            icon: "minecraft:brush",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/sleep_in_bed",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["slept_in_bed"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.sleep_in_bed.title",
            description: "advancements.adventure.sleep_in_bed.description",
            icon: "minecraft:red_bed",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/spyglass_at_parrot",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["spyglass_at_parrot"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.spyglass_at_parrot.title",
            description: "advancements.adventure.spyglass_at_parrot.description",
            icon: "minecraft:spyglass",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/trade",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["traded"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.trade.title",
            description: "advancements.adventure.trade.description",
            icon: "minecraft:emerald",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/trade_at_world_height",
        parent: Some("minecraft:adventure/trade"),
        requirements: &[&["trade_at_world_height"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.trade_at_world_height.title",
            description: "advancements.adventure.trade_at_world_height.description",
            icon: "minecraft:emerald",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/trim_with_any_armor_pattern",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["armor_trimmed_minecraft:bolt_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:coast_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:dune_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:eye_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:flow_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:host_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:raiser_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:rib_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:sentry_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:shaper_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:silence_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:snout_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:spire_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:tide_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:vex_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:ward_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:wayfinder_armor_trim_smithing_template_smithing_trim", "armor_trimmed_minecraft:wild_armor_trim_smithing_template_smithing_trim"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.trim_with_any_armor_pattern.title",
            description: "advancements.adventure.trim_with_any_armor_pattern.description",
            icon: "minecraft:dune_armor_trim_smithing_template",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/voluntary_exile",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["voluntary_exile"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.voluntary_exile.title",
            description: "advancements.adventure.voluntary_exile.description",
            icon: "minecraft:white_banner",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/walk_on_powder_snow_with_leather_boots",
        parent: Some("minecraft:adventure/sleep_in_bed"),
        requirements: &[&["walk_on_powder_snow_with_leather_boots"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.walk_on_powder_snow_with_leather_boots.title",
            description:
                "advancements.adventure.walk_on_powder_snow_with_leather_boots.description",
            icon: "minecraft:leather_boots",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/dragon_breath",
        parent: Some("minecraft:end/kill_dragon"),
        requirements: &[&["dragon_breath"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.dragon_breath.title",
            description: "advancements.end.dragon_breath.description",
            icon: "minecraft:dragon_breath",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/dragon_egg",
        parent: Some("minecraft:end/kill_dragon"),
        requirements: &[&["dragon_egg"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.dragon_egg.title",
            description: "advancements.end.dragon_egg.description",
            icon: "minecraft:dragon_egg",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/enter_end_gateway",
        parent: Some("minecraft:end/kill_dragon"),
        requirements: &[&["entered_end_gateway"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.enter_end_gateway.title",
            description: "advancements.end.enter_end_gateway.description",
            icon: "minecraft:ender_pearl",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/find_end_city",
        parent: Some("minecraft:end/enter_end_gateway"),
        requirements: &[&["in_city"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.find_end_city.title",
            description: "advancements.end.find_end_city.description",
            icon: "minecraft:purpur_block",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/levitate",
        parent: Some("minecraft:end/find_end_city"),
        requirements: &[&["levitated"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.levitate.title",
            description: "advancements.end.levitate.description",
            icon: "minecraft:shulker_shell",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:end/respawn_dragon",
        parent: Some("minecraft:end/kill_dragon"),
        requirements: &[&["summoned_dragon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.respawn_dragon.title",
            description: "advancements.end.respawn_dragon.description",
            icon: "minecraft:end_crystal",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/root",
        parent: None,
        requirements: &[&["consumed_item"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.root.title",
            description: "advancements.husbandry.root.description",
            icon: "minecraft:hay_block",
            frame: AdvancementFrame::Task,
            background: Some("minecraft:textures/gui/advancements/backgrounds/husbandry.png"),
            show_toast: false,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/safely_harvest_honey",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["safely_harvest_honey"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.safely_harvest_honey.title",
            description: "advancements.husbandry.safely_harvest_honey.description",
            icon: "minecraft:honey_bottle",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/silk_touch_nest",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["silk_touch_nest"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.silk_touch_nest.title",
            description: "advancements.husbandry.silk_touch_nest.description",
            icon: "minecraft:bee_nest",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/tadpole_in_a_bucket",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["tadpole_bucket"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.tadpole_in_a_bucket.title",
            description: "advancements.husbandry.tadpole_in_a_bucket.description",
            icon: "minecraft:tadpole_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/tame_an_animal",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["tamed_animal"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.tame_an_animal.title",
            description: "advancements.husbandry.tame_an_animal.description",
            icon: "minecraft:lead",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/wax_on",
        parent: Some("minecraft:husbandry/safely_harvest_honey"),
        requirements: &[&["wax_on"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.wax_on.title",
            description: "advancements.husbandry.wax_on.description",
            icon: "minecraft:honeycomb",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/whole_pack",
        parent: Some("minecraft:husbandry/tame_an_animal"),
        requirements: &[&["minecraft:ashen"], &["minecraft:black"], &["minecraft:chestnut"], &["minecraft:pale"], &["minecraft:rusty"], &["minecraft:snowy"], &["minecraft:spotted"], &["minecraft:striped"], &["minecraft:woods"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.whole_pack.title",
            description: "advancements.husbandry.whole_pack.description",
            icon: "minecraft:bone",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/distract_piglin",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["distract_piglin", "distract_piglin_directly"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.distract_piglin.title",
            description: "advancements.nether.distract_piglin.description",
            icon: "minecraft:gold_ingot",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/fast_travel",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["travelled"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.fast_travel.title",
            description: "advancements.nether.fast_travel.description",
            icon: "minecraft:map",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/find_bastion",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["bastion"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.find_bastion.title",
            description: "advancements.nether.find_bastion.description",
            icon: "minecraft:polished_blackstone_bricks",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/find_fortress",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["fortress"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.find_fortress.title",
            description: "advancements.nether.find_fortress.description",
            icon: "minecraft:nether_bricks",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/get_wither_skull",
        parent: Some("minecraft:nether/find_fortress"),
        requirements: &[&["wither_skull"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.get_wither_skull.title",
            description: "advancements.nether.get_wither_skull.description",
            icon: "minecraft:wither_skeleton_skull",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/loot_bastion",
        parent: Some("minecraft:nether/find_bastion"),
        requirements: &[&["loot_bastion_other", "loot_bastion_treasure", "loot_bastion_hoglin_stable", "loot_bastion_bridge"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.loot_bastion.title",
            description: "advancements.nether.loot_bastion.description",
            icon: "minecraft:chest",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/obtain_ancient_debris",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["ancient_debris"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.obtain_ancient_debris.title",
            description: "advancements.nether.obtain_ancient_debris.description",
            icon: "minecraft:ancient_debris",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/obtain_blaze_rod",
        parent: Some("minecraft:nether/find_fortress"),
        requirements: &[&["blaze_rod"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.obtain_blaze_rod.title",
            description: "advancements.nether.obtain_blaze_rod.description",
            icon: "minecraft:blaze_rod",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/obtain_crying_obsidian",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["crying_obsidian"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.obtain_crying_obsidian.title",
            description: "advancements.nether.obtain_crying_obsidian.description",
            icon: "minecraft:crying_obsidian",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/return_to_sender",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["killed_ghast"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.return_to_sender.title",
            description: "advancements.nether.return_to_sender.description",
            icon: "minecraft:fire_charge",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/ride_strider",
        parent: Some("minecraft:nether/root"),
        requirements: &[&["used_warped_fungus_on_a_stick"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.ride_strider.title",
            description: "advancements.nether.ride_strider.description",
            icon: "minecraft:warped_fungus_on_a_stick",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/ride_strider_in_overworld_lava",
        parent: Some("minecraft:nether/ride_strider"),
        requirements: &[&["ride_entity_distance"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.ride_strider_in_overworld_lava.title",
            description: "advancements.nether.ride_strider_in_overworld_lava.description",
            icon: "minecraft:warped_fungus_on_a_stick",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/summon_wither",
        parent: Some("minecraft:nether/get_wither_skull"),
        requirements: &[&["summoned"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.summon_wither.title",
            description: "advancements.nether.summon_wither.description",
            icon: "minecraft:nether_star",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/uneasy_alliance",
        parent: Some("minecraft:nether/return_to_sender"),
        requirements: &[&["killed_ghast"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.uneasy_alliance.title",
            description: "advancements.nether.uneasy_alliance.description",
            icon: "minecraft:ghast_tear",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/use_lodestone",
        parent: Some("minecraft:nether/obtain_ancient_debris"),
        requirements: &[&["use_lodestone"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.use_lodestone.title",
            description: "advancements.nether.use_lodestone.description",
            icon: "minecraft:lodestone",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/adventuring_time",
        parent: Some("minecraft:adventure/sleep_in_bed"),
        requirements: &[&["minecraft:mushroom_fields"], &["minecraft:deep_frozen_ocean"], &["minecraft:frozen_ocean"], &["minecraft:deep_cold_ocean"], &["minecraft:cold_ocean"], &["minecraft:deep_ocean"], &["minecraft:ocean"], &["minecraft:deep_lukewarm_ocean"], &["minecraft:lukewarm_ocean"], &["minecraft:warm_ocean"], &["minecraft:stony_shore"], &["minecraft:swamp"], &["minecraft:mangrove_swamp"], &["minecraft:snowy_slopes"], &["minecraft:snowy_plains"], &["minecraft:snowy_beach"], &["minecraft:windswept_gravelly_hills"], &["minecraft:grove"], &["minecraft:windswept_hills"], &["minecraft:snowy_taiga"], &["minecraft:windswept_forest"], &["minecraft:taiga"], &["minecraft:plains"], &["minecraft:meadow"], &["minecraft:beach"], &["minecraft:forest"], &["minecraft:old_growth_spruce_taiga"], &["minecraft:flower_forest"], &["minecraft:birch_forest"], &["minecraft:dark_forest"], &["minecraft:savanna_plateau"], &["minecraft:savanna"], &["minecraft:jungle"], &["minecraft:badlands"], &["minecraft:desert"], &["minecraft:wooded_badlands"], &["minecraft:jagged_peaks"], &["minecraft:stony_peaks"], &["minecraft:frozen_river"], &["minecraft:river"], &["minecraft:ice_spikes"], &["minecraft:old_growth_pine_taiga"], &["minecraft:sunflower_plains"], &["minecraft:old_growth_birch_forest"], &["minecraft:sparse_jungle"], &["minecraft:bamboo_jungle"], &["minecraft:eroded_badlands"], &["minecraft:windswept_savanna"], &["minecraft:cherry_grove"], &["minecraft:frozen_peaks"], &["minecraft:dripstone_caves"], &["minecraft:lush_caves"], &["minecraft:deep_dark"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.adventuring_time.title",
            description: "advancements.adventure.adventuring_time.description",
            icon: "minecraft:diamond_boots",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(500)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/avoid_vibration",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["avoid_vibration"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.avoid_vibration.title",
            description: "advancements.adventure.avoid_vibration.description",
            icon: "minecraft:sculk_sensor",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/brush_armadillo",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["brush_armadillo"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.brush_armadillo.title",
            description: "advancements.adventure.brush_armadillo.description",
            icon: "minecraft:armadillo_scute",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/craft_decorated_pot_using_only_sherds",
        parent: Some("minecraft:adventure/salvage_sherd"),
        requirements: &[&["pot_crafted_using_only_sherds"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.craft_decorated_pot_using_only_sherds.title",
            description: "advancements.adventure.craft_decorated_pot_using_only_sherds.description",
            icon: "minecraft:decorated_pot",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/crafters_crafting_crafters",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["crafter_crafted_crafter"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.crafters_crafting_crafters.title",
            description: "advancements.adventure.crafters_crafting_crafters.description",
            icon: "minecraft:crafter",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/fall_from_world_height",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["fall_from_world_height"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.fall_from_world_height.title",
            description: "advancements.adventure.fall_from_world_height.description",
            icon: "minecraft:water_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/hero_of_the_village",
        parent: Some("minecraft:adventure/voluntary_exile"),
        requirements: &[&["hero_of_the_village"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.hero_of_the_village.title",
            description: "advancements.adventure.hero_of_the_village.description",
            icon: "minecraft:white_banner",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/honey_block_slide",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["honey_block_slide"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.honey_block_slide.title",
            description: "advancements.adventure.honey_block_slide.description",
            icon: "minecraft:honey_block",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/kill_a_mob",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["minecraft:blaze", "minecraft:bogged", "minecraft:breeze", "minecraft:cave_spider", "minecraft:creeper", "minecraft:drowned", "minecraft:elder_guardian", "minecraft:ender_dragon", "minecraft:enderman", "minecraft:endermite", "minecraft:evoker", "minecraft:ghast", "minecraft:guardian", "minecraft:hoglin", "minecraft:husk", "minecraft:magma_cube", "minecraft:phantom", "minecraft:piglin", "minecraft:piglin_brute", "minecraft:pillager", "minecraft:ravager", "minecraft:shulker", "minecraft:silverfish", "minecraft:skeleton", "minecraft:slime", "minecraft:spider", "minecraft:stray", "minecraft:vex", "minecraft:vindicator", "minecraft:witch", "minecraft:wither_skeleton", "minecraft:wither", "minecraft:zoglin", "minecraft:zombie_villager", "minecraft:zombie", "minecraft:zombified_piglin"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.kill_a_mob.title",
            description: "advancements.adventure.kill_a_mob.description",
            icon: "minecraft:iron_sword",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/kill_all_mobs",
        parent: Some("minecraft:adventure/kill_a_mob"),
        requirements: &[&["minecraft:blaze"], &["minecraft:bogged"], &["minecraft:breeze"], &["minecraft:cave_spider"], &["minecraft:creeper"], &["minecraft:drowned"], &["minecraft:elder_guardian"], &["minecraft:ender_dragon"], &["minecraft:enderman"], &["minecraft:endermite"], &["minecraft:evoker"], &["minecraft:ghast"], &["minecraft:guardian"], &["minecraft:hoglin"], &["minecraft:husk"], &["minecraft:magma_cube"], &["minecraft:phantom"], &["minecraft:piglin"], &["minecraft:piglin_brute"], &["minecraft:pillager"], &["minecraft:ravager"], &["minecraft:shulker"], &["minecraft:silverfish"], &["minecraft:skeleton"], &["minecraft:slime"], &["minecraft:spider"], &["minecraft:stray"], &["minecraft:vex"], &["minecraft:vindicator"], &["minecraft:witch"], &["minecraft:wither_skeleton"], &["minecraft:wither"], &["minecraft:zoglin"], &["minecraft:zombie_villager"], &["minecraft:zombie"], &["minecraft:zombified_piglin"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.kill_all_mobs.title",
            description: "advancements.adventure.kill_all_mobs.description",
            icon: "minecraft:diamond_sword",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/kill_mob_near_sculk_catalyst",
        parent: Some("minecraft:adventure/kill_a_mob"),
        requirements: &[&["kill_mob_near_sculk_catalyst"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.kill_mob_near_sculk_catalyst.title",
            description: "advancements.adventure.kill_mob_near_sculk_catalyst.description",
            icon: "minecraft:sculk_catalyst",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/lightning_rod_with_villager_no_fire",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["lightning_rod_with_villager_no_fire"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.lightning_rod_with_villager_no_fire.title",
            description: "advancements.adventure.lightning_rod_with_villager_no_fire.description",
            icon: "minecraft:lightning_rod",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/minecraft_trials_edition",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["minecraft_trials_edition"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.minecraft_trials_edition.title",
            description: "advancements.adventure.minecraft_trials_edition.description",
            icon: "minecraft:chiseled_tuff",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/ol_betsy",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["shot_crossbow"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.ol_betsy.title",
            description: "advancements.adventure.ol_betsy.description",
            icon: "minecraft:crossbow",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/overoverkill",
        parent: Some("minecraft:adventure/minecraft_trials_edition"),
        requirements: &[&["overoverkill"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.overoverkill.title",
            description: "advancements.adventure.overoverkill.description",
            icon: "minecraft:mace",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/play_jukebox_in_meadows",
        parent: Some("minecraft:adventure/sleep_in_bed"),
        requirements: &[&["play_jukebox_in_meadows"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.play_jukebox_in_meadows.title",
            description: "advancements.adventure.play_jukebox_in_meadows.description",
            icon: "minecraft:jukebox",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/read_power_of_chiseled_bookshelf",
        parent: Some("minecraft:adventure/root"),
        requirements: &[&["chiseled_bookshelf", "comparator"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.read_power_from_chiseled_bookshelf.title",
            description: "advancements.adventure.read_power_from_chiseled_bookshelf.description",
            icon: "minecraft:chiseled_bookshelf",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/shoot_arrow",
        parent: Some("minecraft:adventure/kill_a_mob"),
        requirements: &[&["shot_arrow"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.shoot_arrow.title",
            description: "advancements.adventure.shoot_arrow.description",
            icon: "minecraft:bow",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/sniper_duel",
        parent: Some("minecraft:adventure/shoot_arrow"),
        requirements: &[&["killed_skeleton"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.sniper_duel.title",
            description: "advancements.adventure.sniper_duel.description",
            icon: "minecraft:arrow",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/spyglass_at_ghast",
        parent: Some("minecraft:adventure/spyglass_at_parrot"),
        requirements: &[&["spyglass_at_ghast"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.spyglass_at_ghast.title",
            description: "advancements.adventure.spyglass_at_ghast.description",
            icon: "minecraft:spyglass",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/summon_iron_golem",
        parent: Some("minecraft:adventure/trade"),
        requirements: &[&["summoned_golem"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.summon_iron_golem.title",
            description: "advancements.adventure.summon_iron_golem.description",
            icon: "minecraft:carved_pumpkin",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/throw_trident",
        parent: Some("minecraft:adventure/kill_a_mob"),
        requirements: &[&["shot_trident"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.throw_trident.title",
            description: "advancements.adventure.throw_trident.description",
            icon: "minecraft:trident",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/totem_of_undying",
        parent: Some("minecraft:adventure/kill_a_mob"),
        requirements: &[&["used_totem"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.totem_of_undying.title",
            description: "advancements.adventure.totem_of_undying.description",
            icon: "minecraft:totem_of_undying",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/trim_with_all_exclusive_armor_patterns",
        parent: Some("minecraft:adventure/trim_with_any_armor_pattern"),
        requirements: &[&["armor_trimmed_minecraft:rib_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:silence_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:snout_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:spire_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:tide_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:vex_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:ward_armor_trim_smithing_template_smithing_trim"], &["armor_trimmed_minecraft:wayfinder_armor_trim_smithing_template_smithing_trim"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.trim_with_all_exclusive_armor_patterns.title",
            description:
                "advancements.adventure.trim_with_all_exclusive_armor_patterns.description",
            icon: "minecraft:silence_armor_trim_smithing_template",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(150)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/two_birds_one_arrow",
        parent: Some("minecraft:adventure/ol_betsy"),
        requirements: &[&["two_birds"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.two_birds_one_arrow.title",
            description: "advancements.adventure.two_birds_one_arrow.description",
            icon: "minecraft:crossbow",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(65)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/under_lock_and_key",
        parent: Some("minecraft:adventure/minecraft_trials_edition"),
        requirements: &[&["under_lock_and_key"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.under_lock_and_key.title",
            description: "advancements.adventure.under_lock_and_key.description",
            icon: "minecraft:trial_key",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/very_very_frightening",
        parent: Some("minecraft:adventure/throw_trident"),
        requirements: &[&["struck_villager"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.very_very_frightening.title",
            description: "advancements.adventure.very_very_frightening.description",
            icon: "minecraft:trident",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/who_needs_rockets",
        parent: Some("minecraft:adventure/minecraft_trials_edition"),
        requirements: &[&["who_needs_rockets"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.who_needs_rockets.title",
            description: "advancements.adventure.who_needs_rockets.description",
            icon: "minecraft:wind_charge",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/whos_the_pillager_now",
        parent: Some("minecraft:adventure/ol_betsy"),
        requirements: &[&["kill_pillager"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.whos_the_pillager_now.title",
            description: "advancements.adventure.whos_the_pillager_now.description",
            icon: "minecraft:crossbow",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:end/elytra",
        parent: Some("minecraft:end/find_end_city"),
        requirements: &[&["elytra"]],
        display: Some(AdvancementDisplay {
            title: "advancements.end.elytra.title",
            description: "advancements.end.elytra.description",
            icon: "minecraft:elytra",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/allay_deliver_item_to_player",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["allay_deliver_item_to_player"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.allay_deliver_item_to_player.title",
            description: "advancements.husbandry.allay_deliver_item_to_player.description",
            icon: "minecraft:cookie",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/breed_an_animal",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["bred"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.breed_an_animal.title",
            description: "advancements.husbandry.breed_an_animal.description",
            icon: "minecraft:wheat",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/complete_catalogue",
        parent: Some("minecraft:husbandry/tame_an_animal"),
        requirements: &[&["minecraft:all_black"], &["minecraft:black"], &["minecraft:british_shorthair"], &["minecraft:calico"], &["minecraft:jellie"], &["minecraft:persian"], &["minecraft:ragdoll"], &["minecraft:red"], &["minecraft:siamese"], &["minecraft:tabby"], &["minecraft:white"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.complete_catalogue.title",
            description: "advancements.husbandry.complete_catalogue.description",
            icon: "minecraft:cod",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/fishy_business",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["cod", "tropical_fish", "pufferfish", "salmon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.fishy_business.title",
            description: "advancements.husbandry.fishy_business.description",
            icon: "minecraft:fishing_rod",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/leash_all_frog_variants",
        parent: Some("minecraft:husbandry/tadpole_in_a_bucket"),
        requirements: &[&["minecraft:temperate"], &["minecraft:warm"], &["minecraft:cold"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.leash_all_frog_variants.title",
            description: "advancements.husbandry.leash_all_frog_variants.description",
            icon: "minecraft:lead",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/make_a_sign_glow",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["make_a_sign_glow"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.make_a_sign_glow.title",
            description: "advancements.husbandry.make_a_sign_glow.description",
            icon: "minecraft:glow_ink_sac",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/obtain_sniffer_egg",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["obtain_sniffer_egg"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.obtain_sniffer_egg.title",
            description: "advancements.husbandry.obtain_sniffer_egg.description",
            icon: "minecraft:sniffer_egg",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/plant_seed",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["wheat", "pumpkin_stem", "melon_stem", "beetroots", "nether_wart", "torchflower", "pitcher_pod"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.plant_seed.title",
            description: "advancements.husbandry.plant_seed.description",
            icon: "minecraft:wheat",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/remove_wolf_armor",
        parent: Some("minecraft:husbandry/tame_an_animal"),
        requirements: &[&["remove_wolf_armor"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.remove_wolf_armor.title",
            description: "advancements.husbandry.remove_wolf_armor.description",
            icon: "minecraft:shears",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/repair_wolf_armor",
        parent: Some("minecraft:husbandry/tame_an_animal"),
        requirements: &[&["repair_wolf_armor"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.repair_wolf_armor.title",
            description: "advancements.husbandry.repair_wolf_armor.description",
            icon: "minecraft:wolf_armor",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/ride_a_boat_with_a_goat",
        parent: Some("minecraft:husbandry/root"),
        requirements: &[&["ride_a_boat_with_a_goat"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.ride_a_boat_with_a_goat.title",
            description: "advancements.husbandry.ride_a_boat_with_a_goat.description",
            icon: "minecraft:oak_boat",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/tactical_fishing",
        parent: Some("minecraft:husbandry/fishy_business"),
        requirements: &[&["cod_bucket", "tropical_fish_bucket", "pufferfish_bucket", "salmon_bucket"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.tactical_fishing.title",
            description: "advancements.husbandry.tactical_fishing.description",
            icon: "minecraft:pufferfish_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/wax_off",
        parent: Some("minecraft:husbandry/wax_on"),
        requirements: &[&["wax_off"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.wax_off.title",
            description: "advancements.husbandry.wax_off.description",
            icon: "minecraft:stone_axe",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/brew_potion",
        parent: Some("minecraft:nether/obtain_blaze_rod"),
        requirements: &[&["potion"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.brew_potion.title",
            description: "advancements.nether.brew_potion.description",
            icon: "minecraft:potion",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/charge_respawn_anchor",
        parent: Some("minecraft:nether/obtain_crying_obsidian"),
        requirements: &[&["charge_respawn_anchor"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.charge_respawn_anchor.title",
            description: "advancements.nether.charge_respawn_anchor.description",
            icon: "minecraft:respawn_anchor",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/create_beacon",
        parent: Some("minecraft:nether/summon_wither"),
        requirements: &[&["beacon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.create_beacon.title",
            description: "advancements.nether.create_beacon.description",
            icon: "minecraft:beacon",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/create_full_beacon",
        parent: Some("minecraft:nether/create_beacon"),
        requirements: &[&["beacon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.create_full_beacon.title",
            description: "advancements.nether.create_full_beacon.description",
            icon: "minecraft:beacon",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/explore_nether",
        parent: Some("minecraft:nether/ride_strider"),
        requirements: &[&["minecraft:nether_wastes"], &["minecraft:soul_sand_valley"], &["minecraft:crimson_forest"], &["minecraft:warped_forest"], &["minecraft:basalt_deltas"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.explore_nether.title",
            description: "advancements.nether.explore_nether.description",
            icon: "minecraft:netherite_boots",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(500)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/netherite_armor",
        parent: Some("minecraft:nether/obtain_ancient_debris"),
        requirements: &[&["netherite_armor"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.netherite_armor.title",
            description: "advancements.nether.netherite_armor.description",
            icon: "minecraft:netherite_chestplate",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/arbalistic",
        parent: Some("minecraft:adventure/ol_betsy"),
        requirements: &[&["arbalistic"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.arbalistic.title",
            description: "advancements.adventure.arbalistic.description",
            icon: "minecraft:crossbow",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: Some(AdvancementRewardSpec::experience(85)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/blowback",
        parent: Some("minecraft:adventure/minecraft_trials_edition"),
        requirements: &[&["blowback"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.blowback.title",
            description: "advancements.adventure.blowback.description",
            icon: "minecraft:wind_charge",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(40)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/bullseye",
        parent: Some("minecraft:adventure/shoot_arrow"),
        requirements: &[&["bullseye"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.bullseye.title",
            description: "advancements.adventure.bullseye.description",
            icon: "minecraft:target",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(50)),
    },
    AdvancementDefinition {
        id: "minecraft:adventure/lighten_up",
        parent: Some("minecraft:adventure/minecraft_trials_edition"),
        requirements: &[&["lighten_up"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.lighten_up.title",
            description: "advancements.adventure.lighten_up.description",
            icon: "minecraft:copper_bulb",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/revaulting",
        parent: Some("minecraft:adventure/under_lock_and_key"),
        requirements: &[&["revaulting"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.revaulting.title",
            description: "advancements.adventure.revaulting.description",
            icon: "minecraft:ominous_trial_key",
            frame: AdvancementFrame::Goal,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:adventure/spyglass_at_dragon",
        parent: Some("minecraft:adventure/spyglass_at_ghast"),
        requirements: &[&["spyglass_at_dragon"]],
        display: Some(AdvancementDisplay {
            title: "advancements.adventure.spyglass_at_dragon.title",
            description: "advancements.adventure.spyglass_at_dragon.description",
            icon: "minecraft:spyglass",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/allay_deliver_cake_to_note_block",
        parent: Some("minecraft:husbandry/allay_deliver_item_to_player"),
        requirements: &[&["allay_deliver_cake_to_note_block"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.allay_deliver_cake_to_note_block.title",
            description: "advancements.husbandry.allay_deliver_cake_to_note_block.description",
            icon: "minecraft:note_block",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/axolotl_in_a_bucket",
        parent: Some("minecraft:husbandry/tactical_fishing"),
        requirements: &[&["axolotl_bucket"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.axolotl_in_a_bucket.title",
            description: "advancements.husbandry.axolotl_in_a_bucket.description",
            icon: "minecraft:axolotl_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/balanced_diet",
        parent: Some("minecraft:husbandry/plant_seed"),
        requirements: &[&["apple"], &["mushroom_stew"], &["bread"], &["porkchop"], &["cooked_porkchop"], &["golden_apple"], &["enchanted_golden_apple"], &["cod"], &["salmon"], &["tropical_fish"], &["pufferfish"], &["cooked_cod"], &["cooked_salmon"], &["cookie"], &["melon_slice"], &["beef"], &["cooked_beef"], &["chicken"], &["cooked_chicken"], &["rotten_flesh"], &["spider_eye"], &["carrot"], &["potato"], &["baked_potato"], &["poisonous_potato"], &["golden_carrot"], &["pumpkin_pie"], &["rabbit"], &["cooked_rabbit"], &["rabbit_stew"], &["mutton"], &["cooked_mutton"], &["chorus_fruit"], &["beetroot"], &["beetroot_soup"], &["dried_kelp"], &["suspicious_stew"], &["sweet_berries"], &["honey_bottle"], &["glow_berries"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.balanced_diet.title",
            description: "advancements.husbandry.balanced_diet.description",
            icon: "minecraft:apple",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/bred_all_animals",
        parent: Some("minecraft:husbandry/breed_an_animal"),
        requirements: &[&["minecraft:horse"], &["minecraft:donkey"], &["minecraft:mule"], &["minecraft:sheep"], &["minecraft:cow"], &["minecraft:mooshroom"], &["minecraft:pig"], &["minecraft:chicken"], &["minecraft:wolf"], &["minecraft:ocelot"], &["minecraft:rabbit"], &["minecraft:llama"], &["minecraft:cat"], &["minecraft:panda"], &["minecraft:fox"], &["minecraft:bee"], &["minecraft:hoglin"], &["minecraft:strider"], &["minecraft:goat"], &["minecraft:axolotl"], &["minecraft:camel"], &["minecraft:armadillo"], &["minecraft:turtle"], &["minecraft:frog"], &["minecraft:sniffer"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.breed_all_animals.title",
            description: "advancements.husbandry.breed_all_animals.description",
            icon: "minecraft:golden_carrot",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/feed_snifflet",
        parent: Some("minecraft:husbandry/obtain_sniffer_egg"),
        requirements: &[&["feed_snifflet"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.feed_snifflet.title",
            description: "advancements.husbandry.feed_snifflet.description",
            icon: "minecraft:torchflower_seeds",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/froglights",
        parent: Some("minecraft:husbandry/leash_all_frog_variants"),
        requirements: &[&["froglights"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.froglights.title",
            description: "advancements.husbandry.froglights.description",
            icon: "minecraft:verdant_froglight",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/kill_axolotl_target",
        parent: Some("minecraft:husbandry/axolotl_in_a_bucket"),
        requirements: &[&["kill_axolotl_target"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.kill_axolotl_target.title",
            description: "advancements.husbandry.kill_axolotl_target.description",
            icon: "minecraft:tropical_fish_bucket",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/obtain_netherite_hoe",
        parent: Some("minecraft:husbandry/plant_seed"),
        requirements: &[&["netherite_hoe"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.netherite_hoe.title",
            description: "advancements.husbandry.netherite_hoe.description",
            icon: "minecraft:netherite_hoe",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:husbandry/plant_any_sniffer_seed",
        parent: Some("minecraft:husbandry/feed_snifflet"),
        requirements: &[&["torchflower", "pitcher_pod"]],
        display: Some(AdvancementDisplay {
            title: "advancements.husbandry.plant_any_sniffer_seed.title",
            description: "advancements.husbandry.plant_any_sniffer_seed.description",
            icon: "minecraft:pitcher_pod",
            frame: AdvancementFrame::Task,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: None,
    },
    AdvancementDefinition {
        id: "minecraft:nether/all_potions",
        parent: Some("minecraft:nether/brew_potion"),
        requirements: &[&["all_effects"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.all_potions.title",
            description: "advancements.nether.all_potions.description",
            icon: "minecraft:milk_bucket",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: false,
        }),
        rewards: Some(AdvancementRewardSpec::experience(100)),
    },
    AdvancementDefinition {
        id: "minecraft:nether/all_effects",
        parent: Some("minecraft:nether/all_potions"),
        requirements: &[&["all_effects"]],
        display: Some(AdvancementDisplay {
            title: "advancements.nether.all_effects.title",
            description: "advancements.nether.all_effects.description",
            icon: "minecraft:bucket",
            frame: AdvancementFrame::Challenge,
            background: None,
            show_toast: true,
            hidden: true,
        }),
        rewards: Some(AdvancementRewardSpec::experience(1000)),
    },
];

type AdvancementCriteriaProgress = std::collections::BTreeMap<&'static str, i64>;
type PlayerAdvancementProgress = HashMap<&'static str, AdvancementCriteriaProgress>;

struct AdvancementTracker {
    // Definitions are the whole built-in advancement tree, ordered parent
    // before child. Every entry is live: the join-time delta ships all of them,
    // and `/advancement` resolves them all.
    definitions: &'static [AdvancementDefinition],
    progress: HashMap<String, PlayerAdvancementProgress>,
    sent_progress: HashMap<String, PlayerAdvancementProgress>,
    sent_visible: HashMap<String, std::collections::HashSet<&'static str>>,
}

impl Default for AdvancementTracker {
    /// The built-in `data/minecraft/advancement` tree is the base layer vanilla
    /// itself mounts, so it is the definition set every tracker starts from —
    /// all 122 gameplay advancements (16 story + 24 nether + 9 end + 44
    /// adventure + 29 husbandry). A world that mounts extra datapack
    /// advancements loads them through `commands_core`'s datapack map; the
    /// built-in table stays the fallback the unit tests and a bare server use.
    fn default() -> Self {
        Self {
            definitions: CORE_ADVANCEMENTS,
            progress: HashMap::new(),
            sent_progress: HashMap::new(),
            sent_visible: HashMap::new(),
        }
    }
}

impl AdvancementTracker {
    fn definition(&self, id: &str) -> Option<&'static AdvancementDefinition> {
        self.definitions
            .iter()
            .find(|definition| definition.id == id)
    }

    fn grant_criterion(&mut self, player: &str, id: &str, criterion: &str, time_ms: i64) -> bool {
        let Some(definition) = self.definition(id) else {
            return false;
        };
        let Some(&name) = definition
            .requirements
            .iter()
            .copied()
            .flatten()
            .find(|&&name| name == criterion)
        else {
            return false;
        };
        let criteria = self
            .progress
            .entry(player.to_owned())
            .or_default()
            .entry(definition.id)
            .or_default();
        if let std::collections::btree_map::Entry::Vacant(entry) = criteria.entry(name) {
            entry.insert(time_ms);
            return true;
        }
        false
    }

    fn revoke_criterion(&mut self, player: &str, id: &str, criterion: &str) -> bool {
        let Some(progress) = self.progress.get_mut(player) else {
            return false;
        };
        let Some(criteria) = progress.get_mut(id) else {
            return false;
        };
        let revoked = criteria.remove(criterion).is_some();
        if criteria.is_empty() {
            progress.remove(id);
        }
        if progress.is_empty() {
            self.progress.remove(player);
        }
        revoked
    }

    fn revoke_matching(
        &mut self,
        player: &str,
        mut matches: impl FnMut(&Self, &str) -> bool,
    ) -> usize {
        let Some(progress) = self.progress.get(player) else {
            return 0;
        };
        let ids: Vec<_> = progress
            .keys()
            .copied()
            .filter(|id| matches(self, id))
            .collect();
        let Some(progress) = self.progress.get_mut(player) else {
            return 0;
        };
        let revoked = ids
            .into_iter()
            .filter_map(|id| progress.remove(id))
            .map(|criteria| criteria.len())
            .sum();
        if progress.is_empty() {
            self.progress.remove(player);
        }
        revoked
    }

    fn grant_only(&mut self, player: &str, id: &str, time_ms: i64) -> usize {
        self.definition(id).map_or(0, |definition| {
            self.grant_definition(player, definition, time_ms)
        })
    }

    fn grant_from(&mut self, player: &str, id: &str, time_ms: i64) -> usize {
        let mut granted = 0;
        for definition in self.definitions {
            if self.has_ancestor(definition.id, id) {
                granted += self.grant_definition(player, definition, time_ms);
            }
        }
        granted
    }

    fn grant_through(&mut self, player: &str, id: &str, time_ms: i64) -> usize {
        let mut granted = self.grant_from(player, id, time_ms);
        granted += self.grant_parents(player, id, time_ms);
        granted
    }

    fn grant_until(&mut self, player: &str, id: &str, time_ms: i64) -> usize {
        let Some(definition) = self.definition(id) else {
            return 0;
        };
        let mut granted = self.grant_parents(player, id, time_ms);
        granted += self.grant_definition(player, definition, time_ms);
        granted
    }

    fn grant_parents(&mut self, player: &str, id: &str, time_ms: i64) -> usize {
        let mut granted = 0;
        let mut parent = self.definition(id).and_then(|definition| definition.parent);
        while let Some(definition) = parent.and_then(|id| self.definition(id)) {
            granted += self.grant_definition(player, definition, time_ms);
            parent = definition.parent;
        }
        granted
    }

    fn grant_everything(&mut self, player: &str, time_ms: i64) -> usize {
        self.definitions
            .iter()
            .map(|definition| self.grant_definition(player, definition, time_ms))
            .sum()
    }

    /// Every requirement group satisfied by the recorded criteria — the
    /// completion test rewards key on, without the parent-visibility walk of
    /// `completed`.
    fn criteria_complete(&self, player: &str, definition: &AdvancementDefinition) -> bool {
        self.progress
            .get(player)
            .and_then(|progress| progress.get(definition.id))
            .is_some_and(|criteria| {
                definition
                    .requirements
                    .iter()
                    .all(|group| group.iter().any(|name| criteria.contains_key(name)))
            })
    }

    fn grant_definition(
        &mut self,
        player: &str,
        definition: &AdvancementDefinition,
        time_ms: i64,
    ) -> usize {
        let was_complete = self.criteria_complete(player, definition);
        let granted = definition
            .requirements
            .iter()
            .copied()
            .flatten()
            .filter(|name| self.grant_criterion(player, definition.id, name, time_ms))
            .count();
        // `Advancement.performRewards`: the false->true completion edge is the
        // one moment the rewards execute, for command and event grants alike.
        if definition.pays_on_completion(was_complete, self.criteria_complete(player, definition)) {
            live_grant_advancement_rewards(player, definition.id);
        }
        granted
    }

    /// Grant one criterion and pay the definition's rewards when that grant is
    /// the false->true completion edge. `/advancement grant <target> only <id>
    /// <criterion>` takes this path, and vanilla pays the same rewards there as
    /// on a whole-definition grant; a criterion added to an already completed
    /// definition changes progress without paying twice.
    fn grant_criterion_completing(
        &mut self,
        player: &str,
        id: &str,
        criterion: &str,
        time_ms: i64,
    ) -> bool {
        let Some(definition) = self.definition(id) else {
            return false;
        };
        let was_complete = self.criteria_complete(player, definition);
        let granted = self.grant_criterion(player, id, criterion, time_ms);
        if definition.pays_on_completion(was_complete, self.criteria_complete(player, definition)) {
            live_grant_advancement_rewards(player, definition.id);
        }
        granted
    }

    fn has_ancestor(&self, mut id: &str, ancestor: &str) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            let Some(parent) = self.definition(id).and_then(|definition| definition.parent) else {
                return false;
            };
            id = parent;
        }
    }

    fn completed(&self, player: &str, id: &str) -> bool {
        let Some(progress) = self.progress.get(player) else {
            return false;
        };
        let Some(mut definition) = self.definition(id) else {
            return false;
        };
        loop {
            if !progress.get(definition.id).is_some_and(|criteria| {
                definition
                    .requirements
                    .iter()
                    .all(|group| group.iter().any(|name| criteria.contains_key(name)))
            }) {
                return false;
            }
            let Some(parent) = definition.parent else {
                return true;
            };
            let Some(parent_definition) = self.definition(parent) else {
                return false;
            };
            definition = parent_definition;
        }
    }

    // Send reset on join or after a failed delivery. A revoked parent hides its descendants'
    // progress in the delta while retaining the criteria they already earned on the server.
    fn take_delta(&mut self, player: &str, reset: bool) -> Option<AdvancementDelta> {
        let mut delta = AdvancementDelta {
            reset,
            added: if reset {
                self.definitions.iter().collect()
            } else {
                Vec::new()
            },
            removed: Vec::new(),
            progress: Vec::new(),
        };
        let mut visible = PlayerAdvancementProgress::new();
        let before = if reset {
            None
        } else {
            self.sent_progress.get(player)
        };
        for definition in self.definitions {
            let current = self
                .progress
                .get(player)
                .and_then(|progress| progress.get(definition.id))
                .filter(|_| {
                    definition
                        .parent
                        .is_none_or(|parent| self.completed(player, parent))
                });
            let previous = before.and_then(|progress| progress.get(definition.id));
            if current != previous {
                delta
                    .progress
                    .push((definition, current.cloned().unwrap_or_default()));
            }
            if let Some(criteria) = current {
                visible.insert(definition.id, criteria.clone());
            }
        }
        if visible.is_empty() {
            self.sent_progress.remove(player);
        } else {
            self.sent_progress.insert(player.to_owned(), visible);
        }
        if reset {
            self.sent_visible.remove(player);
        } else if self.sent_visible.contains_key(player) {
            let now_defs = self.visible_definitions(player);
            let now_set: std::collections::HashSet<&'static str> =
                now_defs.iter().map(|d| d.id).collect();
            if let Some(prev_visible) = self.sent_visible.get(player) {
                for def in now_defs {
                    if !prev_visible.contains(def.id) {
                        delta.added.push(def);
                    }
                }
                for &id in prev_visible {
                    if !now_set.contains(id) {
                        delta.removed.push(id);
                    }
                }
            }
            self.sent_visible.insert(player.to_owned(), now_set);
        }
        (reset
            || !delta.added.is_empty()
            || !delta.removed.is_empty()
            || !delta.progress.is_empty())
        .then_some(delta)
    }

    /// `AdvancementVisibilityEvaluator` (`alq`) walks each root's tree — a node
    /// is visible when its own subtree contains a completed advancement, or
    /// when the SHOW rule sits within the top three stacked ancestor rules
    /// before any HIDE.
    fn visible_definitions(&self, player: &str) -> Vec<&'static AdvancementDefinition> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Rule {
            Show,
            Hide,
            Undecided,
        }
        fn rule_of(definition: &AdvancementDefinition, done: bool) -> Rule {
            match &definition.display {
                None => Rule::Hide,
                Some(display) => {
                    if done {
                        Rule::Show
                    } else if display.hidden {
                        Rule::Hide
                    } else {
                        Rule::Undecided
                    }
                }
            }
        }
        // `alq.a(Stack)`: the top three rules decide — SHOW wins, HIDE stops
        // the scan, UNDECIDED falls through; nothing decisive hides the node.
        fn stack_shows(stack: &[Rule]) -> bool {
            for rule in stack.iter().rev().take(3) {
                match rule {
                    Rule::Show => return true,
                    Rule::Hide => return false,
                    Rule::Undecided => {}
                }
            }
            false
        }
        fn eval(
            tracker: &AdvancementTracker,
            player: &str,
            children: &HashMap<&'static str, Vec<&'static AdvancementDefinition>>,
            id: &'static str,
            stack: &mut Vec<Rule>,
            adds: &mut Vec<&'static AdvancementDefinition>,
        ) -> bool {
            let Some(definition) = tracker.definition(id) else {
                return false;
            };
            let done = tracker.criteria_complete(player, definition);
            stack.push(rule_of(definition, done));
            let mut subtree_done = done;
            if let Some(kids) = children.get(id) {
                for child in kids {
                    subtree_done |= eval(tracker, player, children, child.id, stack, adds);
                }
            }
            let visible = subtree_done || stack_shows(stack);
            stack.pop();
            if visible {
                adds.push(definition);
            }
            subtree_done
        }
        let mut children: HashMap<&'static str, Vec<&'static AdvancementDefinition>> =
            HashMap::new();
        for definition in self.definitions {
            if let Some(parent) = definition.parent {
                children.entry(parent).or_default().push(definition);
            }
        }
        let mut stack = vec![Rule::Undecided; 3];
        let mut adds = Vec::new();
        for definition in self
            .definitions
            .iter()
            .filter(|definition| definition.parent.is_none())
        {
            eval(
                self,
                player,
                &children,
                definition.id,
                &mut stack,
                &mut adds,
            );
        }
        adds
    }

    /// Vanilla `PlayerAdvancements` first flush (`akz.b` -> `afz` with
    /// `isFirstPacket`): only visible definitions are added; progress rides for
    /// visible definitions that hold a record.
    fn join_advancement_packet(&mut self, player: &str) -> (i64, Vec<u8>) {
        let adds = self.visible_definitions(player);
        self.sent_visible
            .insert(player.to_owned(), adds.iter().map(|d| d.id).collect());
        let mut progress = Vec::new();
        for &definition in &adds {
            if let Some(criteria) = self
                .progress
                .get(player)
                .and_then(|rows| rows.get(definition.id))
                .filter(|criteria| !criteria.is_empty())
            {
                progress.push((definition, criteria.clone()));
            }
        }
        let packet = AdvancementDelta {
            reset: true,
            added: adds,
            removed: Vec::new(),
            progress,
        }
        .into_packet();
        // Seed `sent_progress` with what the first packet carried so the next
        // `take_delta` only reports real changes — the same bookkeeping a
        // reset `take_delta` performs.
        let mut visible = PlayerAdvancementProgress::new();
        for definition in self.definitions {
            let current = self
                .progress
                .get(player)
                .and_then(|progress| progress.get(definition.id))
                .filter(|_| {
                    definition
                        .parent
                        .is_none_or(|parent| self.completed(player, parent))
                });
            if let Some(criteria) = current {
                visible.insert(definition.id, criteria.clone());
            }
        }
        if visible.is_empty() {
            self.sent_progress.remove(player);
        } else {
            self.sent_progress.insert(player.to_owned(), visible);
        }
        packet
    }
}

fn resolve_command_advancement(
    tracker: &AdvancementTracker,
    id: &str,
) -> Result<&'static AdvancementDefinition, String> {
    let default_id = (!id.contains(':')).then(|| format!("minecraft:{id}"));
    tracker
        .definition(default_id.as_deref().unwrap_or(id))
        .ok_or_else(|| format!("Unknown advancement: {id}"))
}

fn execute_advancement_command(
    tracker: &mut AdvancementTracker,
    args: &[&str],
    now_ms: i64,
) -> Result<String, String> {
    let [action @ ("grant" | "revoke"), target, scope @ ..] = args else {
        return Err("Usage: /advancement grant|revoke <target> <scope>".into());
    };
    let grant = *action == "grant";
    let changed = match scope {
        ["everything"] if grant => tracker.grant_everything(target, now_ms),
        ["everything"] => tracker.revoke_matching(target, |_, _| true),
        ["only", id, criterion] => {
            let definition = resolve_command_advancement(tracker, id)?;
            if !definition
                .requirements
                .iter()
                .any(|group| group.contains(criterion))
            {
                return Err(format!(
                    "Unknown criterion {criterion} for {}",
                    definition.id
                ));
            }
            let changed = if grant {
                tracker.grant_criterion_completing(target, definition.id, criterion, now_ms)
            } else {
                tracker.revoke_criterion(target, definition.id, criterion)
            };
            usize::from(changed)
        }
        [mode @ ("only" | "from" | "through" | "until"), id] => {
            let id = resolve_command_advancement(tracker, id)?.id;
            if grant {
                match *mode {
                    "from" => tracker.grant_from(target, id, now_ms),
                    "through" => tracker.grant_through(target, id, now_ms),
                    "until" => tracker.grant_until(target, id, now_ms),
                    _ => tracker.grant_only(target, id, now_ms),
                }
            } else {
                tracker.revoke_matching(target, |tracker, candidate| match *mode {
                    "from" => tracker.has_ancestor(candidate, id),
                    "through" => {
                        tracker.has_ancestor(candidate, id) || tracker.has_ancestor(id, candidate)
                    }
                    "until" => tracker.has_ancestor(id, candidate),
                    _ => candidate == id,
                })
            }
        }
        _ => {
            return Err(
                "Usage: everything | only <id> [criterion] | from|through|until <id>".into(),
            )
        }
    };
    if changed == 0 {
        return Err(format!("No advancement criteria changed for {target}"));
    }
    let verb = if grant { "Granted" } else { "Revoked" };
    Ok(format!(
        "{verb} {changed} advancement criteria for {target}"
    ))
}

// Protocol 767 clientbound Update Advancements.
const UPDATE_ADVANCEMENTS_PACKET_ID: i64 = 0x74;

struct AdvancementDelta {
    reset: bool,
    added: Vec<&'static AdvancementDefinition>,
    removed: Vec<&'static str>,
    progress: Vec<(&'static AdvancementDefinition, AdvancementCriteriaProgress)>,
}

impl AdvancementDelta {
    fn into_packet(self) -> (i64, Vec<u8>) {
        let mut out = vec![u8::from(self.reset)];
        write_varint(&mut out, self.added.len() as i64);
        for definition in self.added {
            write_str(&mut out, definition.id);
            out.push(u8::from(definition.parent.is_some()));
            if let Some(parent) = definition.parent {
                write_str(&mut out, parent);
            }
            // Optional `DisplayInfo`; the built-in tree always carries one, so
            // the screen, its toasts and the tree layout get real data.
            out.push(u8::from(definition.display.is_some()));
            if let Some(display) = definition.display {
                display.write_network(&mut out);
            }
            write_varint(&mut out, definition.requirements.len() as i64);
            for group in definition.requirements {
                write_varint(&mut out, group.len() as i64);
                for criterion in *group {
                    write_str(&mut out, criterion);
                }
            }
            out.push(1); // Core definitions send telemetry in 1.21.1.
        }
        write_varint(&mut out, self.removed.len() as i64);
        for id in self.removed {
            write_str(&mut out, id);
        }
        write_varint(&mut out, self.progress.len() as i64);
        for (definition, earned) in self.progress {
            write_str(&mut out, definition.id);
            // The progress codec writes every criterion, with an optional Instant for each.
            let criteria: std::collections::BTreeSet<_> = definition
                .requirements
                .iter()
                .copied()
                .flatten()
                .copied()
                .collect();
            write_varint(&mut out, criteria.len() as i64);
            for criterion in criteria {
                write_str(&mut out, criterion);
                let time_ms = earned.get(criterion);
                out.push(u8::from(time_ms.is_some()));
                if let Some(time_ms) = time_ms {
                    out.extend_from_slice(&time_ms.to_be_bytes());
                }
            }
        }
        (UPDATE_ADVANCEMENTS_PACKET_ID, out)
    }
}

/// Vanilla `ObjectiveCriteria` (`eyj`): the writable `dummy`/`trigger` pair,
/// the six read-only player-stat counters, the `teamkill.<color>` /
/// `killedByTeam.<color>` families and the namespaced stat criteria (`avw`).
/// `Other` carries the canonical criterion name for every parameterized
/// family so nothing is silently rewritten to `dummy`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScoreboardCriteria {
    Dummy,
    Trigger,
    DeathCount,
    PlayerKillCount,
    TotalKillCount,
    Health,
    Food,
    Air,
    Armor,
    Xp,
    Level,
    /// `teamkill.<color>`, `killedByTeam.<color>` or `<ns>.<kind>:<stat>`.
    Other(String),
}

/// The nine vanilla stat registries that back namespaced objective criteria
/// (`minecraft.custom:…` through `minecraft.killed_by:…`), from `Stats`.
const STAT_CRITERIA_PREFIXES: [&str; 9] = [
    "minecraft.custom",
    "minecraft.mined",
    "minecraft.crafted",
    "minecraft.used",
    "minecraft.broken",
    "minecraft.picked_up",
    "minecraft.dropped",
    "minecraft.killed",
    "minecraft.killed_by",
];

/// Upper bound on a parameterized criterion name (`teamkill.<color>`,
/// `<ns>.<kind>:<stat>`); the fixed literals are all far shorter.
const SCOREBOARD_CRITERION_NAME_MAX: usize = 1024;

/// The stat half of a namespaced criterion is a vanilla stat id — the same
/// `[a-z0-9_./-]` alphabet resource-location paths use (the `:` was already
/// folded to `.` when the criterion name was minted).
fn stat_criterion_path_ok(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 256
        && path
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '/' | '-'))
}

impl ScoreboardCriteria {
    /// Vanilla `eyj.a(String)`: bare registry names, the two team-kill
    /// families over the 16 team colours, and `<stat-registry>:<stat>` names
    /// resolved against the vanilla stat registries. `minecraft:`-prefixed
    /// core names are not criteria — the namespaced lookup only resolves
    /// stat registries.
    fn parse(name: &str) -> Option<Self> {
        let core = match name {
            "dummy" => Self::Dummy,
            "trigger" => Self::Trigger,
            "deathCount" => Self::DeathCount,
            "playerKillCount" => Self::PlayerKillCount,
            "totalKillCount" => Self::TotalKillCount,
            "health" => Self::Health,
            "food" => Self::Food,
            "air" => Self::Air,
            "armor" => Self::Armor,
            "xp" => Self::Xp,
            "level" => Self::Level,
            _ => return Self::parse_parameterized(name),
        };
        Some(core)
    }

    fn parse_parameterized(name: &str) -> Option<Self> {
        if name.is_empty() || name.len() > SCOREBOARD_CRITERION_NAME_MAX {
            return None;
        }
        for prefix in ["teamkill.", "killedByTeam."] {
            if let Some(color) = name.strip_prefix(prefix) {
                // Vanilla iterates the 16 `ChatFormatting` colours — the same
                // names `TEAM_FORMATTING_NAMES` carries for team colours.
                return TEAM_FORMATTING_NAMES[..16]
                    .contains(&color)
                    .then(|| Self::Other(name.to_owned()));
            }
        }
        let (registry, stat) = name.split_once(':')?;
        if STAT_CRITERIA_PREFIXES.contains(&registry) && stat_criterion_path_ok(stat) {
            return Some(Self::Other(name.to_owned()));
        }
        None
    }

    /// The canonical criterion name — what `eyj.d()` returns and what
    /// scoreboard.dat stores.
    fn name(&self) -> &str {
        match self {
            Self::Dummy => "dummy",
            Self::Trigger => "trigger",
            Self::DeathCount => "deathCount",
            Self::PlayerKillCount => "playerKillCount",
            Self::TotalKillCount => "totalKillCount",
            Self::Health => "health",
            Self::Food => "food",
            Self::Air => "air",
            Self::Armor => "armor",
            Self::Xp => "xp",
            Self::Level => "level",
            Self::Other(name) => name,
        }
    }

    /// Vanilla `eyj.e()`: only the six player-stat read-outs refuse
    /// `/scoreboard players set`; every other criterion — including the
    /// team-kill and stat families (`avw` constructs through the writable
    /// `eyj(String)` path) — accepts writes.
    fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::Health | Self::Food | Self::Air | Self::Armor | Self::Xp | Self::Level
        )
    }

    /// The criterion's default render type (`eyj.f()`): `health` is the only
    /// HEARTS criterion; everything else is INTEGER.
    fn render_type(&self) -> ScoreboardRenderType {
        if matches!(self, Self::Health) {
            ScoreboardRenderType::Hearts
        } else {
            ScoreboardRenderType::Integer
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScoreboardRenderType {
    Integer,
    Hearts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScoreboardObjective {
    name: String,
    criteria: ScoreboardCriteria,
    display_name: String,
    render_type: ScoreboardRenderType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScoreboardDisplaySlot {
    // Declaration order is the protocol 767 display slot ID.
    List,
    Sidebar,
    BelowName,
    TeamBlack,
    TeamDarkBlue,
    TeamDarkGreen,
    TeamDarkAqua,
    TeamDarkRed,
    TeamDarkPurple,
    TeamGold,
    TeamGray,
    TeamDarkGray,
    TeamBlue,
    TeamGreen,
    TeamAqua,
    TeamRed,
    TeamLightPurple,
    TeamYellow,
    TeamWhite,
}

impl ScoreboardDisplaySlot {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "list" => Self::List,
            "sidebar" => Self::Sidebar,
            "below_name" => Self::BelowName,
            "sidebar.team.black" => Self::TeamBlack,
            "sidebar.team.dark_blue" => Self::TeamDarkBlue,
            "sidebar.team.dark_green" => Self::TeamDarkGreen,
            "sidebar.team.dark_aqua" => Self::TeamDarkAqua,
            "sidebar.team.dark_red" => Self::TeamDarkRed,
            "sidebar.team.dark_purple" => Self::TeamDarkPurple,
            "sidebar.team.gold" => Self::TeamGold,
            "sidebar.team.gray" => Self::TeamGray,
            "sidebar.team.dark_gray" => Self::TeamDarkGray,
            "sidebar.team.blue" => Self::TeamBlue,
            "sidebar.team.green" => Self::TeamGreen,
            "sidebar.team.aqua" => Self::TeamAqua,
            "sidebar.team.red" => Self::TeamRed,
            "sidebar.team.light_purple" => Self::TeamLightPurple,
            "sidebar.team.yellow" => Self::TeamYellow,
            "sidebar.team.white" => Self::TeamWhite,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScoreboardOperation {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Assign,
    Min,
    Max,
    Swap,
}

impl ScoreboardOperation {
    fn parse(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "+=" => Self::Add,
            "-=" => Self::Subtract,
            "*=" => Self::Multiply,
            "/=" => Self::Divide,
            "%=" => Self::Modulo,
            "=" => Self::Assign,
            "<" => Self::Min,
            ">" => Self::Max,
            "><" => Self::Swap,
            _ => return None,
        })
    }
}

/// Hard bound on score holders per objective — a command flood must not
/// grow the owner map without limit. Shared with the command precheck in
/// `commands_core` (`scoreboard_entry_available`).
const SCOREBOARD_ENTRY_LIMIT: usize = 4096;

/// Hard bound on a score-holder (owner) name length in bytes. Player
/// names cap at 16 and entity-UUID holders at 36; 64 leaves headroom for
/// modded selectors while capping wire-string retention per entry.
const SCOREBOARD_OWNER_NAME_MAX: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScoreboardError {
    DuplicateObjective,
    UnknownObjective,
    ReadOnlyObjective,
    NotTrigger,
    TriggerLocked,
    DivisionByZero,
    TooManyScores,
    NameTooLong,
}

#[derive(Default)]
struct ScoreboardScore {
    value: i32,
    trigger_enabled: bool,
}

#[derive(Default)]
struct ScoreboardEngine {
    objectives: HashMap<String, ScoreboardObjective>,
    display_slots: [Option<String>; ScoreboardDisplaySlot::TeamWhite as usize + 1],
    scores: HashMap<String, HashMap<String, ScoreboardScore>>,
}

impl ScoreboardEngine {
    fn add_objective(&mut self, objective: ScoreboardObjective) -> Result<(), ScoreboardError> {
        if self.objectives.contains_key(&objective.name) {
            return Err(ScoreboardError::DuplicateObjective);
        }
        self.objectives.insert(objective.name.clone(), objective);
        Ok(())
    }

    fn objective(&self, name: &str) -> Option<&ScoreboardObjective> {
        self.objectives.get(name)
    }

    fn remove_objective(&mut self, name: &str) -> bool {
        if self.objectives.remove(name).is_none() {
            return false;
        }
        self.scores.remove(name);
        for slot in &mut self.display_slots {
            if slot.as_deref() == Some(name) {
                *slot = None;
            }
        }
        true
    }

    fn set_display(
        &mut self,
        slot: ScoreboardDisplaySlot,
        name: Option<&str>,
    ) -> Result<(), ScoreboardError> {
        if let Some(name) = name {
            self.criteria(name)?;
        }
        self.display_slots[slot as usize] = name.map(str::to_owned);
        Ok(())
    }

    fn display(&self, slot: ScoreboardDisplaySlot) -> Option<&str> {
        self.display_slots[slot as usize].as_deref()
    }

    fn set(&mut self, player: &str, objective: &str, value: i32) -> Result<(), ScoreboardError> {
        self.require_writable(objective)?;
        self.score_mut(player, objective)?.value = value;
        Ok(())
    }

    fn add(&mut self, player: &str, objective: &str, value: i32) -> Result<i32, ScoreboardError> {
        self.require_writable(objective)?;
        let score = self.score_mut(player, objective)?;
        score.value = score.value.wrapping_add(value);
        Ok(score.value)
    }

    fn remove(
        &mut self,
        player: &str,
        objective: &str,
        value: i32,
    ) -> Result<i32, ScoreboardError> {
        self.add(player, objective, value.wrapping_neg())
    }

    fn reset(&mut self, player: &str, objective: Option<&str>) -> Result<usize, ScoreboardError> {
        if let Some(objective) = objective {
            self.criteria(objective)?;
            let removed = self
                .scores
                .get_mut(objective)
                .and_then(|scores| scores.remove(player));
            return Ok(usize::from(removed.is_some()));
        }
        Ok(self
            .scores
            .values_mut()
            .filter_map(|scores| scores.remove(player))
            .count())
    }

    fn get(&self, player: &str, objective: &str) -> Option<i32> {
        self.scores
            .get(objective)?
            .get(player)
            .map(|score| score.value)
    }

    #[cfg(test)]
    fn update_health(&mut self, player: &str, health: i32) {
        for (name, objective) in &self.objectives {
            if objective.criteria == ScoreboardCriteria::Health {
                let scores = self.scores.entry(name.clone()).or_default();
                if player.len() > SCOREBOARD_OWNER_NAME_MAX
                    || (scores.len() >= SCOREBOARD_ENTRY_LIMIT
                        && !scores.contains_key(player))
                {
                    continue;
                }
                scores.entry(player.to_owned()).or_default().value = health;
            }
        }
    }

    fn enable_trigger(&mut self, player: &str, objective: &str) -> Result<(), ScoreboardError> {
        self.require_trigger(objective)?;
        self.score_mut(player, objective)?.trigger_enabled = true;
        Ok(())
    }

    fn trigger_add(
        &mut self,
        player: &str,
        objective: &str,
        value: i32,
    ) -> Result<i32, ScoreboardError> {
        self.require_trigger(objective)?;
        let score = self
            .scores
            .get_mut(objective)
            .and_then(|scores| scores.get_mut(player))
            .filter(|score| score.trigger_enabled)
            .ok_or(ScoreboardError::TriggerLocked)?;
        score.trigger_enabled = false;
        score.value = score.value.wrapping_add(value);
        Ok(score.value)
    }

    fn operation(
        &mut self,
        target: (&str, &str),
        operation: ScoreboardOperation,
        source: (&str, &str),
    ) -> Result<i32, ScoreboardError> {
        self.require_writable(target.1)?;
        self.criteria(source.1)?;
        if operation == ScoreboardOperation::Swap {
            self.require_writable(source.1)?;
        }
        let lhs = self.get(target.0, target.1).unwrap_or(0);
        let rhs = self.get(source.0, source.1).unwrap_or(0);
        let value = match operation {
            ScoreboardOperation::Add => lhs.wrapping_add(rhs),
            ScoreboardOperation::Subtract => lhs.wrapping_sub(rhs),
            ScoreboardOperation::Multiply => lhs.wrapping_mul(rhs),
            ScoreboardOperation::Divide | ScoreboardOperation::Modulo => {
                if rhs == 0 {
                    return Err(ScoreboardError::DivisionByZero);
                }
                // i64 permits Java's MIN_VALUE / -1 result to wrap on conversion back.
                let (lhs, rhs) = (i64::from(lhs), i64::from(rhs));
                let quotient = if rhs < 0 {
                    (-lhs).div_euclid(-rhs)
                } else {
                    lhs.div_euclid(rhs)
                };
                match operation {
                    ScoreboardOperation::Divide => quotient as i32,
                    _ => (lhs - quotient * rhs) as i32,
                }
            }
            ScoreboardOperation::Assign => rhs,
            ScoreboardOperation::Min => lhs.min(rhs),
            ScoreboardOperation::Max => lhs.max(rhs),
            ScoreboardOperation::Swap => rhs,
        };
        // Vanilla creates a zero-valued score for a previously unscored source.
        let source_score = self.score_mut(source.0, source.1)?;
        if operation == ScoreboardOperation::Swap {
            source_score.value = lhs;
        }
        self.score_mut(target.0, target.1)?.value = value;
        Ok(value)
    }

    /// The one score-entry insertion point: every write path — `set`,
    /// `add`, `enable_trigger`, `operation` — enforces the owner-name and
    /// per-objective entry bounds here so a flood of unique holders or an
    /// oversized name cannot grow `scores` past the explicit caps.
    fn score_mut(
        &mut self,
        player: &str,
        objective: &str,
    ) -> Result<&mut ScoreboardScore, ScoreboardError> {
        if player.len() > SCOREBOARD_OWNER_NAME_MAX {
            return Err(ScoreboardError::NameTooLong);
        }
        let scores = self.scores.entry(objective.to_owned()).or_default();
        if scores.len() >= SCOREBOARD_ENTRY_LIMIT && !scores.contains_key(player) {
            return Err(ScoreboardError::TooManyScores);
        }
        Ok(scores.entry(player.to_owned()).or_default())
    }

    fn criteria(&self, objective: &str) -> Result<ScoreboardCriteria, ScoreboardError> {
        self.objective(objective)
            .map(|objective| objective.criteria.clone())
            .ok_or(ScoreboardError::UnknownObjective)
    }

    fn require_writable(&self, objective: &str) -> Result<(), ScoreboardError> {
        if self.criteria(objective)?.is_read_only() {
            return Err(ScoreboardError::ReadOnlyObjective);
        }
        Ok(())
    }

    fn require_trigger(&self, objective: &str) -> Result<(), ScoreboardError> {
        if self.criteria(objective)? != ScoreboardCriteria::Trigger {
            return Err(ScoreboardError::NotTrigger);
        }
        Ok(())
    }
}

fn scoreboard_command_error(error: ScoreboardError) -> String {
    match error {
        ScoreboardError::DuplicateObjective => "Objective already exists",
        ScoreboardError::UnknownObjective => "Unknown objective",
        ScoreboardError::ReadOnlyObjective => "Objective is read-only",
        ScoreboardError::NotTrigger => "Objective is not a trigger",
        ScoreboardError::TriggerLocked => "Trigger is locked",
        ScoreboardError::DivisionByZero => "Cannot divide by zero",
        ScoreboardError::TooManyScores => "Too many scores for objective",
        ScoreboardError::NameTooLong => "Score holder name is too long",
    }
    .into()
}

#[cfg(test)]
mod scoreboard_cap_tests {
    use super::*;

    fn objective(name: &str, criteria: ScoreboardCriteria) -> ScoreboardObjective {
        ScoreboardObjective {
            name: name.to_owned(),
            criteria,
            display_name: name.to_owned(),
            render_type: ScoreboardRenderType::Integer,
        }
    }

    fn board_with_objective() -> ScoreboardEngine {
        let mut board = ScoreboardEngine::default();
        board
            .add_objective(objective("obj", ScoreboardCriteria::Dummy))
            .unwrap();
        board
    }

    #[test]
    fn owner_name_over_limit_is_rejected_on_every_write_path() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut board = board_with_objective();
        let long = "o".repeat(SCOREBOARD_OWNER_NAME_MAX + 1);
        assert_eq!(
            board.set(&long, "obj", 1),
            Err(ScoreboardError::NameTooLong)
        );
        assert_eq!(
            board.add(&long, "obj", 1),
            Err(ScoreboardError::NameTooLong)
        );
        board.update_health(&long, 20);
        assert!(
            !board.scores.contains_key("obj")
                || board.scores["obj"].is_empty(),
            "no score entry may be created for an oversized owner name"
        );
        let at_limit = "o".repeat(SCOREBOARD_OWNER_NAME_MAX);
        assert!(board.set(&at_limit, "obj", 1).is_ok());
    }

    #[test]
    fn objective_entry_count_is_capped() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut board = board_with_objective();
        for i in 0..SCOREBOARD_ENTRY_LIMIT {
            board.set(&format!("p{i}"), "obj", i as i32).unwrap();
        }
        assert_eq!(board.scores["obj"].len(), SCOREBOARD_ENTRY_LIMIT);
        assert_eq!(
            board.set("overflow", "obj", 1),
            Err(ScoreboardError::TooManyScores)
        );
        // Existing owners still update at the cap.
        assert!(board.set("p0", "obj", 7).is_ok());
        // The health-criteria fan-out must not grow the map either.
        board
            .add_objective(objective("life", ScoreboardCriteria::Health))
            .unwrap();
        let life = board.scores.entry("life".to_owned()).or_default();
        for i in 0..SCOREBOARD_ENTRY_LIMIT {
            life.entry(format!("h{i}")).or_default().value = 20;
        }
        board.update_health("health_overflow", 20);
        assert_eq!(board.scores["life"].len(), SCOREBOARD_ENTRY_LIMIT);
        board.update_health("h0", 5);
        assert_eq!(board.scores["life"]["h0"].value, 5);
    }
}

fn execute_scoreboard_command(
    engine: &mut ScoreboardEngine,
    args: &[&str],
) -> Result<String, String> {
    match args {
        ["objectives", "add", name, criteria, display @ ..] => {
            let criteria = ScoreboardCriteria::parse(criteria)
                .ok_or_else(|| format!("Unknown scoreboard criterion: {criteria}"))?;
            let display_name = if display.is_empty() {
                (*name).to_owned()
            } else {
                display.join(" ")
            };
            let render_type = criteria.render_type();
            engine
                .add_objective(ScoreboardObjective {
                    name: (*name).into(),
                    criteria,
                    display_name,
                    render_type,
                })
                .map_err(scoreboard_command_error)?;
            Ok(format!("Added objective {name}"))
        }
        ["objectives", "remove", name] => {
            if !engine.remove_objective(name) {
                return Err(format!("Unknown objective: {name}"));
            }
            Ok(format!("Removed objective {name}"))
        }
        ["objectives", "list"] => {
            let mut names: Vec<_> = engine.objectives.keys().map(String::as_str).collect();
            names.sort_unstable();
            Ok(format!("{} objectives: {}", names.len(), names.join(", ")))
        }
        ["objectives", "setdisplay", slot, objective @ ..] if objective.len() <= 1 => {
            let display_slot = ScoreboardDisplaySlot::parse(slot)
                .ok_or_else(|| format!("Unknown scoreboard display slot: {slot}"))?;
            let objective = objective.first().copied();
            engine
                .set_display(display_slot, objective)
                .map_err(scoreboard_command_error)?;
            Ok(match objective {
                Some(name) => format!("Displaying {name} in {slot}"),
                None => format!("Cleared display slot {slot}"),
            })
        }
        ["players", command @ ("set" | "add" | "remove"), player, objective, value] => {
            let score = match *command {
                "set" => {
                    let value = parse_mechanism_number(value, "score")?;
                    engine
                        .set(player, objective, value)
                        .map_err(scoreboard_command_error)?;
                    value
                }
                "add" => engine
                    .add(
                        player,
                        objective,
                        parse_nonnegative_mechanism_int(value, "amount")?,
                    )
                    .map_err(scoreboard_command_error)?,
                _ => engine
                    .remove(
                        player,
                        objective,
                        parse_nonnegative_mechanism_int(value, "amount")?,
                    )
                    .map_err(scoreboard_command_error)?,
            };
            Ok(format!("{player} has {score} in {objective}"))
        }
        ["players", "reset", player, objective @ ..] if objective.len() <= 1 => {
            let count = engine
                .reset(player, objective.first().copied())
                .map_err(scoreboard_command_error)?;
            Ok(format!("Reset {count} scores for {player}"))
        }
        ["players", "get", player, objective] => {
            engine
                .criteria(objective)
                .map_err(scoreboard_command_error)?;
            let score = engine
                .get(player, objective)
                .ok_or_else(|| format!("{player} has no score in {objective}"))?;
            Ok(format!("{player} has {score} in {objective}"))
        }
        ["players", "enable", player, objective] => {
            engine
                .enable_trigger(player, objective)
                .map_err(scoreboard_command_error)?;
            Ok(format!("Enabled {objective} for {player}"))
        }
        ["players", "operation", target, target_obj, symbol, source, source_obj] => {
            let operation = ScoreboardOperation::parse(symbol)
                .ok_or_else(|| format!("Unknown scoreboard operation: {symbol}"))?;
            let score = engine
                .operation((target, target_obj), operation, (source, source_obj))
                .map_err(scoreboard_command_error)?;
            Ok(format!("{target} has {score} in {target_obj}"))
        }
        _ => Err("Usage: /scoreboard objectives|players <subcommand>".into()),
    }
}

/// `Objective.numberFormat` as `ClientboundSetObjectivePacket` (0x5e) writes it.
///
/// Vanilla owner: `NumberFormatTypes.OPTIONAL_STREAM_CODEC` (`yr.d`) — a
/// presence byte, the `minecraft:number_format_type` registry id, then the
/// type's own payload. `BlankFormat` is `StreamCodec.unit` (empty payload);
/// `StyledFormat` uses `Style.Serializer`'s stream codec (`xw$b.c`) and
/// `FixedFormat` uses `ComponentSerialization`'s (`xb.d`), and both of those are
/// `ByteBufCodecs`/`StreamCodec.a(Codec)` over `NbtOps` — so each payload is one
/// *anonymous* NBT tag (tag id, then the payload; a root compound carries no
/// name and ends with TAG_End). [`crate::nbt`]'s registry NBT writer and the
/// component text encoder produce exactly that shape.
///
/// `/scoreboard objectives modify <objective> numberformat …` is the writer:
/// `src/commands_core.rs` encodes the parsed `style`/`component` JSON into the
/// payload and hands it here, so the format reaches the client instead of being
/// stored server-side only.
#[derive(Debug, Clone, Copy)]
enum ScoreboardNumberFormat<'a> {
    Blank,
    Styled(&'a [u8]), // Anonymous NBT for a Style.
    Fixed(&'a [u8]),  // Anonymous NBT for a text component.
}

fn write_number_format(out: &mut Vec<u8>, format: Option<ScoreboardNumberFormat<'_>>) {
    out.push(u8::from(format.is_some()));
    // Number format type IDs are from the vanilla 1.21.1 registry report.
    match format {
        None => {}
        Some(ScoreboardNumberFormat::Blank) => write_varint(out, 0),
        Some(ScoreboardNumberFormat::Styled(style)) => {
            write_varint(out, 1);
            out.extend_from_slice(style);
        }
        Some(ScoreboardNumberFormat::Fixed(component)) => {
            write_varint(out, 2);
            out.extend_from_slice(component);
        }
    }
}

enum ScoreboardObjectivePacket<'a> {
    Create(&'a ScoreboardObjective, Option<ScoreboardNumberFormat<'a>>),
    Remove(&'a str),
    Update(&'a ScoreboardObjective, Option<ScoreboardNumberFormat<'a>>),
}

fn encode_scoreboard_objective(packet: ScoreboardObjectivePacket<'_>) -> WorldMechanismsPacket {
    let mut out = Vec::new();
    let (objective, format, mode) = match packet {
        ScoreboardObjectivePacket::Create(objective, format) => (objective, format, 0),
        ScoreboardObjectivePacket::Update(objective, format) => (objective, format, 2),
        ScoreboardObjectivePacket::Remove(name) => {
            write_str(&mut out, name);
            out.push(1);
            return (0x5e, out);
        }
    };
    write_str(&mut out, &objective.name);
    out.push(mode);
    out.extend_from_slice(&nbt_string(&objective.display_name));
    write_varint(&mut out, objective.render_type as i64);
    write_number_format(&mut out, format);
    (0x5e, out)
}

fn encode_scoreboard_display(
    slot: ScoreboardDisplaySlot,
    objective: Option<&str>,
) -> WorldMechanismsPacket {
    (
        0x57,
        display_pkt(slot as i64, objective.unwrap_or_default()),
    )
}

fn encode_scoreboard_score(
    owner: &str,
    objective: &str,
    score: i32,
    display: Option<&[u8]>, // Anonymous NBT for a text component.
    format: Option<ScoreboardNumberFormat<'_>>,
) -> WorldMechanismsPacket {
    let mut out = Vec::new();
    write_str(&mut out, owner);
    write_str(&mut out, objective);
    write_varint(&mut out, i64::from(score));
    out.push(u8::from(display.is_some()));
    if let Some(component) = display {
        out.extend_from_slice(component);
    }
    write_number_format(&mut out, format);
    (0x61, out)
}

fn encode_scoreboard_reset(owner: &str, objective: Option<&str>) -> WorldMechanismsPacket {
    let mut out = Vec::new();
    write_str(&mut out, owner);
    out.push(u8::from(objective.is_some()));
    if let Some(name) = objective {
        write_str(&mut out, name);
    }
    (0x44, out)
}

#[cfg(test)]
const MODIFICATION_BLOCK_LIMIT: usize = 32_768;

const COMMAND_AIR_STATE: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FillMode {
    Replace { filter: Option<u32> },
    Outline,
    Hollow,
    Keep,
    Destroy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloneFilter {
    Replace,
    Masked,
    Filtered(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloneMode {
    Normal,
    Force,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedFillCommand {
    from: BlockPos,
    to: BlockPos,
    state: u32,
    mode: FillMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedCloneCommand {
    from: BlockPos,
    to: BlockPos,
    destination: BlockPos,
    filter: CloneFilter,
    mode: CloneMode,
}

fn parse_mechanism_block_pos([x, y, z]: [&str; 3], origin: BlockPos) -> Result<BlockPos, String> {
    let coordinate = |token: &str, base: i32| {
        let Some(offset) = token.strip_prefix('~') else {
            return parse_mechanism_number(token, "block coordinate");
        };
        if offset.is_empty() {
            return Ok(base);
        }
        // A relative block coordinate is floored after adding the executor's origin.
        let resolved = (f64::from(base) + parse_mechanism_number::<f64>(offset, "offset")?).floor();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&resolved) {
            return Err(format!("Block coordinate out of range: {token}"));
        }
        Ok(resolved as i32)
    };
    Ok((
        coordinate(x, origin.0)?,
        coordinate(y, origin.1)?,
        coordinate(z, origin.2)?,
    ))
}

fn parse_fill_command(
    args: &[&str],
    origin: (i32, i32, i32),
    resolve_block: impl Fn(&str) -> Option<u32>,
) -> Result<ParsedFillCommand, String> {
    let [x1, y1, z1, x2, y2, z2, block, mode @ ..] = args else {
        return Err("Usage: /fill <from> <to> <block> [mode]".into());
    };
    let from = parse_mechanism_block_pos([x1, y1, z1], origin)?;
    let to = parse_mechanism_block_pos([x2, y2, z2], origin)?;
    let state = resolve_block(block).ok_or_else(|| format!("Unknown block: {block}"))?;
    let mode = match mode {
        [] | ["replace"] => FillMode::Replace { filter: None },
        ["replace", block] => FillMode::Replace {
            filter: Some(resolve_block(block).ok_or_else(|| format!("Unknown block: {block}"))?),
        },
        ["outline"] => FillMode::Outline,
        ["hollow"] => FillMode::Hollow,
        ["keep"] => FillMode::Keep,
        ["destroy"] => FillMode::Destroy,
        _ => return Err("Expected replace [filter], outline, hollow, keep or destroy".into()),
    };
    Ok(ParsedFillCommand {
        from,
        to,
        state,
        mode,
    })
}

fn parse_clone_command(
    args: &[&str],
    origin: (i32, i32, i32),
    resolve_block: impl Fn(&str) -> Option<u32>,
) -> Result<ParsedCloneCommand, String> {
    let [x1, y1, z1, x2, y2, z2, dx, dy, dz, options @ ..] = args else {
        return Err("Usage: /clone <from> <to> <destination> [filter [mode]]".into());
    };
    let from = parse_mechanism_block_pos([x1, y1, z1], origin)?;
    let to = parse_mechanism_block_pos([x2, y2, z2], origin)?;
    let destination = parse_mechanism_block_pos([dx, dy, dz], origin)?;
    let (filter, mode) = match options {
        [] => (CloneFilter::Replace, &[][..]),
        ["replace", mode @ ..] => (CloneFilter::Replace, mode),
        ["masked", mode @ ..] => (CloneFilter::Masked, mode),
        ["filtered", block, mode @ ..] => {
            let state = resolve_block(block).ok_or_else(|| format!("Unknown block: {block}"))?;
            (CloneFilter::Filtered(state), mode)
        }
        _ => return Err("Expected replace, masked or filtered <block>".into()),
    };
    let mode = match mode {
        [] | ["normal"] => CloneMode::Normal,
        ["force"] => CloneMode::Force,
        ["move"] => CloneMode::Move,
        _ => return Err("Expected clone mode normal, force or move".into()),
    };
    Ok(ParsedCloneCommand {
        from,
        to,
        destination,
        filter,
        mode,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockModificationError {
    VolumeLimit { volume: u128, limit: usize },
    DestinationOverflow,
    OverlappingClone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlockModification {
    pos: BlockPos,
    state: u32,
    destroyed: Option<u32>,
}

#[derive(Clone, Copy)]
struct ModificationBox {
    min: BlockPos,
    max: BlockPos,
}

impl ModificationBox {
    fn between(a: BlockPos, b: BlockPos) -> Self {
        Self {
            min: (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)),
            max: (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)),
        }
    }

    fn check_volume(self, limit: usize) -> Result<(), BlockModificationError> {
        let (x, y, z) = self.offset(self.max);
        let volume = (x as u128 + 1) * (y as u128 + 1) * (z as u128 + 1);
        if volume > limit as u128 {
            return Err(BlockModificationError::VolumeLimit { volume, limit });
        }
        Ok(())
    }

    fn offset(self, (x, y, z): BlockPos) -> (i64, i64, i64) {
        (
            i64::from(x) - i64::from(self.min.0),
            i64::from(y) - i64::from(self.min.1),
            i64::from(z) - i64::from(self.min.2),
        )
    }

    fn at_offset(self, (x, y, z): (i64, i64, i64)) -> Option<BlockPos> {
        Some((
            i32::try_from(i64::from(self.min.0) + x).ok()?,
            i32::try_from(i64::from(self.min.1) + y).ok()?,
            i32::try_from(i64::from(self.min.2) + z).ok()?,
        ))
    }

    fn intersects(self, other: Self) -> bool {
        self.min.0 <= other.max.0
            && self.max.0 >= other.min.0
            && self.min.1 <= other.max.1
            && self.max.1 >= other.min.1
            && self.min.2 <= other.max.2
            && self.max.2 >= other.min.2
    }

    fn boundary(self, (x, y, z): BlockPos) -> bool {
        x == self.min.0
            || x == self.max.0
            || y == self.min.1
            || y == self.max.1
            || z == self.min.2
            || z == self.max.2
    }

    fn positions(self) -> impl Iterator<Item = BlockPos> {
        (self.min.2..=self.max.2).flat_map(move |z| {
            (self.min.1..=self.max.1)
                .flat_map(move |y| (self.min.0..=self.max.0).map(move |x| (x, y, z)))
        })
    }
}

// The caller applies the returned changes and handles block drops and world updates.
fn eval_fill(
    from: BlockPos,
    to: BlockPos,
    state: u32,
    mode: FillMode,
    block_limit: usize,
    mut read: impl FnMut(BlockPos) -> u32,
) -> Result<Vec<BlockModification>, BlockModificationError> {
    let region = ModificationBox::between(from, to);
    region.check_volume(block_limit)?;
    let mut changes = Vec::new();
    for pos in region.positions() {
        let state = match mode {
            FillMode::Outline if !region.boundary(pos) => continue,
            FillMode::Hollow if !region.boundary(pos) => COMMAND_AIR_STATE,
            _ => state,
        };
        let previous = read(pos);
        match mode {
            FillMode::Replace {
                filter: Some(filter),
            } if previous != filter => continue,
            FillMode::Keep
                if !breg().map_or(previous == COMMAND_AIR_STATE, |reg| reg.is_air(previous)) =>
            {
                continue;
            }
            _ => {}
        }
        let destroyed =
            (mode == FillMode::Destroy && previous != COMMAND_AIR_STATE).then_some(previous);
        if state != previous || destroyed.is_some() {
            changes.push(BlockModification {
                pos,
                state,
                destroyed,
            });
        }
    }
    Ok(changes)
}

fn eval_clone(
    from: BlockPos,
    to: BlockPos,
    destination: BlockPos,
    filter: CloneFilter,
    mode: CloneMode,
    block_limit: usize,
    mut read: impl FnMut(BlockPos) -> u32,
) -> Result<Vec<BlockModification>, BlockModificationError> {
    let source = ModificationBox::between(from, to);
    source.check_volume(block_limit)?;
    let mut target = ModificationBox::between(destination, destination);
    target.max = target
        .at_offset(source.offset(source.max))
        .ok_or(BlockModificationError::DestinationOverflow)?;
    let overlap = source.intersects(target);
    if overlap && mode == CloneMode::Normal {
        return Err(BlockModificationError::OverlappingClone);
    }

    // Capture the entire selection before returning any write to the caller.
    let snapshot: Vec<_> = source
        .positions()
        .zip(target.positions())
        .filter_map(|(source, destination)| {
            let state = read(source);
            let selected = match filter {
                CloneFilter::Replace => true,
                CloneFilter::Masked => state != COMMAND_AIR_STATE,
                CloneFilter::Filtered(filter_state) => state == filter_state,
            };
            selected.then_some((source, destination, state))
        })
        .collect();
    let mut changes = Vec::new();
    if mode == CloneMode::Move {
        let written: HashSet<_> = if overlap {
            snapshot
                .iter()
                .map(|&(_, destination, _)| destination)
                .collect()
        } else {
            HashSet::new()
        };
        for &(source, _, state) in &snapshot {
            if state != COMMAND_AIR_STATE && !written.contains(&source) {
                changes.push(BlockModification {
                    pos: source,
                    state: COMMAND_AIR_STATE,
                    destroyed: None,
                });
            }
        }
    }
    changes.extend(
        snapshot
            .into_iter()
            .map(|(_, pos, state)| BlockModification {
                pos,
                state,
                destroyed: None,
            }),
    );
    Ok(changes)
}

// Pure 1.21.1 random-tick evaluators. These are kept independent of the server's
// world storage and RNG so callers can supply snapshots and apply returned changes.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropKind {
    Wheat,
    Carrots,
    Potatoes,
    Beetroots,
    NetherWart,
    MelonStem,
    PumpkinStem,
    SweetBerryBush,
    Cocoa,
    /// `#minecraft:crops` members and non-vanilla `age` blocks the name table
    /// does not know (Farmer's Delight, Biomes O' Plenty, `.mmod` crops).
    /// Growth follows the generic `CropBlock` rule — light and the farmland
    /// speed bound, no species cap — and the caller clamps the write to the
    /// state's real `age` domain.
    Modded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CropTickInput {
    kind: CropKind,
    age: u8,
    light: u8,
    farmland_below: bool,
    /// Moisture values for farmland, `None` for any other block; row-major by z then x.
    farmland_3x3: [[Option<u8>; 3]; 3],
    same_crop_north_south: bool,
    same_crop_east_west: bool,
    /// Raw caller-provided random value; modulo the species-specific bound chooses growth.
    random_value: u32,
}

#[cfg(test)]
fn crop_growth_speed(
    farmland_3x3: [[Option<u8>; 3]; 3],
    same_crop_north_south: bool,
    same_crop_east_west: bool,
) -> f32 {
    crop_growth_speed_with_diagonal(farmland_3x3, same_crop_north_south, same_crop_east_west, false)
}

/// `CropBlock.getGrowthSpeed` (`dht.a`): the 3x3 farmland moisture sum plus the
/// two neighbour penalties. Vanilla halves the speed when the same crop borders
/// on both axes, and otherwise halves it once when any of the four diagonals
/// carries the same crop (`flag2`); the diagonal samples are the only input the
/// tick caller has to supply, so the name-only entry point above assumes none.
fn crop_growth_speed_with_diagonal(
    farmland_3x3: [[Option<u8>; 3]; 3],
    same_crop_north_south: bool,
    same_crop_east_west: bool,
    diagonal_same_crop: bool,
) -> f32 {
    let mut speed = 1.0_f32;
    for (z, row) in farmland_3x3.iter().enumerate() {
        for (x, moisture) in row.iter().enumerate() {
            let mut contribution = match moisture {
                Some(moisture) if *moisture > 0 => 3.0,
                Some(_) => 1.0,
                None => 0.0,
            };
            if x != 1 || z != 1 {
                contribution /= 4.0;
            }
            speed += contribution;
        }
    }
    // Vanilla halves at most once: both axes, or else a single diagonal.
    if (same_crop_north_south && same_crop_east_west) || diagonal_same_crop {
        speed /= 2.0;
    }
    speed
}

fn eval_crop_random_tick(input: CropTickInput) -> Option<u8> {
    eval_crop_random_tick_with_diagonal(input, false)
}

fn eval_crop_random_tick_with_diagonal(
    input: CropTickInput,
    diagonal_same_crop: bool,
) -> Option<u8> {
    let max_age = match input.kind {
        CropKind::Beetroots | CropKind::NetherWart | CropKind::SweetBerryBush => 3,
        CropKind::Cocoa => 2,
        // The caller enforces the state's own `age` domain for modded crops.
        CropKind::Modded => u8::MAX,
        _ => 7,
    };
    if input.age >= max_age {
        return None;
    }
    let grows = match input.kind {
        CropKind::NetherWart => input.random_value.is_multiple_of(10),
        CropKind::Cocoa => input.random_value.is_multiple_of(5),
        // `SweetBerryBushBlock.randomTick`: requires raw brightness >= 9 at the
        // cell above before the 1-in-5 growth roll.
        CropKind::SweetBerryBush => {
            if input.light < 9 {
                return None;
            }
            input.random_value.is_multiple_of(5)
        }
        // `BeetrootBlock.randomTick`: 1-in-3 pre-gate (`random.nextInt(3) != 0`
        // skips) before running `CropBlock.randomTick`'s light and speed roll.
        CropKind::Beetroots => {
            if input.light < 9 || !input.random_value.is_multiple_of(3) {
                return None;
            }
            let speed = crop_growth_speed_with_diagonal(
                input.farmland_3x3,
                input.same_crop_north_south,
                input.same_crop_east_west,
                diagonal_same_crop,
            );
            let bound = (25.0_f32 / speed) as u32 + 1;
            (input.random_value / 3).is_multiple_of(bound)
        }
        // `CropBlock.randomTick` gates on light and the growth-speed roll only;
        // the farmland underneath is read through the speed sum, never as a
        // hard requirement.
        CropKind::Wheat
        | CropKind::Carrots
        | CropKind::Potatoes
        | CropKind::MelonStem
        | CropKind::PumpkinStem
        | CropKind::Modded => {
            if input.light < 9 {
                return None;
            }
            let speed = crop_growth_speed_with_diagonal(
                input.farmland_3x3,
                input.same_crop_north_south,
                input.same_crop_east_west,
                diagonal_same_crop,
            );
            let bound = (25.0_f32 / speed) as u32 + 1;
            input.random_value.is_multiple_of(bound)
        }
    };
    grows.then_some(input.age + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(test)]
struct RandomTickSection {
    chunk_x: i32,
    section_y: i32,
    chunk_z: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(test)]
enum RandomTickDispatch {
    Crop,
    Fire,
    Leaves,
    Snow,
    Ice,
    Cactus,
    Bamboo,
    Kelp,
    Vine,
    Farmland,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(test)]
struct RandomTickSample {
    pos: BlockPos,
    dispatch: RandomTickDispatch,
}

/// Java's 48-bit LCG, locally seeded for reproducible section sampling.
struct WorldMechanismLcg(u64);

impl WorldMechanismLcg {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x5deece66d) & ((1_u64 << 48) - 1))
    }
    fn next_bits(&mut self, bits: u32) -> u32 {
        self.0 = self.0.wrapping_mul(0x5deece66d).wrapping_add(0xb) & ((1_u64 << 48) - 1);
        (self.0 >> (48 - bits)) as u32
    }
    fn next_int(&mut self, bound: u32) -> u32 {
        assert!(bound > 0);
        if bound.is_power_of_two() {
            return ((u64::from(bound) * u64::from(self.next_bits(31))) >> 31) as u32;
        }
        loop {
            let bits = self.next_bits(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) < (1 << 31) {
                return value;
            }
        }
    }
}

// The eleven P5e block-entity families use one dimension-scoped live store.
// Events are returned to the caller so item/entity creation and status effects
// can be applied after the registry mutex has been released.
//
// The trial-chamber pass reuses two of these channels instead of growing the
// enum (`src/main.rs` matches it exhaustively without a wildcard): `Spawn` is a
// trial spawner's wave mob, and `Cooked { item }` is one ejected reward stack —
// the same "an item left this block and is now a live drop at `pos`" shape a
// campfire uses. `Cooked` carries a single item, so a rolled stack with
// `count > 1` ejects that many events.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WorldBlockEntityEvent {
    Cooked {
        pos: BlockPos,
        slot: usize,
        item: String,
    },
    Brewed {
        pos: BlockPos,
        ejected_glass_bottle: bool,
    },
    Spawn {
        pos: BlockPos,
        entity_id: String,
        location: [f64; 3],
    },
    BeaconEffect {
        pos: BlockPos,
        player: usize,
        effect: String,
        amplifier: u8,
        duration_ticks: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorldBlockEntityInteraction {
    Changed,
    ReturnedItem(String),
    CrafterPulse,
    /// `VaultBlockEntity$Server.tryInsertKey` accepted the key: the stacks the
    /// vault's reward table rolled, for the caller to drop at the vault.
    VaultUnlocked(Vec<crate::chest_loot::LootItem>),
}

fn lock_world_block_entities(
) -> std::sync::MutexGuard<'static, HashMap<DimBlockPos, VanillaBlockEntity>> {
    world_block_entity_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn vanilla_id_path(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

fn pot_stack_max(item: &str) -> u8 {
    name_to_item(item).map_or(64, |id| item_stack_max(id, &Vec::new()).clamp(1, 64) as u8)
}

/// Insert/replace a live payload at the corresponding dimension and block.
#[cfg(test)]
pub(crate) fn register_world_block_entity(
    dim: DimId,
    pos: BlockPos,
    entity: VanillaBlockEntity,
) -> Option<VanillaBlockEntity> {
    lock_world_block_entities().insert((dim, pos.0, pos.1, pos.2), entity)
}

#[cfg(test)]
pub(crate) fn remove_world_block_entity(
    dim: DimId,
    pos: BlockPos,
) -> Option<VanillaBlockEntity> {
    lock_world_block_entities().remove(&(dim, pos.0, pos.1, pos.2))
}

/// Read the vanilla comparator output of a stored block entity. Families that
/// have no analog output report 0, while absent positions return None.
pub(crate) fn comparator_signal_at_be(dim: DimId, pos: BlockPos) -> Option<u8> {
    let store = lock_world_block_entities();
    let Some(be) = store.get(&(dim, pos.0, pos.1, pos.2)) else {
        // Analog-output blocks without a block-entity record read their level
        // or charge straight from the block state (vanilla
        // `getAnalogOutputSignal` on Composter/RespawnAnchor/Cauldron).
        drop(store);
        let reg = breg()?;
        let st = block_at_dim(dim, pos.0, pos.1, pos.2);
        return match reg.name_of(st) {
            "minecraft:composter" => reg
                .get_prop(st, "level")
                .and_then(|value| value.parse().ok())
                .map(composter_comparator),
            "minecraft:respawn_anchor" => reg
                .get_prop(st, "charges")
                .and_then(|value| value.parse().ok())
                .map(respawn_anchor_comparator),
            "minecraft:beehive" | "minecraft:bee_nest" => reg
                .get_prop(st, "honey_level")
                .and_then(|value| value.parse::<u8>().ok())
                .map(|level| level.min(BEEHIVE_MAX_HONEY_LEVEL)),
            // `CommandBlock` reads its `successCount` (clamped 0..15) through
            // the live command-block records, like vanilla's
            // `getAnalogOutputSignal`.
            name if command_block_name(name) => {
                Some(command_block_comparator_signal(dim, pos))
            }
            _ => cauldron_state_of(reg, st).map(|state| state.comparator_signal()),
        };
    };
    Some(match be {
        VanillaBlockEntity::BrewingStand(stand) => {
            let slots: [Option<BeSlotItem>; 5] = std::array::from_fn(|index| match index {
                0..=2 => stand.bottles[index].map(|potion| {
                    let name = match potion.form {
                        PotionForm::Drinkable => "minecraft:potion",
                        PotionForm::Splash => "minecraft:splash_potion",
                        PotionForm::Lingering => "minecraft:lingering_potion",
                    };
                    (name.to_owned(), 1)
                }),
                3 => stand.ingredient.map(|(ingredient, count)| (format!("{ingredient:?}"), count)),
                _ => (stand.blaze_powder > 0)
                    .then(|| ("minecraft:blaze_powder".to_owned(), stand.blaze_powder)),
            });
            be_container_signal(&slots, 64, |id| match id {
                "minecraft:potion" | "minecraft:splash_potion" | "minecraft:lingering_potion" => 1,
                _ => 64,
            })
        }
        VanillaBlockEntity::Crafter(be) => be.comparator_signal(),
        VanillaBlockEntity::Campfire(_) => 0,
        VanillaBlockEntity::Jukebox(be) => be.comparator_signal(),
        VanillaBlockEntity::MobSpawner(_) => 0,
        VanillaBlockEntity::Lectern(be) => be.comparator_signal(),
        VanillaBlockEntity::ChiseledBookshelf(be) => be.comparator_signal(),
        VanillaBlockEntity::DecoratedPot(be) => {
            be.comparator_signal(be.item_id.as_deref().map_or(64, pot_stack_max))
        }
        VanillaBlockEntity::Beacon(_) => 0,
        VanillaBlockEntity::Conduit(_) => 0,
        VanillaBlockEntity::Beehive(be) => {
            // Vanilla `BeehiveBlock.getAnalogOutputSignal` reads `HONEY_LEVEL`
            // from the block state rather than the block entity. Drop `store`
            // before reading the world state to keep lock order clean, and fall
            // back to the BE's own `honey_level` when no hive block sits at
            // `pos` (isolated W-BE tests).
            let fallback = be.comparator_signal();
            drop(store);
            let signal = breg()
                .and_then(|reg| {
                    let st = block_at_dim(dim, pos.0, pos.1, pos.2);
                    matches!(reg.name_of(st), "minecraft:beehive" | "minecraft:bee_nest")
                        .then(|| {
                            reg.get_prop(st, "honey_level")
                                .and_then(|value| value.parse::<u8>().ok())
                                .map(|level| level.min(BEEHIVE_MAX_HONEY_LEVEL))
                        })
                        .flatten()
                })
                .unwrap_or(fallback);
            return Some(signal);
        }
    })
}

/// Interact with one of the non-ticking container families. For a lectern,
/// Some(book) places a book, None + Some(page) turns to that zero-based page,
/// and None + None removes the book. Bookshelves use slots 0..=5. A pot
/// inserts or extracts one item per call. A crafter with None + Some(slot)
/// toggles that slot, while Some("powered")/Some("unpowered") updates its
/// redstone state and reports the rising-edge pulse exactly once.
///
/// The trial-chamber pair answers here too, before the P5e store is consulted:
/// a `minecraft:vault` insert and a `minecraft:trial_spawner` touch both live in
/// [`interact_trial_chamber_block`]. The acting player's UUID is `None` on this
/// entry point, which is why the per-UUID vault gate lives on
/// [`interact_world_block_entity_for`].
pub(crate) fn interact_world_block_entity(
    dim: DimId,
    pos: BlockPos,
    actor_item: Option<&str>,
    slot_hint: Option<usize>,
) -> Option<WorldBlockEntityInteraction> {
    interact_world_block_entity_for(dim, pos, actor_item, slot_hint, None)
}

/// [`interact_world_block_entity`] with the acting player's UUID, which a
/// `minecraft:vault` needs: `VaultServerData.hasRewardedPlayer` refuses a second
/// reward to the same UUID, and an insert that cannot name its player is
/// refused rather than granted (see [`note_trial_vault_needs_player_uuid`]).
pub(crate) fn interact_world_block_entity_for(
    dim: DimId,
    pos: BlockPos,
    actor_item: Option<&str>,
    slot_hint: Option<usize>,
    player_uuid: Option<[u8; 16]>,
) -> Option<WorldBlockEntityInteraction> {
    if let Some(result) = interact_trial_chamber_block(dim, pos, player_uuid, actor_item) {
        return Some(result);
    }
    let mut store = lock_world_block_entities();
    let be = store.get_mut(&(dim, pos.0, pos.1, pos.2))?;
    // Chiseled-bookshelf mutations rebuild every `slot_N_occupied` blockstate
    // prop; the write happens after the registry guard drops so the world
    // store is never taken while it is held.
    let mut bookshelf_sync = false;
    let mut beehive_harvested = false;
    let result = match be {
        VanillaBlockEntity::Lectern(lectern) => match actor_item {
            Some(book) if lectern.book_item.is_none() && matches!(
                vanilla_id_path(book),
                "writable_book" | "written_book"
            ) => {
                lectern.book_item = Some(book.to_string());
                lectern.page = 0;
                // Page count must come from the item's content when available.
                lectern.total_pages = lectern.total_pages.max(1);
                Some(WorldBlockEntityInteraction::Changed)
            }
            None if lectern.book_item.is_some() => {
                if let Some(page) = slot_hint {
                    lectern.set_page(i32::try_from(page).unwrap_or(i32::MAX))
                        .then_some(WorldBlockEntityInteraction::Changed)
                } else {
                    lectern.page = 0;
                    lectern.total_pages = 0;
                    lectern.book_item.take().map(WorldBlockEntityInteraction::ReturnedItem)
                }
            }
            _ => None,
        },
        VanillaBlockEntity::ChiseledBookshelf(shelf) => {
            let slot = slot_hint?;
            let outcome = match actor_item {
                Some(book) if matches!(
                    vanilla_id_path(book),
                    "book" | "writable_book" | "written_book" | "enchanted_book"
                ) => shelf.insert_book(slot, book)
                    .then_some(WorldBlockEntityInteraction::Changed),
                None => shelf.remove_book(slot).map(WorldBlockEntityInteraction::ReturnedItem),
                _ => None,
            };
            bookshelf_sync |= outcome.is_some();
            outcome
        }
        VanillaBlockEntity::Beehive(hive) => {
            // `BeehiveBlock.useItemOn`: shears or a glass bottle at honey
            // level 5 harvests; the harvest calls `emptyAllLivingFromHive`,
            // whose anger gate is `!isSedated()` — i.e.
            // `CampfireBlock.isSmokeyPos` scanning below the hive, not just
            // the block directly underneath. The `campfire_below` parameter
            // of the harvest helpers receives that `isSedated` reading.
            let sedated = breg().is_some_and(|reg| hive_is_sedated(reg, dim, pos));
            let harvest = match actor_item.map(vanilla_id_path) {
                Some("shears") => hive.harvest_shears(sedated),
                Some("glass_bottle") => hive.harvest_bottle(sedated),
                _ => None,
            };
            beehive_harvested |= harvest.is_some();
            harvest.map(|harvest| {
                // The yield count and the released/angered occupants are part
                // of the harvest contract; the interaction channel carries
                // only the item id to the caller.
                let BeehiveHarvest {
                    item,
                    count,
                    released,
                    angers_bees,
                } = harvest;
                let _ = (count, released.len(), angers_bees);
                WorldBlockEntityInteraction::ReturnedItem(item.to_string())
            })
        }
        VanillaBlockEntity::DecoratedPot(pot) => match actor_item {
            Some(item) if !item.is_empty() => {
                let stack_max = pot_stack_max(item);
                if pot.item_id.as_deref().is_some_and(|stored| stored != item)
                    || pot.item_count >= stack_max
                {
                    None
                } else {
                    pot.item_id.get_or_insert_with(|| item.to_string());
                    pot.item_count += 1;
                    Some(WorldBlockEntityInteraction::Changed)
                }
            }
            None if pot.item_count > 0 => {
                pot.item_count -= 1;
                let returned = pot.item_id.clone()?;
                if pot.item_count == 0 {
                    pot.item_id = None;
                }
                Some(WorldBlockEntityInteraction::ReturnedItem(returned))
            }
            _ => None,
        },
        VanillaBlockEntity::Crafter(crafter) => match actor_item {
            None => {
                let slot = slot_hint?;
                crafter.set_slot_disabled(slot, !crafter.slot_disabled(slot))
                    .then_some(WorldBlockEntityInteraction::Changed)
            }
            Some("powered" | "minecraft:powered") => crafter
                .set_powered(true)
                .then_some(WorldBlockEntityInteraction::CrafterPulse),
            Some("unpowered" | "minecraft:unpowered") => {
                let was_powered = crafter.triggered;
                crafter.set_powered(false);
                was_powered.then_some(WorldBlockEntityInteraction::Changed)
            }
            _ => None,
        },
        _ => None,
    };
    drop(store);
    if bookshelf_sync {
        sync_bookshelf_slot_props(dim, pos);
    }
    if beehive_harvested {
        sync_beehive_honey_level(dim, pos);
    }
    if result.is_some() {
        update_neighbour_for_output_signal(dim, pos);
    }
    result
}

// ---------------------------------------------------------------------------
// Trial chambers (1.21.1): live `minecraft:vault` and `minecraft:trial_spawner`
// state.
//
// Neither family has a `VanillaBlockEntity` variant — that enum is owned by
// `src/block_entity.rs` — so their runtime state lives in a dimension-scoped
// registry here instead of the P5e store. It is created by
// [`register_trial_chamber_block`] (the interaction path today; structure
// placement and save restore next), advanced by [`tick_trial_chambers`] from
// the same `tick_world_block_entities` pass as the P5e families, and every
// reward stack is rolled by `chest_loot`'s loot engine.
// ---------------------------------------------------------------------------

/// `VaultBlock`'s registry name.
const VAULT_BLOCK_ID: &str = "minecraft:vault";
/// `TrialSpawnerBlock`'s registry name.
const TRIAL_SPAWNER_BLOCK_ID: &str = "minecraft:trial_spawner";
/// `TrialSpawner`'s default `requiredPlayerRange`: the radius a trial spawner
/// detects players in.
const TRIAL_SPAWNER_PLAYER_RANGE: f64 = 14.0;
/// `TrialSpawnerConfig.DEFAULT` `spawnRange`: the horizontal radius a wave mob
/// spawns in around its spawner.
const TRIAL_SPAWNER_SPAWN_RANGE: f64 = 4.0;
/// `TrialSpawner.MAX_MOB_TRACKING_DISTANCE`: a wave mob farther than this from
/// its spawner is untracked (`shouldMobBeUntracked`).
const TRIAL_SPAWNER_TRACK_DISTANCE: f64 = 47.0;
/// `VaultConfig`'s default ranges: the vault activates for a player inside
/// `activationRange` and deactivates once they pass `deactivationRange`.
const VAULT_ACTIVATION_RANGE: f64 = structure_template::VAULT_DEFAULT_ACTIVATION_RANGE;
const VAULT_DEACTIVATION_RANGE: f64 = structure_template::VAULT_DEFAULT_DEACTIVATION_RANGE;

/// One live trial spawner: the wave machine plus the entity its
/// `normal_config.spawn_potentials` names. `spawn_potential` is `None` until a
/// caller that parsed the block entity's config registers it; such a spawner
/// detects players and starts its wave but spawns nothing, and says so once.
struct LiveTrialSpawner {
    state: TrialSpawnerState,
    spawn_potential: Option<String>,
}

/// Ceiling on each live trial-chamber store below. Both are keyed by block
/// position and normally bounded by `register_trial_chamber_block` /
/// `remove_trial_chamber_block` following block set/break, plus the per-tick
/// sweep that drops positions whose block is gone; this is the defensive
/// backstop for a world that streams more chambers than one sweep has visited.
/// An evicted position re-registers on its next block update.
const MAX_LIVE_TRIAL_CHAMBERS: usize = 65_536;

/// Enforce [`MAX_LIVE_TRIAL_CHAMBERS`] on one trial-chamber store by evicting
/// arbitrary excess positions (`HashMap` order is unspecified, so which one goes
/// is not a promise).
fn evict_excess_trial_chambers<V>(map: &mut HashMap<DimBlockPos, V>) {
    while map.len() > MAX_LIVE_TRIAL_CHAMBERS {
        let Some(pos) = map.keys().next().copied() else {
            break;
        };
        map.remove(&pos);
    }
}

fn live_trial_vaults(
) -> &'static Mutex<HashMap<DimBlockPos, crate::chest_loot::TrialVaultState>> {
    static VAULTS: OnceLock<Mutex<HashMap<DimBlockPos, crate::chest_loot::TrialVaultState>>> =
        OnceLock::new();
    VAULTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn live_trial_spawners() -> &'static Mutex<HashMap<DimBlockPos, LiveTrialSpawner>> {
    static SPAWNERS: OnceLock<Mutex<HashMap<DimBlockPos, LiveTrialSpawner>>> = OnceLock::new();
    SPAWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn squared_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum()
}

/// `VaultBlock.OMINOUS` / `TrialSpawnerBlock.OMINOUS`: the block state property
/// that selects the ominous key and reward table, never a field this file owns.
fn trial_chamber_ominous(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.get_prop(state, "ominous").as_deref() == Some("true")
}

/// Write a trial-chamber block state property (`vault_state` /
/// `trial_spawner_state`) back to the world when it changes, exactly as
/// `setVaultState`/`setState` do through `ServerLevel.setBlock`.
fn set_trial_chamber_state_prop(
    dim: DimId,
    (x, y, z): BlockPos,
    reg: &crate::block_registry::BReg,
    state: u32,
    prop: &str,
    value: &str,
) {
    if reg.get_prop(state, prop).as_deref() == Some(value) {
        return;
    }
    let next = reg.with_prop(state, prop, value);
    if next == state {
        return;
    }
    set_block_dim(dim, x, y, z, next);
    note_block_update_dim(dim, x, y, z, next);
}

/// `ServerLevel.setBlock`'s block-entity creation for the trial-chamber pair: a
/// live state for `pos` when the block there is a vault or a trial spawner.
///
/// `spawn_potential` is the `normal_config.spawn_potentials` entity a structure
/// placement or a save restore parsed. `None` leaves a trial spawner's wave
/// unable to spawn, which [`tick_trial_chambers`] reports instead of
/// substituting a mob of its own.
///
/// Returns whether `pos` holds one of the two blocks.
pub(crate) fn register_trial_chamber_block(
    dim: DimId,
    (x, y, z): BlockPos,
    spawn_potential: Option<&str>,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let key = (dim, x, y, z);
    let state = block_at_dim(dim, x, y, z);
    let name = reg.name_of(state);
    if name == VAULT_BLOCK_ID {
        {
            let mut vaults = live_trial_vaults()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            vaults.entry(key).or_insert_with(|| {
                crate::chest_loot::TrialVaultState::new(trial_chamber_ominous(reg, state))
            });
            evict_excess_trial_chambers(&mut vaults);
        }
        return true;
    }
    if name != TRIAL_SPAWNER_BLOCK_ID {
        return false;
    }
    let mut spawners = live_trial_spawners()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spawner = spawners.entry(key).or_insert_with(|| LiveTrialSpawner {
        state: TrialSpawnerState::new(),
        spawn_potential: None,
    });
    // A later registration may fill in the config a first one did not know.
    if spawner.spawn_potential.is_none() {
        spawner.spawn_potential = spawn_potential.map(str::to_owned);
    }
    evict_excess_trial_chambers(&mut spawners);
    true
}

/// Forget a trial-chamber block (broken, or replaced by another block).
pub(crate) fn remove_trial_chamber_block(dim: DimId, (x, y, z): BlockPos) -> bool {
    let key = (dim, x, y, z);
    let vault = live_trial_vaults()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .is_some();
    let spawner = live_trial_spawners()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .is_some();
    vault || spawner
}

/// The eject roll's seed: the block-entity clock mixed with the position, so a
/// vault's reward needs no caller-supplied randomness and stays reproducible
/// per (tick, vault).
fn trial_chamber_seed(dim: DimId, (x, y, z): BlockPos) -> i64 {
    let mut hash = (u64::from(dim.raw()) << 48) ^ 0x9E37_79B9_7F4A_7C15;
    hash = hash.wrapping_mul(31).wrapping_add(u64::from(x as u32));
    hash = hash.wrapping_mul(31).wrapping_add(u64::from(y as u32));
    hash = hash.wrapping_mul(31).wrapping_add(u64::from(z as u32));
    hash = hash
        .wrapping_mul(31)
        .wrapping_add(live_block_entity_time() as u64);
    hash as i64
}

/// One line the first time a vault insert arrives without the acting player's
/// UUID. Vanilla's gate is per-UUID (`VaultServerData.rewardedPlayers`), so an
/// insert that cannot name its player is refused instead of being granted to
/// everybody who asks.
fn note_trial_vault_needs_player_uuid() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: vault insert without the acting player's UUID; the one-time \
             per-player gate cannot be answered, so the key is not consumed"
        );
    }
}

/// One line the first time a trial spawner's wave finds no registered
/// `spawn_potentials` entity, the structure-side fact a placement or save
/// restore has to supply.
fn note_trial_spawner_without_potential(pos: BlockPos) {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: trial spawner at {pos:?} has no registered `spawn_potentials` \
             entity; its wave tracks players but spawns nothing — register the block entity \
             config to spawn"
        );
    }
}

/// `VaultBlock`'s use handler: insert `actor_item` as the vault's key for
/// `player_uuid`.
///
/// Returns `Some(VaultUnlocked(stacks))` when the key matched and the reward
/// table rolled, `Some(Changed)` for a refused insert (wrong key, or this
/// player already took this vault's reward) and for a right-clicked trial
/// spawner, and `None` when `pos` holds neither block.
fn interact_trial_chamber_block(
    dim: DimId,
    pos: BlockPos,
    player_uuid: Option<[u8; 16]>,
    actor_item: Option<&str>,
) -> Option<WorldBlockEntityInteraction> {
    let reg = breg()?;
    let block_state = block_at_dim(dim, pos.0, pos.1, pos.2);
    let name = reg.name_of(block_state);
    if name == TRIAL_SPAWNER_BLOCK_ID {
        return register_trial_chamber_block(dim, pos, None)
            .then_some(WorldBlockEntityInteraction::Changed);
    }
    if name != VAULT_BLOCK_ID {
        return None;
    }
    register_trial_chamber_block(dim, pos, None);
    // `VaultBlockEntity$Server.tick` activates a vault for any player inside
    // `activationRange`, and `canEjectReward` refuses while the state is
    // `inactive`. The acting player reached the block, so they are in range: the
    // activation that tick would have written is applied before the insert.
    set_trial_chamber_state_prop(dim, pos, reg, block_state, "vault_state", "active");
    let Some(key) = actor_item else {
        return Some(WorldBlockEntityInteraction::Changed);
    };
    let Some(player_uuid) = player_uuid else {
        note_trial_vault_needs_player_uuid();
        return Some(WorldBlockEntityInteraction::Changed);
    };
    let seed = trial_chamber_seed(dim, pos);
    let mut vaults = live_trial_vaults()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let vault = vaults.get_mut(&(dim, pos.0, pos.1, pos.2))?;
    Some(match vault.unlock_and_roll(player_uuid, key, seed) {
        Some(items) => WorldBlockEntityInteraction::VaultUnlocked(items),
        None => WorldBlockEntityInteraction::Changed,
    })
}

/// The trial-chamber half of the block-entity tick.
///
/// Vaults get the activation resync `VaultBlockEntity$Server.tick` performs
/// (`vault_state` follows the nearest player between `activationRange` and
/// `deactivationRange`). Trial spawners run the wave: detect players, spawn up
/// to the simultaneous cap, untrack mobs that died, and eject the wave reward
/// through `chest_loot` once every committed mob is gone.
///
/// A `Spawn` event does not hand the new entity's id back to this pass, so the
/// wave re-counts live mobs of its own type inside
/// `MAX_MOB_TRACKING_DISTANCE` instead of holding entity ids — the same
/// "untracked once out of range" rule vanilla applies, without per-entity
/// identity.
fn tick_trial_chambers(
    dim: DimId,
    nearby_players: &[[f64; 3]],
    live_mobs: &[LiveMobSnapshot],
    reg: Option<&crate::block_registry::BReg>,
    rng: &mut WorldMechanismLcg,
    events: &mut Vec<WorldBlockEntityEvent>,
) {
    let Some(reg) = reg else {
        return;
    };
    // Vaults: activation resync, then drop the ones whose block is gone.
    {
        let vaults = live_trial_vaults()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut stale: Vec<DimBlockPos> = Vec::new();
        for &(vault_dim, x, y, z) in vaults.keys() {
            if vault_dim != dim {
                continue;
            }
            let pos = (x, y, z);
            let state = block_at_dim(dim, x, y, z);
            if reg.name_of(state) != VAULT_BLOCK_ID {
                stale.push((dim, x, y, z));
                continue;
            }
            let center = [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
            let nearest = nearby_players
                .iter()
                .map(|player| squared_distance(*player, center))
                .fold(f64::INFINITY, f64::min);
            let vault_state = reg.get_prop(state, "vault_state");
            if matches!(vault_state.as_deref(), Some("unlocking" | "ejecting")) {
                continue;
            }
            let active = vault_state.as_deref() != Some("inactive");
            if !active && nearest <= VAULT_ACTIVATION_RANGE.powi(2) {
                set_trial_chamber_state_prop(dim, pos, reg, state, "vault_state", "active");
            } else if active && nearest > VAULT_DEACTIVATION_RANGE.powi(2) {
                set_trial_chamber_state_prop(dim, pos, reg, state, "vault_state", "inactive");
            }
        }
        drop(vaults);
        for (stale_dim, x, y, z) in stale {
            remove_trial_chamber_block(stale_dim, (x, y, z));
        }
    }

    let keys: Vec<DimBlockPos> = {
        let spawners = live_trial_spawners()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut keys: Vec<DimBlockPos> = spawners
            .keys()
            .copied()
            .filter(|&(spawner_dim, ..)| spawner_dim == dim)
            .collect();
        // Deterministic order: the RNG draws must not follow `HashMap` order.
        keys.sort_unstable();
        keys
    };
    if keys.is_empty() {
        return;
    }
    let mut spawners = live_trial_spawners()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for key in keys {
        let (_, x, y, z) = key;
        let pos = (x, y, z);
        let state = block_at_dim(dim, x, y, z);
        if reg.name_of(state) != TRIAL_SPAWNER_BLOCK_ID {
            spawners.remove(&key);
            continue;
        }
        let center = [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
        let detected = nearby_players
            .iter()
            .filter(|player| squared_distance(**player, center) <= TRIAL_SPAWNER_PLAYER_RANGE.powi(2))
            .count();
        let Some(spawner) = spawners.get_mut(&key) else {
            continue;
        };
        // `TrialSpawnerData.tryDetectPlayers`: the scan replaces the detected set
        // and an omen carrier flips the trial ominous (the `ominous` block state).
        spawner
            .state
            .observe_players(detected, trial_chamber_ominous(reg, state));
        spawner.state.tick();
        if detected == 0 {
            continue;
        }
        let Some(potential) = spawner.spawn_potential.clone() else {
            note_trial_spawner_without_potential(pos);
            continue;
        };
        // Wave mobs still inside the tracking radius are alive; the rest of the
        // committed wave counts as killed.
        let alive = live_mobs
            .iter()
            .filter(|mob| mob.alive)
            .filter(|mob| {
                entity_spec_by_id(mob.etype).is_some_and(|spec| spec.name == potential.as_str())
            })
            .filter(|mob| squared_distance(mob.pos, center) <= TRIAL_SPAWNER_TRACK_DISTANCE.powi(2))
            .count() as u32;
        let spawned = spawner.state.spawned_count();
        let killed = spawned.saturating_sub(alive);
        if killed > spawner.state.killed_count() {
            spawner
                .state
                .record_killed(killed - spawner.state.killed_count());
        }
        if spawner.state.wave_complete() {
            let seed = trial_chamber_seed(dim, pos);
            let ejected = spawner.state.finish_wave(seed);
            for (index, item) in ejected.iter().enumerate() {
                // `Cooked` carries one item, so a stack of `count` ejects that
                // many events (`main.rs` materializes one entity each).
                for _ in 0..item.count.max(1) {
                    events.push(WorldBlockEntityEvent::Cooked {
                        pos,
                        slot: index,
                        item: item.item.clone(),
                    });
                }
            }
            continue;
        }
        let to_spawn = spawner.state.mobs_to_spawn();
        for _ in 0..to_spawn {
            let offset = |rng: &mut WorldMechanismLcg| {
                let a = f64::from(rng.next_bits(24)) / f64::from(1 << 24);
                (a * 2.0 - 1.0) * TRIAL_SPAWNER_SPAWN_RANGE
            };
            let location = [
                center[0] + offset(rng),
                f64::from(y) + f64::from(rng.next_int(3)) - 1.0,
                center[2] + offset(rng),
            ];
            events.push(WorldBlockEntityEvent::Spawn {
                pos,
                entity_id: potential.clone(),
                location,
            });
        }
        spawner.state.record_spawned(to_spawn);
    }
}

/// Vanilla keeps `honey_level` on the beehive/bee-nest blockstate
/// (`BeehiveBlockEntity.getHoneyLevel(state)`), not in the entity — mirror the
/// entity's level onto the `honey_level` prop after harvests and occupant
/// ticks so comparators and the block model stay in sync. Dimension-aware.
pub(crate) fn sync_beehive_honey_level(dim: DimId, pos: BlockPos) {
    let Some(reg) = breg() else { return };
    let level = {
        let store = lock_world_block_entities();
        let Some(VanillaBlockEntity::Beehive(hive)) =
            store.get(&(dim, pos.0, pos.1, pos.2))
        else {
            return;
        };
        hive.honey_level.min(5).to_string()
    };
    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    let next = reg.with_prop(state, "honey_level", &level);
    if next != state {
        set_block_dim(dim, pos.0, pos.1, pos.2, next);
    }
}

/// `ChiseledBookShelfBlock` keeps one `slot_N_occupied` blockstate property per
/// slot; vanilla rewrites the whole set on every insert/remove. Rebuilds all
/// six from the live entity — dimension-aware, never a hardcoded dimension.
fn sync_bookshelf_slot_props(dim: DimId, pos: BlockPos) {
    let Some(reg) = breg() else { return };
    let occupied: [bool; 6] = {
        let store = lock_world_block_entities();
        let Some(VanillaBlockEntity::ChiseledBookshelf(shelf)) =
            store.get(&(dim, pos.0, pos.1, pos.2))
        else {
            return;
        };
        std::array::from_fn(|slot| shelf.slots[slot].is_some())
    };
    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    let mut next = state;
    for (slot, occupied) in occupied.iter().enumerate() {
        next = reg.with_prop(
            next,
            &format!("slot_{slot}_occupied"),
            if *occupied { "true" } else { "false" },
        );
    }
    if next != state {
        set_block_dim(dim, pos.0, pos.1, pos.2, next);
    }
}

fn cached_be_tick_positions(
    store: &HashMap<DimBlockPos, VanillaBlockEntity>,
    dim: DimId,
    fingerprint: u128,
    counts: &BeDimCounts,
) -> Arc<Vec<BlockPos>> {
    let mut cache = be_tick_positions().lock().unwrap_or_else(|e| e.into_inner());
    match cache.get(&dim) {
        Some(entry) if entry.fingerprint == fingerprint => {
            counts.hits.fetch_add(1, Ordering::Relaxed);
            entry.positions.clone()
        }
        _ => {
            counts.rebuilds.fetch_add(1, Ordering::Relaxed);
            let mut positions: Vec<(i32, i32, i32)> = store
                .iter()
                .filter(|(&(d, _, _, _), entity)| d == dim && be_tick_kind(entity) != 0)
                .map(|(&(_, x, y, z), _)| (x, y, z))
                .collect();
            // HashMap iteration order is randomized. Sort positions for
            // deterministic spawner randomness and event order across
            // runs and insertion histories — only on rebuild now.
            positions.sort_unstable();
            let positions = Arc::new(positions);
            cache.insert(
                dim,
                BeTickPositions {
                    fingerprint,
                    positions: positions.clone(),
                },
            );
            positions
        }
    }
}

fn tick_campfire(
    dim: DimId,
    fire: &mut CampfireBlockEntity,
    lit: bool,
    pos: BlockPos,
    events: &mut Vec<WorldBlockEntityEvent>,
) {
    if !lit && fire.slots.iter().flatten().all(|(_, elapsed, _)| *elapsed == 0) {
        return;
    }
    for (slot, input) in fire.tick(lit) {
        let cooked = BlockEntityItem::new(&input, 1).and_then(|item| live_campfire_result(&item));
        if let Some(item) = cooked {
            events.push(WorldBlockEntityEvent::Cooked {
                pos,
                slot,
                item: item.id.to_string(),
            });
            continue;
        }
        // `CampfireBlockEntity.cookTick`: the finished stack is the recipe
        // result when a campfire recipe exists and the raw input otherwise, and
        // either way it is dropped as an item entity — it is never put back into
        // the cooking slot.
        if let Some(item) = name_to_item(&input) {
            drop_live_stack_dim(
                dim,
                (
                    f64::from(pos.0) + 0.5,
                    f64::from(pos.1) + 0.5,
                    f64::from(pos.2) + 0.5,
                ),
                (item, 1, Vec::new()),
            );
        }
    }
}

/// `Entity.isInWaterOrRain` for the snapshot the block-entity pass reads: the
/// feet cell is water, or the dimension is raining. Only the conduit's hostile
/// scan reads the flag, so only `Enemy`-shaped mobs pay for the probe. Runs with
/// no registry guard held, and `block_at_cached_dim` is the overlay/store/band
/// probe, so a streamed cell never pays a worldgen evaluation under the world
/// lock.
fn mark_mobs_in_water_or_rain(dim: DimId, mobs: &mut [LiveMobSnapshot]) {
    let raining = RAINING.load(Ordering::Relaxed) != 0;
    let Some(reg) = breg() else { return };
    for mob in mobs.iter_mut() {
        let hostile = entity_spec_by_id(mob.etype)
            .is_some_and(|spec| {
                spec.category == EntityMobCategory::Monster && spec.max_health > 0.0
            });
        if !hostile {
            continue;
        }
        let (x, y, z) = (
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        mob.in_water_or_rain = raining
            || reg.name_of(block_at_cached_dim(dim, x, y, z)) == "minecraft:water";
    }
}

/// One live mob by entity id, cloned out so the caller applies damage and
/// packets with no registry guard held.
fn live_mob_arc(eid: i32) -> Option<Arc<Mob>> {
    mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|mob| mob.eid == eid)
        .cloned()
}

/// Take a live mob out of the world, or `None` when it is already gone.
fn take_live_mob(dim: DimId, eid: i32) -> Option<Arc<Mob>> {
    let mut live = mobs().lock().unwrap_or_else(|e| e.into_inner());
    let index = live
        .iter()
        .position(|mob| mob.eid == eid && mob.dim == dim)?;
    Some(live.remove(index))
}

/// Push a live mob back into the world, honoring [`MOB_CAP`] like every other
/// spawn lane. Returns the accepted entity id.
fn push_live_mob(mob: Arc<Mob>) -> Option<i32> {
    let mut live = mobs().lock().unwrap_or_else(|e| e.into_inner());
    if live.len() >= MOB_CAP {
        return None;
    }
    let eid = mob.eid;
    live.push(mob);
    Some(eid)
}

/// Build one live mob the way every spawn lane does, so a hive that releases
/// an occupant under `server_ticks`/UUID rules yields a real entity.
fn spawn_live_mob(dim: DimId, entity_id: &str, location: [f64; 3], yaw: f32) -> Option<Arc<Mob>> {
    let etype = name_to_etype(entity_id)?;
    let mut uuid = [0u8; 16];
    if !os_fill_random(&mut uuid) {
        return None;
    }
    uuid[6] = (uuid[6] & 15) | 64;
    uuid[8] = (uuid[8] & 63) | 128;
    Some(Arc::new(Mob {
        dim,
        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
        uuid,
        etype,
        pos: Mutex::new((location[0], location[1], location[2], yaw, 0.0)),
        hp: Mutex::new(default_mob_hp(entity_id)),
        last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
        hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
        last_hurt_tick: Mutex::new(None),
        vel: Mutex::new([0.0; 3]),
        fuse: Mutex::new(0),
        fire_ticks: Mutex::new(0),
        love: Mutex::new(0),
        air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
    }))
}

/// The conduit's hunting hit as vanilla applies it:
/// `updateDestroyTarget` calls `destroyTarget.hurt(level.damageSources().magic(),
/// 4.0F)`, so the hit enters the ordinary `LivingEntity.hurt` lane — the
/// universal entity-damage pre-hook first (a mod may cancel or scale it), then
/// the ten-game-tick invulnerability window (`mob_melee_hurt_gate` is that
/// window, not melee mitigation: `magic` bypasses armor), then the hp write,
/// the hurt animation and, at zero hp, the shared death lane.
fn apply_conduit_magic_damage(eid: i32, amount: f32) {
    let Some(mob) = live_mob_arc(eid) else { return };
    let Some(amount) = live_mod_entity_damage_pre(amount) else {
        return;
    };
    let Some(accepted) = mob_melee_hurt_gate(&mob, amount) else {
        return;
    };
    let hp = {
        let mut current = mob.hp.lock().unwrap_or_else(|e| e.into_inner());
        *current -= accepted;
        *current
    };
    broadcast_seen(eid, |_| (0x24, hurt_anim(eid)));
    mob_hurt_sound_eid(eid);
    if hp <= 0.0 {
        let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        kill_mob_memory_credit(eid, mob.etype, mx, my, mz);
    }
}

/// `CampfireBlock.SMOKE_DISTANCE` (1.21.1 `dgm.h`): how many blocks below a
/// hive `isSmokeyPos` scans for a smoking campfire.
const CAMPFIRE_SMOKE_DISTANCE: i32 = 5;

/// `CampfireBlock.isLitCampfire` (1.21.1 `dgm.g`):
/// `state.hasProperty(LIT) && state.is(BlockTags.CAMPFIRES) && state.getValue(LIT)`.
/// Both vanilla campfires sit in `#minecraft:campfires` and carry `lit`, so a
/// soul campfire counts only while lit. Reading the tag plus the prop is the
/// state-based equivalent of the property/tag bytecode.
fn is_lit_campfire(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.in_tag(state, "minecraft:campfires")
        && reg.get_prop(state, "lit").as_deref() == Some("true")
}

/// The occlusion half of `CampfireBlock.isSmokeyPos` (1.21.1 `dgm.a`):
/// `Shapes.joinIsNotEmpty(VIRTUAL_FENCE_POST, state.getCollisionShape(...),
/// BooleanOp.AND)`, where `VIRTUAL_FENCE_POST` is `box(6,0,6,10,16,10)` — the
/// central post column x,z in [6/16, 10/16] over the full block height. The
/// registry's `collision_boxes` are the per-state `getCollisionShape` geometry
/// in block units (recorded at the origin with an empty collision context,
/// which is what the 3-argument call answers for these blocks), so the AND-join
/// is exact box overlap with that column; strict inequalities match vanilla's
/// discrete-voxel rule that face-touching boxes do not intersect. Vanilla
/// passes the hive's pos to `getCollisionShape`, not the scanned cell's; the
/// per-state table cannot reproduce pos-dependent shape overrides, and no
/// such override exists among the blocks a smoke column meets in practice.
fn collision_blocks_smoke_post(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.collision_boxes(state).any(|(lo, hi)| {
        hi[0] > 6.0 / 16.0
            && lo[0] < 10.0 / 16.0
            && hi[1] > 0.0
            && lo[1] < 1.0
            && hi[2] > 6.0 / 16.0
            && lo[2] < 10.0 / 16.0
    })
}

/// `BeehiveBlockEntity.isSedated` (1.21.1 `dqe.j`) delegates straight to
/// `CampfireBlock.isSmokeyPos(level, hivePos)` (`dgm.a`): scan i = 1..=5
/// straight down from the hive. A lit campfire at i sedates. Otherwise, if the
/// block at i has a collision shape intersecting the smoke-post column, the
/// scan stops and the answer is whether the block at i+1 is a lit campfire.
/// Dimension-aware.
fn hive_is_sedated(reg: &crate::block_registry::BReg, dim: DimId, (x, y, z): BlockPos) -> bool {
    for i in 1..=CAMPFIRE_SMOKE_DISTANCE {
        let state = block_at_cached_dim(dim, x, y - i, z);
        if is_lit_campfire(reg, state) {
            return true;
        }
        if collision_blocks_smoke_post(reg, state) {
            return is_lit_campfire(reg, block_at_cached_dim(dim, x, y - i - 1, z));
        }
    }
    false
}

/// `BeehiveBlockEntity.isFireNearby` (1.21.1 `dqe.b`): the 3x3x3 around the
/// hive tested with `getBlock() instanceof FireBlock` (`diy`). Only normal
/// `minecraft:fire` is a `FireBlock` — soul fire (`dnk` extends `BaseFireBlock`)
/// and campfires are not — so in this state-based model the exact vanilla
/// predicate is the `minecraft:fire` name. Vanilla uses this for the emergency
/// release (`setChanged`) and for `Bee.isHiveNearFire` (`cff.gC`), which
/// `wantsToEnterHive` negates to gate hive entry — never for sedation.
/// Dimension-aware.
fn hive_fire_nearby(reg: &crate::block_registry::BReg, dim: DimId, (x, y, z): BlockPos) -> bool {
    for dy in -1..=1 {
        for dx in -1..=1 {
            for dz in -1..=1 {
                if reg.name_of(block_at_cached_dim(dim, x + dx, y + dy, z + dz)) == "minecraft:fire"
                {
                    return true;
                }
            }
        }
    }
    false
}

/// The beehive family the break path and the block-entity table both accept:
/// the vanilla `#minecraft:beehives` tag when a data pack supplies it, else the
/// two vanilla block ids. A modded hive that joins the tag is wired by data
/// alone, with no code change.
fn beehive_block(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.in_tag(state, "minecraft:beehives")
        || matches!(reg.name_of(state), "minecraft:beehive" | "minecraft:bee_nest")
}

/// `BeaconBlockEntity.updateBase` checks `#minecraft:beacon_base_blocks` rather
/// than a hardcoded block-name list so datapacks/mods can extend valid pyramid
/// materials.
fn beacon_base_block(reg: &crate::block_registry::BReg, state: u32) -> bool {
    reg.in_tag(state, "minecraft:beacon_base_blocks")
}

/// What the live dig path needs after a beehive cell breaks, mirroring
/// `BeehiveBlock.playerDestroy` → `BeehiveBlockEntity.tryEnterHive`/`on_break`.
pub(crate) struct BeehiveBreak {
    /// Occupants that survive inside the dropped item (Silk Touch only).
    pub(crate) kept: Vec<BeeOccupant>,
    /// Occupants released into the world as live bees.
    pub(crate) released: Vec<BeeOccupant>,
    /// Whether the released bees turn hostile (`!isSedated`, i.e.
    /// `!CampfireBlock.isSmokeyPos` below the hive).
    pub(crate) angers_bees: bool,
}

/// Release one stored occupant as a live bee at the hive. An occupant whose
/// entity id names nothing this registry can instantiate is still accounted
/// for in [`BeehiveBreak`] — the component payload keeps it — but no phantom
/// entity is created for it.
fn release_hive_occupant(dim: DimId, pos: BlockPos, occupant: &BeeOccupant) {
    let location = [
        f64::from(pos.0) + 0.5,
        f64::from(pos.1) + 0.5,
        f64::from(pos.2) + 0.5,
    ];
    if let Some(mob) = spawn_live_mob(dim, &occupant.entity_id, location, 0.0) {
        let _ = push_live_mob(mob);
    }
}

/// `BeehiveBlock.playerDestroy` for the live dig path: Silk Touch moves every
/// occupant onto the dropped item (`on_break`'s kept half), otherwise the hive
/// empties and each occupant becomes a live bee. The anger flag is the
/// `isSedated` reading (`CampfireBlock.isSmokeyPos` below the hive) that
/// `emptyAllLivingFromHive` applies to the released colony.
pub(crate) fn break_world_beehive(
    dim: DimId,
    pos: BlockPos,
    broken: u32,
    silk_touch: bool,
) -> Option<BeehiveBreak> {
    let reg = breg()?;
    if !beehive_block(reg, broken) {
        return None;
    }
    let sedated = hive_is_sedated(reg, dim, pos);
    let outcome = {
        let mut store = lock_world_block_entities();
        let Some(VanillaBlockEntity::Beehive(hive)) =
            store.get_mut(&(dim, pos.0, pos.1, pos.2))
        else {
            return None;
        };
        let outcome = hive.on_break(silk_touch, sedated);
        store.remove(&(dim, pos.0, pos.1, pos.2));
        outcome
    };
    let (kept, released, angers_bees) = outcome;
    for occupant in &released {
        release_hive_occupant(dim, pos, occupant);
    }
    Some(BeehiveBreak {
        kept,
        released,
        angers_bees,
    })
}

/// `minecraft:bees` wire payload for a Silk Touch hive drop: a varint count,
/// then per occupant the network NBT (`BeehiveBlockEntity.Occupant.entity_data`,
/// here the `id` the occupant was stored under) and the two occupation ints.
/// Occupant ids this build does not model are written verbatim, so a modded bee
/// survives the break instead of being dropped.
pub(crate) fn beehive_bees_component(occupants: &[BeeOccupant]) -> Option<Comps> {
    if occupants.is_empty() {
        return None;
    }
    let mut data = Vec::new();
    let count = i64::try_from(occupants.len()).ok()?;
    write_varint(&mut data, count);
    for occupant in occupants {
        let entity_data = block_entity_compound([(
            "id",
            block_entity_string(&occupant.entity_id),
        )]);
        data.extend_from_slice(&crate::nbt::write_network_nbt(&entity_data).ok()?);
        write_varint(&mut data, i64::from(occupant.ticks_in_hive));
        write_varint(&mut data, i64::from(occupant.min_occupation_ticks));
    }
    Some(vec![(COMP_BEES, data)])
}

/// The entity a hive admits. Vanilla's goal names `Bee` directly and 1.21.1
/// has no entity-type tag for it, so the predicate matches the `bee` id path in
/// any namespace: a modded bee that reuses the path is admitted, and the hive
/// stores that mod's own entity id as the occupant, so the release round-trips
/// instead of degrading to a vanilla bee.
fn hive_admits_bee(entity_id: &str) -> bool {
    entity_id.rsplit(':').next() == Some("bee")
}

/// `BeehiveBlockEntity.tryEnterHive` from the live world side: a bee that
/// reached its nest is removed from the world and stored as an occupant, which
/// is exactly what vanilla's `tryEnterHive` does with the entity. The three
/// registry accesses happen in sequence with no guard overlapping.
fn admit_live_bee_into_hive(dim: DimId, pos: BlockPos, eid: i32) -> bool {
    let has_room = {
        let store = lock_world_block_entities();
        matches!(
            store.get(&(dim, pos.0, pos.1, pos.2)),
            Some(VanillaBlockEntity::Beehive(hive))
                if hive.occupants.len() < BEEHIVE_MAX_OCCUPANTS
        )
    };
    if !has_room {
        return false;
    }
    let Some(bee) = take_live_mob(dim, eid) else {
        return false;
    };
    let entity_id = entity_spec_by_id(bee.etype)
        .map_or_else(|| "minecraft:bee".to_string(), |spec| spec.name.to_string());
    let stored = {
        let mut store = lock_world_block_entities();
        match store.get_mut(&(dim, pos.0, pos.1, pos.2)) {
            Some(VanillaBlockEntity::Beehive(hive)) => hive.try_enter_hive(&entity_id, false),
            _ => false,
        }
    };
    if !stored {
        // The hive filled or vanished between the two phases: the bee stays a
        // live entity rather than being dropped on the floor of the registry.
        let _ = push_live_mob(bee);
    }
    stored
}

/// Advance every registered ticking entity for one world tick and return the
/// effects to be committed by the simulation owner after releasing the mutex.
/// `nearby_players` contains positions from `dim` in stable caller order.
pub(crate) fn tick_world_block_entities(
    dim: DimId,
    world_tick: u64,
    nearby_players: &[[f64; 3]],
    rand_seed: u64,
) -> Vec<WorldBlockEntityEvent> {
    let mut store = lock_world_block_entities();
    if store.is_empty() {
        return Vec::new();
    }
    let (fingerprint, needs_mobs) = be_dim_tick_state(&store, dim, nearby_players);
    let counts = be_counts_for(dim);
    let mut positions = cached_be_tick_positions(&store, dim, fingerprint, &counts);
    if positions.is_empty() {
        return Vec::new();
    }

    let mut scratch = BE_TICK_SCRATCH.with(|cell| cell.take());
    if needs_mobs {
        // Take the mob snapshot without holding the block-entity registry.
        drop(store);
        {
            let live = mobs().lock().unwrap_or_else(|e| e.into_inner());
            scratch.live_mobs.extend(
                live.iter()
                    .filter(|mob| mob.dim == dim)
                    .map(|mob| {
                        let pos = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                        LiveMobSnapshot {
                            eid: mob.eid,
                            etype: mob.etype,
                            pos: [pos.0, pos.1, pos.2],
                            alive: *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0,
                            // Filled below: the water probe reads blocks, and
                            // the mob registry guard is gone by then.
                            in_water_or_rain: false,
                        }
                    }),
            );
        }
        mark_mobs_in_water_or_rain(dim, &mut scratch.live_mobs);
        store = lock_world_block_entities();
        // Save restoration or a direct write can change the registry while unlocked.
        let current = be_dim_tick_state(&store, dim, &[]).0;
        if current != fingerprint {
            positions = cached_be_tick_positions(&store, dim, current, &counts);
        }
    }
    let reg = breg();
    let mut rng = WorldMechanismLcg::new(rand_seed ^ world_tick);
    let mut events = Vec::new();
    // Hives whose occupant tick released bees need their `honey_level`
    // blockstate prop resynced after the store lock drops.
    let mut beehive_sync: Vec<BlockPos> = Vec::new();
    // `(entity id, damage)` the hunting pass decided this tick. The hit lands
    // after the store guard drops, so no registry pair is held at once.
    let mut conduit_hits: Vec<(i32, f32)> = Vec::new();
    // `(hive, entity id)` admissions the hive pass wants. Vanilla's
    // `tryEnterHive` takes the bee out of the world, so the move happens once
    // the store guard is gone too.
    let mut hive_admissions: Vec<(BlockPos, i32)> = Vec::new();
    // Crafters whose last applied powered state the redstone pass may since
    // have changed are re-polled after the store lock is released.
    for &(x, y, z) in positions.iter() {
        let pos = (x, y, z);
        let Some(entity) = store.get_mut(&(dim, x, y, z)) else { continue };
        // Idle sleep: a machine whose tick is provably a no-op is skipped
        // before dispatch. The predicate reads live state every tick, so any
        // register/interact/item/redstone/load mutation wakes the machine on
        // the very next pass — no wake bookkeeping to invalidate.
        let idle = match &*entity {
            // `tick` on four empty slots returns nothing and mutates
            // nothing, lit or not; `place` wakes it.
            VanillaBlockEntity::Campfire(fire) => fire.slots.iter().all(Option::is_none),
            // `brewing_inert` is exact: `tick` would return `Idle` without
            // touching a field.
            VanillaBlockEntity::BrewingStand(stand) => brewing_inert(stand),
            VanillaBlockEntity::MobSpawner(_) => nearby_players.is_empty(),
            VanillaBlockEntity::Jukebox(jukebox) => {
                jukebox.record_item.is_none() || jukebox.ticks_since_song_started == u64::MAX
            }
            // The beacon only acts on its 80-tick pulse.
            VanillaBlockEntity::Beacon(_) => !world_tick.is_multiple_of(80),
            // A conduit only acts on its 40-tick rescan boundary.
            VanillaBlockEntity::Conduit(_) => !ConduitState::rescan_due(world_tick as i64),
            _ => false,
        };
        if idle {
            counts.skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        counts.dispatched.fetch_add(1, Ordering::Relaxed);
        match entity {
            VanillaBlockEntity::Campfire(fire) => {
                let lit = reg.is_some_and(|reg| {
                    reg.get_prop(block_at_dim(dim, x, y, z), "lit").as_deref() == Some("true")
                });
                tick_campfire(dim, fire, lit, pos, &mut events);
            }
            VanillaBlockEntity::BrewingStand(stand) => {
                if let BrewingTick::Completed { ejected_glass_bottle } = stand.tick() {
                    events.push(WorldBlockEntityEvent::Brewed { pos, ejected_glass_bottle });
                }
            }
            VanillaBlockEntity::MobSpawner(spawner) => {
                if !spawner_has_player(spawner, pos, nearby_players) || !spawner.delay_tick() {
                    continue;
                }
                let center = [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
                let range = f64::from(spawner.spawn_range);
                let kind = entity_spec_by_name(&spawner.entity_id)
                    .filter(|spec| spec.max_health > 0.0)
                    .map(|spec| spec.id);
                let existing = scratch.live_mobs.iter().filter(|mob| {
                    Some(mob.etype) == kind &&
                        (0..3).all(|i| (mob.pos[i] - center[i]).abs() <= range)
                }).count();
                let spawn_count = if kind.is_some() { spawner.spawn_count } else { 0 };
                for admitted in (existing..).take(usize::from(spawn_count)) {
                    if admitted >= usize::from(spawner.max_nearby_entities) {
                        break;
                    }
                    let offset = |rng: &mut WorldMechanismLcg| {
                        let a = f64::from(rng.next_bits(24)) / f64::from(1 << 24);
                        let b = f64::from(rng.next_bits(24)) / f64::from(1 << 24);
                        (a - b) * range
                    };
                    let location = [
                        center[0] + offset(&mut rng),
                        f64::from(y) + f64::from(rng.next_int(3)) - 1.0,
                        center[2] + offset(&mut rng),
                    ];
                    events.push(WorldBlockEntityEvent::Spawn {
                        pos,
                        entity_id: spawner.entity_id.clone(),
                        location,
                    });
                }
                let random = rng.next_bits(24) as f32 / (1 << 24) as f32;
                spawner.reset_delay(random);
            }
            VanillaBlockEntity::Jukebox(jukebox) => {
                jukebox.ticks_since_song_started += 1;
            }
            VanillaBlockEntity::Crafter(crafter) => {
                scratch.crafter_power.push((pos, crafter.triggered));
            }
            VanillaBlockEntity::Beacon(beacon) => {
                let Some(reg) = reg else { continue };
                // `BeaconBlockEntity.updateBase`: the pyramid depth is independent
                // of the beam, so a roofed beacon keeps its buff tier here. Only
                // the 80-tick effect application below is gated on the beam.
                beacon.levels = beacon_pyramid_levels(y, dim.min_y(), |dx, dy, dz| {
                    let state = block_at_dim(dim, x + dx, y + dy, z + dz);
                    beacon_base_block(reg, state)
                });
                if beacon.levels == 0 || beacon.primary_effect.is_none() || nearby_players.is_empty() {
                    continue;
                }
                // `BeaconBlockEntity.tick` applies the powers only while
                // `!beamSections.isEmpty()`: the beam scan starts at the beacon
                // block itself (a white `BeaconBeamBlock`), climbs through cells
                // whose light block is below 15 or that are bedrock, and clears
                // the section list on the first other opaque block. A blocked
                // beam therefore suppresses the effect pass without touching
                // `levels`.
                let beam_unobstructed = (y + 1..dim.min_y() + dim.height()).all(|above| {
                    let state = block_at_dim(dim, x, above, z);
                    reg.opacity_of(state) < 15 || reg.name_of(state) == "minecraft:bedrock"
                });
                if !beam_unobstructed {
                    continue;
                }
                let (primary, secondary) = beacon.active_effects();
                let radius_sq = f64::from(beacon.effect_range()).powi(2);
                for (player, at) in nearby_players.iter().enumerate() {
                    let distance_sq = (at[0] - f64::from(x) - 0.5).powi(2)
                        + (at[1] - f64::from(y) - 0.5).powi(2)
                        + (at[2] - f64::from(z) - 0.5).powi(2);
                    if distance_sq > radius_sq { continue; }
                    if let Some(effect) = &primary {
                        events.push(WorldBlockEntityEvent::BeaconEffect {
                            pos, player, effect: effect.clone(),
                            amplifier: u8::from(secondary.as_ref() == Some(effect)),
                            duration_ticks: beacon.effect_duration_ticks(),
                        });
                    }
                    if let Some(effect) = &secondary {
                        if primary.as_ref() != Some(effect) {
                            events.push(WorldBlockEntityEvent::BeaconEffect {
                                pos, player, effect: effect.clone(), amplifier: 0,
                                duration_ticks: beacon.effect_duration_ticks(),
                            });
                        }
                    }
                }
            }
            VanillaBlockEntity::Conduit(conduit) => {
                // `ConduitBlockEntity.serverTick`: the frame rescan, the
                // `conduit_power` grant and the hunting pass all run only
                // when `game_time % 40 == 0`.
                let Some(reg) = reg else { continue };
                let count = ConduitState::scan_frame_blocks(
                    |dx, dy, dz| reg.has_water(block_at_dim(dim, x + dx, y + dy, z + dz)),
                    |dx, dy, dz| {
                        matches!(
                            reg.name_of(block_at_dim(dim, x + dx, y + dy, z + dz)),
                            "minecraft:prismarine" | "minecraft:prismarine_bricks"
                                | "minecraft:sea_lantern" | "minecraft:dark_prismarine"
                        )
                    },
                );
                conduit.commit_scan(count);
                if conduit.active && !nearby_players.is_empty() {
                    // `isInWaterOrRain` approximated by the block at the
                    // player's feet plus the dimension's rain flag.
                    let raining = RAINING.load(Ordering::Relaxed) != 0;
                    let wet_players: Vec<(f64, f64, f64, bool)> = nearby_players
                        .iter()
                        .map(|at| {
                            let wet = raining
                                || reg.has_water(block_at_dim(
                                    dim,
                                    at[0].floor() as i32,
                                    at[1].floor() as i32,
                                    at[2].floor() as i32,
                                ));
                            (at[0], at[1], at[2], wet)
                        })
                        .collect();
                    for player in conduit.effect_targets((x, y, z), &wet_players) {
                        // `conduit_power` for 260 ticks at amplifier 0 — the
                        // BeaconEffect channel is the tick's player-effect
                        // grant.
                        events.push(WorldBlockEntityEvent::BeaconEffect {
                            pos,
                            player,
                            effect: "minecraft:conduit_power".into(),
                            amplifier: 0,
                            duration_ticks: CONDUIT_EFFECT_DURATION_TICKS,
                        });
                    }
                }
                if conduit.hunting {
                    let center = [
                        f64::from(x) + 0.5,
                        f64::from(y) + 0.5,
                        f64::from(z) + 0.5,
                    ];
                    // `updateDestroyTarget`'s predicate is
                    // `entity instanceof Enemy && entity.isInWaterOrRain()`,
                    // inside the block box inflated by `KILL_RANGE` (8.0). The
                    // monster category is the `Enemy` equivalent; `alive` is
                    // `Entity.isAlive`; `in_water_or_rain` is the snapshot's
                    // probe. Vanilla picks the new target uniformly at random
                    // from that filtered list.
                    let candidates: Vec<(String, bool, f64)> = scratch
                        .live_mobs
                        .iter()
                        .filter_map(|mob| {
                            let spec = entity_spec_by_id(mob.etype)?;
                            (spec.category == EntityMobCategory::Monster
                                && spec.max_health > 0.0
                                && mob.in_water_or_rain)
                                .then(|| {
                                    (
                                        spec.name.to_string(),
                                        mob.alive,
                                        (mob.pos[0] - center[0]).powi(2)
                                            + (mob.pos[1] - center[1]).powi(2)
                                            + (mob.pos[2] - center[2]).powi(2),
                                    )
                                })
                        })
                        .collect();
                    if let Some((target, damage)) = conduit.hunt_tick(&candidates) {
                        // The name-keyed model ties a target to the nearest
                        // matching live mob inside the same 8.0 bubble; the
                        // damage itself is applied after the store guard drops.
                        let nearest = scratch
                            .live_mobs
                            .iter()
                            .filter(|mob| mob.alive && mob.in_water_or_rain)
                            .filter(|mob| {
                                entity_spec_by_id(mob.etype)
                                    .is_some_and(|spec| spec.name == target)
                            })
                            .map(|mob| {
                                (
                                    mob.eid,
                                    (mob.pos[0] - center[0]).powi(2)
                                        + (mob.pos[1] - center[1]).powi(2)
                                        + (mob.pos[2] - center[2]).powi(2),
                                )
                            })
                            .filter(|&(_, distance_sq)| distance_sq < CONDUIT_ATTACK_RANGE_SQ)
                            .min_by(|a, b| a.1.total_cmp(&b.1));
                        if let Some((eid, _)) = nearest {
                            conduit_hits.push((eid, damage));
                        }
                    }
                }
            }
            VanillaBlockEntity::Beehive(hive) => {
                // `BeehiveBlockEntity.serverTick` → `tickOccupants`: a bee
                // leaves once `ticks_in_hive` passes its occupation minimum
                // and the world allows it — day and no rain. Released bees
                // become live `Spawn` events; nectar releases raise
                // `honey_level`, resynced after the store lock drops.
                let raining = RAINING.load(Ordering::Relaxed) != 0;
                let day = WORLD_TIME.load(Ordering::Relaxed) % 24_000 < 12_000;
                // `Bee$BeeEnterHiveGoal.canBeeUse`: a bee enters from within
                // two blocks of its nest (`BlockPos.closerThan(2.0)`) while the
                // hive has room, when it wants to — `Bee.wantsToEnterHive`
                // answers that with the night/rain clock for a bee that has a
                // hive, no target and no stay-out countdown. This model keeps
                // no per-bee state, so the pass reads the world half only
                // (night or rain) and applies the goal's own fire gate:
                // `wantsToEnterHive` ends in `!isHiveNearFire()` (`cff.gA`), and
                // `Bee.isHiveNearFire` (`cff.gC`) is the hive block entity's
                // `isFireNearby` — the 3x3x3 `instanceof FireBlock` scan, not
                // `isSedated`. A missing block registry fails closed instead of
                // admitting on a guess.
                if hive.occupants.len() < BEEHIVE_MAX_OCCUPANTS
                    && (!day || raining)
                    && reg.is_some_and(|reg| !hive_fire_nearby(reg, dim, pos))
                {
                    let hive_center = [
                        f64::from(x) + 0.5,
                        f64::from(y) + 0.5,
                        f64::from(z) + 0.5,
                    ];
                    let incoming = scratch.live_mobs.iter().find(|mob| {
                        mob.alive
                            && entity_spec_by_id(mob.etype)
                                .is_some_and(|spec| hive_admits_bee(spec.name))
                            && (mob.pos[0] - hive_center[0]).powi(2)
                                + (mob.pos[1] - hive_center[1]).powi(2)
                                + (mob.pos[2] - hive_center[2]).powi(2)
                                < 4.0
                    });
                    if let Some(bee) = incoming {
                        hive_admissions.push((pos, bee.eid));
                    }
                }
                let roll =
                    (f64::from(rng.next_bits(24)) / f64::from(1 << 24)) as f32;
                let released = hive.tick_occupants(day && !raining, roll);
                if !released.is_empty() {
                    beehive_sync.push(pos);
                    for bee in &released {
                        events.push(WorldBlockEntityEvent::Spawn {
                            pos,
                            entity_id: bee.entity_id.clone(),
                            location: [
                                f64::from(x) + 0.5,
                                f64::from(y) + 0.6,
                                f64::from(z) + 0.5,
                            ],
                        });
                    }
                }
            }
            _ => {}
        }
    }
    drop(store);
    // The hunting pass's hits and the hive admissions both mutate live mobs, so
    // they run here — after the block-entity registry guard is gone — and each
    // helper takes exactly one global lock at a time.
    for (eid, damage) in conduit_hits.drain(..) {
        apply_conduit_magic_damage(eid, damage);
    }
    for (pos, eid) in hive_admissions.drain(..) {
        admit_live_bee_into_hive(dim, pos, eid);
    }
    for pos in beehive_sync.drain(..) {
        sync_beehive_honey_level(dim, pos);
    }
    tick_bell_block_entities(dim, &scratch.live_mobs);
    tick_sculk_catalyst_block_entities(reg, dim);
    // Crafter powered-state poll: the redstone pass computes the neighbor
    // signal lazily, so the stored `triggered` flag tracks the last applied
    // value. A changed signal goes through `interact_world_block_entity`,
    // which reports the rising-edge `CrafterPulse` exactly once — the vanilla
    // `neighborChanged` semantics for a crafter.
    if let (Some(reg), false) = (reg, scratch.crafter_power.is_empty()) {
        let now = live_block_entity_time();
        for (pos, was_powered) in scratch.crafter_power.drain(..) {
            let powered = live_crafter_powered(reg, (dim, pos.0, pos.1, pos.2), now);
            if powered == was_powered {
                continue;
            }
            let action = if powered { "powered" } else { "unpowered" };
            interact_world_block_entity(dim, pos, Some(action), None);
        }
    }
    // Trial chambers: their live registry is separate from the
    // `VanillaBlockEntity` store, so the pass rides this tick instead of a
    // second call site. It reads the same player and mob snapshots the P5e arms
    // use and appends its own `Spawn`/`Cooked` events.
    tick_trial_chambers(
        dim,
        nearby_players,
        &scratch.live_mobs,
        reg,
        &mut rng,
        &mut events,
    );
    scratch.live_mobs.clear();
    scratch.crafter_power.clear();
    bound_vec_scratch(&mut scratch.live_mobs);
    bound_vec_scratch(&mut scratch.crafter_power);
    BE_TICK_SCRATCH.with(|cell| *cell.borrow_mut() = scratch);
    events
}

#[cfg(all(test, megu_vanilla_data))]
mod trial_chamber_tests {
    use super::*;

    fn uuid(seed: u8) -> [u8; 16] {
        let mut id = [0u8; 16];
        id[15] = seed;
        id
    }

    /// Place `name` at `pos` and return the block state that landed there.
    fn place_block(
        reg: &crate::block_registry::BReg,
        dim: DimId,
        (x, y, z): BlockPos,
        name: &str,
    ) -> u32 {
        let state = reg.state_of(name, None);
        assert!(state != 0, "`{name}` is a registered block state");
        set_block_dim(dim, x, y, z, state);
        state
    }

    fn clear(dim: DimId, (x, y, z): BlockPos) {
        set_block_dim(dim, x, y, z, 0);
        remove_trial_chamber_block(dim, (x, y, z));
    }

    /// A dormant P5e block entity so `tick_world_block_entities` reaches its
    /// dispatch loop (the pass returns early on an empty store).
    fn wake_tick_loop(dim: DimId, (x, y, z): BlockPos) {
        assert!(register_world_block_entity(
            dim,
            (x, y, z),
            VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()),
        )
        .is_none());
    }

    /// The vault unlock is the production path: `chest_loot` rolls
    /// `minecraft:chests/trial_chambers/reward` for the acting UUID once, and a
    /// second player still unlocks.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trial_vault_unlock_is_once_per_player_and_rolls_the_datapack_table() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23440, 220, 23440);
        let reg = breg().expect("block registry");
        place_block(reg, dim, pos, "minecraft:vault");
        assert!(register_trial_chamber_block(dim, pos, None));

        let first = interact_world_block_entity_for(
            dim,
            pos,
            Some("minecraft:trial_key"),
            None,
            Some(uuid(1)),
        );
        let Some(WorldBlockEntityInteraction::VaultUnlocked(items)) = first else {
            panic!("a matching key unlocks the vault: {first:?}");
        };
        let table = crate::chest_loot::loot_table_body_json("minecraft:chests/trial_chambers/reward");
        assert_eq!(
            items.is_empty(),
            table.is_none(),
            "the reward table rolls at least one pool when it is mounted"
        );
        if let Some(table) = table {
            let mut tables = vec![table];
            for sub in [
                "minecraft:chests/trial_chambers/reward_common",
                "minecraft:chests/trial_chambers/reward_rare",
                "minecraft:chests/trial_chambers/reward_unique",
            ] {
                if let Some(body) = crate::chest_loot::loot_table_body_json(sub) {
                    tables.push(body);
                }
            }
            for item in &items {
                let needle = format!("\"{}\"", item.item);
                assert!(
                    tables.iter().any(|body| body.contains(&needle)),
                    "`{}` is not in the reward table or its nested sub-tables",
                    item.item
                );
            }
        }

        // The same UUID cannot take this vault's reward twice, and the refusal
        // neither rolls nor consumes the key.
        assert_eq!(
            interact_world_block_entity_for(
                dim,
                pos,
                Some("minecraft:trial_key"),
                None,
                Some(uuid(1)),
            ),
            Some(WorldBlockEntityInteraction::Changed)
        );
        // A second player is still eligible.
        assert!(matches!(
            interact_world_block_entity_for(
                dim,
                pos,
                Some("minecraft:trial_key"),
                None,
                Some(uuid(2)),
            ),
            Some(WorldBlockEntityInteraction::VaultUnlocked(_))
        ));
        // Without the acting UUID the gate cannot be answered: refuse.
        assert_eq!(
            interact_world_block_entity_for(dim, pos, Some("minecraft:trial_key"), None, None),
            Some(WorldBlockEntityInteraction::Changed)
        );
        clear(dim, pos);
    }

    /// The vault's key type comes from the `ominous` block state
    /// (`VaultBlock.OMINOUS`): an ominous vault refuses `trial_key` and takes
    /// `ominous_trial_key`, which rolls `reward_ominous`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trial_vault_ominous_state_selects_the_ominous_key_and_table() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23441, 220, 23441);
        let reg = breg().expect("block registry");
        let state = place_block(reg, dim, pos, "minecraft:vault");
        let ominous = reg.with_prop(state, "ominous", "true");
        assert!(ominous != state, "the vault exposes `ominous`");
        set_block_dim(dim, pos.0, pos.1, pos.2, ominous);
        assert!(register_trial_chamber_block(dim, pos, None));

        assert_eq!(
            interact_world_block_entity_for(
                dim,
                pos,
                Some("minecraft:trial_key"),
                None,
                Some(uuid(3)),
            ),
            Some(WorldBlockEntityInteraction::Changed),
            "an ominous vault refuses the plain key"
        );
        let Some(WorldBlockEntityInteraction::VaultUnlocked(items)) =
            interact_world_block_entity_for(
                dim,
                pos,
                Some("minecraft:ominous_trial_key"),
                None,
                Some(uuid(3)),
            )
        else {
            panic!("the ominous key unlocks the ominous vault");
        };
        let table =
            crate::chest_loot::loot_table_body_json("minecraft:chests/trial_chambers/reward_ominous");
        assert_eq!(items.is_empty(), table.is_none());
        if let Some(table) = table {
            let mut tables = vec![table];
            for sub in [
                "minecraft:chests/trial_chambers/reward_ominous_common",
                "minecraft:chests/trial_chambers/reward_ominous_rare",
                "minecraft:chests/trial_chambers/reward_ominous_unique",
            ] {
                if let Some(body) = crate::chest_loot::loot_table_body_json(sub) {
                    tables.push(body);
                }
            }
            for item in &items {
                let needle = format!("\"{}\"", item.item);
                assert!(
                    tables.iter().any(|body| body.contains(&needle)),
                    "`{}` is not in the ominous reward table or its nested sub-tables",
                    item.item
                );
            }
        }
        clear(dim, pos);
    }

    /// The vault's `vault_state` follows the nearest player between
    /// `activationRange` and `deactivationRange`, the way
    /// `VaultBlockEntity$Server.tick` writes it.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trial_vault_vault_state_follows_the_nearest_player() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23442, 220, 23442);
        let far = (23443, 220, 23442);
        let reg = breg().expect("block registry");
        place_block(reg, dim, pos, "minecraft:vault");
        assert!(register_trial_chamber_block(dim, pos, None));
        wake_tick_loop(dim, far);
        let vault_state = || {
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "vault_state")
                .unwrap_or_default()
        };
        assert_eq!(vault_state(), "inactive");

        let near = [[
            f64::from(pos.0) + 2.0,
            f64::from(pos.1),
            f64::from(pos.2),
        ]];
        let _ = tick_world_block_entities(dim, 0, &near, 11);
        assert_eq!(vault_state(), "active", "a player in range activates it");

        let away = [[
            f64::from(pos.0) + 6.0,
            f64::from(pos.1),
            f64::from(pos.2),
        ]];
        let _ = tick_world_block_entities(dim, 1, &away, 12);
        assert_eq!(
            vault_state(),
            "inactive",
            "past `deactivationRange` the vault deactivates"
        );
        remove_world_block_entity(dim, far);
        clear(dim, pos);
    }

    /// A trial spawner detected by a player commits its wave from the
    /// registered `spawn_potentials` entity and, once the wave is gone, ejects
    /// the mounted `spawners/trial_chamber/*` loot.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trial_spawner_wave_spawns_and_ejects_the_datapack_table() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23444, 220, 23444);
        let far = (23445, 220, 23444);
        let reg = breg().expect("block registry");
        place_block(reg, dim, pos, "minecraft:trial_spawner");
        assert!(register_trial_chamber_block(
            dim,
            pos,
            Some("minecraft:zombie")
        ));
        wake_tick_loop(dim, far);
        let players = [[
            f64::from(pos.0) + 5.0,
            f64::from(pos.1),
            f64::from(pos.2),
        ]];

        let mut events = Vec::new();
        for tick in 0..8 {
            events.extend(tick_world_block_entities(dim, tick, &players, 21));
        }
        let spawned = events
            .iter()
            .filter(|event| {
                matches!(event, WorldBlockEntityEvent::Spawn { entity_id, .. }
                    if entity_id == "minecraft:zombie")
            })
            .count();
        assert!(spawned > 0, "the wave spawns its `spawn_potentials` entity");
        let ejected: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                WorldBlockEntityEvent::Cooked { pos: at, item, .. } if *at == pos => Some(item),
                _ => None,
            })
            .collect();
        assert!(!ejected.is_empty(), "the finished wave ejects its reward");
        let (Some(key_table), Some(consumables)) = (
            crate::chest_loot::loot_table_body_json("minecraft:spawners/trial_chamber/key"),
            crate::chest_loot::loot_table_body_json("minecraft:spawners/trial_chamber/consumables"),
        ) else {
            remove_world_block_entity(dim, far);
            clear(dim, pos);
            return;
        };
        for item in ejected {
            let id = format!("\"{item}\"");
            assert!(
                key_table.contains(&id) || consumables.contains(&id),
                "`{item}` is not in either spawner eject table"
            );
        }
        remove_world_block_entity(dim, far);
        clear(dim, pos);
    }

    /// A spawner whose block was replaced drops out of the registry instead of
    /// reporting a wave from a block that no longer exists.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trial_chamber_entries_are_dropped_when_their_block_is_gone() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23446, 220, 23446);
        let far = (23447, 220, 23446);
        let reg = breg().expect("block registry");
        place_block(reg, dim, pos, "minecraft:trial_spawner");
        assert!(register_trial_chamber_block(dim, pos, None));
        wake_tick_loop(dim, far);
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
        let players = [[f64::from(pos.0), f64::from(pos.1), f64::from(pos.2)]];
        let _ = tick_world_block_entities(dim, 0, &players, 31);
        assert!(!remove_trial_chamber_block(dim, pos), "already dropped");
        remove_world_block_entity(dim, far);
        clear(dim, pos);
    }
}


#[cfg(test)]
mod w_be_integration_tests {
    use super::*;

    fn place(dim: DimId, pos: BlockPos, entity: VanillaBlockEntity) {
        assert!(register_world_block_entity(dim, pos, entity).is_none());
    }

    fn remove(dim: DimId, pos: BlockPos) -> VanillaBlockEntity {
        remove_world_block_entity(dim, pos).expect("block entity registered")
    }

    #[test]
    fn w_be_registry_dimensions_and_all_comparator_families() {
        let _guard = world_guard();
        let pos = (23401, 220, 23401);
        place(DimId::Overworld, pos, VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
            record_item: Some("minecraft:music_disc_cat".into()),
            ..Default::default()
        }));
        place(DimId::Nether, pos, VanillaBlockEntity::MobSpawner(MobSpawnerBlockEntity::default()));
        assert_eq!(comparator_signal_at_be(DimId::Overworld, pos), Some(2));
        assert_eq!(comparator_signal_at_be(DimId::Nether, pos), Some(0));
        assert_eq!(comparator_signal_at_be(DimId::End, pos), None);
        assert!(matches!(remove(DimId::Overworld, pos), VanillaBlockEntity::Jukebox(_)));
        assert!(matches!(remove(DimId::Nether, pos), VanillaBlockEntity::MobSpawner(_)));

        let dim = DimId::End;
        let cases = [
            VanillaBlockEntity::BrewingStand(BrewingStand::default()),
            VanillaBlockEntity::Crafter(CrafterBlockEntity::default()),
            VanillaBlockEntity::Campfire(CampfireBlockEntity::default()),
            VanillaBlockEntity::Lectern(LecternBlockEntity::default()),
            VanillaBlockEntity::DecoratedPot(DecoratedPotBlockEntity::default()),
            VanillaBlockEntity::Beacon(BeaconBlockEntity::default()),
            VanillaBlockEntity::Conduit(ConduitState::default()),
            VanillaBlockEntity::Beehive(BeehiveState::default()),
        ];
        for (i, entity) in cases.into_iter().enumerate() {
            let at = (pos.0 + i as i32 + 1, pos.1, pos.2);
            place(dim, at, entity);
            assert_eq!(comparator_signal_at_be(dim, at), Some(0));
            remove(dim, at);
            assert_eq!(comparator_signal_at_be(dim, at), None);
        }
        // `ChiseledBookShelfBlockEntity.lastInteractedSlot` defaults to `0`
        // in 1.21.1 (`dqq.j() + 1`), so an untouched shelf reads `1`, not `0`.
        place(
            dim,
            (pos.0 + 20, pos.1, pos.2),
            VanillaBlockEntity::ChiseledBookshelf(ChiseledBookshelfBlockEntity::default()),
        );
        assert_eq!(
            comparator_signal_at_be(dim, (pos.0 + 20, pos.1, pos.2)),
            Some(1)
        );
        remove(dim, (pos.0 + 20, pos.1, pos.2));
    }

    #[test]
    fn w_be_campfire_finishes_recipes_and_drops_an_item_with_no_recipe() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        // `minecraft:diamond` has no campfire recipe, so its finished slot
        // drops the raw input instead of being put back.
        let no_recipe = ("minecraft:diamond".into(), 0, 1);
        let mut fire = CampfireBlockEntity {
            slots: [Some(("minecraft:beef".into(), 0, 1)), Some(no_recipe), None, None],
        };
        let pos = (30040, 200, 30040);
        let diamond = name_to_item("minecraft:diamond").expect("diamond item");
        let before = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|drop| drop.item == diamond)
            .count();
        let mut events = Vec::new();
        tick_campfire(dim, &mut fire, true, pos, &mut events);
        assert_eq!(
            events,
            [WorldBlockEntityEvent::Cooked {
                pos,
                slot: 0,
                item: "minecraft:cooked_beef".into(),
            }]
        );
        // `CampfireBlockEntity.cookTick`: a finished slot is always emptied, and
        // with no recipe the raw input is the stack that gets dropped.
        assert_eq!(fire.slots, [None, None, None, None]);
        let dropped = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|drop| drop.item == diamond)
            .count();
        assert_eq!(dropped, before + 1, "the raw input becomes an item entity");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_campfire_cooks_four_slots_at_600_ticks_and_clears() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23420, 220, 23420);
        let reg = breg().expect("block registry");
        let campfire = reg.state_of("minecraft:campfire", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, reg.with_prop(campfire, "lit", "true"));
        let mut fire = CampfireBlockEntity::default();
        for item in ["beef", "chicken", "potato", "salmon"] {
            assert!(fire.place(item, 600).is_some());
        }
        place(dim, pos, VanillaBlockEntity::Campfire(fire));
        for tick in 0..599 {
            assert!(tick_world_block_entities(dim, tick, &[], 17).is_empty());
        }
        let events = tick_world_block_entities(dim, 599, &[], 17);
        assert_eq!(events, [
            WorldBlockEntityEvent::Cooked { pos, slot: 0, item: "minecraft:cooked_beef".into() },
            WorldBlockEntityEvent::Cooked { pos, slot: 1, item: "minecraft:cooked_chicken".into() },
            WorldBlockEntityEvent::Cooked { pos, slot: 2, item: "minecraft:baked_potato".into() },
            WorldBlockEntityEvent::Cooked { pos, slot: 3, item: "minecraft:cooked_salmon".into() },
        ]);
        let VanillaBlockEntity::Campfire(fire) = remove(dim, pos) else { panic!("campfire") };
        assert!(fire.slots.iter().all(Option::is_none));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_campfire_drops_unsupported_saved_input() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23425, 220, 23425);
        let reg = breg().expect("block registry");
        let campfire = reg.state_of("minecraft:campfire", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, reg.with_prop(campfire, "lit", "true"));
        let mut fire = CampfireBlockEntity::default();
        fire.place("minecraft:diamond", 1).expect("free slot");
        place(dim, pos, VanillaBlockEntity::Campfire(fire));
        let diamond = name_to_item("minecraft:diamond").expect("diamond item");
        let before = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|drop| drop.item == diamond)
            .count();
        assert!(tick_world_block_entities(dim, 0, &[], 17).is_empty());
        let VanillaBlockEntity::Campfire(fire) = remove(dim, pos) else { panic!("campfire") };
        assert_eq!(fire.slots[0], None);
        let dropped = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|drop| drop.item == diamond)
            .count();
        assert_eq!(dropped, before + 1, "the unsupported input drops as its raw item");
    }

    #[test]
    fn w_be_brewing_consumes_blaze_fuel_and_finishes_400_ticks() {
        let _guard = world_guard();
        let dim = DimId::Nether;
        let pos = (23430, 220, 23430);
        let stand = BrewingStand {
            bottles: [Some(BrewingPotion { kind: PotionKind::Water, form: PotionForm::Drinkable }); 3],
            ingredient: Some((BrewingIngredient::NetherWart, 2)),
            blaze_powder: 1,
            ..Default::default()
        };
        place(dim, pos, VanillaBlockEntity::BrewingStand(stand));
        assert!(tick_world_block_entities(dim, 0, &[], 123).is_empty());
        assert!(comparator_signal_at_be(dim, pos).is_some_and(|s| s > 0));
        for tick in 1..400 {
            assert!(tick_world_block_entities(dim, tick, &[], 123).is_empty());
        }
        assert_eq!(tick_world_block_entities(dim, 400, &[], 123), [
            WorldBlockEntityEvent::Brewed { pos, ejected_glass_bottle: false }
        ]);
        let VanillaBlockEntity::BrewingStand(stand) = remove(dim, pos) else { panic!("stand") };
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.fuel, 19);
        assert_eq!(stand.blaze_powder, 0);
        assert_eq!(stand.ingredient, Some((BrewingIngredient::NetherWart, 1)));
        assert!(stand.bottles.iter().all(|p| p.is_some_and(|p| p.kind == PotionKind::Awkward)));
    }

    #[test]
    fn w_be_spawner_respects_player_radius_delay_cap_and_determinism() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23440, 220, 23440);
        let spawner = MobSpawnerBlockEntity {
            entity_id: "minecraft:zombie".into(),
            delay: 2,
            min_spawn_delay: 5,
            max_spawn_delay: 10,
            spawn_count: 4,
            max_nearby_entities: 2,
            ..Default::default()
        };
        let far = [[f64::from(pos.0) + 17.0, 220.5, f64::from(pos.2) + 0.5]];
        let near = [[f64::from(pos.0) + 0.5, 220.5, f64::from(pos.2) + 0.5]];
        place(dim, pos, VanillaBlockEntity::MobSpawner(spawner.clone()));
        assert!(tick_world_block_entities(dim, 0, &far, 33).is_empty());
        assert!(tick_world_block_entities(dim, 1, &near, 33).is_empty());
        assert!(tick_world_block_entities(dim, 2, &near, 33).is_empty());
        let events = tick_world_block_entities(dim, 3, &near, 33);
        assert_eq!(events.len(), 2);
        for event in &events {
            let WorldBlockEntityEvent::Spawn { pos: origin, entity_id, location } = event else { panic!("spawn") };
            assert_eq!(*origin, pos);
            assert_eq!(entity_id, "minecraft:zombie");
            assert!((location[0] - f64::from(pos.0) - 0.5).abs() <= 4.0);
            assert!((location[2] - f64::from(pos.2) - 0.5).abs() <= 4.0);
        }
        let VanillaBlockEntity::MobSpawner(spawner_after) = remove(dim, pos) else { panic!("spawner") };
        assert!((5..=10).contains(&spawner_after.delay));
        place(dim, pos, VanillaBlockEntity::MobSpawner(MobSpawnerBlockEntity { delay: 0, ..spawner }));
        assert_eq!(tick_world_block_entities(dim, 3, &near, 33), events);
        remove(dim, pos);
    }

    #[test]
    fn w_be_spawner_unknown_entity_does_not_emit_invalid_spawn() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23445, 220, 23445);
        place(dim, pos, VanillaBlockEntity::MobSpawner(MobSpawnerBlockEntity {
            entity_id: "minecraft:not_a_real_mob".into(),
            delay: 0,
            min_spawn_delay: 7,
            max_spawn_delay: 8,
            ..Default::default()
        }));
        let nearby = [[23445.5, 220.5, 23445.5]];
        assert!(tick_world_block_entities(dim, 0, &nearby, 0).is_empty());
        let VanillaBlockEntity::MobSpawner(spawner) = remove(dim, pos) else { panic!("spawner") };
        assert_eq!(spawner.delay, 7);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_beacon_pyramid_effect_every_80_ticks_and_radius() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23450, 220, 23450);
        let reg = breg().expect("block registry");
        let iron = reg.state_of("minecraft:iron_block", None);
        for x in -1..=1 {
            for z in -1..=1 {
                set_block_dim(dim, pos.0 + x, pos.1 - 1, pos.2 + z, iron);
            }
        }
        place(dim, pos, VanillaBlockEntity::Beacon(BeaconBlockEntity {
            primary_effect: Some("minecraft:haste".into()),
            ..Default::default()
        }));
        let players = [
            [f64::from(pos.0) + 0.5, 220.5, f64::from(pos.2) + 0.5],
            [f64::from(pos.0) + 30.5, 220.5, f64::from(pos.2) + 0.5],
        ];
        let events = tick_world_block_entities(dim, 80, &players, 123);
        assert_eq!(events, [WorldBlockEntityEvent::BeaconEffect {
            pos, player: 0, effect: "minecraft:haste".into(), amplifier: 0, duration_ticks: 220,
        }]);
        assert!(tick_world_block_entities(dim, 81, &players, 123).is_empty());
        let VanillaBlockEntity::Beacon(beacon) = remove(dim, pos) else { panic!("beacon") };
        assert_eq!(beacon.levels, 1);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_beacon_keeps_pyramid_levels_when_the_beam_is_roofed() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (23455, 220, 23455);
        let reg = breg().expect("block registry");
        let iron = reg.state_of("minecraft:iron_block", None);
        for x in -1..=1 {
            for z in -1..=1 {
                set_block_dim(dim, pos.0 + x, pos.1 - 1, pos.2 + z, iron);
            }
        }
        // A roof over the beacon stops the beam column.
        let stone = reg.state_of("minecraft:stone", None);
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, stone);
        place(dim, pos, VanillaBlockEntity::Beacon(BeaconBlockEntity {
            primary_effect: Some("minecraft:haste".into()),
            ..Default::default()
        }));
        let players = [[f64::from(pos.0) + 0.5, 220.5, f64::from(pos.2) + 0.5]];
        assert!(tick_world_block_entities(dim, 80, &players, 123).is_empty());
        // `BeaconBlockEntity.updateBase` is a pyramid measurement, so the buff
        // tier survives the roof; only the effect pass is gated on the beam.
        let VanillaBlockEntity::Beacon(roofed) = remove(dim, pos) else { panic!("beacon") };
        assert_eq!(roofed.levels, 1);
        // Unroofing restores the powers without the level ever dropping to 0.
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, 0);
        place(dim, pos, VanillaBlockEntity::Beacon(roofed));
        let events = tick_world_block_entities(dim, 160, &players, 123);
        assert_eq!(
            events,
            [WorldBlockEntityEvent::BeaconEffect {
                pos,
                player: 0,
                effect: "minecraft:haste".into(),
                amplifier: 0,
                duration_ticks: 220,
            }]
        );
        let VanillaBlockEntity::Beacon(unroofed) = remove(dim, pos) else { panic!("beacon") };
        assert_eq!(unroofed.levels, 1);
    }

    #[test]
    fn w_be_jukebox_ticks_and_comparator_output() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23460, 220, 23460);
        place(dim, pos, VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
            record_item: Some("minecraft:music_disc_5".into()),
            ..Default::default()
        }));
        for tick in 1..=8 {
            assert!(tick_world_block_entities(dim, tick, &[], 0).is_empty());
        }
        assert_eq!(comparator_signal_at_be(dim, pos), Some(15));
        let VanillaBlockEntity::Jukebox(jukebox) = remove(dim, pos) else { panic!("jukebox") };
        assert_eq!(jukebox.ticks_since_song_started, 8);
    }

    #[test]
    fn w_be_lectern_pages_and_book_insertion_removal() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23470, 220, 23470);
        place(dim, pos, VanillaBlockEntity::Lectern(LecternBlockEntity {
            book_item: Some("minecraft:written_book".into()),
            page: 0, total_pages: 5,
        }));
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(3)), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(11));
        assert_eq!(interact_world_block_entity(dim, pos, None, None), Some(WorldBlockEntityInteraction::ReturnedItem("minecraft:written_book".into())));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(0));
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:writable_book"), None), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(15));
        remove(dim, pos);
    }

    #[test]
    fn w_be_bookshelf_slot_bounds_and_last_interacted_comparator() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23480, 220, 23480);
        place(dim, pos, VanillaBlockEntity::ChiseledBookshelf(ChiseledBookshelfBlockEntity::default()));
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:book"), Some(6)), None);
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:enchanted_book"), Some(5)), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(6));
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(5)), Some(WorldBlockEntityInteraction::ReturnedItem("enchanted_book".into())));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(6));
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(5)), None);
        remove(dim, pos);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_bookshelf_interaction_rebuilds_all_six_slot_props() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23600, 220, 23600);
        set_block_dim(
            dim,
            pos.0,
            pos.1,
            pos.2,
            reg.state_of("minecraft:chiseled_bookshelf", None),
        );
        place(dim, pos, VanillaBlockEntity::ChiseledBookshelf(ChiseledBookshelfBlockEntity::default()));
        let occupied = |slot: usize| {
            reg.get_prop(
                block_at_dim(dim, pos.0, pos.1, pos.2),
                &format!("slot_{slot}_occupied"),
            )
            .as_deref()
                == Some("true")
        };
        assert!((0..6).all(|slot| !occupied(slot)));
        // Inserting into slot 2 flips exactly that prop; the other five are
        // rewritten false by the same rebuild.
        assert_eq!(
            interact_world_block_entity(dim, pos, Some("minecraft:book"), Some(2)),
            Some(WorldBlockEntityInteraction::Changed)
        );
        assert_eq!((0..6).filter(|&slot| occupied(slot)).collect::<Vec<_>>(), [2]);
        // Removal flips it back off.
        assert_eq!(
            interact_world_block_entity(dim, pos, None, Some(2)),
            Some(WorldBlockEntityInteraction::ReturnedItem("book".into()))
        );
        assert!((0..6).all(|slot| !occupied(slot)));
        remove(dim, pos);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_beehive_shear_and_bottle_harvest_at_full_honey() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23610, 220, 23610);
        set_block_dim(
            dim,
            pos.0,
            pos.1,
            pos.2,
            reg.state_of("minecraft:beehive", None),
        );
        let mut hive = BeehiveState {
            honey_level: 4,
            ..BeehiveState::default()
        };
        hive.try_enter_hive("minecraft:bee", false);
        place(dim, pos, VanillaBlockEntity::Beehive(hive));
        // Below honey level 5 nothing harvests.
        assert_eq!(
            interact_world_block_entity(dim, pos, Some("minecraft:shears"), None),
            None
        );
        // Restore the full hive, then shears yield honeycomb and reset the
        // `honey_level` blockstate prop the comparator reads.
        let VanillaBlockEntity::Beehive(hive) =
            remove(dim, pos)
        else {
            panic!("beehive")
        };
        let mut hive = hive;
        hive.honey_level = 5;
        place(dim, pos, VanillaBlockEntity::Beehive(hive));
        assert_eq!(
            interact_world_block_entity(dim, pos, Some("minecraft:shears"), None),
            Some(WorldBlockEntityInteraction::ReturnedItem(
                "minecraft:honeycomb".into()
            ))
        );
        assert_eq!(comparator_signal_at_be(dim, pos), Some(0));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "honey_level").as_deref(),
            Some("0")
        );
        // A glass bottle on a re-filled hive yields one honey bottle.
        let VanillaBlockEntity::Beehive(mut hive) = remove(dim, pos) else {
            panic!("beehive")
        };
        hive.honey_level = 5;
        place(dim, pos, VanillaBlockEntity::Beehive(hive));
        assert_eq!(
            interact_world_block_entity(dim, pos, Some("minecraft:glass_bottle"), None),
            Some(WorldBlockEntityInteraction::ReturnedItem(
                "minecraft:honey_bottle".into()
            ))
        );
        remove(dim, pos);
    }

    #[test]
    fn w_be_pot_insert_extract_respects_stack_capacity() {
        let _guard = world_guard();
        let dim = DimId::Nether;
        let pos = (23490, 220, 23490);
        place(dim, pos, VanillaBlockEntity::DecoratedPot(DecoratedPotBlockEntity::default()));
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:stone"), None), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(1));
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:dirt"), None), None);
        for _ in 1..64 {
            assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:stone"), None), Some(WorldBlockEntityInteraction::Changed));
        }
        assert_eq!(comparator_signal_at_be(dim, pos), Some(15));
        assert_eq!(interact_world_block_entity(dim, pos, Some("minecraft:stone"), None), None);
        assert_eq!(interact_world_block_entity(dim, pos, None, None), Some(WorldBlockEntityInteraction::ReturnedItem("minecraft:stone".into())));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(14));
        remove(dim, pos);
    }

    #[test]
    fn w_be_crafter_slot_toggle_and_rising_edge_pulse() {
        let _guard = world_guard();
        let dim = DimId::End;
        let pos = (23500, 220, 23500);
        place(dim, pos, VanillaBlockEntity::Crafter(CrafterBlockEntity::default()));
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(9)), None);
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(0)), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(1));
        assert_eq!(interact_world_block_entity(dim, pos, None, Some(0)), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(comparator_signal_at_be(dim, pos), Some(0));
        assert_eq!(interact_world_block_entity(dim, pos, Some("powered"), None), Some(WorldBlockEntityInteraction::CrafterPulse));
        assert_eq!(interact_world_block_entity(dim, pos, Some("powered"), None), None);
        assert_eq!(interact_world_block_entity(dim, pos, Some("unpowered"), None), Some(WorldBlockEntityInteraction::Changed));
        assert_eq!(interact_world_block_entity(dim, pos, Some("powered"), None), Some(WorldBlockEntityInteraction::CrafterPulse));
        remove(dim, pos);
    }

    /// The sorted-position cache must reuse its list while the dimension's
    /// ticking `(pos, kind)` set is unchanged and rebuild exactly once per
    /// insert/remove — including mutations that bypass the register/remove
    /// wrappers, like `save_v2`'s direct registry rewrite.
    #[test]
    fn w_be_position_cache_hits_until_registry_changes() {
        // A raw dimension slot no other fixture uses, so the fingerprint
        // sees only this test's entities; the guard keeps a concurrent
        // save/load from wiping the registry mid-assertion.
        let _guard = world_guard();
        let dim = DimId::from_raw(0xBE01);
        let pos = (61_000, 80, 61_000);
        let counts = || be_counts_for(dim);
        let rebuild_hits = |c: &BeDimCounts| {
            (
                c.rebuilds.load(Ordering::Relaxed),
                c.hits.load(Ordering::Relaxed),
            )
        };

        // A dimension with only a lectern has an empty ticking set.
        place(dim, pos, VanillaBlockEntity::Lectern(LecternBlockEntity::default()));
        tick_world_block_entities(dim, 0, &[], 7);
        let (r0, h0) = rebuild_hits(&counts());
        tick_world_block_entities(dim, 1, &[], 7);
        let (r1, h1) = rebuild_hits(&counts());
        assert_eq!(r1, r0, "unchanged registry must not re-sort");
        assert_eq!(h1, h0 + 1, "unchanged registry must hit the cache");

        // A non-ticking entity does not change the ticking set: still a hit.
        place(dim, (pos.0 - 1, pos.1, pos.2), VanillaBlockEntity::Lectern(LecternBlockEntity::default()));
        tick_world_block_entities(dim, 2, &[], 7);
        assert_eq!(rebuild_hits(&counts()).0, r0, "a lectern must not invalidate the tick list");

        // A ticking insert and a direct-registry remove each invalidate once.
        place(dim, (pos.0 + 1, pos.1, pos.2), VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()));
        tick_world_block_entities(dim, 3, &[], 7);
        assert_eq!(rebuild_hits(&counts()).0, r0 + 1, "insert must invalidate the cache");
        remove(dim, (pos.0 + 1, pos.1, pos.2));
        tick_world_block_entities(dim, 4, &[], 7);
        assert_eq!(rebuild_hits(&counts()).0, r0 + 2, "remove must invalidate the cache");

        // A kind swap at an existing key changes the fingerprint too.
        world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (dim, pos.0, pos.1, pos.2),
                VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()),
            );
        tick_world_block_entities(dim, 5, &[], 7);
        assert_eq!(rebuild_hits(&counts()).0, r0 + 3, "kind swap must invalidate the cache");
        remove(dim, pos);
        remove(dim, (pos.0 - 1, pos.1, pos.2));
        tick_world_block_entities(dim, 6, &[], 7);
    }

    /// 500 idle machines plus two live ones: the idle half must skip
    /// dispatch entirely while the brewing stand finishes its 400-tick brew
    /// and the jukebox counts every pass — vanilla progression, zero idle
    /// work.
    #[test]
    fn w_be_idle_machines_sleep_while_active_ones_tick() {
        // The guard keeps a concurrent save/load or world-tick stage from
        // touching the shared registry while the 402-tick fixture runs.
        let _guard = world_guard();
        let dim = DimId::from_raw(0xBE02);
        let base = (62_000, 80, 62_000);
        for i in 0..250 {
            place(
                dim,
                (base.0 + i, base.1, base.2),
                VanillaBlockEntity::Campfire(CampfireBlockEntity::default()),
            );
            place(
                dim,
                (base.0, base.1, base.2 + 1_000 + i),
                VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()),
            );
        }
        let brew_pos = (base.0, base.1, base.2 + 2_000);
        place(
            dim,
            brew_pos,
            VanillaBlockEntity::BrewingStand(BrewingStand {
                bottles: [Some(BrewingPotion {
                    kind: PotionKind::Water,
                    form: PotionForm::Drinkable,
                }); 3],
                ingredient: Some((BrewingIngredient::NetherWart, 2)),
                blaze_powder: 1,
                ..Default::default()
            }),
        );
        let music_pos = (base.0 + 1, base.1, base.2 + 2_000);
        place(
            dim,
            music_pos,
            VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
                record_item: Some("minecraft:music_disc_cat".into()),
                ..Default::default()
            }),
        );

        let counts = be_counts_for(dim);
        let dispatched = || counts.dispatched.load(Ordering::Relaxed);
        let skipped = || counts.skipped.load(Ordering::Relaxed);
        let (d0, s0) = (dispatched(), skipped());
        assert!(tick_world_block_entities(dim, 0, &[], 42).is_empty());
        assert_eq!(
            dispatched() - d0,
            2,
            "only the brewing stand and the record jukebox may dispatch"
        );
        assert_eq!(skipped() - s0, 500, "every idle machine must skip");

        // Vanilla progression: 399 quiet ticks, then the brew completes on
        // tick 400 exactly like the single-stand fixture.
        for tick in 1..400 {
            assert!(tick_world_block_entities(dim, tick, &[], 42).is_empty());
        }
        assert_eq!(tick_world_block_entities(dim, 400, &[], 42), [
            WorldBlockEntityEvent::Brewed { pos: brew_pos, ejected_glass_bottle: false }
        ]);

        // Once the brew finishes the stand goes inert and sleeps too: the
        // next pass dispatches only the still-playing jukebox.
        let (d1, s1) = (dispatched(), skipped());
        assert!(tick_world_block_entities(dim, 401, &[], 42).is_empty());
        assert_eq!(dispatched() - d1, 1);
        assert_eq!(skipped() - s1, 501);

        // The jukebox counted every dispatched pass: ticks 0..=401 = 402.
        let VanillaBlockEntity::Jukebox(jukebox) = remove(dim, music_pos) else {
            panic!("jukebox")
        };
        assert_eq!(jukebox.ticks_since_song_started, 402);
        // The finished stand is inert with its brew state intact.
        let VanillaBlockEntity::BrewingStand(stand) = remove(dim, brew_pos) else {
            panic!("stand")
        };
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.fuel, 19);
        for i in 0..250 {
            remove(dim, (base.0 + i, base.1, base.2));
            remove(dim, (base.0, base.1, base.2 + 1_000 + i));
        }
    }
}

/// The live half of stage 1.2 lane 3: the conduit's hunt damage, the hive's
/// break split and bee admission, and the lodestone compass codec. Each fixture
/// takes `world_guard` for the shared overlay and snapshots the live mob list
/// through [`LiveMobsGuard`], so a parallel world test never sees this one's
/// entities.
#[cfg(all(test, megu_vanilla_data))]
mod stage12_live_wiring_tests {
    use super::*;

    /// RAII snapshot of the live mob list: a test that spawns entities restores
    /// the previous contents when it returns, including on a panic.
    struct LiveMobsGuard(Vec<Arc<Mob>>);

    impl LiveMobsGuard {
        fn take() -> Self {
            Self(std::mem::take(
                &mut *mobs().lock().unwrap_or_else(|e| e.into_inner()),
            ))
        }
    }

    impl std::ops::Drop for LiveMobsGuard {
        fn drop(&mut self) {
            let saved = std::mem::take(&mut self.0);
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) = saved;
        }
    }

    fn spawn(eid_hint: &str, location: [f64; 3]) -> Arc<Mob> {
        let mob = spawn_live_mob(DimId::Overworld, eid_hint, location, 0.0).expect("live mob");
        assert!(push_live_mob(mob.clone()).is_some());
        mob
    }

    fn test_reg() -> &'static crate::block_registry::BReg {
        breg().expect("block registry")
    }

    fn test_state(name: &str) -> u32 {
        test_reg().state_of(name, None)
    }

    fn place(dim: DimId, pos: BlockPos, entity: VanillaBlockEntity) {
        assert!(register_world_block_entity(dim, pos, entity).is_none());
    }

    fn remove(dim: DimId, pos: BlockPos) -> VanillaBlockEntity {
        remove_world_block_entity(dim, pos).expect("block entity registered")
    }

    fn hp_of(mob: &Arc<Mob>) -> f32 {
        *mob.hp.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The 42-block `MIN_KILL_SIZE` frame: the whole 5x5x5 shell is prismarine
    /// and the 3x3x3 interior is water, so `scan_frame_blocks` counts every
    /// cross edge exactly as a built frame would.
    fn build_full_conduit_frame(reg: &crate::block_registry::BReg, dim: DimId, pos: BlockPos) {
        let water = reg.state_of("minecraft:water", None);
        let prismarine = reg.state_of("minecraft:prismarine", None);
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    let inside = dx.abs() <= 1 && dy.abs() <= 1 && dz.abs() <= 1;
                    let state = if inside { water } else { prismarine };
                    set_block_dim(dim, pos.0 + dx, pos.1 + dy, pos.2 + dz, state);
                }
            }
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_conduit_hunt_damages_only_wet_hostile_mobs() {
        let _guard = world_guard();
        let _mobs = LiveMobsGuard::take();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23700, 220, 23700);
        let rain = RAINING.swap(0, Ordering::Relaxed);
        build_full_conduit_frame(reg, dim, pos);
        let water = reg.state_of("minecraft:water", None);
        // A wet zombie (Enemy in water), a dry zombie (Enemy out of water) and a
        // wet cow (in water but not an Enemy) inside the 8.0 hunt bubble.
        let wet_at = [f64::from(pos.0) + 5.5, f64::from(pos.1) + 0.5, f64::from(pos.2) + 0.5];
        set_block_dim(dim, pos.0 + 5, pos.1, pos.2, water);
        let wet = spawn("minecraft:zombie", wet_at);
        let dry = spawn(
            "minecraft:zombie",
            [f64::from(pos.0) - 5.5, f64::from(pos.1) + 0.5, f64::from(pos.2) + 0.5],
        );
        let cow_at = [f64::from(pos.0) + 0.5, f64::from(pos.1) + 6.5, f64::from(pos.2) + 0.5];
        set_block_dim(dim, pos.0, pos.1 + 6, pos.2, water);
        let cow = spawn("minecraft:cow", cow_at);

        place(
            dim,
            pos,
            VanillaBlockEntity::Conduit(ConduitState {
                active: true,
                hunting: true,
                frame_blocks: CONDUIT_MIN_KILL_FRAME as u16,
                target: None,
            }),
        );
        let (wet_hp, dry_hp, cow_hp) = (hp_of(&wet), hp_of(&dry), hp_of(&cow));
        // `updateDestroyTarget` only runs on the 40-tick rescan boundary.
        assert!(tick_world_block_entities(dim, 80, &[], 5).is_empty());
        assert_eq!(
            hp_of(&wet),
            wet_hp - CONDUIT_ATTACK_DAMAGE,
            "a wet Enemy takes the 4.0 magic hit"
        );
        assert_eq!(hp_of(&dry), dry_hp, "a dry Enemy is never targeted");
        assert_eq!(hp_of(&cow), cow_hp, "a wet non-Enemy is never targeted");

        let VanillaBlockEntity::Conduit(conduit) = remove(dim, pos) else {
            panic!("conduit")
        };
        assert_eq!(conduit.frame_blocks, CONDUIT_MIN_KILL_FRAME as u16);
        assert_eq!(
            conduit.target.as_deref(),
            Some("minecraft:zombie"),
            "the persisted hunt target is the mob that was hit"
        );
        RAINING.store(rain, Ordering::Relaxed);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_beehive_break_splits_silk_kept_and_released_sides() {
        let _guard = world_guard();
        let _mobs = LiveMobsGuard::take();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23720, 220, 23720);
        let hive_state = reg.state_of("minecraft:beehive", None);
        let air = reg.state_of("minecraft:air", None);
        for dy in -1..=1 {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    set_block_dim(dim, pos.0 + dx, pos.1 + dy, pos.2 + dz, air);
                }
            }
        }
        set_block_dim(dim, pos.0, pos.1, pos.2, hive_state);
        let bee = name_to_etype("minecraft:bee").expect("bee entity");
        let stocked = || {
            let mut hive = BeehiveState::default();
            assert!(hive.try_enter_hive("minecraft:bee", false));
            assert!(hive.try_enter_hive("minecraft:bee", true));
            hive
        };
        place(dim, pos, VanillaBlockEntity::Beehive(stocked()));

        // No Silk Touch and no fire: every occupant leaves as a live bee and
        // the colony is angered.
        let broken = break_world_beehive(dim, pos, hive_state, false).expect("hive break");
        assert!(broken.kept.is_empty(), "no silk touch keeps nothing on the item");
        assert_eq!(broken.released.len(), 2);
        assert!(broken.angers_bees, "no campfire leaves the colony angry");
        let live: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|mob| mob.etype == bee)
            .map(|mob| mob.eid)
            .collect();
        assert_eq!(live.len(), 2, "both occupants became live bees");
        assert_eq!(comparator_signal_at_be(dim, pos), None, "the hive is gone");

        // A lit campfire directly below sedates the released colony
        // (`isSmokeyPos` scan, distance 1); the `lit` prop is forced so the
        // fixture does not depend on the default state.
        let lit_campfire = reg.with_prop(reg.state_of("minecraft:campfire", None), "lit", "true");
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, lit_campfire);
        place(dim, pos, VanillaBlockEntity::Beehive(stocked()));
        let calm = break_world_beehive(dim, pos, hive_state, false).expect("hive break");
        assert_eq!(calm.released.len(), 2);
        assert!(!calm.angers_bees, "a lit campfire below calms the released bees");
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, air);

        // Silk Touch moves the occupants onto the dropped item instead.
        let before = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        place(dim, pos, VanillaBlockEntity::Beehive(stocked()));
        let silk = break_world_beehive(dim, pos, hive_state, true).expect("hive break");
        assert_eq!(silk.kept.len(), 2, "silk touch preserves both occupants");
        assert!(silk.released.is_empty());
        assert!(!silk.angers_bees);
        assert_eq!(
            mobs().lock().unwrap_or_else(|e| e.into_inner()).len(),
            before,
            "silk touch releases no live bee"
        );
        // The `minecraft:bees` payload round-trips through the production
        // component decoder with both occupants and their occupation ints.
        let comps = beehive_bees_component(&silk.kept).expect("bees component");
        let decoded = beehive_bees(&(0, 1, comps));
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].1, 0, "occupant 0 has not aged");
        assert_eq!(decoded[0].2, i64::from(BEEHIVE_OCCUPATION_TICKS));
        assert_eq!(decoded[1].2, i64::from(BEEHIVE_NECTAR_OCCUPATION_TICKS));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_hive_tick_admits_a_bee_only_at_night_or_in_rain() {
        let _guard = world_guard();
        let _mobs = LiveMobsGuard::take();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23740, 220, 23740);
        let air = reg.state_of("minecraft:air", None);
        for dy in -1..=1 {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    set_block_dim(dim, pos.0 + dx, pos.1 + dy, pos.2 + dz, air);
                }
            }
        }
        set_block_dim(dim, pos.0, pos.1, pos.2, reg.state_of("minecraft:beehive", None));
        let rain = RAINING.swap(0, Ordering::Relaxed);
        let world_time = WORLD_TIME.swap(6_000, Ordering::Relaxed);
        let bee_at = [f64::from(pos.0) + 1.5, f64::from(pos.1) + 0.5, f64::from(pos.2) + 0.5];
        let bee = spawn("minecraft:bee", bee_at);
        let bee_hp = hp_of(&bee);
        place(dim, pos, VanillaBlockEntity::Beehive(BeehiveState::default()));

        // Midday and dry: the bee stays out (`BeeEnterHiveGoal` wants night or
        // rain), and the hive keeps its placeholder occupant list empty.
        assert!(tick_world_block_entities(dim, 1, &[], 3).is_empty());
        assert_eq!(hp_of(&bee), bee_hp, "the bee is untouched");
        let VanillaBlockEntity::Beehive(hive) = remove(dim, pos) else {
            panic!("beehive")
        };
        assert!(hive.occupants.is_empty(), "no admission by day");
        place(dim, pos, VanillaBlockEntity::Beehive(hive));

        // Night: the entrance moves the bee out of the world and into the hive,
        // exactly as `tryEnterHive` does with the entity.
        WORLD_TIME.store(18_000, Ordering::Relaxed);
        assert!(tick_world_block_entities(dim, 2, &[], 3).is_empty());
        let VanillaBlockEntity::Beehive(hive) = remove(dim, pos) else {
            panic!("beehive")
        };
        assert_eq!(hive.occupants.len(), 1, "the bee entered at night");
        assert_eq!(hive.occupants[0].entity_id, "minecraft:bee");
        assert!(
            !mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|mob| mob.eid == bee.eid),
            "an admitted bee is removed from the live world"
        );
        RAINING.store(rain, Ordering::Relaxed);
        WORLD_TIME.store(world_time, Ordering::Relaxed);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_hive_sedation_and_fire_nearby_match_vanilla_scan() {
        // Pins `hive_is_sedated` to `CampfireBlock.isSmokeyPos` (`dgm.a`:
        // scan i = 1..=5 straight down; lit campfire at i sedates; an
        // occluding collision shape at i cuts the scan to the block at i+1)
        // and `hive_fire_nearby` to `BeehiveBlockEntity.isFireNearby`
        // (`dqe.b`: 3x3x3 `instanceof FireBlock`, i.e. only `minecraft:fire`).
        let _guard = world_guard();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23780, 220, 23780);
        let (x, y, z) = pos;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let fire = reg.state_of("minecraft:fire", None);
        let soul_fire = reg.state_of("minecraft:soul_fire", None);
        let lit_campfire = reg.with_prop(reg.state_of("minecraft:campfire", None), "lit", "true");
        let unlit_campfire =
            reg.with_prop(reg.state_of("minecraft:campfire", None), "lit", "false");
        let lit_soul =
            reg.with_prop(reg.state_of("minecraft:soul_campfire", None), "lit", "true");
        let unlit_soul =
            reg.with_prop(reg.state_of("minecraft:soul_campfire", None), "lit", "false");
        // Clear the 3x3x3 around the hive and the seven-block column below it
        // so no worldgen fallback state leaks into the scan.
        for dy in -7..=1 {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    set_block_dim(dim, x + dx, y + dy, z + dz, air);
                }
            }
        }
        set_block_dim(dim, x, y, z, reg.state_of("minecraft:beehive", None));

        // A lit campfire directly below sedates; a campfire is not fire-nearby.
        set_block_dim(dim, x, y - 1, z, lit_campfire);
        assert!(hive_is_sedated(reg, dim, pos));
        assert!(!hive_fire_nearby(reg, dim, pos), "a campfire is not fire");
        // An unlit campfire below does not sedate.
        set_block_dim(dim, x, y - 1, z, unlit_campfire);
        assert!(!hive_is_sedated(reg, dim, pos));
        // `isLitCampfire` (`dgm.g`) requires the campfires tag AND lit=true:
        // an unlit soul campfire does not sedate, a lit one does.
        set_block_dim(dim, x, y - 1, z, unlit_soul);
        assert!(!hive_is_sedated(reg, dim, pos), "unlit soul campfire is not lit");
        set_block_dim(dim, x, y - 1, z, lit_soul);
        assert!(hive_is_sedated(reg, dim, pos));
        // Air between does not block the smoke: a lit campfire five blocks
        // below (SMOKE_DISTANCE = 5) still sedates...
        set_block_dim(dim, x, y - 1, z, air);
        set_block_dim(dim, x, y - 5, z, lit_campfire);
        assert!(hive_is_sedated(reg, dim, pos), "smoke reaches five blocks down");
        // ...but six below is past the scan.
        set_block_dim(dim, x, y - 5, z, air);
        set_block_dim(dim, x, y - 6, z, lit_campfire);
        assert!(!hive_is_sedated(reg, dim, pos), "six below is out of range");
        set_block_dim(dim, x, y - 6, z, air);
        // An occluding block (stone's collision shape covers the smoke-post
        // column) cuts the scan: the answer becomes whether the block
        // directly below the occluder is a lit campfire.
        set_block_dim(dim, x, y - 1, z, stone);
        set_block_dim(dim, x, y - 2, z, lit_campfire);
        assert!(hive_is_sedated(reg, dim, pos), "occluder delegates to the block below it");
        set_block_dim(dim, x, y - 2, z, air);
        set_block_dim(dim, x, y - 3, z, lit_campfire);
        assert!(
            !hive_is_sedated(reg, dim, pos),
            "the scan stops at the occluder; i+2 is never read"
        );
        set_block_dim(dim, x, y - 1, z, air);
        set_block_dim(dim, x, y - 3, z, air);
        // Ordinary fire is NOT sedation, but IS fire-nearby.
        set_block_dim(dim, x, y - 1, z, fire);
        assert!(!hive_is_sedated(reg, dim, pos), "fire is not a campfire");
        assert!(hive_fire_nearby(reg, dim, pos));
        // Fire at a horizontal neighbour is still fire-nearby (3x3x3), still
        // not sedation (the smoke scan is straight down).
        set_block_dim(dim, x, y - 1, z, air);
        set_block_dim(dim, x + 1, y, z, fire);
        assert!(!hive_is_sedated(reg, dim, pos));
        assert!(hive_fire_nearby(reg, dim, pos));
        // Soul fire is a BaseFireBlock, not a FireBlock: neither predicate.
        set_block_dim(dim, x + 1, y, z, soul_fire);
        assert!(!hive_is_sedated(reg, dim, pos));
        assert!(!hive_fire_nearby(reg, dim, pos), "soul fire is not instanceof FireBlock");
        // A lit campfire to the side is neither sedation nor fire-nearby.
        set_block_dim(dim, x + 1, y, z, lit_campfire);
        assert!(!hive_is_sedated(reg, dim, pos), "smoke only scans straight down");
        assert!(!hive_fire_nearby(reg, dim, pos));
        set_block_dim(dim, x + 1, y, z, air);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_hive_entry_gate_is_fire_nearby_not_sedation() {
        // `Bee.wantsToEnterHive` (`cff.gA`) ends in `!isHiveNearFire()`, and
        // `Bee.isHiveNearFire` (`cff.gC`) is the hive's `isFireNearby` — so a
        // normal fire in the 3x3x3 blocks entry, while a smoking campfire
        // below (sedation, not fire) does not.
        let _guard = world_guard();
        let _mobs = LiveMobsGuard::take();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let pos = (23800, 220, 23800);
        let air = reg.state_of("minecraft:air", None);
        for dy in -2..=1 {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    set_block_dim(dim, pos.0 + dx, pos.1 + dy, pos.2 + dz, air);
                }
            }
        }
        set_block_dim(dim, pos.0, pos.1, pos.2, reg.state_of("minecraft:beehive", None));
        let rain = RAINING.swap(0, Ordering::Relaxed);
        let world_time = WORLD_TIME.swap(18_000, Ordering::Relaxed);
        let bee = spawn(
            "minecraft:bee",
            [
                f64::from(pos.0) + 1.5,
                f64::from(pos.1) + 0.5,
                f64::from(pos.2) + 0.5,
            ],
        );
        place(dim, pos, VanillaBlockEntity::Beehive(BeehiveState::default()));

        // Night, but a normal fire beside the hive: `isHiveNearFire` is true,
        // so `wantsToEnterHive` is false and the bee stays out.
        set_block_dim(dim, pos.0 + 1, pos.1, pos.2, reg.state_of("minecraft:fire", None));
        assert!(tick_world_block_entities(dim, 1, &[], 3).is_empty());
        let VanillaBlockEntity::Beehive(hive) = remove(dim, pos) else {
            panic!("beehive")
        };
        assert!(hive.occupants.is_empty(), "fire nearby blocks hive entry");
        place(dim, pos, VanillaBlockEntity::Beehive(hive));

        // Remove the fire and light a campfire below: sedated, but not
        // fire-nearby, so the bee enters at night.
        set_block_dim(dim, pos.0 + 1, pos.1, pos.2, air);
        let lit_campfire =
            reg.with_prop(reg.state_of("minecraft:campfire", None), "lit", "true");
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, lit_campfire);
        assert!(tick_world_block_entities(dim, 2, &[], 3).is_empty());
        let VanillaBlockEntity::Beehive(hive) = remove(dim, pos) else {
            panic!("beehive")
        };
        assert_eq!(
            hive.occupants.len(),
            1,
            "a smoking campfire below does not block entry"
        );
        assert!(
            !mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|mob| mob.eid == bee.eid),
            "the admitted bee left the live world"
        );
        RAINING.store(rain, Ordering::Relaxed);
        WORLD_TIME.store(world_time, Ordering::Relaxed);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w_be_lodestone_tracker_component_is_per_dimension() {
        let _guard = world_guard();
        let reg = test_reg();
        let end_pos = (24410, 120, 24410);
        let nether_pos = (24410, 120, 24410);
        set_block_dim(
            DimId::End,
            end_pos.0,
            end_pos.1,
            end_pos.2,
            test_state("minecraft:lodestone"),
        );
        // The same coordinates hold a lodestone in the Nether, so a tracker
        // that lost its dimension would validate against the wrong block.
        set_block_dim(
            DimId::Nether,
            nether_pos.0,
            nether_pos.1,
            nether_pos.2,
            test_state("minecraft:lodestone"),
        );
        let mut tracker = LodestoneTracker::default();
        tracker.bind(DimId::End, end_pos);
        let payload = tracker.to_component();
        let mut decoded =
            LodestoneTracker::from_component(&payload).expect("tracker component");
        assert_eq!(decoded.target, Some(LodestoneTarget { dim: DimId::End, pos: end_pos }));
        assert!(decoded.tracked);
        assert!(decoded.validate(reg));
        // The End lodestone goes away while the Nether one stays: only the End
        // binding is invalidated, and it is invalidated against the End cell.
        set_block_dim(
            DimId::End,
            end_pos.0,
            end_pos.1,
            end_pos.2,
            test_state("minecraft:air"),
        );
        assert!(!decoded.validate(reg));
        assert_eq!(decoded.target, None);
        let cleared = LodestoneTracker::from_component(&decoded.to_component())
            .expect("cleared component");
        assert_eq!(cleared.target, None);
        assert!(cleared.tracked, "the component stays tracked so the needle spins");
        set_block_dim(
            DimId::End,
            end_pos.0,
            end_pos.1,
            end_pos.2,
            test_state("minecraft:lodestone"),
        );
        // An unresolvable blob is refused rather than rewritten.
        assert!(LodestoneTracker::from_component(&[1, 0, 0]).is_none());
        assert!(LodestoneTracker::from_component(&[0, 1, 9]).is_none());
    }
}

#[cfg(test)]
fn eval_random_ticks(
    sections: &[RandomTickSection],
    random_tick_speed: u32,
    seed: u64,
    mut block_name: impl FnMut(BlockPos) -> String,
) -> Vec<RandomTickSample> {
    let mut rng = WorldMechanismLcg::new(seed);
    let mut samples = Vec::new();
    for section in sections {
        for _ in 0..random_tick_speed {
            let pos = (
                section.chunk_x * 16 + rng.next_int(16) as i32,
                section.section_y * 16 + rng.next_int(16) as i32,
                section.chunk_z * 16 + rng.next_int(16) as i32,
            );
            let name = block_name(pos);
            // DEBT (AGENTS.md exception): the membership is vanilla's
            // `BlockStateBase.isRandomlyTicking()` (a cached state predicate) narrowed to
            // the families this evaluator models, and the arm bodies are Megu's own
            // `RandomTickDispatch` vocabulary rather than a vanilla enum. The missing
            // extractor is an `isRandomlyTicking` + block-class export of the kind
            // `tools/block_state_facts_from_jar.py` already runs over `BlockStateBase`;
            // the name list cannot become data until the dispatch families have a
            // data-side identity.
            let dispatch = if matches!(
                name.as_str(),
                "minecraft:wheat"
                    | "minecraft:carrots"
                    | "minecraft:potatoes"
                    | "minecraft:beetroots"
                    | "minecraft:nether_wart"
                    | "minecraft:melon_stem"
                    | "minecraft:pumpkin_stem"
                    | "minecraft:sweet_berry_bush"
                    | "minecraft:cocoa"
            ) {
                RandomTickDispatch::Crop
            } else if name == "minecraft:fire" || name == "minecraft:soul_fire" {
                RandomTickDispatch::Fire
            } else if name.ends_with("_leaves") {
                RandomTickDispatch::Leaves
            } else if name == "minecraft:snow" {
                RandomTickDispatch::Snow
            } else if name == "minecraft:ice" {
                RandomTickDispatch::Ice
            } else if name == "minecraft:cactus" {
                RandomTickDispatch::Cactus
            } else if matches!(name.as_str(), "minecraft:bamboo" | "minecraft:bamboo_sapling") {
                RandomTickDispatch::Bamboo
            } else if name == "minecraft:kelp" {
                RandomTickDispatch::Kelp
            } else if name == "minecraft:vine" {
                RandomTickDispatch::Vine
            } else if name == "minecraft:farmland" {
                RandomTickDispatch::Farmland
            } else {
                RandomTickDispatch::Other
            };
            samples.push(RandomTickSample { pos, dispatch });
        }
    }
    samples
}

#[cfg(test)]
const DEFAULT_RANDOM_TICK_SPEED: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FireTickInput {
    age: u8,
    rain_exposed: bool,
    soul_fire: bool,
    /// Adjacent cells in a fixed caller-defined order; true means flammable.
    flammable_neighbors: [bool; 6],
    /// A 0..15 roll for each adjacent cell, where 0 means a spread attempt.
    spread_rolls: [u8; 6],
    /// The 0..2 random value used for vanilla's one-in-three age increment.
    age_roll: u8,
    /// A 0..15 roll for the fire's random burnout check.
    burnout_roll: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FireTickResult {
    extinguished: bool,
    age: Option<u8>,
    spread: [bool; 6],
    burned_out: bool,
}

fn eval_fire_tick(input: FireTickInput) -> FireTickResult {
    let mut result = FireTickResult {
        extinguished: false,
        age: Some(input.age.min(15)),
        spread: [false; 6],
        burned_out: false,
    };
    let age = input.age.min(15);
    // `FireBlock.tick`: rain puts a fire out only on
    // `random.nextFloat() < 0.2F + age * 0.03F`, and infiniburn blocks (netherrack,
    // magma, soul soil — the `soul_fire` carrier this port models) are immune.
    // `burnout_roll` is the tick's float sample; the two consumers are exclusive
    // because an extinguished fire returns here.
    let rain_sample = f32::from(input.burnout_roll) / 256.0;
    if input.rain_exposed && !input.soul_fire && rain_sample < 0.2 + 0.03 * f32::from(age) {
        result.extinguished = true;
        result.age = None;
        return result;
    }
    if input.soul_fire {
        return result;
    }
    result.age = Some(if input.age_roll % 3 == 2 {
        age.saturating_add(1).min(15)
    } else {
        age
    });
    for index in 0..6 {
        result.spread[index] = input.flammable_neighbors[index] && input.spread_rolls[index] == 0;
    }
    // `FireBlock.tick`: `age == 15 && random.nextInt(4) == 0 && !canBurn(below)`.
    // Index 3 of the caller's fixed direction table is the cell below the fire.
    result.burned_out =
        age == 15 && input.burnout_roll.is_multiple_of(4) && !input.flammable_neighbors[3];
    if result.burned_out {
        result.age = None;
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LeafDecayInput {
    persistent: bool,
    distance: u8,
    random_roll: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LeafDecayResult {
    decay: bool,
    drop_item: bool,
}

fn eval_leaf_decay(input: LeafDecayInput) -> LeafDecayResult {
    let decay = !input.persistent && input.distance >= 7;
    // `LeavesBlock.randomTick` calls `dropResources` unconditionally once the
    // distance read reaches 7; the rarity of the drops lives in the block's
    // loot table, not in a one-in-twenty gate here. The caller's roll stays part
    // of the input snapshot but no longer decides whether the loot is offered.
    let _ = input.random_roll;
    LeafDecayResult {
        decay,
        drop_item: decay,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SnowIceTickInput {
    cold_biome: bool,
    sky_exposed: bool,
    light: u8,
    support_is_full_solid: bool,
    water_source: bool,
    random_roll: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnowIceTickResult {
    NoChange,
    AccumulateSnow,
    FreezeWater,
    MeltIce,
}

fn eval_snow_accumulation(input: SnowIceTickInput) -> SnowIceTickResult {
    if input.cold_biome
        && input.sky_exposed
        && !input.support_is_full_solid
        && input.light < 10
        && input.random_roll.is_multiple_of(16)
    {
        SnowIceTickResult::AccumulateSnow
    } else {
        SnowIceTickResult::NoChange
    }
}

fn eval_ice_freeze_melt(input: SnowIceTickInput, is_ice: bool) -> SnowIceTickResult {
    // `IceBlock.randomTick`: `getBrightness(BLOCK, pos) > 11 - lightBlock(ice)`;
    // ice is a skylight-transparent block, so its own light block is 0 and the
    // test is a strict `> 11` — a block light of exactly 11 does not melt.
    if is_ice && input.light > 11 {
        return SnowIceTickResult::MeltIce;
    }
    if !is_ice && input.water_source && input.cold_biome && input.sky_exposed {
        return SnowIceTickResult::FreezeWater;
    }
    SnowIceTickResult::NoChange
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SaplingTickInput {
    stage: u8,
    /// `Level.getMaxLocalRawBrightness(pos.above())`: full sky light at the cell
    /// above a sky-exposed sapling, or the local block light under cover.
    light: u8,
    /// The canopy envelope is clear: every cell the grown tree would occupy is
    /// air (or the sapling cell itself) before the grow is offered.
    headroom: bool,
    /// Raw caller-provided roll; vanilla draws `random.nextInt(7)` and grows on 0.
    random_roll: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaplingTickResult {
    NoChange,
    AdvanceStage,
    Grow,
}

/// `SaplingBlock.randomTick` + `BonemealableFeaturePlaceSection`: a stage-0
/// sapling under at least light 9 advances to stage 1 on a one-in-seven roll;
/// a stage-1 sapling with headroom grows. Dark or crowded saplings never move.
fn eval_sapling_random_tick(input: SaplingTickInput) -> SaplingTickResult {
    if input.light < 9 || !input.random_roll.is_multiple_of(7) {
        return SaplingTickResult::NoChange;
    }
    if input.stage == 0 {
        return SaplingTickResult::AdvanceStage;
    }
    if !input.headroom {
        return SaplingTickResult::NoChange;
    }
    SaplingTickResult::Grow
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GrassSpreadInput {
    /// A full-occluding block sits on the spreader.
    covered_opaque: bool,
    /// The light level at the cell above the spreader.
    light_above: u8,
    /// The sampled spread target holds `minecraft:dirt`.
    target_is_dirt: bool,
    /// The cell above the sampled target is opaque or liquid and would seal the
    /// new grass off from the sky.
    target_above_blocks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrassSpreadResult {
    NoChange,
    DieToDirt,
    SpreadToNeighbor,
}

/// `SpreadingSnowyDirtBlock` (`GrassBlock`/`MyceliumBlock`) random tick.
///
/// `canBeGrass` is an opacity test, not a light test: anything that occludes the
/// cell above (or a full water source, which the opaque test already covers for
/// a solid cover) kills the grass back to dirt regardless of the light level,
/// while a one-layer snow cover is exempt. The light level only gates the spread
/// half, matching vanilla's `getMaxLocalRawBrightness(pos.above()) >= 9`.
fn eval_grass_spread(input: GrassSpreadInput) -> GrassSpreadResult {
    if input.covered_opaque {
        return GrassSpreadResult::DieToDirt;
    }
    if input.light_above >= 9 && input.target_is_dirt && !input.target_above_blocks {
        return GrassSpreadResult::SpreadToNeighbor;
    }
    GrassSpreadResult::NoChange
}

// ---------- P2: remaining vanilla gamerules + plant random ticks ----------
//
// Live gamerule reads go through `gamerule_live_value`: the atomic registry
// `/gamerule` writes first, then the stored command map for rules that keep
// no dedicated atomic — the same state the command reports and mutates.
fn gamerule_live_value(name: &str) -> i32 {
    gamerule_atomic_value(name)
        .or_else(|| command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).get(name).copied())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CactusTickInput {
    /// `CactusBlock.AGE` 0..=15; a tick landing on 15 grows the segment above.
    age: u8,
    /// Cactus cells in this column including the ticked one.
    column_height: u8,
    /// The growth cell above is air.
    space_above: bool,
    /// A solid block horizontally touches the growth cell: `canSurvive`
    /// rejects a cactus there, so the tick refuses to grow into it.
    solid_touching_growth: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CactusTickResult {
    NoChange,
    /// `age` advances toward the 15 that extends the column.
    AdvanceAge(u8),
    /// The cell above becomes a fresh cactus; this block's age resets to 0.
    GrowSegment,
}

/// `CactusBlock.randomTick`: age counts to 15, then a segment grows into the
/// air above while the column stays under the vanilla 3-block cap and no
/// solid block touches the new cell sideways.
fn eval_cactus_random_tick(input: CactusTickInput) -> CactusTickResult {
    if !input.space_above || input.column_height >= 3 || input.solid_touching_growth {
        return CactusTickResult::NoChange;
    }
    if input.age >= 15 {
        CactusTickResult::GrowSegment
    } else {
        CactusTickResult::AdvanceAge(input.age + 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BambooLeaves {
    None,
    Small,
    Large,
}

impl BambooLeaves {
    fn prop(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Small => "small",
            Self::Large => "large",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BambooTickInput {
    is_sapling: bool,
    /// `BambooStalkBlock.STAGE`: only a stage-0 stalk may grow.
    stage: u8,
    /// Stalk cells in the column including this one; the sapling counts as 1.
    column_height: u8,
    /// `Level.getRawBrightness(pos.above(), 0)`: growth needs at least 9.
    light_above: u8,
    /// The growth cell above is air (a sapling reuses its own cell instead).
    space_above: bool,
    /// Raw roll; vanilla draws `random.nextInt(3)` and grows on 0.
    random_roll: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BambooTickResult {
    NoChange,
    /// `BambooSaplingBlock` becomes a bamboo stalk with `leaves=small`.
    SaplingToStalk,
    /// A new stalk goes above with `leaves=large`; the old top relaxes to
    /// `leaves=small`.
    GrowStalk,
}

/// `BambooSaplingBlock`/`BambooStalkBlock.randomTick`: a one-in-three roll
/// with light 9+ above turns the sapling into a stalk or extends the column
/// up to the vanilla 16-block cap.
fn eval_bamboo_random_tick(input: BambooTickInput) -> BambooTickResult {
    if !input.random_roll.is_multiple_of(3) || input.light_above < 9 {
        return BambooTickResult::NoChange;
    }
    if input.is_sapling {
        return BambooTickResult::SaplingToStalk;
    }
    if input.stage != 0 || !input.space_above || input.column_height >= 16 {
        return BambooTickResult::NoChange;
    }
    BambooTickResult::GrowStalk
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KelpTickInput {
    /// `KelpBlock` head `AGE` 0..=25.
    age: u8,
    /// The cell above holds a water source — the only cell kelp grows into.
    above_is_water_source: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KelpTickResult {
    NoChange,
    /// The water above becomes a kelp head of `new_age`; the old head turns
    /// into the ageless `kelp_plant` body.
    GrowIntoWater { new_age: u8 },
}

/// `KelpPlantBlock`/`GrowingPlantHeadBlock.randomTick`: kelp stops aging at
/// 25 and only ever grows into a water source cell.
fn eval_kelp_random_tick(input: KelpTickInput) -> KelpTickResult {
    if input.age >= 25 || !input.above_is_water_source {
        return KelpTickResult::NoChange;
    }
    KelpTickResult::GrowIntoWater {
        new_age: input.age + 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VineTickInput {
    /// `doVinesSpread` gamerule; vanilla gates the entire spread pass on it.
    spread_allowed: bool,
    /// Raw roll; vanilla draws `random.nextInt(4)` and spreads on 0.
    random_roll: u8,
    /// Air below — vines creep downward without needing a face to attach to.
    space_below: bool,
    /// A horizontally adjacent air cell has a solid face a vine can claim.
    side_can_attach: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VineTickResult {
    NoChange,
    /// Extend the vine into the air below.
    SpreadDown,
    /// Claim one face of a horizontally adjacent air cell.
    SpreadSide,
}

/// `VineBlock.randomTick` under the `doVinesSpread` gate: on a one-in-four
/// roll the vine creeps down first, else onto a neighboring face.
fn eval_vine_random_tick(input: VineTickInput) -> VineTickResult {
    if !input.spread_allowed || !input.random_roll.is_multiple_of(4) {
        return VineTickResult::NoChange;
    }
    if input.space_below {
        VineTickResult::SpreadDown
    } else if input.side_can_attach {
        VineTickResult::SpreadSide
    } else {
        VineTickResult::NoChange
    }
}

/// The vine faces 1.21.1's `VineBlock` state carries.
const VINE_SIDES: &[(&str, (i32, i32))] = &[
    ("north", (0, -1)),
    ("east", (1, 0)),
    ("south", (0, 1)),
    ("west", (-1, 0)),
];

fn cactus_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    // Only the column top may grow: vanilla requires `pos.above()` to be air,
    // so a tick on a middle segment does nothing at all.
    let mut height = 1u8;
    while height < 3
        && reg.name_of(block_at_dim(dim, x, y - i32::from(height), z)) == "minecraft:cactus"
    {
        height += 1;
    }
    let age = reg
        .get_prop(st, "age")
        .and_then(|a| a.parse().ok())
        .unwrap_or(0);
    let solid_touching = [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .iter()
        .any(|(dx, dz)| {
            reg.is_collision_shape_full_block(block_at_dim(dim, x + dx, y + 1, z + dz))
        });
    match eval_cactus_random_tick(CactusTickInput {
        age,
        column_height: height,
        space_above: reg.is_air(block_at_dim(dim, x, y + 1, z)),
        solid_touching_growth: solid_touching,
    }) {
        CactusTickResult::NoChange => {}
        CactusTickResult::AdvanceAge(next) => {
            set_block_dim(dim, x, y, z, reg.with_prop(st, "age", &next.to_string()));
        }
        CactusTickResult::GrowSegment => {
            let fresh = reg.state_of("minecraft:cactus", None);
            set_block_dim(dim, x, y + 1, z, fresh);
            note_block_update_dim(dim, x, y + 1, z, fresh);
            set_block_dim(dim, x, y, z, reg.with_prop(st, "age", "0"));
        }
    }
}

fn bamboo_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let is_sapling = reg.name_of(st) == "minecraft:bamboo_sapling";
    let mut height = 1u8;
    if !is_sapling {
        while height < 16
            && reg.name_of(block_at_dim(dim, x, y - i32::from(height), z))
                == "minecraft:bamboo"
        {
            height += 1;
        }
    }
    let stage = reg
        .get_prop(st, "stage")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let light_above = if random_tick_sky_exposed(dim, x, y + 1, z) {
        15
    } else {
        random_tick_block_light(reg, dim, x, y + 1, z)
    };
    match eval_bamboo_random_tick(BambooTickInput {
        is_sapling,
        stage,
        column_height: height,
        light_above,
        space_above: reg.is_air(block_at_dim(dim, x, y + 1, z)),
        random_roll: world_rng::next_below(3) as u8,
    }) {
        BambooTickResult::NoChange => {}
        BambooTickResult::SaplingToStalk => {
            let stalk = reg.with_prop(
                reg.state_of("minecraft:bamboo", None),
                "leaves",
                BambooLeaves::Small.prop(),
            );
            set_and_note_world_block(dim, (x, y, z), stalk);
        }
        BambooTickResult::GrowStalk => {
            let top = reg.with_prop(
                reg.state_of("minecraft:bamboo", None),
                "leaves",
                BambooLeaves::Large.prop(),
            );
            set_block_dim(dim, x, y + 1, z, top);
            note_block_update_dim(dim, x, y + 1, z, top);
            set_block_dim(
                dim,
                x,
                y,
                z,
                reg.with_prop(st, "leaves", BambooLeaves::Small.prop()),
            );
            // Vanilla's leaf gradient: the new top is `large`, the stalk
            // under it `small`, and every deeper stalk `none`.
            let below = block_at_dim(dim, x, y - 1, z);
            if reg.name_of(below) == "minecraft:bamboo" {
                set_block_dim(
                    dim,
                    x,
                    y - 1,
                    z,
                    reg.with_prop(below, "leaves", BambooLeaves::None.prop()),
                );
            }
        }
    }
}

fn kelp_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let age = reg
        .get_prop(st, "age")
        .and_then(|a| a.parse().ok())
        .unwrap_or(0);
    // Vanilla `KelpBlock.canGrowInto`: any `minecraft:water` state (both
    // source `level=0` and flowing `level>0`) is a valid growth target, and
    // replacing it with `kelp` turns the cell into an inherent water source.
    let above_is_water = fluid_from_block(block_at_dim(dim, x, y + 1, z))
        .is_some_and(|f| f.kind == flowing_fluid::Kind::Water);
    match eval_kelp_random_tick(KelpTickInput {
        age,
        above_is_water_source: above_is_water,
    }) {
        KelpTickResult::NoChange => {}
        KelpTickResult::GrowIntoWater { new_age } => {
            let head = reg.with_prop(
                reg.state_of("minecraft:kelp", None),
                "age",
                &new_age.to_string(),
            );
            let body = reg.state_of("minecraft:kelp_plant", None);
            set_block_dim(dim, x, y + 1, z, head);
            note_block_update_dim(dim, x, y + 1, z, head);
            schedule_waterlogged_source(dim, (x, y + 1, z));
            set_block_dim(dim, x, y, z, body);
            note_block_update_dim(dim, x, y, z, body);
        }
    }
}

fn vine_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let space_below = reg.is_air(block_at_dim(dim, x, y - 1, z));
    let side = VINE_SIDES.iter().find(|(_, (dx, dz))| {
        reg.is_air(block_at_dim(dim, x + dx, y, z + dz))
            && reg.is_collision_shape_full_block(block_at_dim(dim, x + dx * 2, y, z + dz * 2))
    });
    match eval_vine_random_tick(VineTickInput {
        spread_allowed: gr_do_vines_spread(),
        random_roll: world_rng::next_below(4) as u8,
        space_below,
        side_can_attach: side.is_some(),
    }) {
        VineTickResult::NoChange => {}
        VineTickResult::SpreadDown => {
            set_block_dim(dim, x, y - 1, z, st);
            note_block_update_dim(dim, x, y - 1, z, st);
        }
        VineTickResult::SpreadSide => {
            let Some((face, (dx, dz))) = side else {
                return;
            };
            let mut grown = reg.state_of("minecraft:vine", None);
            // The claimed face is the side of the new cell touching the solid
            // neighbor behind it — the opposite face from the spread direction.
            let opposite = VINE_SIDES
                .iter()
                .find(|(_, d)| *d == (-dx, -dz))
                .map(|(name, _)| *name)
                .unwrap_or(face);
            grown = reg.with_prop(grown, opposite, "true");
            set_block_dim(dim, x + dx, y, z + dz, grown);
            note_block_update_dim(dim, x + dx, y, z + dz, grown);
        }
    }
}

// ---------- FarmBlock (`div`): hydration, moisture, decay and canSurvive ----------
//
// Bytecode: `div.b(dtc,aqu,jd,ayw)` randomTick, `div.a(dcz,jd)` isNearWater,
// `div.a(dtc,dcz,jd)` canSurvive, `div.a(bsr,dtc,dcw,jd)` turnToDirt,
// `div.a(dcw,dtc,jd,bsr,float)` fallOn (trample port lives in `landing.rs`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FarmTickInput {
    /// `FarmBlock.MOISTURE` (`dts.aQ`), 0..=7.
    moisture: u8,
    /// `isNearWater`: a `FluidTags.WATER` fluid state inside the 9x2x9 box
    /// `pos+(-4,0,-4)..=pos+(4,1,4)` — sources, flowing water and every
    /// waterlogged cell qualify.
    near_water: bool,
    /// `Level.isRainingAt(pos.above())`: rain, sky-visible, in a RAIN
    /// precipitation biome.
    rain_above: bool,
    /// `shouldMaintainFarmland`: the cell above is in
    /// `BlockTags.MAINTAINS_FARMLAND` (`awe.cy`).
    crop_above: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FarmTickResult {
    NoChange,
    Moisture(u8),
    /// `turnToDirt`: the farmland reverts to `minecraft:dirt`.
    TurnToDirt,
}

/// `FarmBlock.randomTick`: water nearby or rain on the cell above hydrates to
/// moisture 7; without either, moisture drains one step per tick and a dry,
/// crop-free farmland decays to dirt.
fn eval_farm_random_tick(input: FarmTickInput) -> FarmTickResult {
    if input.near_water || input.rain_above {
        return if input.moisture < 7 {
            FarmTickResult::Moisture(7)
        } else {
            FarmTickResult::NoChange
        };
    }
    if input.moisture > 0 {
        return FarmTickResult::Moisture(input.moisture - 1);
    }
    if !input.crop_above {
        return FarmTickResult::TurnToDirt;
    }
    FarmTickResult::NoChange
}

/// `FarmBlock.isNearWater` (`div.a(dcz,jd)`): scans the inclusive box
/// `pos+(-4,0,-4)..=pos+(4,1,4)` for a water fluid state.
fn farmland_near_water(reg: &crate::block_registry::BReg, dim: DimId, x: i32, y: i32, z: i32) -> bool {
    (-4..=4).any(|dx| {
        (0..=1).any(|dy| {
            (-4..=4).any(|dz| {
                matches!(
                    reg.fluid_name(block_at_dim(dim, x + dx, y + dy, z + dz)),
                    "minecraft:water" | "minecraft:flowing_water"
                )
            })
        })
    })
}

/// `Level.isRainingAt(pos)` (`dcw.r`/`aqu.r`): raining, the cell sees the sky
/// at-or-above the motion-blocking surface, and the biome's precipitation is
/// RAIN — snow biomes do not hydrate farmland.
fn precipitation_rain_at(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    dim == DimId::Overworld
        && RAINING.load(Ordering::Relaxed) != 0
        && random_tick_sky_exposed(dim, x, y, z)
        && !cold_biome_at(dim, x, y, z)
}

/// `FarmBlock.randomTick` driver: reads moisture, the water scan, the rain
/// check and the crop tag, then applies the evaluated transition.
///
/// `randomTick` deliberately does **not** consult `canSurvive`: the 1.21.1
/// bytecode (`div.b(dtc, aqu, jd, ayw)`) reads `MOISTURE`, `isNearWater`,
/// `isRainingAt(pos.above())` and `shouldMaintainFarmland` (the
/// `maintains_farmland` tag) only. The `canSurvive` revert is
/// `FarmBlock.updateShape` -> scheduled `tick` -> `turnToDirt`, which
/// [`farmland_update_shape`] owns, so there is exactly one `canSurvive`
/// reader in the tree and this tick never becomes a second one.
fn farmland_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let moisture: u8 = reg
        .get_prop(st, "moisture")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let above = block_at_dim(dim, x, y + 1, z);
    match eval_farm_random_tick(FarmTickInput {
        moisture,
        near_water: farmland_near_water(reg, dim, x, y, z),
        rain_above: precipitation_rain_at(dim, x, y + 1, z),
        crop_above: reg.in_tag(above, "minecraft:maintains_farmland"),
    }) {
        FarmTickResult::NoChange => {}
        FarmTickResult::Moisture(m) => {
            set_and_note_world_block(
                dim,
                (x, y, z),
                reg.with_prop(st, "moisture", &m.to_string()),
            );
        }
        FarmTickResult::TurnToDirt => {
            set_and_note_world_block(dim, (x, y, z), reg.state_of("minecraft:dirt", None));
        }
    }
}

/// `FarmBlock.canSurvive` (`div.a(dtc,dcz,jd)`): the cell above must not be a
/// plain solid — fence gates (`dix`) and moving pistons (`dsu`) keep the soil
/// viable. The registry's `is_solid_render` stands in for vanilla `isSolid()`
/// (the occlusion-full-cube predicate `calculateSolid` approximates).
fn eval_farm_can_survive(
    above_is_solid: bool,
    above_is_fence_gate: bool,
    above_is_moving_piston: bool,
) -> bool {
    !above_is_solid || above_is_fence_gate || above_is_moving_piston
}

/// World-reading form of [`eval_farm_can_survive`] for `minecraft:farmland`.
pub(crate) fn farm_block_can_survive(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    let above = block_at_dim(dim, x, y + 1, z);
    eval_farm_can_survive(
        reg.is_solid_render(above),
        reg.in_tag(above, "minecraft:fence_gates"),
        matches!(
            reg.name_of(above),
            "minecraft:moving_piston" | "minecraft:piston_head"
        ),
    )
}

/// `FarmBlock.updateShape` + the `tick` it schedules, run at the neighbour
/// update that provokes it. Bytecode (`div`, 1.21.1): `updateShape` answers
/// `direction == Direction.UP && !state.canSurvive(level, pos)` with
/// `level.scheduleTick(pos, this, 1)`, and `tick` answers a failed
/// `canSurvive` with `turnToDirt`. The changed cell is the block *above* the
/// farmland, so `canSurvive` on the cell below it is the authority.
///
/// The pair runs at the change that provokes it rather than waiting for the
/// 1-GT scheduled callback: the block-tick dispatcher in `main.rs` currently
/// only claims falling-block and leaf callbacks, so a queued farmland tick
/// would be collected and dropped. The endpoint state is the one vanilla
/// reaches one tick later.
fn farmland_update_shape(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    above: u32,
) {
    if y <= MIN_Y {
        return;
    }
    // `canSurvive` only fails under a solid state, so a non-solid write cannot
    // cost the cell below its support: the world reads stay behind this
    // registry-only check.
    if !reg.is_solid_render(above) {
        return;
    }
    let below = block_at_dim(dim, x, y - 1, z);
    if reg.name_of(below) != "minecraft:farmland" {
        return;
    }
    if farm_block_can_survive(reg, dim, x, y - 1, z) {
        return;
    }
    let dirt = reg.state_of("minecraft:dirt", None);
    // A registry without the dirt state cannot express `turnToDirt`; writing
    // state 0 (air) there would be worse than leaving the farmland standing.
    if reg.name_of(dirt) != "minecraft:dirt" {
        return;
    }
    // Compare-and-set on the farmland state: a repeated neighbour notification
    // must not write dirt twice, and the nested write re-enters this ingress.
    if set_block_if_dim(dim, x, y - 1, z, dirt, Some(below)) {
        note_block_update_dim(dim, x, y - 1, z, dirt);
    }
}

// ---------- `ServerLevel.tickPrecipitation` (`aqu.a(jd)`): freeze + cauldron ----------
//
// The "iceandsnow" profiler stage of `tickChunk`: per ticking chunk,
// `random.nextInt(48) == 0` inside the `randomTickSpeed` loop samples one
// column. `getHeightmapPos(MOTION_BLOCKING)` gives the first non-blocking
// cell; the block *below* it is where freeze and `handlePrecipitation` land.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PrecipitationFreezeInput {
    /// `!Biome.warmEnoughToRain(pos)`: modified temperature below 0.15.
    cold_biome: bool,
    /// `Level.getBrightness(LightLayer.BLOCK, pos) < 10` (`ddf.b`).
    block_light: u8,
    /// The cell's fluid is the water *source* type and its block is a
    /// `LiquidBlock` — a `minecraft:water` block at `level=0`.
    water_source_block: bool,
    /// `shouldFreeze`'s neighbour scan (`checkNeighbors=true`): all four
    /// horizontal neighbours are water, the deep-ocean exemption.
    all_water_neighbors: bool,
}

/// `Biome.shouldFreeze` (`ddw.a(dcz,jd)` → `a(dcz,jd,true)`): source water
/// exposed under a cold sky with block light under 10 freezes — unless water
/// touches it on every side.
fn eval_precipitation_freeze(input: PrecipitationFreezeInput) -> bool {
    input.cold_biome
        && input.block_light < 10
        && input.water_source_block
        && !input.all_water_neighbors
}

/// True when the cell holds a `minecraft:water` *source* — the block is the
/// water block and its fluid is the source type, not `flowing_water`.
fn precipitation_water_source(reg: &crate::block_registry::BReg, st: u32) -> bool {
    reg.name_of(st) == "minecraft:water" && reg.fluid_name(st) == "minecraft:water"
}

/// `LevelReader.isWaterAt` on the four horizontal neighbours, for
/// `shouldFreeze`'s `checkNeighbors` scan.
fn precipitation_all_water_neighbors(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .iter()
        .all(|&(dx, dz)| reg.has_water(block_at_cached_dim(dim, x + dx, y, z + dz)))
}

/// `getHeightmapPos(Heightmap.Types.MOTION_BLOCKING, pos)`: `height_at_cached_dim`
/// already answers the first non-solid cell without stalling on `gen_lock_dim`;
/// climb through fluid the surface map does not count so the returned cell is
/// the first cell precipitation can land on, matching vanilla's motion-blocking
/// semantics.
fn precipitation_surface_y(reg: &crate::block_registry::BReg, dim: DimId, x: i32, z: i32) -> i32 {
    let top = dim.min_y() + dim.height();
    let mut y = height_at_cached_dim(dim, x, z);
    while y < top && reg.is_liquid(block_at_cached_dim(dim, x, y, z)) {
        y += 1;
    }
    y
}

/// One `tickPrecipitation` column sample: freeze the surface water skin to
/// ice, then — only while it actually rains — run `handlePrecipitation` on a
/// cauldron in the surface cell. Snow-layer accumulation stays with
/// `precipitation_snow_pass` in `main.rs`.
pub(crate) fn precipitation_tick_at(dim: DimId, x: i32, z: i32) {
    let Some(reg) = breg() else {
        return;
    };
    let surface_y = precipitation_surface_y(reg, dim, x, z);
    let below_y = surface_y - 1;
    if !(dim.min_y()..dim.min_y() + dim.height()).contains(&below_y) {
        return;
    }
    let st = block_at_cached_dim(dim, x, below_y, z);
    // The freeze inputs (biome noise + block-light read) only matter while
    // the surface cell is a water source; every other column skips them.
    if precipitation_water_source(reg, st)
        && eval_precipitation_freeze(PrecipitationFreezeInput {
            cold_biome: cold_biome_at(dim, x, below_y, z),
            block_light: random_tick_block_light(reg, dim, x, below_y, z),
            water_source_block: true,
            all_water_neighbors: precipitation_all_water_neighbors(reg, dim, x, below_y, z),
        })
    {
        set_and_note_world_block(dim, (x, below_y, z), reg.state_of("minecraft:ice", None));
    }
    // `ServerLevel.isRaining()` (`ad()`): only the overworld level rains, and
    // the snow/precipitation half is gated on it entirely.
    if dim != DimId::Overworld || RAINING.load(Ordering::Relaxed) == 0 {
        return;
    }
    let Some(state) = cauldron_state_of(reg, st) else {
        return;
    };
    // `Biome.getPrecipitationAt(below)`: cold biomes snow, the rest rain.
    let precip = if cold_biome_at(dim, x, below_y, z) {
        CauldronPrecip::Snow
    } else {
        CauldronPrecip::Rain
    };
    let roll = f64::from(world_rng::next_below(1 << 24)) / f64::from(1 << 24);
    let filled = cauldron_weather_fill(state, precip, roll);
    if filled == state {
        return;
    }
    if let Some(next) = filled.to_state(reg) {
        set_and_note_world_block(dim, (x, below_y, z), next);
    }
}

// ---------- `ServerChunkCache`/`DistanceManager`: 128-block random-tick range ----------

/// Vanilla `ChunkMap.isPositionTicking` / `DistanceManager.
/// anyPlayerCloseEnoughForSpawning`: a chunk random-ticks only while a
/// non-spectator player of the same dimension stands within 128 blocks
/// horizontally (`euclideanDistanceSquared < 16384.0`) of the chunk centre
/// `(cx*16+8, cz*16+8)`. `players` carries `(x, z, is_spectator)` triples.
pub(crate) fn chunk_in_random_tick_range(cx: i32, cz: i32, players: &[(f64, f64, bool)]) -> bool {
    let center_x = f64::from(cx * 16 + 8);
    let center_z = f64::from(cz * 16 + 8);
    players.iter().any(|&(x, z, spectator)| {
        if spectator {
            return false;
        }
        let dx = center_x - x;
        let dz = center_z - z;
        dx * dx + dz * dz < 16384.0
    })
}

/// Live-player form of [`chunk_in_random_tick_range`]: non-spectator clients
/// in `dim`, read once per scheduler pass.
fn chunk_random_tick_players(dim: DimId) -> Vec<(f64, f64, bool)> {
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|client| {
            if *client.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                return None;
            }
            let (x, _, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
            Some((x, z, client.is_spectator()))
        })
        .collect()
}

/// The P2 random-tick arm: cactus, bamboo, kelp and vines dispatch here,
/// matching the name-based arms `on_random_tick_dim` already runs. Returns
/// `true` when the block name was claimed by one of the handlers.
fn p2_plant_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) -> bool {
    // The block-entity registry is populated lazily: a sampled cell whose
    // block family carries a [`VanillaBlockEntity`] materializes its default
    // record, and a registered position whose block left its family is
    // dropped. Mirrors vanilla `Level.setBlock` create/remove-block-entity,
    // performed lazily here because placement paths write bare states.
    wbe_reconcile_at(reg, dim, (x, y, z), st);
    match reg.name_of(st) {
        "minecraft:cactus" => cactus_random_tick(reg, dim, x, y, z, st),
        "minecraft:bamboo" | "minecraft:bamboo_sapling" => {
            bamboo_random_tick(reg, dim, x, y, z, st)
        }
        "minecraft:kelp" => kelp_random_tick(reg, dim, x, y, z, st),
        "minecraft:vine" => vine_random_tick(reg, dim, x, y, z, st),
        "minecraft:cauldron" | "minecraft:water_cauldron" | "minecraft:lava_cauldron"
        | "minecraft:powder_snow_cauldron" => {
            cauldron_random_tick(reg, dim, x, y, z, st)
        }
        "minecraft:pointed_dripstone" => dripstone_random_tick(reg, dim, x, y, z, st),
        "minecraft:farmland" => farmland_random_tick(reg, dim, x, y, z, st),
        "minecraft:composter" => composter_random_tick(reg, dim, x, y, z, st),
        "minecraft:wet_sponge" => wet_sponge_random_tick(reg, dim, x, y, z, st),
        "minecraft:turtle_egg" | "minecraft:sniffer_egg" => {
            egg_random_tick(reg, dim, x, y, z, st);
        }
        "minecraft:budding_amethyst" => budding_amethyst_random_tick(reg, dim, x, y, z),
        "minecraft:chorus_flower" => chorus_flower_random_tick(reg, dim, x, y, z, st),
        "minecraft:cave_vines" | "minecraft:weeping_vines" | "minecraft:twisting_vines" => {
            growing_plant_head_random_tick(reg, dim, x, y, z, st)
        }
        "minecraft:mangrove_propagule" => mangrove_propagule_random_tick(reg, dim, x, y, z, st),
        "minecraft:brown_mushroom" | "minecraft:red_mushroom" => {
            mushroom_random_tick(reg, dim, x, y, z, st)
        }
        "minecraft:nether_portal" => nether_portal_random_tick(reg, dim, x, y, z),
        "minecraft:crimson_nylium" | "minecraft:warped_nylium" => {
            nylium_random_tick(reg, dim, x, y, z)
        }
        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" => {
            redstone_ore_random_tick(reg, dim, x, y, z, st)
        }
        "minecraft:lava" => lava_random_tick(reg, dim, x, y, z),
        _ => return false,
    }
    true
}

/// A fresh [`VanillaBlockEntity`] for a block family that needs one, or `None`
/// for blocks without a world block-entity record.
fn wbe_default_for(name: &str) -> Option<VanillaBlockEntity> {
    Some(match name {
        "minecraft:campfire" | "minecraft:soul_campfire" => {
            VanillaBlockEntity::Campfire(CampfireBlockEntity::default())
        }
        "minecraft:brewing_stand" => {
            VanillaBlockEntity::BrewingStand(BrewingStand::default())
        }
        "minecraft:spawner" => {
            VanillaBlockEntity::MobSpawner(MobSpawnerBlockEntity::default())
        }
        "minecraft:jukebox" => VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()),
        "minecraft:lectern" => VanillaBlockEntity::Lectern(LecternBlockEntity::default()),
        "minecraft:chiseled_bookshelf" => {
            VanillaBlockEntity::ChiseledBookshelf(ChiseledBookshelfBlockEntity::default())
        }
        "minecraft:decorated_pot" => {
            VanillaBlockEntity::DecoratedPot(DecoratedPotBlockEntity::default())
        }
        "minecraft:beacon" => VanillaBlockEntity::Beacon(BeaconBlockEntity::default()),
        "minecraft:crafter" => VanillaBlockEntity::Crafter(CrafterBlockEntity::default()),
        "minecraft:conduit" => VanillaBlockEntity::Conduit(ConduitState::default()),
        "minecraft:beehive" | "minecraft:bee_nest" => {
            VanillaBlockEntity::Beehive(BeehiveState::default())
        }
        _ => return None,
    })
}

fn set_and_note_world_block(dim: DimId, (x, y, z): BlockPos, state: u32) {
    set_block_dim(dim, x, y, z, state);
    note_block_update_dim(dim, x, y, z, state);
}

/// `LayeredCauldronBlock.randomTick`: under open sky during rain or snow an
/// exposed cauldron slowly fills — rain adds water, snow adds powder snow.
fn cauldron_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    if dim != DimId::Overworld
        || RAINING.load(Ordering::Relaxed) == 0
        || !random_tick_sky_exposed(dim, x, y, z)
    {
        return;
    }
    let Some(state) = cauldron_state_of(reg, st) else {
        return;
    };
    let precip = if cold_biome_at(dim, x, y, z) {
        CauldronPrecip::Snow
    } else {
        CauldronPrecip::Rain
    };
    let roll = f64::from(world_rng::next_below(1 << 24)) / f64::from(1 << 24);
    let filled = cauldron_weather_fill(state, precip, roll);
    if filled == state {
        return;
    }
    if let Some(next) = filled.to_state(reg) {
        set_and_note_world_block(dim, (x, y, z), next);
    }
}

/// `PointedDripstoneBlock.MAX_SEARCH_LENGTH_BETWEEN_STALACTITE_TIP_AND_CAULDRON`
/// (`dlq.i = 11`): downward search budget from the stalactite tip to a cauldron.
const DRIPSTONE_CAULDRON_SEARCH_MAX: i32 = 11;

/// `PointedDripstoneBlock.findFillableCauldronBelowStalactiteTip` (`dlq.a`):
/// scans up to 11 blocks below `tip_y` through air for the first fillable cauldron.
fn dripstone_find_fillable_cauldron(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    tip_y: i32,
    z: i32,
    fluid: CauldronDripFluid,
) -> Option<(i32, CauldronState)> {
    for dist in 1..=DRIPSTONE_CAULDRON_SEARCH_MAX {
        let cy = tip_y - dist;
        let st = block_at_dim(dim, x, cy, z);
        if let Some(state) = cauldron_state_of(reg, st) {
            return (cauldron_drip_fill(state, fluid) != state).then_some((cy, state));
        }
        if !reg.is_air(st) {
            return None;
        }
    }
    None
}

/// `PointedDripstoneBlock.randomTick`: walk the hanging stalactite column down
/// to its tip; when a fillable cauldron waits up to 11 blocks below it and a
/// source fluid (or mud in non-ultrawarm dimensions) sits on the
/// `dripstone_block` cap, occasionally drip one charge into the cauldron.
fn dripstone_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    // Only downward-pointing stalactites drip (`PointedDripstoneBlock.isStalactite`).
    if reg.get_prop(st, "vertical_direction").as_deref() != Some("down") {
        return;
    }
    // Find the lowest pointed dripstone in this column (the tip) and the
    // block above the column, which must be `dripstone_block`.
    let mut top = y;
    while reg.name_of(block_at_dim(dim, x, top + 1, z)) == "minecraft:pointed_dripstone" {
        top += 1;
    }
    if reg.name_of(block_at_dim(dim, x, top + 1, z)) != "minecraft:dripstone_block" {
        return;
    }
    // `PointedDripstoneBlock.getFluidAboveStalactite` (`dlq.b`): source water
    // or lava (`level == "0"`), or `minecraft:mud` outside ultrawarm dimensions.
    let cap_above = block_at_dim(dim, x, top + 2, z);
    let fluid = match reg.name_of(cap_above) {
        "minecraft:water" if reg.get_prop(cap_above, "level").as_deref() == Some("0") => {
            CauldronDripFluid::Water
        }
        "minecraft:lava" if reg.get_prop(cap_above, "level").as_deref() == Some("0") => {
            CauldronDripFluid::Lava
        }
        "minecraft:mud" if dim != DimId::Nether => CauldronDripFluid::Water,
        _ => return,
    };
    let mut tip = y;
    while reg.name_of(block_at_dim(dim, x, tip - 1, z)) == "minecraft:pointed_dripstone" {
        tip -= 1;
    }
    let Some((cauldron_y, state)) = dripstone_find_fillable_cauldron(reg, dim, x, tip, z, fluid)
    else {
        return;
    };
    // Vanilla rolls 45/256 for water and 15/256 for lava per random tick.
    let threshold = match fluid {
        CauldronDripFluid::Water => 45,
        CauldronDripFluid::Lava => 15,
    };
    if world_rng::next_below(256) >= threshold {
        return;
    }
    let filled = cauldron_drip_fill(state, fluid);
    if filled == state {
        return;
    }
    if let Some(next) = filled.to_state(reg) {
        set_and_note_world_block(dim, (x, cauldron_y, z), next);
    }
}

/// `ComposterBlock.tick` (`dhj`): a level-7 composter matures into the
/// harvest-ready level 8.
fn composter_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let level: u8 = match reg
        .get_prop(st, "level")
        .and_then(|value| value.parse().ok())
    {
        Some(level) => level,
        None => return,
    };
    let matured = composter_mature(level);
    if matured == level {
        return;
    }
    let next = reg.with_prop(st, "level", &matured.to_string());
    set_and_note_world_block(dim, (x, y, z), next);
}

/// `SpongeBlock` in an ultrawarm dimension: a wet sponge dries out. Vanilla
/// runs this from `onPlace`; the random-tick arm also keeps a wet sponge
/// carried into the Nether by `/fill`, `/clone` or a saved edit honest.
fn wet_sponge_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    _st: u32,
) {
    if !sponge_nether_dries(dim) {
        return;
    }
    let dry = reg.state_of("minecraft:sponge", None);
    set_and_note_world_block(dim, (x, y, z), dry);
}

/// Lazy registry maintenance for the cell a random tick landed on: create the
/// default entity when a block-entity family has no record, drop a record
/// whose block left its family.
fn wbe_reconcile_at(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    pos: BlockPos,
    st: u32,
) {
    use std::collections::hash_map::Entry;
    use std::mem::discriminant;

    let mut store = lock_world_block_entities();
    let key = (dim, pos.0, pos.1, pos.2);
    match (store.entry(key), wbe_default_for(reg.name_of(st))) {
        (Entry::Vacant(entry), Some(default)) => {
            entry.insert(default);
        }
        (Entry::Occupied(entry), default)
            if default.as_ref().is_none_or(|entity| discriminant(entity) != discriminant(entry.get())) =>
        {
            entry.remove();
        }
        _ => {}
    }
    drop(store);
    let block_name = reg.name_of(st);
    {
        let mut bells = bell_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if block_name == "minecraft:bell" {
            bells.entry(key).or_default();
        } else {
            bells.remove(&key);
        }
    }
    {
        let mut catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if block_name == "minecraft:sculk_catalyst" {
            catalysts.entry(key).or_default();
        } else {
            catalysts.remove(&key);
        }
    }
}

/// Immediate registry maintenance on block identity change (`setblock`,
/// `fill`, player placement/break): only locks the specific block-entity
/// table when either `old` or `new` belongs to that family, so unrelated
/// block writes pay zero lock overhead.
pub(crate) fn wbe_reconcile_change(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    pos: BlockPos,
    old: u32,
    new: u32,
) {
    use std::collections::hash_map::Entry;
    use std::mem::discriminant;

    let old_name = reg.name_of(old);
    let new_name = reg.name_of(new);
    let key = (dim, pos.0, pos.1, pos.2);
    let new_default = wbe_default_for(new_name);
    if new_default.is_some() || wbe_default_for(old_name).is_some() {
        let mut store = lock_world_block_entities();
        match (store.entry(key), new_default) {
            (Entry::Vacant(entry), Some(default)) => {
                entry.insert(default);
            }
            (Entry::Occupied(entry), default)
                if default
                    .as_ref()
                    .is_none_or(|entity| discriminant(entity) != discriminant(entry.get())) =>
            {
                if let Some(default) = default {
                    *entry.into_mut() = default;
                } else {
                    entry.remove();
                }
            }
            _ => {}
        }
    }
    if old_name == "minecraft:bell" || new_name == "minecraft:bell" {
        let mut bells = bell_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if new_name == "minecraft:bell" {
            bells.entry(key).or_default();
        } else {
            bells.remove(&key);
        }
    }
    if old_name == "minecraft:sculk_catalyst" || new_name == "minecraft:sculk_catalyst" {
        let mut catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if new_name == "minecraft:sculk_catalyst" {
            catalysts.entry(key).or_default();
        } else {
            catalysts.remove(&key);
        }
    }
}

/// Dimensions holding active sidecar block entities (`sculk_catalyst`, `bell`)
/// so `world_block_entity_tick` ticks them even when the primary W-BE registry
/// is empty.
pub(crate) fn extra_wbe_active_dims() -> Vec<DimId> {
    let mut dims = Vec::new();
    {
        let catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (&(dim, ..), catalyst) in catalysts.iter() {
            if catalyst.bloom_ticks > 0 || !catalyst.cursors.is_empty() {
                dims.push(dim);
            }
        }
    }
    {
        let bells = bell_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (&(dim, ..), bell) in bells.iter() {
            if bell.shaking || bell.resonating {
                dims.push(dim);
            }
        }
    }
    dims
}

// ---- Vanilla 1.21.1 block_random_tick & block_entity_server_tick completions ----

const AMETHYST_FACES: [(&str, (i32, i32, i32)); 6] = [
    ("down", (0, -1, 0)),
    ("up", (0, 1, 0)),
    ("north", (0, 0, -1)),
    ("south", (0, 0, 1)),
    ("west", (-1, 0, 0)),
    ("east", (1, 0, 0)),
];

fn eval_budding_amethyst_next_stage(
    neighbor_name: &str,
    neighbor_is_air: bool,
    neighbor_is_water_source: bool,
    facing_matches: bool,
) -> Option<&'static str> {
    if neighbor_is_air || neighbor_is_water_source {
        Some("minecraft:small_amethyst_bud")
    } else if !facing_matches {
        None
    } else {
        match neighbor_name {
            "minecraft:small_amethyst_bud" => Some("minecraft:medium_amethyst_bud"),
            "minecraft:medium_amethyst_bud" => Some("minecraft:large_amethyst_bud"),
            "minecraft:large_amethyst_bud" => Some("minecraft:amethyst_cluster"),
            _ => None,
        }
    }
}

/// Vanilla 1.21.1 `BuddingAmethystBlock.randomTick`: 1-in-5 chance to grow or
/// advance an amethyst bud on one random face adjacent to air or a water source.
fn budding_amethyst_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) {
    if world_rng::next_below(5) != 0 {
        return;
    }
    let idx = world_rng::next_below(AMETHYST_FACES.len() as u32) as usize;
    let (face, (dx, dy, dz)) = AMETHYST_FACES[idx];
    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
    if ny < dim.min_y() || ny >= dim.min_y() + dim.height() {
        return;
    }
    let neighbor = block_at_dim(dim, nx, ny, nz);
    let neighbor_name = reg.name_of(neighbor);
    let is_water_source = neighbor_name == "minecraft:water"
        && reg.get_prop(neighbor, "level").as_deref() == Some("0");
    let facing_matches = reg.get_prop(neighbor, "facing").as_deref() == Some(face);
    let Some(next_name) = eval_budding_amethyst_next_stage(
        neighbor_name,
        reg.is_air(neighbor),
        is_water_source,
        facing_matches,
    ) else {
        return;
    };
    let waterlogged = is_water_source
        || reg.get_prop(neighbor, "waterlogged").as_deref() == Some("true");
    let mut next_state = reg.state_of(next_name, None);
    next_state = reg.with_prop(next_state, "facing", face);
    next_state = reg.with_prop(
        next_state,
        "waterlogged",
        if waterlogged { "true" } else { "false" },
    );
    set_and_note_world_block(dim, (nx, ny, nz), next_state);
}

fn chorus_neighbors_empty(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    exclude: Option<(i32, i32)>,
) -> bool {
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        if exclude == Some((dx, dz)) {
            continue;
        }
        if !reg.is_air(block_at_dim(dim, x + dx, y, z + dz)) {
            return false;
        }
    }
    true
}

/// Vanilla 1.21.1 `ChorusFlowerBlock.randomTick`: vertical stem growth,
/// horizontal branching with age+1, and terminal dead age=5.
fn chorus_flower_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let age = reg
        .get_prop(st, "age")
        .and_then(|a| a.parse::<u8>().ok())
        .unwrap_or(0);
    if age >= 5 {
        return;
    }
    let max_y = dim.min_y() + dim.height();
    if y + 1 >= max_y || !reg.is_air(block_at_dim(dim, x, y + 1, z)) {
        return;
    }
    let below = block_at_dim(dim, x, y - 1, z);
    let below_name = reg.name_of(below);
    let mut can_grow_up = false;
    let mut rooted_on_end_stone = false;
    if reg.is_air(below) || below_name == "minecraft:end_stone" {
        can_grow_up = true;
    } else if below_name == "minecraft:chorus_plant" {
        let mut height = 1u32;
        while height < 4 {
            let under = block_at_dim(dim, x, y - 1 - height as i32, z);
            if reg.name_of(under) == "minecraft:chorus_plant" {
                height += 1;
            } else {
                if reg.name_of(under) == "minecraft:end_stone" {
                    rooted_on_end_stone = true;
                }
                break;
            }
        }
        let bound = if rooted_on_end_stone {
            height + 1
        } else {
            height
        };
        if height < 2 || world_rng::next_below(bound) == 0 {
            can_grow_up = true;
        }
    }
    if can_grow_up
        && y + 2 < max_y
        && reg.is_air(block_at_dim(dim, x, y + 2, z))
        && chorus_neighbors_empty(reg, dim, x, y + 1, z, None)
    {
        let mut plant = reg.state_of("minecraft:chorus_plant", None);
        plant = reg.with_prop(plant, "up", "true");
        if below_name == "minecraft:chorus_plant" || below_name == "minecraft:end_stone" {
            plant = reg.with_prop(plant, "down", "true");
        }
        set_and_note_world_block(dim, (x, y, z), plant);
        set_and_note_world_block(dim, (x, y + 1, z), st);
        return;
    }
    if age < 4 {
        let branches = 1 + world_rng::next_below(4) + u32::from(rooted_on_end_stone);
        let mut placed_any = false;
        let dirs = [
            ("north", (0, -1)),
            ("south", (0, 1)),
            ("east", (1, 0)),
            ("west", (-1, 0)),
        ];
        let mut plant = reg.state_of("minecraft:chorus_plant", None);
        if below_name == "minecraft:chorus_plant" || below_name == "minecraft:end_stone" {
            plant = reg.with_prop(plant, "down", "true");
        }
        let next_flower = reg.with_prop(st, "age", &(age + 1).to_string());
        for _ in 0..branches {
            let (dir_prop, (dx, dz)) = dirs[world_rng::next_below(4) as usize];
            let (nx, nz) = (x + dx, z + dz);
            if reg.is_air(block_at_dim(dim, nx, y, nz))
                && reg.is_air(block_at_dim(dim, nx, y - 1, nz))
                && chorus_neighbors_empty(reg, dim, nx, y, nz, Some((-dx, -dz)))
            {
                set_and_note_world_block(dim, (nx, y, nz), next_flower);
                plant = reg.with_prop(plant, dir_prop, "true");
                placed_any = true;
            }
        }
        if placed_any {
            set_and_note_world_block(dim, (x, y, z), plant);
            return;
        }
    }
    set_and_note_world_block(dim, (x, y, z), reg.with_prop(st, "age", "5"));
}

fn growing_plant_head_spec(name: &str) -> Option<(i32, &'static str)> {
    match name {
        "minecraft:cave_vines" => Some((-1, "minecraft:cave_vines_plant")),
        "minecraft:weeping_vines" => Some((-1, "minecraft:weeping_vines_plant")),
        "minecraft:twisting_vines" => Some((1, "minecraft:twisting_vines_plant")),
        _ => None,
    }
}

/// Vanilla 1.21.1 `GrowingPlantHeadBlock.randomTick`: `cave_vines`,
/// `weeping_vines`, and `twisting_vines` advance age (0..25) and extend into air.
fn growing_plant_head_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let name = reg.name_of(st);
    let Some((dy, body_name)) = growing_plant_head_spec(name) else {
        return;
    };
    let age = reg
        .get_prop(st, "age")
        .and_then(|a| a.parse::<u8>().ok())
        .unwrap_or(0);
    if age >= 25 || world_rng::next_below(10) != 0 {
        return;
    }
    let ny = y + dy;
    if ny < dim.min_y() || ny >= dim.min_y() + dim.height() {
        return;
    }
    if !reg.is_air(block_at_dim(dim, x, ny, z)) {
        return;
    }
    let mut body = reg.state_of(body_name, None);
    if name == "minecraft:cave_vines" {
        if let Some(berries) = reg.get_prop(st, "berries") {
            body = reg.with_prop(body, "berries", &berries);
        }
    }
    let mut next_head = reg.with_prop(reg.state_of(name, None), "age", &(age + 1).to_string());
    if name == "minecraft:cave_vines" {
        let berries = if world_rng::next_below(100) < 11 {
            "true"
        } else {
            "false"
        };
        next_head = reg.with_prop(next_head, "berries", berries);
    }
    set_and_note_world_block(dim, (x, y, z), body);
    set_and_note_world_block(dim, (x, ny, z), next_head);
}

/// Vanilla 1.21.1 `MangrovePropaguleBlock.randomTick`: hanging propagules mature
/// from `age=0..4`; planted propagules advance `stage` and grow into a tree.
fn mangrove_propagule_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    if reg.get_prop(st, "hanging").as_deref() == Some("true") {
        let age = reg
            .get_prop(st, "age")
            .and_then(|a| a.parse::<u8>().ok())
            .unwrap_or(0);
        if age < 4 && world_rng::next_below(7) == 0 {
            let next = reg.with_prop(st, "age", &(age + 1).to_string());
            set_and_note_world_block(dim, (x, y, z), next);
        }
        return;
    }
    sapling_random_tick(reg, dim, x, y, z, st);
}

fn mushroom_can_survive(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    if y <= dim.min_y() || y >= dim.min_y() + dim.height() {
        return false;
    }
    let below = block_at_dim(dim, x, y - 1, z);
    if reg.in_tag(below, "minecraft:mushroom_grow_block") {
        return true;
    }
    if !reg.is_collision_shape_full_block(below) {
        return false;
    }
    let light = if random_tick_sky_exposed(dim, x, y, z) {
        15
    } else {
        random_tick_block_light(reg, dim, x, y, z)
    };
    light < 13
}

/// Vanilla 1.21.1 `MushroomBlock.randomTick`: 1-in-25 spread to a nearby valid
/// dark/mycelium cell when fewer than 5 matching mushrooms occupy the 9×3×9 box.
fn mushroom_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    if world_rng::next_below(25) != 0 {
        return;
    }
    let name = reg.name_of(st);
    let mut count = 0u32;
    for dx in -4..=4 {
        for dz in -4..=4 {
            for dy in -1..=1 {
                if reg.name_of(block_at_dim(dim, x + dx, y + dy, z + dz)) == name {
                    count += 1;
                    if count >= 5 {
                        return;
                    }
                }
            }
        }
    }
    let mut cx = x + world_rng::next_below(3) as i32 - 1;
    let mut cy = y + world_rng::next_below(2) as i32 - world_rng::next_below(2) as i32;
    let mut cz = z + world_rng::next_below(3) as i32 - 1;
    for _ in 0..4 {
        if reg.is_air(block_at_dim(dim, cx, cy, cz)) && mushroom_can_survive(reg, dim, cx, cy, cz) {
            set_and_note_world_block(dim, (cx, cy, cz), reg.state_of(name, None));
            return;
        }
        cx = x + world_rng::next_below(3) as i32 - 1;
        cy = y + world_rng::next_below(2) as i32 - world_rng::next_below(2) as i32;
        cz = z + world_rng::next_below(3) as i32 - 1;
    }
}

/// Vanilla 1.21.1 `NetherPortalBlock.randomTick`: Overworld portal blocks roll
/// `nextInt(2000) < difficulty.id` (when `doMobSpawning` is enabled and not
/// Peaceful) to spawn a `zombified_piglin` on the base frame block.
fn nether_portal_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) {
    // Vanilla `NetherPortalBlock.randomTick` checks `level.dimensionType().natural()`.
    let is_natural = worldgen::dimension_spec(dim)
        .map_or_else(|| worldgen::dim_bed_works(dim), |spec| spec.natural);
    if !is_natural || GR_MOB_SPAWNING.load(Ordering::Relaxed) != 1 {
        return;
    }
    let difficulty = DIFFICULTY.load(Ordering::Relaxed);
    if difficulty == 0 || world_rng::next_below(2000) >= u32::from(difficulty) {
        return;
    }
    let mut base_y = y;
    let min_y = dim.min_y();
    while base_y > min_y
        && reg.name_of(block_at_dim(dim, x, base_y - 1, z)) == "minecraft:nether_portal"
    {
        base_y -= 1;
    }
    if base_y <= min_y {
        return;
    }
    let floor = block_at_dim(dim, x, base_y - 1, z);
    if !reg.is_collision_shape_full_block(floor) {
        return;
    }
    let _ = live_natural_spawn(
        "zombified_piglin",
        dim,
        (f64::from(x) + 0.5, f64::from(base_y), f64::from(z) + 0.5, 0.0, 0.0),
    );
}

/// Vanilla 1.21.1 `NyliumBlock.randomTick`: crimson/warped nylium decays to
/// `minecraft:netherrack` when covered by a fully opaque block.
fn nylium_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) {
    if y + 1 >= dim.min_y() + dim.height() {
        return;
    }
    let above = block_at_dim(dim, x, y + 1, z);
    if reg.opacity_of(above) >= 15 && reg.is_collision_shape_full_block(above) {
        set_and_note_world_block(dim, (x, y, z), reg.state_of("minecraft:netherrack", None));
    }
}

/// Vanilla 1.21.1 `RedStoneOreBlock.randomTick`: lit redstone ore extinguishes
/// back to `lit=false`.
fn redstone_ore_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    if reg.get_prop(st, "lit").as_deref() == Some("true") {
        set_and_note_world_block(dim, (x, y, z), reg.with_prop(st, "lit", "false"));
    }
}

fn lava_has_flammable_neighbor(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    for (dx, dy, dz) in [
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
        (0, 0, 1),
        (0, 0, -1),
    ] {
        if fire_flammable(reg, block_at_dim(dim, x + dx, y + dy, z + dz)) {
            return true;
        }
    }
    false
}

/// Vanilla 1.21.1 `LavaFluid.randomTick`: ignites nearby air cells adjacent to
/// flammable blocks when `doFireTick` is enabled.
fn lava_random_tick(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) {
    if GR_DO_FIRE_TICK.load(Ordering::Relaxed) == 0 {
        return;
    }
    let steps = world_rng::next_below(3);
    let max_y = dim.min_y() + dim.height();
    if steps > 0 {
        let (mut cx, mut cy, mut cz) = (x, y, z);
        for _ in 0..steps {
            cx += world_rng::next_below(3) as i32 - 1;
            cy += 1;
            cz += world_rng::next_below(3) as i32 - 1;
            if cy >= max_y {
                return;
            }
            let cell = block_at_dim(dim, cx, cy, cz);
            if reg.is_air(cell) {
                if lava_has_flammable_neighbor(reg, dim, cx, cy, cz) {
                    set_and_note_world_block(
                        dim,
                        (cx, cy, cz),
                        reg.state_of("minecraft:fire", None),
                    );
                    return;
                }
            } else if reg.is_collision_shape_full_block(cell) {
                return;
            }
        }
    } else if y + 1 < max_y {
        for _ in 0..3 {
            let nx = x + world_rng::next_below(3) as i32 - 1;
            let nz = z + world_rng::next_below(3) as i32 - 1;
            if reg.is_air(block_at_dim(dim, nx, y + 1, nz))
                && fire_flammable(reg, block_at_dim(dim, nx, y, nz))
            {
                set_and_note_world_block(
                    dim,
                    (nx, y + 1, nz),
                    reg.state_of("minecraft:fire", None),
                );
            }
        }
    }
}

/// Vanilla 1.21.1 `BellBlockEntity`: tracks ringing ticks (50-tick shake) and
/// resonant raider-highlight timer (starts after 5 ticks, highlights at 40 ticks
/// within 48 blocks).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BellBlockEntity {
    ticks: u32,
    shaking: bool,
    resonating: bool,
    resonation_ticks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BellTickOutcome {
    Idle,
    Ticking,
    HighlightRaiders,
}

impl BellBlockEntity {
    const SHAKE_TICKS: u32 = 50;
    const RESONATE_START_TICK: u32 = 5;
    const RESONATE_DURATION_TICKS: u32 = 40;
    const RAIDER_SCAN_RADIUS_SQ: f64 = 48.0 * 48.0;

    fn server_tick(&mut self, raider_nearby: bool) -> BellTickOutcome {
        if !self.shaking && !self.resonating {
            return BellTickOutcome::Idle;
        }
        if self.shaking {
            self.ticks += 1;
            if self.ticks >= Self::SHAKE_TICKS {
                self.shaking = false;
                self.ticks = 0;
            }
        }
        if self.ticks == Self::RESONATE_START_TICK && !self.resonating && raider_nearby {
            self.resonating = true;
        }
        if self.resonating {
            self.resonation_ticks += 1;
            if self.resonation_ticks >= Self::RESONATE_DURATION_TICKS {
                self.resonating = false;
                self.resonation_ticks = 0;
                return BellTickOutcome::HighlightRaiders;
            }
        }
        BellTickOutcome::Ticking
    }
}

type BellEntityMap = HashMap<(DimId, i32, i32, i32), BellBlockEntity>;

fn bell_block_entities() -> &'static Mutex<BellEntityMap> {
    static BELLS: OnceLock<Mutex<BellEntityMap>> = OnceLock::new();
    BELLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_raider_mob(etype: i64) -> bool {
    entity_spec_by_id(etype).is_some_and(|spec| {
        matches!(
            spec.name,
            "pillager" | "vindicator" | "evoker" | "ravager" | "witch" | "illusioner"
        )
    })
}

fn tick_bell_block_entities(dim: DimId, live_mobs: &[LiveMobSnapshot]) {
    let mut bells = bell_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (&(bdim, x, y, z), bell) in bells.iter_mut() {
        if bdim != dim || (!bell.shaking && !bell.resonating) {
            continue;
        }
        let center = [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
        let raider_nearby = live_mobs.iter().any(|mob| {
            mob.alive
                && is_raider_mob(mob.etype)
                && (mob.pos[0] - center[0]).powi(2)
                    + (mob.pos[1] - center[1]).powi(2)
                    + (mob.pos[2] - center[2]).powi(2)
                    <= BellBlockEntity::RAIDER_SCAN_RADIUS_SQ
        });
        let _ = bell.server_tick(raider_nearby);
    }
}

/// Vanilla 1.21.1 `SculkCatalystBlockEntity` + `SculkSpreader`: tracks bloom
/// countdown and active charge cursors that spread sculk onto `#sculk_replaceable`
/// blocks and decay when exhausted.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SculkChargeCursor {
    pos: BlockPos,
    charge: u32,
    update_delay: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SculkCatalystBlockEntity {
    bloom_ticks: u32,
    cursors: Vec<SculkChargeCursor>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SculkCatalystTickOutcome {
    bloom_changed: Option<bool>,
    spread_targets: Vec<BlockPos>,
}

impl SculkCatalystBlockEntity {
    const MAX_CURSORS: usize = 32;

    fn server_tick(&mut self) -> SculkCatalystTickOutcome {
        let mut outcome = SculkCatalystTickOutcome::default();
        if self.bloom_ticks > 0 {
            self.bloom_ticks -= 1;
            if self.bloom_ticks == 0 {
                outcome.bloom_changed = Some(false);
            }
        }
        let mut next_cursors = Vec::with_capacity(self.cursors.len());
        for mut cursor in self.cursors.drain(..) {
            if cursor.charge == 0 {
                continue;
            }
            if cursor.update_delay > 0 {
                cursor.update_delay -= 1;
                next_cursors.push(cursor);
                continue;
            }
            outcome.spread_targets.push(cursor.pos);
            cursor.charge = cursor.charge.saturating_sub(1);
            if cursor.charge > 0 && next_cursors.len() < Self::MAX_CURSORS {
                cursor.update_delay = 1;
                next_cursors.push(cursor);
            }
        }
        self.cursors = next_cursors;
        outcome
    }
}

type SculkCatalystMap = HashMap<(DimId, i32, i32, i32), SculkCatalystBlockEntity>;

fn sculk_catalyst_block_entities() -> &'static Mutex<SculkCatalystMap> {
    static CATALYSTS: OnceLock<Mutex<SculkCatalystMap>> = OnceLock::new();
    CATALYSTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Vanilla 1.21.1 `SculkCatalystBlockEntity.CatalystListener`: when a mob with
/// positive XP dies within 8 blocks of a `minecraft:sculk_catalyst`, the
/// nearest catalyst blooms for 10 ticks (`bloom=true`) and queues a charge
/// cursor at the death position to spread `minecraft:sculk` onto nearby
/// `#minecraft:sculk_replaceable` blocks. Returns `true` when a catalyst
/// absorbed the XP (suppressing XP orb drops).
pub(crate) fn notify_sculk_catalyst_mob_death(dim: DimId, pos: [f64; 3], xp: i16) -> bool {
    if xp <= 0 {
        return false;
    }
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    let mut best: Option<(BlockPos, f64)> = None;
    let mut stale: Vec<(DimId, i32, i32, i32)> = Vec::new();
    {
        let catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for &(cdim, cx, cy, cz) in catalysts.keys() {
            if cdim != dim {
                continue;
            }
            let dx = (f64::from(cx) + 0.5) - pos[0];
            let dy = (f64::from(cy) + 0.5) - pos[1];
            let dz = (f64::from(cz) + 0.5) - pos[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq > 64.0 {
                continue;
            }
            if reg.name_of(block_at_dim(dim, cx, cy, cz)) != "minecraft:sculk_catalyst" {
                stale.push((cdim, cx, cy, cz));
                continue;
            }
            if best.is_none_or(|(_, d)| dist_sq < d) {
                best = Some(((cx, cy, cz), dist_sq));
            }
        }
    }
    if !stale.is_empty() {
        let mut catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for key in stale {
            catalysts.remove(&key);
        }
    }
    let Some((cat_pos, _)) = best else {
        return false;
    };
    let death_block: BlockPos = (
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    );
    {
        let mut catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = catalysts.entry((dim, cat_pos.0, cat_pos.1, cat_pos.2)).or_default();
        entry.bloom_ticks = 10;
        if entry.cursors.len() < SculkCatalystBlockEntity::MAX_CURSORS {
            entry.cursors.push(SculkChargeCursor {
                pos: death_block,
                charge: xp as u32,
                update_delay: 0,
            });
        }
    }
    let cur = block_at_dim(dim, cat_pos.0, cat_pos.1, cat_pos.2);
    if reg.name_of(cur) == "minecraft:sculk_catalyst" {
        let next = reg.with_prop(cur, "bloom", "true");
        if next != cur {
            set_and_note_world_block(dim, cat_pos, next);
        }
    }
    true
}

fn tick_sculk_catalyst_block_entities(
    reg: Option<&crate::block_registry::BReg>,
    dim: DimId,
) {
    let mut bloom_updates: Vec<(BlockPos, bool)> = Vec::new();
    let mut spread_origins: Vec<BlockPos> = Vec::new();
    {
        let mut catalysts = sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (&(cdim, x, y, z), catalyst) in catalysts.iter_mut() {
            if cdim != dim || (catalyst.bloom_ticks == 0 && catalyst.cursors.is_empty()) {
                continue;
            }
            let outcome = catalyst.server_tick();
            if let Some(bloom) = outcome.bloom_changed {
                bloom_updates.push(((x, y, z), bloom));
            }
            spread_origins.extend(outcome.spread_targets);
        }
    }
    let Some(reg) = reg else {
        return;
    };
    for ((x, y, z), bloom) in bloom_updates {
        let cur = block_at_dim(dim, x, y, z);
        if reg.name_of(cur) == "minecraft:sculk_catalyst" {
            let next = reg.with_prop(cur, "bloom", if bloom { "true" } else { "false" });
            set_and_note_world_block(dim, (x, y, z), next);
        }
    }
    let sculk = reg.state_of("minecraft:sculk", None);
    let min_y = dim.min_y();
    let max_y = min_y + dim.height();
    for (ox, oy, oz) in spread_origins {
        let mut spread = false;
        for (dx, dy, dz) in [
            (0, -1, 0),
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
        ] {
            let (nx, ny, nz) = (ox + dx, oy + dy, oz + dz);
            if ny < min_y || ny >= max_y {
                continue;
            }
            let neighbor = block_at_dim(dim, nx, ny, nz);
            if reg.in_tag(neighbor, "minecraft:sculk_replaceable") {
                set_and_note_world_block(dim, (nx, ny, nz), sculk);
                spread = true;
                break;
            }
        }
        if !spread {
            'outer: for dy in [-1, 0, 1] {
                let ny = oy + dy;
                if ny < min_y || ny >= max_y {
                    continue;
                }
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        let (nx, nz) = (ox + dx, oz + dz);
                        let neighbor = block_at_dim(dim, nx, ny, nz);
                        if reg.in_tag(neighbor, "minecraft:sculk_replaceable") {
                            set_and_note_world_block(dim, (nx, ny, nz), sculk);
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
}

// ---- Explosion drop decay + world griefing gates ----

/// Vanilla `Explosion.BlockInteraction` sources: which `*ExplosionDropDecay`
/// rule chooses between `DESTROY` (everything drops) and `DESTROY_WITH_DECAY`
/// (each broken block drops with probability `1 / power`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExplosionDropKind {
    /// `blockExplosionDropDecay` — beds, respawn anchors, etc.
    Block,
    /// `mobExplosionDropDecay` — creepers, ghasts, withers, end crystals.
    Mob,
    /// `tntExplosionDropDecay` — primed TNT (vanilla default: off).
    Tnt,
}

/// Live read of the drop-decay rule for an explosion source.
fn explosion_drop_decay_enabled(kind: ExplosionDropKind) -> bool {
    gamerule_live_value(match kind {
        ExplosionDropKind::Block => "blockExplosionDropDecay",
        ExplosionDropKind::Mob => "mobExplosionDropDecay",
        ExplosionDropKind::Tnt => "tntExplosionDropDecay",
    }) != 0
}

/// `Block.dropResources` inside an explosion: `DESTROY` always drops, while
/// `DESTROY_WITH_DECAY` drops when `ExplosionCondition#test` succeeds —
/// `random.nextFloat() <= 1.0F / radius`, inclusive on both ends.
fn eval_explosion_block_drop(drop_decay: bool, power: f32, roll_0_to_1: f32) -> bool {
    !drop_decay || roll_0_to_1 <= 1.0 / power.max(1.0)
}

/// `mobGriefing` for the world-modification arm of explosions, block carries
/// and crop griefing — the same atomic `/gamerule` writes and the live mob
/// explosion path reads.
fn world_griefing_enabled() -> bool {
    gamerule_live_value("mobGriefing") != 0
}

/// Every criterion `trigger` type 1.21.1 registers in
/// `BuiltInRegistries.TRIGGER_TYPES` (56 entries, `minecraft:`-prefixed and
/// sorted). Taken from the 1.21.1 client jar's `CriterionTriggers` static
/// initializer, where each entry is one `Registry.register(TRIGGER_TYPES,
/// "<name>", new <Trigger>())` pair; `voluntary_exile`, `used_ender_eye`,
/// `default_block_use` and `any_block_use` are registry entries even though no
/// vanilla advancement references them, so a datapack advancement may use
/// them. Trigger firing resolves a game event to a named criterion on a
/// definition; `grant_criterion` accepts the criterion only when it appears in
/// that definition's requirement groups.
#[cfg(all(test, megu_vanilla_data))]
const VANILLA_ADVANCEMENT_TRIGGERS: &[&str] = &[
    "minecraft:allay_drop_item_on_block",
    "minecraft:any_block_use",
    "minecraft:avoid_vibration",
    "minecraft:bee_nest_destroyed",
    "minecraft:bred_animals",
    "minecraft:brewed_potion",
    "minecraft:changed_dimension",
    "minecraft:channeled_lightning",
    "minecraft:construct_beacon",
    "minecraft:consume_item",
    "minecraft:crafter_recipe_crafted",
    "minecraft:cured_zombie_villager",
    "minecraft:default_block_use",
    "minecraft:effects_changed",
    "minecraft:enchanted_item",
    "minecraft:enter_block",
    "minecraft:entity_hurt_player",
    "minecraft:entity_killed_player",
    "minecraft:fall_after_explosion",
    "minecraft:fall_from_height",
    "minecraft:filled_bucket",
    "minecraft:fishing_rod_hooked",
    "minecraft:hero_of_the_village",
    "minecraft:impossible",
    "minecraft:inventory_changed",
    "minecraft:item_durability_changed",
    "minecraft:item_used_on_block",
    "minecraft:kill_mob_near_sculk_catalyst",
    "minecraft:killed_by_crossbow",
    "minecraft:levitation",
    "minecraft:lightning_strike",
    "minecraft:location",
    "minecraft:nether_travel",
    "minecraft:placed_block",
    "minecraft:player_generates_container_loot",
    "minecraft:player_hurt_entity",
    "minecraft:player_interacted_with_entity",
    "minecraft:player_killed_entity",
    "minecraft:recipe_crafted",
    "minecraft:recipe_unlocked",
    "minecraft:ride_entity_in_lava",
    "minecraft:shot_crossbow",
    "minecraft:slept_in_bed",
    "minecraft:slide_down_block",
    "minecraft:started_riding",
    "minecraft:summoned_entity",
    "minecraft:tame_animal",
    "minecraft:target_hit",
    "minecraft:thrown_item_picked_up_by_entity",
    "minecraft:thrown_item_picked_up_by_player",
    "minecraft:tick",
    "minecraft:used_ender_eye",
    "minecraft:used_totem",
    "minecraft:using_item",
    "minecraft:villager_trade",
    "minecraft:voluntary_exile",
];

/// Whether `trigger` (bare or `minecraft:`-prefixed) is one of the trigger
/// types 1.21.1 registers.
#[cfg(all(test, megu_vanilla_data))]
fn advancement_trigger_supported(trigger: &str) -> bool {
    let bare = vanilla_id_path(trigger);
    VANILLA_ADVANCEMENT_TRIGGERS
        .iter()
        .any(|known| vanilla_id_path(known) == bare)
}

// ---- Advancement rewards ----

/// The `rewards` object of an advancement JSON, typed for execution:
/// experience points, recipe ids to unlock in the player's book, loot tables to
/// roll into drops at the player, and an optional function to run with the
/// player as the command source. `const`-constructible so a definition can
/// carry it inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AdvancementRewardSpec {
    experience: i32,
    recipes: &'static [&'static str],
    loot: &'static [&'static str],
    function: Option<&'static str>,
}

impl AdvancementRewardSpec {
    /// A `{"experience": <points>}` rewards block — the only kind vanilla's
    /// built-in tree uses.
    const fn experience(points: i32) -> Self {
        Self {
            experience: points,
            recipes: &[],
            loot: &[],
            function: None,
        }
    }

    /// The owned payout `apply_advancement_rewards` executes. Every kind
    /// survives the conversion, so a rewards block that unlocks recipes, rolls
    /// loot tables or runs a function pays out exactly as written.
    fn to_rewards(self) -> AdvancementRewards {
        AdvancementRewards {
            experience: self.experience,
            recipes: self.recipes.iter().map(|id| (*id).to_string()).collect(),
            loot: self.loot.iter().map(|id| (*id).to_string()).collect(),
            function: self.function.map(str::to_string),
        }
    }
}

/// The `rewards` block of a built-in advancement, mirroring its
/// `data/minecraft/advancement/<tab>/<name>.json`.
///
/// Vanilla 1.21.1 pays exactly one kind of built-in reward — `experience` — in
/// 23 catalogue entries, and the 16 `story/*` milestones pay nothing at all:
/// no story JSON carries a `rewards` block, so completing one grants no XP and
/// unlocks no recipes. Recipe, loot-table and function rewards stay
/// representable for datapack advancements, and an id this table does not
/// define resolves to no rewards instead of inheriting a built-in payout.
fn advancement_reward_spec(id: &str) -> Option<AdvancementRewardSpec> {
    CORE_ADVANCEMENTS
        .iter()
        .find(|definition| definition.id == id)
        .and_then(|definition| definition.rewards)
}

#[cfg(test)]
mod world_mechanisms_tests {
    use super::*;

    const ROOT: &str = "minecraft:story/root";
    const STONE: &str = "minecraft:story/mine_stone";
    const TOOLS: &str = "minecraft:story/upgrade_tools";
    const IRON: &str = "minecraft:story/smelt_iron";
    const ARMOR: &str = "minecraft:story/obtain_armor";
    const NETHER: &str = "minecraft:story/enter_the_nether";
    const END: &str = "minecraft:story/enter_the_end";
    const DRAGON: &str = "minecraft:end/kill_dragon";

    #[test]
    fn crop_growth_uses_vanilla_farmland_moisture_and_canopy_penalties() {
        let dry = [[Some(0); 3]; 3];
        let wet = [[Some(7); 3]; 3];
        let empty = [[None; 3]; 3];
        assert_eq!(crop_growth_speed(dry, false, false), 4.0);
        assert_eq!(crop_growth_speed(wet, false, false), 10.0);
        assert_eq!(crop_growth_speed(wet, true, false), 10.0);
        assert_eq!(crop_growth_speed(wet, true, true), 5.0);
        assert_eq!(crop_growth_speed(empty, false, false), 1.0);
        // `CropBlock.getGrowthSpeed` also halves once when only a diagonal
        // carries the same crop (`flag2`), which the both-axes case covers.
        assert_eq!(
            crop_growth_speed_with_diagonal(wet, false, false, true),
            5.0
        );
        assert_eq!(
            crop_growth_speed_with_diagonal(wet, false, true, true),
            5.0
        );
        assert_eq!(
            crop_growth_speed_with_diagonal(wet, false, false, false),
            10.0
        );

        let input = CropTickInput {
            kind: CropKind::Wheat,
            age: 2,
            light: 9,
            farmland_below: true,
            farmland_3x3: wet,
            same_crop_north_south: false,
            same_crop_east_west: false,
            random_value: 0,
        };
        assert_eq!(eval_crop_random_tick(input), Some(3));
        assert_eq!(
            eval_crop_random_tick(CropTickInput { light: 8, ..input }),
            None
        );
        // `CropBlock.randomTick` has no farmland requirement: the farmland below
        // only contributes through the growth-speed sum, so a crop on bare dirt
        // still ticks (with a bound of 25 / 1 + 1).
        let no_farmland = eval_crop_random_tick(CropTickInput {
            farmland_below: false,
            farmland_3x3: empty,
            ..input
        });
        assert_eq!(no_farmland, Some(3));
        assert_eq!(
            eval_crop_random_tick(CropTickInput { age: 7, ..input }),
            None
        );

        for (kind, age, roll, expected) in [
            (CropKind::NetherWart, 0, 9, None),
            (CropKind::NetherWart, 0, 10, Some(1)),
            (CropKind::Cocoa, 1, 5, Some(2)),
            (CropKind::SweetBerryBush, 2, 10, Some(3)),
            (CropKind::Beetroots, 2, 0, Some(3)),
            (CropKind::Carrots, 2, 0, Some(3)),
            (CropKind::Potatoes, 2, 0, Some(3)),
            (CropKind::MelonStem, 2, 0, Some(3)),
            (CropKind::PumpkinStem, 2, 0, Some(3)),
        ] {
            let input = CropTickInput {
                kind,
                age,
                light: 15,
                farmland_below: true,
                farmland_3x3: wet,
                same_crop_north_south: false,
                same_crop_east_west: false,
                random_value: roll,
            };
            assert_eq!(eval_crop_random_tick(input), expected);
        }
    }

    #[test]
    fn random_tick_samples_are_seeded_section_local_and_dispatch_by_name() {
        let sections = [
            RandomTickSection {
                chunk_x: -2,
                section_y: 4,
                chunk_z: 3,
            },
            RandomTickSection {
                chunk_x: 1,
                section_y: -1,
                chunk_z: -3,
            },
        ];
        let run = |seed| {
            eval_random_ticks(&sections, DEFAULT_RANDOM_TICK_SPEED, seed, |pos| match pos.0.rem_euclid(6) {
                0 => "minecraft:wheat".to_owned(),
                1 => "minecraft:oak_leaves".to_owned(),
                2 => "minecraft:fire".to_owned(),
                3 => "minecraft:snow".to_owned(),
                4 => "minecraft:ice".to_owned(),
                _ => "minecraft:stone".to_owned(),
            })
        };
        let first = run(1234);
        assert_eq!(first, run(1234));
        assert_ne!(first, run(1235));
        assert_eq!(first.len(), 6);
        assert!(first.iter().all(|tick| {
            let (cx, sy, cz) = (
                tick.pos.0.div_euclid(16),
                tick.pos.1.div_euclid(16),
                tick.pos.2.div_euclid(16),
            );
            sections.contains(&RandomTickSection {
                chunk_x: cx,
                section_y: sy,
                chunk_z: cz,
            })
        }));
        let crops = eval_random_ticks(&sections, DEFAULT_RANDOM_TICK_SPEED, 1234, |_| {
            "minecraft:wheat".to_owned()
        });
        assert!(crops
            .iter()
            .all(|tick| tick.dispatch == RandomTickDispatch::Crop));
    }

    #[test]
    fn fire_age_spread_rain_burnout_and_soul_fire_are_evaluated() {
        let mut input = FireTickInput {
            age: 14,
            rain_exposed: false,
            soul_fire: false,
            flammable_neighbors: [true, false, true, false, false, false],
            spread_rolls: [0, 0, 1, 0, 0, 0],
            age_roll: 2,
            burnout_roll: 2,
        };
        let result = eval_fire_tick(input);
        assert_eq!(result.age, Some(15));
        assert_eq!(result.spread, [true, false, false, false, false, false]);
        assert!(!result.extinguished && !result.burned_out);
        input.burnout_roll = 0;
        input.flammable_neighbors = [false; 6];
        input.age = 15;
        let result = eval_fire_tick(input);
        assert_eq!(result.age, None);
        assert!(result.burned_out);
        input.rain_exposed = true;
        assert!(eval_fire_tick(input).extinguished);
        input.soul_fire = true;
        let soul = eval_fire_tick(input);
        assert!(!soul.extinguished);
        assert_eq!(soul.age, Some(15));
    }

    #[test]
    fn only_nonpersistent_distance_seven_leaves_decay_and_always_offer_the_loot() {
        for persistent in [true, false] {
            for distance in 1..=7 {
                for random_roll in [0, 1, 19, 255] {
                    let result = eval_leaf_decay(LeafDecayInput {
                        persistent,
                        distance,
                        random_roll,
                    });
                    assert_eq!(result.decay, !persistent && distance == 7);
                    // `LeavesBlock.randomTick` calls `dropResources` for every
                    // decayed leaf; the rarity lives in the loot table.
                    assert_eq!(result.drop_item, result.decay);
                }
            }
        }
    }

    #[test]
    fn snow_ice_freezing_and_melting_obey_climate_exposure_and_light() {
        let base = SnowIceTickInput {
            cold_biome: true,
            sky_exposed: true,
            light: 9,
            support_is_full_solid: false,
            water_source: true,
            random_roll: 0,
        };
        assert_eq!(
            eval_snow_accumulation(base),
            SnowIceTickResult::AccumulateSnow
        );
        assert_eq!(
            eval_ice_freeze_melt(base, false),
            SnowIceTickResult::FreezeWater
        );
        assert_eq!(
            eval_ice_freeze_melt(SnowIceTickInput { light: 10, ..base }, true),
            SnowIceTickResult::NoChange
        );
        assert_eq!(
            eval_ice_freeze_melt(SnowIceTickInput { light: 11, ..base }, true),
            SnowIceTickResult::NoChange,
            "the melt boundary is a strict block light > 11"
        );
        assert_eq!(
            eval_ice_freeze_melt(SnowIceTickInput { light: 12, ..base }, true),
            SnowIceTickResult::MeltIce
        );
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput { light: 10, ..base }),
            SnowIceTickResult::NoChange
        );
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput {
                sky_exposed: false,
                ..base
            }),
            SnowIceTickResult::NoChange
        );
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput {
                cold_biome: false,
                ..base
            }),
            SnowIceTickResult::NoChange
        );
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput {
                support_is_full_solid: true,
                ..base
            }),
            SnowIceTickResult::NoChange
        );
        assert_eq!(
            eval_ice_freeze_melt(
                SnowIceTickInput {
                    water_source: false,
                    ..base
                },
                false
            ),
            SnowIceTickResult::NoChange
        );
    }

    fn command_block(name: &str) -> Option<u32> {
        match name {
            "minecraft:stone" => Some(1),
            "glass" => Some(2),
            _ => None,
        }
    }

    #[test]
    fn fill_command_parses_relative_coordinates_and_every_mode() {
        let origin = (10, -20, 30);
        let coords = ["~", "~-2.5", "42", "~-3", "~4", "~-0.1", "glass"];
        for (suffix, mode) in [
            (&[][..], FillMode::Replace { filter: None }),
            (&["replace"][..], FillMode::Replace { filter: None }),
            (
                &["replace", "minecraft:stone"][..],
                FillMode::Replace { filter: Some(1) },
            ),
            (&["outline"][..], FillMode::Outline),
            (&["hollow"][..], FillMode::Hollow),
            (&["keep"][..], FillMode::Keep),
            (&["destroy"][..], FillMode::Destroy),
        ] {
            let args = [coords.as_slice(), suffix].concat();
            assert_eq!(
                parse_fill_command(&args, origin, command_block).unwrap(),
                ParsedFillCommand {
                    from: (10, -23, 42),
                    to: (7, -16, 29),
                    state: 2,
                    mode,
                }
            );
        }
        for suffix in [
            &["outline", "glass"][..],
            &["replace", "missing"][..],
            &["destroy", "extra"][..],
        ] {
            assert!(parse_fill_command(
                &[coords.as_slice(), suffix].concat(),
                origin,
                command_block
            )
            .is_err());
        }
        for token in ["2147483648", "~2147483647", "~NaN", "^1", "1.5"] {
            let mut args = coords;
            args[0] = token;
            assert!(
                parse_fill_command(&args, origin, command_block).is_err(),
                "{token}"
            );
        }
        assert!(parse_fill_command(&coords[..6], origin, command_block).is_err());
        let mut args = coords;
        args[6] = "missing";
        assert!(parse_fill_command(&args, origin, command_block).is_err());
    }

    #[test]
    fn clone_command_parses_relative_coordinates_filters_and_modes() {
        let origin = (-10, 20, -30);
        let coords = ["~", "~-2", "0", "~-3", "~4", "~-1", "~0.5", "64", "~9"];
        for (suffix, filter, mode) in [
            (&[][..], CloneFilter::Replace, CloneMode::Normal),
            (
                &["replace", "move"][..],
                CloneFilter::Replace,
                CloneMode::Move,
            ),
            (&["masked"][..], CloneFilter::Masked, CloneMode::Normal),
            (
                &["masked", "force"][..],
                CloneFilter::Masked,
                CloneMode::Force,
            ),
            (
                &["filtered", "minecraft:stone", "normal"][..],
                CloneFilter::Filtered(1),
                CloneMode::Normal,
            ),
        ] {
            let args = [coords.as_slice(), suffix].concat();
            assert_eq!(
                parse_clone_command(&args, origin, command_block).unwrap(),
                ParsedCloneCommand {
                    from: (-10, 18, 0),
                    to: (-13, 24, -31),
                    destination: (-10, 64, -21),
                    filter,
                    mode,
                }
            );
        }
        for suffix in [
            &["filtered"][..],
            &["filtered", "missing"][..],
            &["force"][..],
            &["replace", "normal", "extra"][..],
            &["masked", "unknown"][..],
        ] {
            assert!(parse_clone_command(
                &[coords.as_slice(), suffix].concat(),
                origin,
                command_block
            )
            .is_err());
        }
        assert!(parse_clone_command(&coords[..8], origin, command_block).is_err());
        let mut args = coords;
        args[8] = "~-2147483648";
        assert!(parse_clone_command(&args, origin, command_block).is_err());
    }

    fn run_border_command(
        border: &mut WorldBorderState,
        args: &[&str],
        now_ms: u64,
    ) -> Result<WorldBorderCommandResult, WorldBorderCommandError> {
        WorldBorderCommand::parse(args, 0.0, 0.0)?.execute(border, None, now_ms)
    }

    #[test]
    fn border_commands_encode_all_six_packets() {
        let mut border = WorldBorderState {
            absolute_max_size: 300,
            ..WorldBorderState::default()
        };
        assert_eq!(
            run_border_command(&mut border, &["center", "1", "-2.0"], 0)
                .unwrap()
                .packet,
            Some((
                0x4d,
                vec![
                    0x3f, 0xf8, 0, 0, 0, 0, 0, 0, // X = 1.5, centered absolute integer.
                    0xc0, 0x00, 0, 0, 0, 0, 0, 0, // Z = -2, explicit decimal.
                ]
            )),
        );
        assert_eq!(
            run_border_command(&mut border, &["set", "8"], 0)
                .unwrap()
                .packet,
            Some((0x4f, vec![0x40, 0x20, 0, 0, 0, 0, 0, 0])), // Diameter 8.
        );
        assert_eq!(
            run_border_command(&mut border, &["set", "4", "1"], 10)
                .unwrap()
                .packet,
            Some((
                0x4e,
                vec![
                    0x40, 0x20, 0, 0, 0, 0, 0, 0, // Old diameter 8.
                    0x40, 0x10, 0, 0, 0, 0, 0, 0, // New diameter 4.
                    0xe8, 0x07, // VarLong 1000 ms.
                ]
            )),
        );
        assert_eq!(
            run_border_command(&mut border, &["warning", "time", "200"], 510)
                .unwrap()
                .packet,
            Some((0x50, vec![0xc8, 0x01])), // VarInt 200 seconds.
        );
        assert_eq!(
            run_border_command(&mut border, &["warning", "distance", "150"], 510)
                .unwrap()
                .packet,
            Some((0x51, vec![0x96, 0x01])), // VarInt 150 blocks.
        );
        assert_eq!(
            border.initialize_packet(510),
            (
                0x25,
                vec![
                    0x3f, 0xf8, 0, 0, 0, 0, 0, 0, // X = 1.5.
                    0xc0, 0x00, 0, 0, 0, 0, 0, 0, // Z = -2.
                    0x40, 0x18, 0, 0, 0, 0, 0, 0, // Current diameter 6.
                    0x40, 0x10, 0, 0, 0, 0, 0, 0, // Target diameter 4.
                    0xf4, 0x03, // Remaining time 500 ms.
                    0xac, 0x02, // Absolute coordinate limit 300.
                    0x96, 0x01, // Warning blocks 150.
                    0xc8, 0x01, // Warning time 200 seconds.
                ]
            )
        );

        let expired = border.initialize_packet(1_011);
        assert_eq!(
            &expired.1[32..42],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], // VarLong -1 ms.
        );
        border.finish_lerp(1_011);
        assert_eq!(
            border.initialize_packet(1_011),
            (
                0x25,
                vec![
                    0x3f, 0xf8, 0, 0, 0, 0, 0, 0, // X.
                    0xc0, 0x00, 0, 0, 0, 0, 0, 0, // Z.
                    0x40, 0x10, 0, 0, 0, 0, 0, 0, // Diameter 4.
                    0x40, 0x10, 0, 0, 0, 0, 0, 0,    // Static target is also 4.
                    0x00, // Border tick replaces the elapsed lerp with a static extent.
                    0xac, 0x02, 0x96, 0x01, 0xc8, 0x01, // Unchanged limit and warnings.
                ]
            )
        );
    }

    #[test]
    fn border_commands_enforce_ranges_before_mutation() {
        use WorldBorderCommandError::*;
        let mut border = WorldBorderState::default();
        let original = border;
        for (args, error) in [
            (
                &["set", "59999969"][..],
                NumberTooHigh {
                    kind: "double",
                    maximum: "59999968".into(),
                    found: "59999969".into(),
                },
            ),
            (
                &["set", "-59999969"],
                NumberTooLow {
                    kind: "double",
                    minimum: "-59999968".into(),
                    found: "-59999969".into(),
                },
            ),
            (
                &["set", "0.999"],
                border_rejected("commands.worldborder.set.failed.small", []),
            ),
            (
                &["add", "1"],
                border_rejected(
                    "commands.worldborder.set.failed.big",
                    ["5.9999968E7".into()],
                ),
            ),
            (
                &["set", "59999968"],
                border_rejected("commands.worldborder.set.failed.nochange", []),
            ),
            (
                &["set", "10", "-1"],
                NumberTooLow {
                    kind: "integer",
                    minimum: "0".into(),
                    found: "-1".into(),
                },
            ),
            (
                &["add", "0", "2147483648"],
                InvalidNumber("integer", "2147483648".into()),
            ),
            (
                &["warning", "distance", "-1"],
                NumberTooLow {
                    kind: "integer",
                    minimum: "0".into(),
                    found: "-1".into(),
                },
            ),
            (
                &["warning", "time", "15"],
                border_rejected("commands.worldborder.warning.time.failed", []),
            ),
            (
                &["damage", "buffer", "-0.5"],
                NumberTooLow {
                    kind: "float",
                    minimum: "0".into(),
                    found: "-0.5".into(),
                },
            ),
            (&["damage", "amount", "NaN"], ExpectedNumber("float")),
            (&["set", "1e3"], Syntax),
            (
                &["center", "29999986", "0"],
                border_rejected(
                    "commands.worldborder.set.failed.far",
                    ["2.9999984E7".into()],
                ),
            ),
            (&["center", "^1", "~"], MixedCoordinates),
            (
                &["center", "~", "~"],
                border_rejected("commands.worldborder.center.failed", []),
            ),
            (&["get", "extra"], Syntax),
        ] {
            assert_eq!(
                run_border_command(&mut border, args, 0),
                Err(error),
                "{args:?}"
            );
            assert_eq!(border, original, "{args:?}");
        }
        assert_eq!(
            run_border_command(&mut border, &["set", "1"], 0)
                .unwrap()
                .result,
            -59_999_967,
        );
        assert_eq!(border.current_size(0), 1.0);
        assert_eq!(
            run_border_command(&mut border, &["set", "59999968", "2147483647"], 0)
                .unwrap()
                .packet
                .unwrap()
                .1[16..],
            [0x98, 0xf8, 0xff, 0xff, 0xbf, 0x3e], // 2,147,483,647,000 ms as a six-byte VarLong.
        );
        assert_eq!(border.lerp_remaining_ms(0), 2_147_483_647_000);
    }

    #[test]
    fn border_commands_restart_lerp_and_extend_time_only_for_timed_add() {
        let mut border = WorldBorderState::default();
        border.lerp_to(100.0, 0, 0);
        let shrink = run_border_command(&mut border, &["set", "20", "2"], 1_000).unwrap();
        assert_eq!(shrink.result, -80);
        assert_eq!(
            shrink.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.set.shrink",
                ["20.0".into(), "2".into()]
            )
        );
        assert!(shrink.broadcast_feedback);
        assert_eq!(border.current_size(1_500), 80.0);

        let grow = run_border_command(&mut border, &["add", "20", "3"], 1_500).unwrap();
        assert_eq!(grow.result, 20);
        assert_eq!(
            grow.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.set.grow",
                ["100.0".into(), "4".into()]
            )
        );
        assert_eq!(border.lerp_remaining_ms(1_500), 4_500);
        assert_eq!(border.current_size(3_750), 90.0);
        let immediate = run_border_command(&mut border, &["add", "10"], 3_750).unwrap();
        assert_eq!(immediate.feedback.key, "commands.worldborder.set.immediate");
        assert_eq!(immediate.result, 10);
        assert_eq!(border.lerp_remaining_ms(3_750), 0);
        assert_eq!(border.current_size(3_750), 100.0);

        // The size and remaining duration for add come from the source dimension.
        let mut source = WorldBorderState::default();
        source.lerp_to(50.0, 0, 0);
        source.lerp_to(30.0, 4_000, 2_000);
        let add = WorldBorderCommand::parse(&["add", "5", "0"], 0.0, 0.0).unwrap();
        assert_eq!(
            add.execute(&mut border, Some(&source), 5_000)
                .unwrap()
                .result,
            -55
        );
        assert_eq!(border.lerp_remaining_ms(5_000), 1_000);
        assert_eq!(border.current_size(5_500), 72.5);
        assert_eq!(border.current_size(6_000), 45.0);
    }

    #[test]
    fn border_commands_return_vanilla_feedback_and_server_only_damage_changes() {
        let mut border = WorldBorderState::default();
        let center = WorldBorderCommand::parse(&["center", "~0.125", "~-0.125"], 0.0, 0.0).unwrap();
        let centered = center.execute(&mut border, None, 0).unwrap();
        assert_eq!(centered.result, 0);
        assert_eq!(
            centered.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.center.success",
                ["0.13".into(), "-0.13".into()]
            )
        );

        let set = run_border_command(&mut border, &["set", "2.25"], 0).unwrap();
        assert_eq!(set.feedback.arguments, ["2.3"]);
        assert_eq!(set.result, -59_999_965);
        run_border_command(&mut border, &["set", "2.5"], 0).unwrap();
        let get = run_border_command(&mut border, &["get"], 0).unwrap();
        assert_eq!(
            get,
            WorldBorderCommandResult {
                result: 3,
                feedback: WorldBorderFeedback::new("commands.worldborder.get", ["3".into()]),
                broadcast_feedback: false,
                packet: None,
            }
        );

        let amount = run_border_command(&mut border, &["damage", "amount", "0.2"], 0).unwrap();
        // The default is double 0.2, while commands widen float 0.2 to double.
        assert_eq!(border.damage_per_block, f64::from(0.2f32));
        assert_eq!(
            amount.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.damage.amount.success",
                ["0.20".into()]
            )
        );
        assert!(amount.broadcast_feedback);
        assert_eq!(amount.packet, None);
        assert_eq!(
            run_border_command(&mut border, &["damage", "amount", "0.2"], 0),
            Err(border_rejected(
                "commands.worldborder.damage.amount.failed",
                []
            )),
        );
        let buffer = run_border_command(&mut border, &["damage", "buffer", "2.125"], 0).unwrap();
        assert_eq!(border.damage_safe_zone, 2.125);
        assert_eq!(buffer.result, 2);
        assert_eq!(
            buffer.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.damage.buffer.success",
                ["2.13".into()]
            )
        );
        assert_eq!(buffer.packet, None);
        let time = run_border_command(&mut border, &["warning", "time", "0"], 0).unwrap();
        assert_eq!(
            time.feedback,
            WorldBorderFeedback::new("commands.worldborder.warning.time.success", ["0".into()])
        );
        let distance = run_border_command(&mut border, &["warning", "distance", "0"], 0).unwrap();
        assert_eq!(
            distance.feedback,
            WorldBorderFeedback::new(
                "commands.worldborder.warning.distance.success",
                ["0".into()]
            )
        );
    }

    #[test]
    fn worldborder_command_updates_size_center_damage_and_warnings() {
        let mut border = WorldBorderState::default();
        run_border_command(&mut border, &["set", "100"], 0).unwrap();
        assert_eq!(border.current_size(0), 100.0);
        run_border_command(&mut border, &["set", "60", "2"], 500).unwrap();
        assert_eq!(
            run_border_command(&mut border, &["get"], 1_500)
                .unwrap()
                .result,
            80
        );
        run_border_command(&mut border, &["add", "-20", "3"], 1_500).unwrap();
        assert_eq!(border.lerp_duration_ms, 4_000);
        assert_eq!(border.current_size(3_500), 70.0);
        run_border_command(&mut border, &["add", "4.5"], 3_500).unwrap();
        assert_eq!(border.lerp_duration_ms, 0);
        assert_eq!(border.current_size(3_500), 74.5);
        assert_eq!(
            run_border_command(&mut border, &["get"], 3_500)
                .unwrap()
                .result,
            75
        );
        for args in [
            &["center", "10", "-4.25"][..],
            &["damage", "amount", "1.5"][..],
            &["damage", "buffer", "0"][..],
            &["warning", "distance", "12"][..],
            &["warning", "time", "25"][..],
        ] {
            run_border_command(&mut border, args, 3_500).unwrap();
        }
        assert_eq!((border.center_x, border.center_z), (10.5, -4.25));
        assert_eq!(border.damage_per_block, 1.5);
        assert_eq!(border.damage_safe_zone, 0.0);
        assert_eq!(border.warning_blocks, 12);
        assert_eq!(border.warning_time_secs, 25);
    }

    #[test]
    fn worldborder_command_rejects_invalid_or_redundant_changes() {
        let mut border = WorldBorderState::default();
        let original = border;
        for args in [
            &["set", "0"][..],
            &["set", "60000000"][..],
            &["set", "50", "-1"][..],
            &["set", "50", "0.5"][..],
            &["add", "1"][..],
            &["add", "0"][..],
            &["center", "30000000", "0"][..],
            &["center", "0.0", "0.0"][..],
            &["damage", "amount", "NaN"][..],
            &["damage", "buffer", "-1"][..],
            &["warning", "distance", "-1"][..],
            &["warning", "time", "15"][..],
            &["get", "extra"][..],
        ] {
            assert!(
                run_border_command(&mut border, args, 0).is_err(),
                "{args:?}"
            );
            assert_eq!(border, original);
        }
    }

    #[test]
    fn scoreboard_command_updates_objectives_display_and_player_scores() {
        let mut board = ScoreboardEngine::default();
        for args in [
            &["objectives", "add", "points", "dummy", "Match", "points"][..],
            &["objectives", "add", "ready", "trigger"][..],
            &["objectives", "add", "life", "health"][..],
            &["objectives", "setdisplay", "sidebar", "points"][..],
            &["objectives", "setdisplay", "sidebar.team.red", "life"][..],
            &["players", "set", "Alex", "points", "-9"][..],
            &["players", "add", "Alex", "points", "6"][..],
            &["players", "remove", "Alex", "points", "4"][..],
            &["players", "set", "Pat", "points", "3"][..],
            &[
                "players",
                "operation",
                "Alex",
                "points",
                "/=",
                "Pat",
                "points",
            ][..],
            &["players", "enable", "Alex", "ready"][..],
        ] {
            execute_scoreboard_command(&mut board, args).unwrap();
        }
        assert_eq!(
            board.objective("points").unwrap().display_name,
            "Match points"
        );
        assert_eq!(board.objective("ready").unwrap().display_name, "ready");
        assert_eq!(
            board.objective("life").unwrap().render_type,
            ScoreboardRenderType::Hearts
        );
        assert_eq!(
            board.display(ScoreboardDisplaySlot::Sidebar),
            Some("points")
        );
        assert_eq!(board.display(ScoreboardDisplaySlot::TeamRed), Some("life"));
        assert_eq!(
            execute_scoreboard_command(&mut board, &["objectives", "list"]).unwrap(),
            "3 objectives: life, points, ready"
        );
        assert_eq!(
            execute_scoreboard_command(&mut board, &["players", "get", "Alex", "points"]).unwrap(),
            "Alex has -3 in points"
        );
        assert_eq!(board.trigger_add("Alex", "ready", 1), Ok(1));
        execute_scoreboard_command(&mut board, &["players", "reset", "Alex", "points"]).unwrap();
        assert_eq!(board.get("Alex", "points"), None);
        assert_eq!(board.get("Alex", "ready"), Some(1));
        execute_scoreboard_command(&mut board, &["players", "reset", "Alex"]).unwrap();
        assert_eq!(board.get("Alex", "ready"), None);
        assert_eq!(board.get("Pat", "points"), Some(3));
        execute_scoreboard_command(&mut board, &["objectives", "setdisplay", "sidebar"]).unwrap();
        assert_eq!(board.display(ScoreboardDisplaySlot::Sidebar), None);
        execute_scoreboard_command(&mut board, &["objectives", "remove", "life"]).unwrap();
        assert_eq!(board.display(ScoreboardDisplaySlot::TeamRed), None);
        assert!(board.objective("life").is_none());
    }

    #[test]
    fn scoreboard_command_reports_invalid_arguments_and_engine_errors() {
        let mut board = ScoreboardEngine::default();
        execute_scoreboard_command(&mut board, &["objectives", "add", "points", "dummy"]).unwrap();
        execute_scoreboard_command(&mut board, &["objectives", "add", "life", "health"]).unwrap();
        execute_scoreboard_command(&mut board, &["players", "set", "Alex", "points", "9"]).unwrap();
        for args in [
            &["objectives", "add", "points", "trigger"][..],
            &["objectives", "add", "extra", "unknown"][..],
            &["objectives", "setdisplay", "invalid", "points"][..],
            &["objectives", "setdisplay", "sidebar", "unknown"][..],
            &["objectives", "remove", "unknown"][..],
            &["players", "get", "Pat", "points"][..],
            &["players", "set", "Alex", "life", "1"][..],
            &["players", "set", "Alex", "points", "2147483648"][..],
            &["players", "add", "Alex", "points", "-1"][..],
            &["players", "remove", "Alex", "points", "-1"][..],
            &["players", "enable", "Alex", "points"][..],
            &[
                "players",
                "operation",
                "Alex",
                "points",
                "/=",
                "Pat",
                "points",
            ][..],
            &[
                "players",
                "operation",
                "Alex",
                "points",
                "?",
                "Pat",
                "points",
            ][..],
            &["players", "reset", "Alex", "points", "extra"][..],
        ] {
            assert!(
                execute_scoreboard_command(&mut board, args).is_err(),
                "{args:?}"
            );
            assert_eq!(board.get("Alex", "points"), Some(9));
            assert_eq!(board.get("Alex", "life"), None);
            assert_eq!(board.display(ScoreboardDisplaySlot::Sidebar), None);
        }
    }

    #[test]
    fn advancement_command_grants_and_revokes_each_scope() {
        let shield = "minecraft:story/deflect_arrow";
        let scopes = [
            ("only", &[ARMOR][..]),
            ("from", &[ARMOR, shield][..]),
            ("until", &[ROOT, STONE, TOOLS, IRON, ARMOR][..]),
            ("through", &[ROOT, STONE, TOOLS, IRON, ARMOR, shield][..]),
        ];
        for (scope, selected) in scopes {
            let mut tracker = AdvancementTracker::default();
            execute_advancement_command(
                &mut tracker,
                &["grant", "Alex", scope, "story/obtain_armor"],
                777,
            )
            .unwrap();
            let progress = &tracker.progress["Alex"];
            assert_eq!(progress.len(), selected.len(), "{scope}");
            for id in selected {
                assert!(progress[id].values().all(|&time| time == 777));
            }
            execute_advancement_command(&mut tracker, &["grant", "Alex", "everything"], 888)
                .unwrap();
            execute_advancement_command(&mut tracker, &["grant", "Pat", "everything"], 888)
                .unwrap();
            execute_advancement_command(&mut tracker, &["revoke", "Alex", scope, ARMOR], 999)
                .unwrap();
            for definition in tracker.definitions {
                assert_eq!(
                    tracker.progress["Alex"].contains_key(definition.id),
                    !selected.contains(&definition.id),
                    "{scope} {}",
                    definition.id,
                );
            }
            execute_advancement_command(&mut tracker, &["revoke", "Alex", "everything"], 999)
                .unwrap();
            assert!(!tracker.progress.contains_key("Alex"));
            assert_eq!(tracker.progress["Pat"].len(), tracker.definitions.len());
        }
    }

    #[test]
    fn advancement_command_changes_a_single_criterion_and_validates_arguments() {
        let mut tracker = AdvancementTracker::default();
        for (criterion, time) in [("iron_helmet", 10), ("iron_boots", 20)] {
            execute_advancement_command(
                &mut tracker,
                &["grant", "Alex", "only", ARMOR, criterion],
                time,
            )
            .unwrap();
        }
        execute_advancement_command(
            &mut tracker,
            &["revoke", "Alex", "only", ARMOR, "iron_helmet"],
            30,
        )
        .unwrap();
        for args in [
            &["grant", "Alex", "only", "unknown"][..],
            &["grant", "Alex", "only", ARMOR, "unknown"][..],
            &["grant", "Alex", "only", ARMOR, "iron_boots"][..],
            &["grant", "Alex", "from", ARMOR, "iron_helmet"][..],
            &["revoke", "Alex", "only", ARMOR, "iron_helmet"][..],
            &["revoke", "Alex", "everything", ARMOR][..],
        ] {
            assert!(
                execute_advancement_command(&mut tracker, args, 40).is_err(),
                "{args:?}"
            );
            let criteria = &tracker.progress["Alex"][ARMOR];
            assert_eq!(criteria.len(), 1);
            assert_eq!(criteria.get("iron_boots"), Some(&20));
        }
    }

    #[test]
    fn world_border_shrinks_expands_and_restarts_from_current_size() {
        let mut border = WorldBorderState::default();
        assert_eq!(border.current_size(0), 59_999_968.0);
        assert_eq!(border.warning_blocks, 5);
        assert_eq!(border.warning_time_secs, 15);
        border.lerp_to(100.0, 0, 0);
        border.lerp_to(20.0, 10, 20);
        for (now_ms, expected) in [(0, 100.0), (10, 100.0), (20, 60.0), (30, 20.0), (40, 20.0)] {
            assert_eq!(border.current_size(now_ms), expected);
        }
        border.lerp_to(100.0, 30, 20);
        for (now_ms, expected) in [(30, 20.0), (40, 60.0), (50, 100.0)] {
            assert_eq!(border.current_size(now_ms), expected);
        }
        border.lerp_to(0.0, 40, 10);
        assert_eq!(border.current_size(40), 60.0);
        assert_eq!(border.current_size(50), 1.0);
        border.lerp_to(f64::INFINITY, 50, 0);
        assert_eq!(border.current_size(50), WORLD_BORDER_MAX_SIZE);
    }

    #[test]
    fn world_border_clips_bounds_and_applies_safe_zone_and_minimum_damage() {
        let mut border = WorldBorderState {
            center_x: 10.0,
            center_z: -10.0,
            ..WorldBorderState::default()
        };
        border.lerp_to(20.0, 0, 0);
        assert_eq!(border.bounds(0), (0.0, -20.0, 20.0, 0.0));
        assert_eq!(border.distance_to_border(10.0, -10.0, 0), 10.0);
        assert_eq!(border.distance_to_border(0.0, -10.0, 0), 0.0);
        assert_eq!(border.distance_to_border(23.0, 4.0, 0), -4.0);
        assert_eq!(border.border_damage_for_pos(10.0, -10.0, 0), 0.0);
        assert_eq!(border.border_damage_for_pos(25.0, -10.0, 0), 0.0);
        assert_eq!(border.border_damage_for_pos(26.0, -10.0, 0), 1.0);
        assert_eq!(border.border_damage_for_pos(35.0, -10.0, 0), 2.0);
        border.damage_per_block = 0.1;
        assert_eq!(border.border_damage_for_pos(35.0, -10.0, 0), 1.0);
        assert_eq!(border.border_damage_for_pos(40.0, -10.0, 0), 1.0);
        assert_eq!(border.border_damage_for_pos(45.0, -10.0, 0), 2.0);
        border.damage_per_block = 0.0;
        assert_eq!(border.border_damage_for_pos(45.0, -10.0, 0), 0.0);
        border.absolute_max_size = 12;
        assert_eq!(border.bounds(0), (0.0, -12.0, 12.0, 0.0));
        border.center_x = 100.0;
        assert_eq!(border.bounds(0), (12.0, -12.0, 12.0, 0.0));
    }

    #[test]
    fn advancements_require_every_group_and_accept_any_member_of_a_group() {
        const MULTI_GROUP: &[AdvancementDefinition] = &[AdvancementDefinition {
            id: "example:both",
            parent: None,
            requirements: &[&["a", "b"], &["c", "d"]],
            display: None,
            rewards: None,
        }];
        let mut tracker = AdvancementTracker {
            definitions: MULTI_GROUP,
            ..AdvancementTracker::default()
        };
        let id = MULTI_GROUP[0].id;
        assert!(!tracker.grant_criterion("Alex", "example:missing", "b", 10));
        assert!(!tracker.grant_criterion("Alex", id, "unlisted", 10));
        assert!(tracker.grant_criterion("Alex", id, "b", 10));
        assert!(!tracker.grant_criterion("Alex", id, "b", 11));
        assert!(!tracker.completed("Alex", id));
        assert!(tracker.grant_criterion("Alex", id, "d", 12));
        assert!(tracker.completed("Alex", id));
        assert!(!tracker.completed("Steve", id));
        assert!(tracker.revoke_criterion("Alex", id, "b"));
        assert!(!tracker.revoke_criterion("Alex", id, "b"));
        assert!(!tracker.completed("Alex", id));
        assert!(tracker.grant_criterion("Alex", id, "a", 13));
        assert!(tracker.completed("Alex", id));
    }

    #[test]
    fn advancements_story_progression_follows_each_vanilla_parent() {
        let mut tracker = AdvancementTracker::default();
        let path = [
            (ROOT, "crafting_table"),
            (STONE, "get_stone"),
            (TOOLS, "stone_pickaxe"),
            (IRON, "iron"),
            ("minecraft:story/lava_bucket", "lava_bucket"),
            ("minecraft:story/form_obsidian", "obsidian"),
            (NETHER, "entered_nether"),
            ("minecraft:story/follow_ender_eye", "in_stronghold"),
            (END, "entered_end"),
            ("minecraft:end/root", "entered_end"),
            (DRAGON, "killed_dragon"),
        ];
        // An earned child criterion becomes effective once its parent completes.
        assert!(tracker.grant_criterion("Alex", STONE, "get_stone", 0));
        assert!(!tracker.completed("Alex", STONE));
        for (i, (id, criterion)) in path.into_iter().enumerate() {
            assert!(!tracker.completed("Alex", id) || id == STONE);
            assert_eq!(
                tracker.grant_criterion("Alex", id, criterion, i as i64),
                id != STONE
            );
            assert!(tracker.completed("Alex", id), "{id}");
        }
        assert!(tracker.grant_criterion("Alex", ARMOR, "iron_boots", 20));
        assert!(tracker.completed("Alex", ARMOR));
        assert_eq!(
            tracker.definition(DRAGON).unwrap().parent,
            Some("minecraft:end/root")
        );
        assert!(!tracker.completed("Alex", "minecraft:nether/root"));
    }

    #[test]
    fn advancements_grant_until_awards_only_the_selected_ancestor_chain() {
        let mut tracker = AdvancementTracker::default();
        let selected = "minecraft:story/lava_bucket";
        assert_eq!(tracker.grant_until("Alex", "minecraft:unknown", 1), 0);
        assert!(!tracker.progress.contains_key("Alex"));
        assert_eq!(tracker.grant_until("Alex", selected, 2), 5);
        for id in [ROOT, STONE, TOOLS, IRON, selected] {
            assert!(tracker.completed("Alex", id), "{id}");
        }
        assert!(!tracker.completed("Alex", ARMOR));
        assert!(!tracker.completed("Alex", "minecraft:story/form_obsidian"));
        assert_eq!(tracker.grant_until("Alex", selected, 3), 0);
    }

    /// `PlayerAdvancements` first flush (`afz` isFirstPacket): the join packet
    /// adds only what `AdvancementVisibilityEvaluator` marks visible — for a
    /// fresh player nothing is done, so the add list is empty even though the
    /// reset flag is set; completing a root exposes it and two levels of
    /// descendants, never the whole tree.
    #[test]
    fn join_advancement_packet_sends_only_visible_entries() {
        let mut tracker = AdvancementTracker::default();
        let (id, body) = tracker.join_advancement_packet("Fresh");
        assert_eq!(id, UPDATE_ADVANCEMENTS_PACKET_ID);
        assert_eq!(body[0], 1, "isFirstPacket reset flag");
        assert_eq!(body[1], 0, "no visible additions for a fresh player");

        tracker.grant_only("Fresh", ROOT, 1);
        let (_, body) = tracker.join_advancement_packet("Fresh");
        assert_ne!(body[1], 0, "the completed root and its visible kin ship");
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(ROOT), "completed root is added");
        assert!(
            !text.contains("minecraft:adventure/root"),
            "unrelated trees stay hidden"
        );
    }

    #[test]
    fn advancements_grant_scopes_and_revocation_cascade() {
        let mut tracker = AdvancementTracker::default();
        assert!(tracker.grant_from("Alex", NETHER, 10) > 0);
        assert!(!tracker.completed("Alex", NETHER));
        assert!(tracker.grant_through("Alex", NETHER, 11) > 0);
        assert!(tracker.completed("Alex", END));
        assert!(tracker.completed("Alex", "minecraft:story/cure_zombie_villager"));
        assert!(!tracker.completed("Alex", ARMOR));
        assert!(tracker.grant_only("Alex", ARMOR, 12) > 0);
        assert!(tracker.completed("Alex", ARMOR));
        assert!(!tracker.completed("Alex", DRAGON));

        let initial = tracker.take_delta("Alex", true).unwrap();
        assert_eq!(initial.added.len(), CORE_ADVANCEMENTS.len());
        assert_eq!(initial.added.len(), 122, "every vanilla advancement ships on join");
        assert!(tracker.take_delta("Alex", false).is_none());
        assert!(tracker.revoke_criterion("Alex", IRON, "iron"));
        assert!(!tracker.completed("Alex", END));
        assert!(tracker.completed("Alex", TOOLS));

        let revoked = tracker.take_delta("Alex", false).unwrap();
        assert!(revoked.added.is_empty());
        assert!(revoked
            .progress
            .iter()
            .any(|(definition, c)| definition.id == END && c.is_empty()));
        assert!(tracker.take_delta("Steve", false).is_none());

        assert!(tracker.grant_criterion("Alex", IRON, "iron", 15));
        assert!(tracker.completed("Alex", END));
        let restored = tracker.take_delta("Alex", false).unwrap();
        assert!(restored
            .progress
            .iter()
            .any(|(definition, c)| definition.id == END && c.get("entered_end") == Some(&10)));
        assert!(tracker.grant_everything("Steve", 16) > 0);
        for definition in tracker.definitions {
            assert!(
                tracker.completed("Steve", definition.id),
                "{}",
                definition.id
            );
        }
        assert_eq!(tracker.grant_everything("Steve", 17), 0);
    }

    fn take_packet_bytes<'a>(packet: &mut &'a [u8], len: usize) -> &'a [u8] {
        let (bytes, remaining) = packet.split_at(len);
        *packet = remaining;
        bytes
    }

    fn read_packet_string<'a>(packet: &mut &'a [u8]) -> &'a str {
        let len = read_protocol_i32(packet).unwrap().try_into().unwrap();
        std::str::from_utf8(take_packet_bytes(packet, len)).unwrap()
    }

    fn read_packet_bool(packet: &mut &[u8]) -> bool {
        match take_packet_bytes(packet, 1)[0] {
            0 => false,
            1 => true,
            byte => panic!("Invalid wire boolean: {byte}"),
        }
    }

    fn read_packet_double(packet: &mut &[u8]) -> f64 {
        f64::from_be_bytes(take_packet_bytes(packet, 8).try_into().unwrap())
    }

    fn read_packet_f32(packet: &mut &[u8]) -> f32 {
        f32::from_be_bytes(take_packet_bytes(packet, 4).try_into().unwrap())
    }

    fn read_packet_i32(packet: &mut &[u8]) -> i32 {
        i32::from_be_bytes(take_packet_bytes(packet, 4).try_into().unwrap())
    }

    /// The anonymous network NBT of a `{"translate": "<key>"}` component.
    fn read_packet_translate(packet: &mut &[u8]) -> String {
        assert_eq!(take_packet_bytes(packet, 1), &[10]); // TAG_Compound.
        assert_eq!(take_packet_bytes(packet, 1), &[8]); // TAG_String.
        let name_len = u16::from_be_bytes(take_packet_bytes(packet, 2).try_into().unwrap()) as usize;
        assert_eq!(take_packet_bytes(packet, name_len), b"translate");
        let value_len = u16::from_be_bytes(take_packet_bytes(packet, 2).try_into().unwrap()) as usize;
        let key = std::str::from_utf8(take_packet_bytes(packet, value_len)).unwrap();
        assert_eq!(take_packet_bytes(packet, 1), &[0]); // TAG_End.
        key.to_owned()
    }

    /// One `update_advancements` `DisplayInfo` block, checked field by field
    /// against the typed display that produced it.
    fn assert_packet_advancement_display(packet: &mut &[u8], display: &AdvancementDisplay) {
        assert_eq!(read_packet_translate(packet), display.title);
        assert_eq!(read_packet_translate(packet), display.description);
        assert_eq!(take_packet_bytes(packet, 1), &[1]); // Icon stack count.
        let icon = i32::try_from(read_varint(packet).unwrap()).unwrap();
        assert_eq!(item_id(display.icon), Some(icon), "{} icon", display.title);
        assert_eq!(read_varint(packet), Some(0)); // No added components.
        assert_eq!(read_varint(packet), Some(0)); // No removed components.
        assert_eq!(read_varint(packet), Some(display.frame.wire_id()));
        assert_eq!(read_packet_i32(packet), display.flags());
        if let Some(background) = display.background {
            assert_eq!(read_packet_string(packet), background);
        }
        assert_eq!(read_packet_f32(packet), 0.0);
        assert_eq!(read_packet_f32(packet), 0.0);
    }

    fn read_packet_lerp(packet: &mut &[u8]) -> (f64, f64, i64) {
        let old_size = read_packet_double(packet);
        let new_size = read_packet_double(packet);
        let duration_ms = read_varint(packet).unwrap();
        (old_size, new_size, duration_ms)
    }

    fn read_packet_literal_component(packet: &mut &[u8]) -> String {
        assert_eq!(take_packet_bytes(packet, 1), &[8]); // Anonymous TAG_String.
        let length = take_packet_bytes(packet, 2);
        let size = u16::from_be_bytes(length.try_into().unwrap()) as usize;
        // Give the anonymous tag an empty root name for the named NBT decoder.
        let mut named = vec![8, 0, 0];
        named.extend_from_slice(length);
        named.extend_from_slice(take_packet_bytes(packet, size));
        let (root, tag) = crate::nbt::read_named(&named).unwrap();
        assert_eq!(root.to_utf8().unwrap(), "");
        tag.string().unwrap().to_utf8().unwrap()
    }

    #[test]
    fn border_packets_round_trip_protocol_767_payloads() {
        let mut border = WorldBorderState {
            center_x: -15.5,
            center_z: 33.25,
            warning_blocks: 130,
            warning_time_secs: 10,
            ..WorldBorderState::default()
        };
        border.lerp_to(100.0, 0, 0);
        border.lerp_to(180.0, 500, 1_000);
        for (now_ms, expected) in [(1_000, (140.0, 180.0, 500)), (1_500, (180.0, 180.0, 0))] {
            let (id, payload) = border.initialize_packet(now_ms);
            assert_eq!(id, 0x25);
            let mut packet = payload.as_slice();
            assert_eq!(read_packet_double(&mut packet), -15.5);
            assert_eq!(read_packet_double(&mut packet), 33.25);
            assert_eq!(read_packet_lerp(&mut packet), expected);
            assert_eq!(read_protocol_i32(&mut packet), Some(29_999_984));
            assert_eq!(read_protocol_i32(&mut packet), Some(130));
            assert_eq!(read_protocol_i32(&mut packet), Some(10));
            assert!(packet.is_empty());
        }

        let (id, payload) = WorldBorderUpdate::Center(-15.5, 33.25).into_packet();
        assert_eq!(id, 0x4d);
        let mut packet = payload.as_slice();
        assert_eq!(read_packet_double(&mut packet), -15.5);
        assert_eq!(read_packet_double(&mut packet), 33.25);
        assert!(packet.is_empty());

        let (id, payload) = WorldBorderUpdate::Size(1.5).into_packet();
        assert_eq!(id, 0x4f);
        let mut packet = payload.as_slice();
        assert_eq!(read_packet_double(&mut packet), 1.5);
        assert!(packet.is_empty());

        let (id, payload) = WorldBorderUpdate::LerpSize {
            from: 100.0,
            to: 29.5,
            duration_ms: 50_000_000_000,
        }
        .into_packet();
        assert_eq!(id, 0x4e);
        let mut packet = payload.as_slice();
        assert_eq!(read_packet_lerp(&mut packet), (100.0, 29.5, 50_000_000_000));
        assert_eq!(payload.len(), 16 + 6); // VarLong needs more than five bytes.
        assert!(packet.is_empty());
    }

    #[test]
    fn scoreboard_objective_packets_encode_display_modes_and_number_formats() {
        let objective = ScoreboardObjective {
            name: "o".into(),
            criteria: ScoreboardCriteria::Health,
            display_name: "HP".into(),
            render_type: ScoreboardRenderType::Hearts,
        };
        assert_eq!(
            encode_scoreboard_display(ScoreboardDisplaySlot::Sidebar, Some("o")),
            (0x57, b"\x01\x01o".to_vec()), // Sidebar enum, objective name.
        );
        assert_eq!(
            encode_scoreboard_display(ScoreboardDisplaySlot::BelowName, None),
            (0x57, vec![2, 0]), // Below-name enum, empty string clears the slot.
        );
        assert_eq!(
            encode_scoreboard_objective(ScoreboardObjectivePacket::Create(&objective, None)),
            (0x5e, b"\x01o\x00\x08\x00\x02HP\x01\x00".to_vec()), // Name, create, TAG_String, hearts, absent format.
        );
        assert_eq!(
            encode_scoreboard_objective(ScoreboardObjectivePacket::Update(
                &objective,
                Some(ScoreboardNumberFormat::Blank)
            )),
            (0x5e, b"\x01o\x02\x08\x00\x02HP\x01\x01\x00".to_vec()), // Change, hearts, present blank format ID 0.
        );
        let bold_style = b"\x0a\x01\x00\x04bold\x01\x00";
        assert_eq!(
            encode_scoreboard_objective(ScoreboardObjectivePacket::Update(
                &objective,
                Some(ScoreboardNumberFormat::Styled(bold_style))
            )),
            (
                0x5e,
                b"\x01o\x02\x08\x00\x02HP\x01\x01\x01\x0a\x01\x00\x04bold\x01\x00".to_vec()
            ), // Present styled ID 1, compound {bold:1b}.
        );
        assert_eq!(
            encode_scoreboard_objective(ScoreboardObjectivePacket::Remove("o")),
            (0x5e, b"\x01o\x01".to_vec()), // Removal has only name and mode.
        );
    }

    #[test]
    fn scoreboard_score_packets_encode_optional_components_and_objectives() {
        assert_eq!(
            encode_scoreboard_score("P", "o", -1, None, None),
            (0x61, b"\x01P\x01o\xff\xff\xff\xff\x0f\x00\x00".to_vec()), // Owner, objective, signed VarInt -1, both options absent.
        );
        let display = nbt_string("P2");
        let fixed = nbt_string("X");
        assert_eq!(
            encode_scoreboard_score(
                "P",
                "o",
                130,
                Some(&display),
                Some(ScoreboardNumberFormat::Fixed(&fixed))
            ),
            (
                0x61,
                [
                    &b"\x01P\x01o\x82\x01"[..], // Owner, objective, VarInt 130.
                    b"\x01\x08\x00\x02P2",      // Present display name, TAG_String "P2".
                    b"\x01\x02\x08\x00\x01X",   // Present fixed format ID 2, TAG_String "X".
                ]
                .concat()
            ),
        );
        assert_eq!(
            encode_scoreboard_reset("P", Some("o")),
            (0x44, b"\x01P\x01\x01o".to_vec()), // Owner, present objective name.
        );
        assert_eq!(
            encode_scoreboard_reset("P", None),
            (0x44, b"\x01P\x00".to_vec()), // Owner, absent objective resets every score.
        );
    }

    #[test]
    fn scoreboard_objective_and_display_packets_round_trip_protocol_767_payloads() {
        let mut objective = objective("life", ScoreboardCriteria::Health);
        objective.display_name = "Vie ❤️".to_owned();
        for (mode, packet) in [
            (0, ScoreboardObjectivePacket::Create(&objective, None)),
            (1, ScoreboardObjectivePacket::Remove(&objective.name)),
            (2, ScoreboardObjectivePacket::Update(&objective, None)),
        ] {
            let (id, payload) = encode_scoreboard_objective(packet);
            assert_eq!(id, 0x5e);
            let mut packet = payload.as_slice();
            assert_eq!(read_packet_string(&mut packet), "life");
            assert_eq!(take_packet_bytes(&mut packet, 1), &[mode]);
            if mode != 1 {
                assert_eq!(read_packet_literal_component(&mut packet), "Vie ❤️");
                assert_eq!(read_protocol_i32(&mut packet), Some(1)); // Hearts.
                assert!(!read_packet_bool(&mut packet)); // No number format.
            }
            assert!(packet.is_empty());
        }

        for (slot, index, name) in [
            (ScoreboardDisplaySlot::List, 0, Some("life")),
            (ScoreboardDisplaySlot::Sidebar, 1, None),
            (ScoreboardDisplaySlot::BelowName, 2, Some("life")),
            (ScoreboardDisplaySlot::TeamRed, 15, Some("life")),
            (ScoreboardDisplaySlot::TeamWhite, 18, None),
        ] {
            let (id, payload) = encode_scoreboard_display(slot, name);
            assert_eq!(id, 0x57);
            let mut packet = payload.as_slice();
            assert_eq!(read_protocol_i32(&mut packet), Some(index));
            assert_eq!(read_packet_string(&mut packet), name.unwrap_or_default());
            assert!(packet.is_empty());
        }
    }

    #[test]
    fn scoreboard_score_and_reset_packets_round_trip_protocol_767_payloads() {
        for (value, display_name) in [(-1, None), (i32::MIN, Some("🔔")), (130, Some(""))] {
            let display = display_name.map(nbt_string);
            let (id, payload) =
                encode_scoreboard_score("Alex", "life", value, display.as_deref(), None);
            assert_eq!(id, 0x61);
            let mut packet = payload.as_slice();
            assert_eq!(read_packet_string(&mut packet), "Alex");
            assert_eq!(read_packet_string(&mut packet), "life");
            if value == -1 {
                assert_eq!(&packet[..5], &[0xff, 0xff, 0xff, 0xff, 0x0f]);
            }
            assert_eq!(read_protocol_i32(&mut packet), Some(value));
            assert_eq!(read_packet_bool(&mut packet), display_name.is_some());
            if let Some(display_name) = display_name {
                assert_eq!(read_packet_literal_component(&mut packet), display_name);
            }
            assert!(!read_packet_bool(&mut packet)); // No number format.
            assert!(packet.is_empty());
        }

        for name in [None, Some("life")] {
            let (id, payload) = encode_scoreboard_reset("Alex", name);
            assert_eq!(id, 0x44);
            let mut packet = payload.as_slice();
            assert_eq!(read_packet_string(&mut packet), "Alex");
            assert_eq!(read_packet_bool(&mut packet), name.is_some());
            if let Some(name) = name {
                assert_eq!(read_packet_string(&mut packet), name);
            }
            assert!(packet.is_empty());
        }
    }

    #[test]
    fn advancements_delta_uses_protocol_767_reset_progress_and_revoke_layout() {
        let mut tracker = AdvancementTracker::default();
        let (id, reset) = tracker.take_delta("Alex", true).unwrap().into_packet();
        assert_eq!(id, 0x74);
        assert_eq!(reset[0], 1);
        let mut packet = &reset[1..];
        assert_eq!(read_varint(&mut packet), Some(122));
        for definition in tracker.definitions {
            assert_eq!(read_packet_string(&mut packet), definition.id);
            let (has_parent, remaining) = packet.split_at(1);
            packet = remaining;
            assert_eq!(has_parent, &[u8::from(definition.parent.is_some())]);
            if let Some(parent) = definition.parent {
                assert_eq!(read_packet_string(&mut packet), parent);
            }
            match definition.display {
                Some(display) => {
                    assert!(read_packet_bool(&mut packet), "{} display", definition.id);
                    assert_packet_advancement_display(&mut packet, &display);
                }
                None => assert!(!read_packet_bool(&mut packet), "{} display", definition.id),
            }
            assert_eq!(
                read_varint(&mut packet),
                Some(definition.requirements.len() as i64)
            );
            for group in definition.requirements {
                assert_eq!(read_varint(&mut packet), Some(group.len() as i64));
                for criterion in *group {
                    assert_eq!(read_packet_string(&mut packet), *criterion);
                }
            }
            assert_eq!(packet[0], 1);
            packet = &packet[1..];
        }
        assert_eq!(packet, &[0, 0]);

        execute_advancement_command(&mut tracker, &["grant", "Alex", "only", ROOT], 1_234_567)
            .unwrap();
        let (id, progress) = tracker.take_delta("Alex", false).unwrap().into_packet();
        assert_eq!(id, 0x74);
        assert_eq!(&progress[..4], &[0, 0, 0, 1]);
        let mut packet = &progress[4..];
        assert_eq!(read_packet_string(&mut packet), ROOT);
        assert_eq!(read_varint(&mut packet), Some(1));
        assert_eq!(read_packet_string(&mut packet), "crafting_table");
        assert_eq!(packet[0], 1);
        assert_eq!(&packet[1..], &1_234_567i64.to_be_bytes());

        execute_advancement_command(
            &mut tracker,
            &["revoke", "Alex", "only", ROOT, "crafting_table"],
            0,
        )
        .unwrap();
        let (_, revoke) = tracker.take_delta("Alex", false).unwrap().into_packet();
        assert_eq!(&revoke[..4], &[0, 0, 0, 1]);
        let mut packet = &revoke[4..];
        assert_eq!(read_packet_string(&mut packet), ROOT);
        assert_eq!(read_varint(&mut packet), Some(1));
        assert_eq!(read_packet_string(&mut packet), "crafting_table");
        assert_eq!(packet, &[0]); // Criterion present, timestamp absent.
    }

    #[test]
    fn advancements_default_tracker_covers_every_vanilla_advancement() {
        // P0-2: the tracker starts from the whole catalogue, not a prefix of
        // it, so every vanilla 1.21.1 gameplay advancement is grantable and
        // reaches the client.
        let tracker = AdvancementTracker::default();
        assert_eq!(tracker.definitions.len(), 122, "live advancement coverage");
        assert_eq!(tracker.definitions.len(), CORE_ADVANCEMENTS.len());
        assert_eq!(
            tracker.definitions.iter().map(|d| d.id).collect::<Vec<_>>(),
            CORE_ADVANCEMENTS.iter().map(|d| d.id).collect::<Vec<_>>(),
            "the live set is the whole catalogue, in catalogue order"
        );

        for (id, criterion) in [
            ("minecraft:adventure/root", "killed_something"),
            ("minecraft:husbandry/root", "consumed_item"),
            ("minecraft:end/root", "entered_end"),
        ] {
            let mut tracker = AdvancementTracker::default();
            assert!(tracker.grant_only("Alex", id, 4321) > 0, "{id} grants");
            assert!(tracker.completed("Alex", id), "{id} completes");
            // The join reset ships all 122 definitions, so the screen is
            // populated even for a player with no progress in the tab.
            let (packet_id, body) = tracker.take_delta("Alex", true).unwrap().into_packet();
            assert_eq!(packet_id, 0x74);
            assert_eq!(body[0], 1, "{id} reset flag");
            let mut reset = &body[1..];
            assert_eq!(
                read_varint(&mut reset),
                Some(122),
                "{id} adds every definition"
            );
            assert!(tracker.take_delta("Alex", false).is_none(), "{id} drained");

            // The earned criteria ride a progress entry the client decodes.
            let mut client = AdvancementTracker::default();
            assert!(client.grant_criterion("Alex", id, criterion, 4321));
            let (packet_id, body) = client.take_delta("Alex", false).unwrap().into_packet();
            assert_eq!(packet_id, 0x74);
            let mut packet = body.as_slice();
            assert_eq!(packet[0], 0, "{id} incremental delta");
            packet = &packet[1..];
            assert_eq!(read_varint(&mut packet), Some(0), "{id} no definition changes");
            assert_eq!(read_varint(&mut packet), Some(0), "{id} no removed definitions");
            assert_eq!(read_varint(&mut packet), Some(1), "{id} one progress entry");
            assert_eq!(read_packet_string(&mut packet), id);
            let definition = client.definition(id).unwrap();
            let criteria = definition
                .requirements
                .iter()
                .copied()
                .flatten()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(
                read_varint(&mut packet),
                Some(criteria.len() as i64),
                "{id} criteria"
            );
            for name in criteria {
                assert_eq!(read_packet_string(&mut packet), name);
                let earned = packet[0] == 1;
                assert_eq!(earned, name == criterion, "{id} {name} earned state");
                packet = &packet[1..];
                if earned {
                    assert_eq!(&packet[..8], &4321i64.to_be_bytes(), "{id} {name} time");
                    packet = &packet[8..];
                }
            }
            assert!(packet.is_empty(), "{id} packet fully consumed");
        }
    }

    #[test]
    fn advancements_encode_partial_progress_and_revocation_byte_for_byte() {
        const DEFINITIONS: &[AdvancementDefinition] = &[AdvancementDefinition {
            id: "test:root",
            parent: None,
            requirements: &[&["a", "b"], &["b", "c"]],
            display: None,
            rewards: None,
        }];
        let mut tracker = AdvancementTracker {
            definitions: DEFINITIONS,
            ..AdvancementTracker::default()
        };
        assert!(tracker.grant_criterion("Alex", "test:root", "a", 0x01_02_03_04_05_06_07_08));
        assert_eq!(
            tracker.take_delta("Alex", true).unwrap().into_packet(),
            (
                0x74,
                [
                    &b"\x01\x01"[..],                             // Reset, one added advancement.
                    b"\x09test:root\x00\x00",                     // ID, no parent or display.
                    b"\x02\x02\x01a\x01b\x02\x01b\x01c\x01",      // Requirement groups, telemetry.
                    b"\x00\x01\x09test:root\x03", // No removals, one progress entry, three distinct criteria.
                    b"\x01a\x01\x01\x02\x03\x04\x05\x06\x07\x08", // Earned, epoch milliseconds as a Long.
                    b"\x01b\x00\x01c\x00",                        // Unobtained criteria.
                ]
                .concat()
            ),
        );

        assert!(tracker.revoke_criterion("Alex", "test:root", "a"));
        assert_eq!(
            tracker.take_delta("Alex", false).unwrap().into_packet(),
            (
                0x74,
                [
                    &b"\x00\x00\x00\x01\x09test:root\x03"[..], // Delta, no definition changes, three criteria.
                    b"\x01a\x00\x01b\x00\x01c\x00",            // All unobtained.
                ]
                .concat()
            ),
        );
    }

    #[test]
    fn advancements_display_blocks_match_the_vanilla_tree() {
        let display = |id: &str| {
            CORE_ADVANCEMENTS
                .iter()
                .find(|definition| definition.id == id)
                .and_then(|definition| definition.display)
                .unwrap_or_else(|| panic!("{id} display"))
        };
        let ids_with = |predicate: fn(&AdvancementDisplay) -> bool| {
            let mut ids: Vec<&str> = CORE_ADVANCEMENTS
                .iter()
                .filter(|definition| {
                    definition
                        .display
                        .is_some_and(|display| predicate(&display))
                })
                .map(|definition| definition.id)
                .collect();
            ids.sort_unstable();
            ids
        };

        // Every catalogue advancement ships a display: without one the
        // advancements screen, the toast popup and the tree layout have nothing
        // to render.
        assert!(CORE_ADVANCEMENTS
            .iter()
            .all(|definition| definition.display.is_some()));

        // Title and description are the vanilla translate keys. Three entries
        // drift from `advancements.<tab>.<name>`, so the keys are pinned rather
        // than derived from the id.
        for definition in CORE_ADVANCEMENTS {
            let display = display(definition.id);
            let path = definition.id.trim_start_matches("minecraft:");
            let base = match path {
                "adventure/read_power_of_chiseled_bookshelf" => {
                    "adventure.read_power_from_chiseled_bookshelf".to_owned()
                }
                "husbandry/bred_all_animals" => "husbandry.breed_all_animals".to_owned(),
                "husbandry/obtain_netherite_hoe" => "husbandry.netherite_hoe".to_owned(),
                other => other.replace('/', "."),
            };
            assert_eq!(
                display.title,
                format!("advancements.{base}.title"),
                "{}",
                definition.id
            );
            assert_eq!(
                display.description,
                format!("advancements.{base}.description"),
                "{}",
                definition.id
            );
            assert!(
                item_id(display.icon).is_some(),
                "{} icon {}",
                definition.id,
                display.icon
            );
        }

        // 1.21.1 ships 88 tasks, 25 challenges and 9 goals.
        let frame_count = |frame: AdvancementFrame| {
            CORE_ADVANCEMENTS
                .iter()
                .filter(|definition| {
                    definition
                        .display
                        .is_some_and(|display| display.frame == frame)
                })
                .count()
        };
        assert_eq!(
            (
                frame_count(AdvancementFrame::Task),
                frame_count(AdvancementFrame::Challenge),
                frame_count(AdvancementFrame::Goal),
            ),
            (88, 25, 9)
        );

        // Only the five tab roots carry a background texture and suppress the
        // toast.
        let mut backgrounds: Vec<(&str, &str)> = CORE_ADVANCEMENTS
            .iter()
            .filter_map(|definition| {
                definition.display.and_then(|display| {
                    display
                        .background
                        .map(|background| (definition.id, background))
                })
            })
            .collect();
        backgrounds.sort_unstable();
        assert_eq!(
            backgrounds,
            [
                (
                    "minecraft:adventure/root",
                    "minecraft:textures/gui/advancements/backgrounds/adventure.png"
                ),
                (
                    "minecraft:end/root",
                    "minecraft:textures/gui/advancements/backgrounds/end.png"
                ),
                (
                    "minecraft:husbandry/root",
                    "minecraft:textures/gui/advancements/backgrounds/husbandry.png"
                ),
                (
                    "minecraft:nether/root",
                    "minecraft:textures/gui/advancements/backgrounds/nether.png"
                ),
                (
                    "minecraft:story/root",
                    "minecraft:textures/gui/advancements/backgrounds/stone.png"
                ),
            ]
        );
        assert_eq!(
            ids_with(|display| !display.show_toast),
            [
                "minecraft:adventure/root",
                "minecraft:end/root",
                "minecraft:husbandry/root",
                "minecraft:nether/root",
                "minecraft:story/root",
            ]
        );
        assert_eq!(
            ids_with(|display| display.hidden),
            [
                "minecraft:adventure/arbalistic",
                "minecraft:adventure/hero_of_the_village",
                "minecraft:adventure/voluntary_exile",
                "minecraft:husbandry/allay_deliver_cake_to_note_block",
                "minecraft:husbandry/allay_deliver_item_to_player",
                "minecraft:husbandry/feed_snifflet",
                "minecraft:husbandry/obtain_sniffer_egg",
                "minecraft:husbandry/plant_any_sniffer_seed",
                "minecraft:nether/all_effects",
            ]
        );

        // Spot checks against the 1.21.1 data files, plus the three flag bits a
        // client decodes (`DisplayInfo.getFlags`).
        let root = display("minecraft:story/root");
        assert_eq!(root.icon, "minecraft:grass_block");
        assert_eq!(root.frame, AdvancementFrame::Task);
        assert_eq!(root.flags(), 0x01, "background only");
        let all_effects = display("minecraft:nether/all_effects");
        assert_eq!(all_effects.frame, AdvancementFrame::Challenge);
        assert_eq!(all_effects.icon, "minecraft:bucket");
        assert_eq!(all_effects.flags(), 0x06, "toast and hidden");
        assert_eq!(
            display("minecraft:story/mine_stone").icon,
            "minecraft:wooden_pickaxe"
        );
        assert_eq!(
            display("minecraft:adventure/bullseye").frame,
            AdvancementFrame::Challenge
        );
        assert_eq!(
            display("minecraft:husbandry/obtain_netherite_hoe").title,
            "advancements.husbandry.netherite_hoe.title"
        );
        assert_eq!(
            display("minecraft:husbandry/obtain_netherite_hoe").description,
            "advancements.husbandry.netherite_hoe.description"
        );
        assert_eq!(
            display("minecraft:adventure/read_power_of_chiseled_bookshelf").title,
            "advancements.adventure.read_power_from_chiseled_bookshelf.title"
        );
    }

    #[test]
    fn advancement_display_icon_matches_the_item_stack_stream_codec() {
        assert_eq!(item_id("stone"), Some(1), "registry id this test pins");
        let mut icon = Vec::new();
        write_display_icon(&mut icon, "minecraft:stone");
        assert_eq!(
            icon,
            [1, 1, 0, 0],
            "count, registry id, then the empty data-component patch"
        );
        let mut unknown = Vec::new();
        write_display_icon(&mut unknown, "test:not_an_item");
        assert_eq!(unknown, [0], "an unknown icon degrades to an empty stack");
    }

    #[test]
    fn advancements_pay_typed_rewards_once_per_completion_edge() {
        // The typed block carries all four payout kinds, and the owned payout
        // the live apply path executes keeps every one of them.
        const EVERY_KIND: AdvancementRewardSpec = AdvancementRewardSpec {
            experience: 40,
            recipes: &["minecraft:acacia_boat"],
            loot: &["minecraft:gameplay/fishing"],
            function: Some("test:on_complete"),
        };
        assert_eq!(
            EVERY_KIND.to_rewards(),
            AdvancementRewards {
                experience: 40,
                recipes: vec!["minecraft:acacia_boat".to_owned()],
                loot: vec!["minecraft:gameplay/fishing".to_owned()],
                function: Some("test:on_complete".to_owned()),
            }
        );
        // An id the built-in table does not define inherits no built-in payout:
        // a datapack advancement pays only what its own definition declares.
        assert!(advancement_reward_spec("test:on_complete").is_none());

        // Two alternative criteria in one requirement group: the first grant
        // completes the advancement and takes the edge, and the second adds a
        // criterion to an already completed definition.
        const REWARDED: &[AdvancementDefinition] = &[AdvancementDefinition {
            id: "test:rewarded",
            parent: None,
            requirements: &[&["first", "second"]],
            display: None,
            rewards: Some(EVERY_KIND),
        }];
        let player = "RewardEdge";
        let mut tracker = AdvancementTracker {
            definitions: REWARDED,
            ..AdvancementTracker::default()
        };
        let rewarded = tracker.definition("test:rewarded").unwrap();
        assert!(!tracker.criteria_complete(player, rewarded));
        assert!(tracker.grant_criterion_completing(player, "test:rewarded", "first", 1));
        assert!(tracker.criteria_complete(player, rewarded));
        assert!(
            rewarded.pays_on_completion(false, true),
            "first completion pays"
        );
        assert!(tracker.grant_criterion_completing(player, "test:rewarded", "second", 2));
        assert!(
            !rewarded.pays_on_completion(true, tracker.criteria_complete(player, rewarded)),
            "an already completed definition pays once"
        );
        // The group is an OR, so dropping back out of completion takes both
        // criteria; the next completion takes a fresh edge.
        assert!(tracker.revoke_criterion(player, "test:rewarded", "first"));
        assert!(tracker.revoke_criterion(player, "test:rewarded", "second"));
        assert!(!tracker.criteria_complete(player, rewarded));
        assert!(tracker.grant_criterion_completing(player, "test:rewarded", "first", 3));
        assert!(rewarded.pays_on_completion(false, tracker.criteria_complete(player, rewarded)));

        // The edge rule over the whole catalogue: only the 23 rewarded
        // definitions pay, and none of them pays on a regrant.
        let rewarded_ids: Vec<&str> = CORE_ADVANCEMENTS
            .iter()
            .filter(|definition| definition.rewards.is_some())
            .map(|definition| definition.id)
            .collect();
        assert_eq!(rewarded_ids.len(), 23, "vanilla rewards blocks");
        for definition in CORE_ADVANCEMENTS {
            assert_eq!(
                definition.pays_on_completion(false, true),
                definition.rewards.is_some(),
                "{}",
                definition.id
            );
            assert!(
                !definition.pays_on_completion(true, true),
                "{} regrant",
                definition.id
            );
            assert!(
                !definition.pays_on_completion(false, false),
                "{} incomplete",
                definition.id
            );
        }

        // The whole-definition grant path takes the same edge once, and the
        // definition carries the typed rewards block the payout resolves.
        let id = "minecraft:husbandry/balanced_diet";
        let mut tracker = AdvancementTracker::default();
        let definition = tracker.definition(id).unwrap();
        assert!(
            !definition.pays_on_completion(false, tracker.criteria_complete(player, definition))
        );
        assert!(tracker.grant_only(player, id, 0) > 0);
        assert!(definition.pays_on_completion(false, tracker.criteria_complete(player, definition)));
        assert_eq!(advancement_reward_spec(id), definition.rewards);
        assert_eq!(tracker.grant_only(player, id, 0), 0, "no second edge");
        assert!(!definition.pays_on_completion(true, tracker.criteria_complete(player, definition)));
    }

    fn objective(name: &str, criteria: ScoreboardCriteria) -> ScoreboardObjective {
        let render_type = criteria.render_type();
        ScoreboardObjective {
            name: name.to_owned(),
            criteria,
            display_name: format!("{name} display"),
            render_type,
        }
    }

    #[test]
    fn scoreboard_operations_wrap_and_use_signed_floor_division() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut board = ScoreboardEngine::default();
        board
            .add_objective(objective("a", ScoreboardCriteria::Dummy))
            .unwrap();
        board
            .add_objective(objective("b", ScoreboardCriteria::Dummy))
            .unwrap();
        let target = ("Alex", "a");
        let source = ("Steve", "b");
        for (symbol, lhs, rhs, expected) in [
            ("+=", i32::MAX, 1, i32::MIN),
            ("-=", i32::MIN, 1, i32::MAX),
            ("*=", i32::MAX, 2, -2),
            ("/=", -7, 3, -3),
            ("/=", 7, -3, -3),
            ("/=", i32::MIN, -1, i32::MIN),
            ("%=", -7, 3, 2),
            ("%=", 7, -3, -2),
            ("=", 3, 7, 7),
            ("<", 7, 3, 3),
            (">", 3, 7, 7),
            ("><", 8, 4, 4),
        ] {
            board.set(target.0, target.1, lhs).unwrap();
            board.set(source.0, source.1, rhs).unwrap();
            let op = ScoreboardOperation::parse(symbol).unwrap();
            assert_eq!(
                board.operation(target, op, source),
                Ok(expected),
                "{symbol}"
            );
            assert_eq!(board.get(target.0, target.1), Some(expected));
            let expected_source = if op == ScoreboardOperation::Swap {
                lhs
            } else {
                rhs
            };
            assert_eq!(board.get(source.0, source.1), Some(expected_source));
        }
        board.set(source.0, source.1, 0).unwrap();
        for op in [ScoreboardOperation::Divide, ScoreboardOperation::Modulo] {
            assert_eq!(
                board.operation(target, op, source),
                Err(ScoreboardError::DivisionByZero)
            );
            assert_eq!(board.get(target.0, target.1), Some(4));
        }
        let unscored = ("Sam", "b");
        assert_eq!(board.get(unscored.0, unscored.1), None);
        assert_eq!(
            board.operation(target, ScoreboardOperation::Add, unscored),
            Ok(4)
        );
        assert_eq!(board.get(unscored.0, unscored.1), Some(0));
    }

    #[test]
    fn scoreboard_objectives_display_and_scores_have_consistent_lifecycle() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut board = ScoreboardEngine::default();
        for (name, criteria) in [
            ("dummy", ScoreboardCriteria::Dummy),
            ("trigger", ScoreboardCriteria::Trigger),
            ("deathCount", ScoreboardCriteria::DeathCount),
            ("playerKillCount", ScoreboardCriteria::PlayerKillCount),
            ("totalKillCount", ScoreboardCriteria::TotalKillCount),
            ("health", ScoreboardCriteria::Health),
        ] {
            assert_eq!(ScoreboardCriteria::parse(name), Some(criteria.clone()));
            board.add_objective(objective(name, criteria)).unwrap();
        }
        assert_eq!(ScoreboardCriteria::parse("other"), None);
        assert_eq!(
            board.add_objective(objective("dummy", ScoreboardCriteria::Dummy)),
            Err(ScoreboardError::DuplicateObjective)
        );
        assert_eq!(
            board.objective("dummy").unwrap().display_name,
            "dummy display"
        );
        assert_eq!(
            board.objective("health").unwrap().render_type,
            ScoreboardRenderType::Hearts
        );
        for slot in [
            ScoreboardDisplaySlot::List,
            ScoreboardDisplaySlot::Sidebar,
            ScoreboardDisplaySlot::BelowName,
        ] {
            assert_eq!(
                board.set_display(slot, Some("missing")),
                Err(ScoreboardError::UnknownObjective)
            );
            board.set_display(slot, Some("dummy")).unwrap();
            assert_eq!(board.display(slot), Some("dummy"));
        }
        assert_eq!(board.add("Alex", "dummy", 7), Ok(7));
        assert_eq!(board.remove("Alex", "dummy", 2), Ok(5));
        assert_eq!(board.reset("Steve", Some("dummy")), Ok(0));
        assert_eq!(
            board.set("Alex", "health", 5),
            Err(ScoreboardError::ReadOnlyObjective)
        );
        board.update_health("Alex", 18);
        assert_eq!(board.get("Alex", "health"), Some(18));
        assert_eq!(board.reset("Alex", Some("health")), Ok(1));
        assert!(board.remove_objective("dummy"));
        assert!(!board.remove_objective("dummy"));
        assert_eq!(board.get("Alex", "dummy"), None);
        assert_eq!(board.display(ScoreboardDisplaySlot::List), None);
        assert_eq!(board.display(ScoreboardDisplaySlot::Sidebar), None);
        assert_eq!(board.display(ScoreboardDisplaySlot::BelowName), None);
    }

    #[test]
    fn scoreboard_triggers_relock_after_one_add_and_on_reset() {
        let mut board = ScoreboardEngine::default();
        board
            .add_objective(objective("quest", ScoreboardCriteria::Trigger))
            .unwrap();
        board
            .add_objective(objective("other", ScoreboardCriteria::Dummy))
            .unwrap();
        assert_eq!(
            board.enable_trigger("Alex", "other"),
            Err(ScoreboardError::NotTrigger)
        );
        assert_eq!(
            board.trigger_add("Alex", "quest", 4),
            Err(ScoreboardError::TriggerLocked)
        );
        board.enable_trigger("Alex", "quest").unwrap();
        assert_eq!(board.trigger_add("Alex", "quest", 4), Ok(4));
        assert_eq!(
            board.trigger_add("Alex", "quest", 4),
            Err(ScoreboardError::TriggerLocked)
        );
        assert_eq!(board.get("Alex", "quest"), Some(4));
        board.enable_trigger("Alex", "quest").unwrap();
        assert_eq!(board.trigger_add("Alex", "quest", 3), Ok(7));
        board.enable_trigger("Alex", "quest").unwrap();
        assert_eq!(board.reset("Alex", None), Ok(1));
        assert_eq!(board.get("Alex", "quest"), None);
        assert_eq!(
            board.trigger_add("Alex", "quest", 1),
            Err(ScoreboardError::TriggerLocked)
        );
    }

    /// Vanilla `eyj` (`ObjectiveCriteria`): every criterion name the jar
    /// registry resolves must round-trip through `parse`/`name` with its own
    /// `read_only` flag and default render type — nothing may collapse to
    /// `dummy`, and only the six player-stat read-outs may be read-only.
    #[test]
    fn scoreboard_criteria_vanilla_registry_names_survive_parse() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for (name, criteria, read_only, render) in [
            ("dummy", ScoreboardCriteria::Dummy, false, ScoreboardRenderType::Integer),
            ("trigger", ScoreboardCriteria::Trigger, false, ScoreboardRenderType::Integer),
            ("deathCount", ScoreboardCriteria::DeathCount, false, ScoreboardRenderType::Integer),
            ("playerKillCount", ScoreboardCriteria::PlayerKillCount, false, ScoreboardRenderType::Integer),
            ("totalKillCount", ScoreboardCriteria::TotalKillCount, false, ScoreboardRenderType::Integer),
            ("health", ScoreboardCriteria::Health, true, ScoreboardRenderType::Hearts),
            ("food", ScoreboardCriteria::Food, true, ScoreboardRenderType::Integer),
            ("air", ScoreboardCriteria::Air, true, ScoreboardRenderType::Integer),
            ("armor", ScoreboardCriteria::Armor, true, ScoreboardRenderType::Integer),
            ("xp", ScoreboardCriteria::Xp, true, ScoreboardRenderType::Integer),
            ("level", ScoreboardCriteria::Level, true, ScoreboardRenderType::Integer),
        ] {
            let parsed = ScoreboardCriteria::parse(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(parsed, criteria, "{name}");
            assert_eq!(parsed.name(), name, "{name}");
            assert_eq!(parsed.is_read_only(), read_only, "{name}");
            assert_eq!(parsed.render_type(), render, "{name}");
        }
        // Parameterized families keep their exact canonical names.
        for name in [
            "teamkill.red",
            "teamkill.dark_blue",
            "killedByTeam.white",
            "minecraft.custom:minecraft.jump",
            "minecraft.mined:minecraft.stone",
            "minecraft.crafted:minecraft.stick",
            "minecraft.used:minecraft.diamond_sword",
            "minecraft.broken:minecraft.diamond_ore",
            "minecraft.picked_up:minecraft.apple",
            "minecraft.dropped:minecraft.rotten_flesh",
            "minecraft.killed:minecraft.zombie",
            "minecraft.killed_by:minecraft.creeper",
        ] {
            let parsed = ScoreboardCriteria::parse(name)
                .unwrap_or_else(|| panic!("{name} must parse"));
            assert_eq!(parsed.name(), name, "{name}");
            assert!(!parsed.is_read_only(), "{name} stays writable");
            assert_eq!(parsed.render_type(), ScoreboardRenderType::Integer, "{name}");
        }
        // Non-criteria must not parse: unknown colours, unknown stat
        // registries, non-stat namespaces and the formatting-only colour ids.
        for name in [
            "teamkill.magenta",
            "teamkill.obfuscated",
            "killedByTeam.bold",
            "minecraft.custom",
            "minecraft.enchanted:minecraft.sharpness",
            "other",
            "",
        ] {
            assert_eq!(ScoreboardCriteria::parse(name), None, "{name}");
        }
        // Every new stat criterion is writable on the engine path — only the
        // six read-outs refuse `players set`.
        let mut board = ScoreboardEngine::default();
        board
            .add_objective(objective("jumps", ScoreboardCriteria::parse("minecraft.custom:minecraft.jump").unwrap()))
            .unwrap();
        board
            .add_objective(objective("hunger", ScoreboardCriteria::Food))
            .unwrap();
        assert!(board.set("Alex", "jumps", 3).is_ok());
        assert_eq!(
            board.set("Alex", "hunger", 3),
            Err(ScoreboardError::ReadOnlyObjective)
        );
    }

    #[test]
    fn fill_replace_keep_and_destroy_use_original_states() {
        let existing = [0, 1, 2];
        let fill = |mode, state| {
            eval_fill((2, 0, 0), (0, 0, 0), state, mode, 3, |(x, _, _)| {
                existing[x as usize]
            })
            .unwrap()
        };
        assert_eq!(fill(FillMode::Replace { filter: None }, 9).len(), 3);
        assert_eq!(
            fill(FillMode::Replace { filter: Some(2) }, 9),
            vec![BlockModification {
                pos: (2, 0, 0),
                state: 9,
                destroyed: None
            }]
        );
        assert_eq!(
            fill(FillMode::Keep, 9),
            vec![BlockModification {
                pos: (0, 0, 0),
                state: 9,
                destroyed: None
            }]
        );
        let destroyed = fill(FillMode::Destroy, 1);
        assert_eq!(
            destroyed
                .iter()
                .map(|change| change.destroyed)
                .collect::<Vec<_>>(),
            [None, Some(1), Some(2)]
        );
        assert!(destroyed.iter().all(|change| change.state == 1));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fill_keep_accepts_all_registered_air_states() {
        let reg = breg().expect("block registry");
        let air = reg.state_of("minecraft:air", None);
        let cave_air = reg.state_of("minecraft:cave_air", None);
        let void_air = reg.state_of("minecraft:void_air", None);
        assert_ne!(cave_air, air);
        assert_ne!(void_air, air);
        assert_ne!(cave_air, void_air);
        let stone = reg.state_of("minecraft:stone", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        let existing = [air, cave_air, void_air, stone];
        let changes = eval_fill((0, 0, 0), (3, 0, 0), dirt, FillMode::Keep, 4, |(x, _, _)| {
            existing[x as usize]
        })
        .unwrap();
        assert_eq!(
            changes,
            [0, 1, 2].map(|x| BlockModification {
                pos: (x, 0, 0),
                state: dirt,
                destroyed: None,
            })
        );
    }

    #[test]
    fn fill_outline_skips_interior_and_hollow_sets_it_to_air() {
        let fill = |mode| eval_fill((0, 0, 0), (2, 2, 2), 9, mode, 27, |_| 4).unwrap();
        let outline = fill(FillMode::Outline);
        assert_eq!(outline.len(), 26);
        assert!(outline
            .iter()
            .all(|change| change.pos != (1, 1, 1) && change.state == 9));
        let hollow = fill(FillMode::Hollow);
        assert_eq!(hollow.len(), 27);
        for change in hollow {
            assert_eq!(change.state, if change.pos == (1, 1, 1) { 0 } else { 9 });
        }
        let thin = eval_fill((0, 0, 0), (2, 2, 0), 9, FillMode::Hollow, 9, |_| 4).unwrap();
        assert_eq!(thin.len(), 9);
        assert!(thin.iter().all(|change| change.state == 9));
    }

    #[test]
    fn volume_limits_are_inclusive_configurable_and_checked_before_any_reads() {
        let mode = FillMode::Replace { filter: None };
        let limit = MODIFICATION_BLOCK_LIMIT;
        let from = (0, 0, 0);
        let to = (32_768, 0, 0);
        let volume_error = Err(BlockModificationError::VolumeLimit {
            volume: 32_769,
            limit,
        });
        assert_eq!(
            eval_fill(from, to, 1, mode, limit, |_| panic!(
                "read on rejected fill"
            )),
            volume_error
        );
        assert_eq!(
            eval_clone(
                from,
                to,
                (0, 0, 1),
                CloneFilter::Replace,
                CloneMode::Normal,
                limit,
                |_| panic!("read on rejected clone")
            ),
            volume_error
        );
        assert_eq!(
            eval_fill(from, (32_767, 0, 0), 1, mode, limit, |_| 0)
                .unwrap()
                .len(),
            limit
        );
        assert_eq!(
            eval_fill(from, to, 1, mode, limit + 1, |_| 1).unwrap(),
            vec![]
        );
        assert!(matches!(
            eval_fill((i32::MIN, i32::MIN, i32::MIN), (i32::MAX, i32::MAX, i32::MAX), 1, mode, usize::MAX, |_| panic!("read on overflow")),
            Err(BlockModificationError::VolumeLimit { volume, .. }) if volume == (1u128 << 96)
        ));
        assert_eq!(
            eval_clone(
                from,
                (1, 0, 0),
                (i32::MAX, 0, 0),
                CloneFilter::Replace,
                CloneMode::Force,
                2,
                |_| panic!("read on overflow")
            ),
            Err(BlockModificationError::DestinationOverflow)
        );
    }

    #[test]
    fn clone_normal_rejects_overlap_and_force_and_move_use_snapshot() {
        let original = [10, 20, 30, 40];
        let from = (2, 0, 0);
        let to = (0, 0, 0);
        let destination = (1, 0, 0);
        assert_eq!(
            eval_clone(
                from,
                to,
                destination,
                CloneFilter::Replace,
                CloneMode::Normal,
                3,
                |_| panic!("read on overlap")
            ),
            Err(BlockModificationError::OverlappingClone)
        );
        for (mode, expected) in [
            (CloneMode::Force, [10, 10, 20, 30]),
            (CloneMode::Move, [0, 10, 20, 30]),
        ] {
            let mut world = original;
            let changes = eval_clone(
                from,
                to,
                destination,
                CloneFilter::Replace,
                mode,
                3,
                |(x, _, _)| world[x as usize],
            )
            .unwrap();
            assert_eq!(changes.len(), if mode == CloneMode::Move { 4 } else { 3 });
            for change in changes {
                world[change.pos.0 as usize] = change.state;
                assert_eq!(change.destroyed, None);
            }
            assert_eq!(world, expected);
        }
    }

    #[test]
    fn clone_filters_leave_destination_holes_and_move_only_clears_selected_sources() {
        let original = [0, 20, 30, 40, 50, 60];
        for (filter, expected) in [
            (CloneFilter::Replace, [0, 20, 30, 0, 20, 30]),
            (CloneFilter::Masked, [0, 20, 30, 40, 20, 30]),
            (CloneFilter::Filtered(30), [0, 20, 30, 40, 50, 30]),
        ] {
            let mut world = original;
            let changes = eval_clone(
                (0, 0, 0),
                (2, 0, 0),
                (3, 0, 0),
                filter,
                CloneMode::Normal,
                3,
                |(x, _, _)| world[x as usize],
            )
            .unwrap();
            for change in changes {
                world[change.pos.0 as usize] = change.state;
            }
            assert_eq!(world, expected);
        }

        let mut world = original;
        let changes = eval_clone(
            (0, 0, 0),
            (2, 0, 0),
            (1, 0, 0),
            CloneFilter::Masked,
            CloneMode::Move,
            3,
            |(x, _, _)| world[x as usize],
        )
        .unwrap();
        for change in changes {
            world[change.pos.0 as usize] = change.state;
        }
        assert_eq!(world, [0, 0, 20, 30, 50, 60]);
    }

    #[test]
    fn crop_growth_probability_boundaries_across_ages_light_and_species() {
        use CropKind::*;
        let wet = [[Some(7); 3]; 3];
        let base = |kind, age, light, farmland, random_value| CropTickInput {
            kind,
            age,
            light,
            farmland_below: farmland,
            farmland_3x3: wet,
            same_crop_north_south: false,
            same_crop_east_west: false,
            random_value,
        };

        assert_eq!(eval_crop_random_tick(base(Wheat, 0, 9, true, 0)), Some(1));
        assert_eq!(eval_crop_random_tick(base(Wheat, 0, 8, true, 0)), None);
        // No farmland gate: only the light level and the speed roll decide.
        assert_eq!(eval_crop_random_tick(base(Wheat, 0, 9, false, 0)), Some(1));

        // A fully wet 3x3 has speed 10, giving a bound of floor(25 / 10) + 1 = 3:
        // only every third raw value grows the crop.
        assert_eq!(eval_crop_random_tick(base(Wheat, 3, 15, true, 0)), Some(4));
        for roll in [1, 2, 4, 5] {
            assert_eq!(eval_crop_random_tick(base(Wheat, 3, 15, true, roll)), None);
        }
        assert_eq!(eval_crop_random_tick(base(Wheat, 3, 15, true, 3)), Some(4));
        // Same crop on both axes halves the speed to 5, giving a bound of six.
        assert_eq!(
            eval_crop_random_tick(CropTickInput {
                same_crop_north_south: true,
                same_crop_east_west: true,
                ..base(Wheat, 3, 15, true, 0)
            }),
            Some(4)
        );
        for roll in [1, 5] {
            assert_eq!(
                eval_crop_random_tick(CropTickInput {
                    same_crop_north_south: true,
                    same_crop_east_west: true,
                    ..base(Wheat, 3, 15, true, roll)
                }),
                None
            );
        }
        assert_eq!(
            eval_crop_random_tick(CropTickInput {
                same_crop_north_south: true,
                same_crop_east_west: true,
                ..base(Wheat, 3, 15, true, 6)
            }),
            Some(4)
        );

        for (kind, max_age) in [
            (Wheat, 7),
            (Carrots, 7),
            (Potatoes, 7),
            (Beetroots, 3),
            (NetherWart, 3),
            (Cocoa, 2),
            (SweetBerryBush, 3),
            (MelonStem, 7),
            (PumpkinStem, 7),
        ] {
            assert_eq!(
                eval_crop_random_tick(base(kind, max_age, 15, true, 0)),
                None,
                "{kind:?}"
            );
        }

        // `CropBlock.getGrowthSpeed` halves once for a single diagonal
        // neighbour too: a lone diagonal takes the speed from 10 to 5, so the
        // bound moves from three to six.
        assert_eq!(
            eval_crop_random_tick_with_diagonal(base(Wheat, 3, 15, true, 0), true),
            Some(4)
        );
        for roll in [1, 2, 4, 5] {
            assert_eq!(
                eval_crop_random_tick_with_diagonal(base(Wheat, 3, 15, true, roll), true),
                None
            );
        }
        assert_eq!(
            eval_crop_random_tick_with_diagonal(base(Wheat, 3, 15, true, 3), true),
            None,
            "a lone diagonal's bound is six, so three does not grow"
        );
        assert_eq!(
            eval_crop_random_tick_with_diagonal(base(Wheat, 3, 15, true, 6), true),
            Some(4)
        );
        assert_eq!(
            eval_crop_random_tick_with_diagonal(base(Wheat, 3, 15, true, 3), false),
            Some(4),
            "without a diagonal neighbour the bound stays at three"
        );

        // Species that do not need farmland ignore light and use their own modulo.
        assert_eq!(eval_crop_random_tick(base(NetherWart, 2, 0, false, 9)), None);
        assert_eq!(
            eval_crop_random_tick(base(NetherWart, 2, 0, false, 10)),
            Some(3)
        );
        assert_eq!(eval_crop_random_tick(base(Cocoa, 1, 0, false, 4)), None);
        assert_eq!(eval_crop_random_tick(base(Cocoa, 1, 0, false, 5)), Some(2));
        // SweetBerryBush requires light >= 9 before its 1-in-5 roll.
        assert_eq!(
            eval_crop_random_tick(base(SweetBerryBush, 0, 8, false, 20)),
            None
        );
        assert_eq!(
            eval_crop_random_tick(base(SweetBerryBush, 0, 9, false, 20)),
            Some(1)
        );
        // Beetroots enforce the vanilla 1-in-3 random-tick pre-gate.
        assert_eq!(
            eval_crop_random_tick(base(Beetroots, 0, 15, true, 1)),
            None
        );
        assert_eq!(
            eval_crop_random_tick(base(Beetroots, 0, 15, true, 0)),
            Some(1)
        );
    }

    #[test]
    fn random_tick_speed_and_dispatch_cover_every_registered_name_and_offset() {
        use RandomTickDispatch::*;
        let sections = [RandomTickSection {
            chunk_x: -2,
            section_y: 4,
            chunk_z: 3,
        }];
        assert!(eval_random_ticks(&sections, 0, 1, |_| "minecraft:wheat".to_owned()).is_empty());
        let samples = eval_random_ticks(&sections, 5, 1, |_| "minecraft:wheat".to_owned());
        assert_eq!(samples.len(), 5);
        for sample in &samples {
            assert!((-32..-16).contains(&sample.pos.0));
            assert!((64..80).contains(&sample.pos.1));
            assert!((48..64).contains(&sample.pos.2));
            assert_eq!(sample.dispatch, Crop);
        }
        assert_eq!(
            eval_random_ticks(&sections, DEFAULT_RANDOM_TICK_SPEED, 1, |_| {
                "minecraft:wheat".to_owned()
            }),
            eval_random_ticks(
                &sections,
                DEFAULT_RANDOM_TICK_SPEED,
                1,
                |_| "minecraft:wheat".to_owned()
            )
        );

        for (name, expected) in [
            ("minecraft:wheat", Crop),
            ("minecraft:carrots", Crop),
            ("minecraft:potatoes", Crop),
            ("minecraft:beetroots", Crop),
            ("minecraft:nether_wart", Crop),
            ("minecraft:melon_stem", Crop),
            ("minecraft:pumpkin_stem", Crop),
            ("minecraft:sweet_berry_bush", Crop),
            ("minecraft:cocoa", Crop),
            ("minecraft:fire", Fire),
            ("minecraft:soul_fire", Fire),
            ("minecraft:oak_leaves", Leaves),
            ("minecraft:dark_oak_leaves", Leaves),
            ("minecraft:snow", Snow),
            ("minecraft:ice", Ice),
            ("minecraft:stone", Other),
        ] {
            let sampled = eval_random_ticks(&sections, 1, 7, |_| name.to_owned());
            assert_eq!(sampled.len(), 1);
            assert_eq!(sampled[0].dispatch, expected, "{name}");
        }

        // Across seeds the section-local x offset covers all sixteen columns.
        let mut seen = [false; 16];
        for seed in 0..64 {
            for sample in eval_random_ticks(&sections, 3, seed, |_| "minecraft:stone".to_owned()) {
                seen[(sample.pos.0 - sections[0].chunk_x * 16) as usize] = true;
            }
        }
        assert!(seen.iter().all(|covered| *covered), "x offsets: {seen:?}");
    }

    #[test]
    fn fire_age_burnout_rain_and_soul_fire_boundaries() {
        let base = FireTickInput {
            age: 15,
            rain_exposed: false,
            soul_fire: false,
            flammable_neighbors: [false; 6],
            spread_rolls: [0; 6],
            age_roll: 2,
            burnout_roll: 1,
        };
        assert_eq!(eval_fire_tick(base).age, Some(15));
        assert_eq!(eval_fire_tick(FireTickInput { age: 14, ..base }).age, Some(15));
        assert_eq!(
            eval_fire_tick(FireTickInput {
                age: 14,
                age_roll: 1,
                ..base
            })
            .age,
            Some(14)
        );
        assert_eq!(
            eval_fire_tick(FireTickInput {
                age: 14,
                age_roll: 0,
                ..base
            })
            .age,
            Some(14)
        );
        assert_eq!(
            eval_fire_tick(FireTickInput {
                age: 255,
                age_roll: 2,
                ..base
            })
            .age,
            Some(15)
        );

        let spread = eval_fire_tick(FireTickInput {
            flammable_neighbors: [true, true, false, false, false, false],
            spread_rolls: [0, 1, 0, 0, 0, 0],
            ..base
        });
        assert_eq!(spread.spread, [true, false, false, false, false, false]);
        // `FireBlock.tick` burns out on `age == 15 && nextInt(4) == 0`, and the
        // only burnability test in that arm is the cell below (index 3 of the
        // caller's direction table).
        assert!(eval_fire_tick(FireTickInput { burnout_roll: 0, ..base }).burned_out);
        assert!(!eval_fire_tick(FireTickInput { burnout_roll: 1, ..base }).burned_out);
        assert!(
            !eval_fire_tick(FireTickInput {
                age: 14,
                burnout_roll: 0,
                ..base
            })
            .burned_out,
            "burnout needs the fire to have reached age 15"
        );
        assert!(
            !eval_fire_tick(FireTickInput {
                burnout_roll: 4,
                flammable_neighbors: [false, false, false, true, false, false],
                ..base
            })
            .burned_out,
            "a flammable block below keeps the fire alive"
        );
        assert!(
            eval_fire_tick(FireTickInput {
                burnout_roll: 4,
                flammable_neighbors: [true, true, true, false, true, true],
                ..base
            })
            .burned_out,
            "flammable neighbours beside or above do not stop the burnout"
        );

        // Rain puts a fire out on `nextFloat() < 0.2 + age * 0.03`: 20% at age 0
        // and 65% at age 15, with the sample taken from the tick's float roll.
        let rain = eval_fire_tick(FireTickInput {
            rain_exposed: true,
            flammable_neighbors: [true; 6],
            ..base
        });
        assert!(rain.extinguished);
        assert_eq!(rain.age, None);
        assert_eq!(rain.spread, [false; 6]);
        let extinguish = |age, roll| {
            eval_fire_tick(FireTickInput {
                age,
                rain_exposed: true,
                burnout_roll: roll,
                flammable_neighbors: [true; 6],
                ..base
            })
            .extinguished
        };
        assert!(extinguish(0, 51), "51/256 < 0.20");
        assert!(!extinguish(0, 52), "52/256 >= 0.20");
        assert!(extinguish(15, 166), "166/256 < 0.65");
        assert!(!extinguish(15, 167), "167/256 >= 0.65");
        let soul = eval_fire_tick(FireTickInput {
            rain_exposed: true,
            soul_fire: true,
            age: 7,
            burnout_roll: 0,
            flammable_neighbors: [true; 6],
            ..base
        });
        assert_eq!(
            soul,
            FireTickResult {
                extinguished: false,
                age: Some(7),
                spread: [false; 6],
                burned_out: false,
            }
        );
    }

    #[test]
    fn leaf_decay_boundary_is_exactly_seven_and_the_loot_is_always_offered() {
        for distance in [6, 7, 8, 255] {
            let result = eval_leaf_decay(LeafDecayInput {
                persistent: false,
                distance,
                random_roll: 0,
            });
            assert_eq!(result.decay, distance >= 7);
            assert_eq!(result.drop_item, distance >= 7);
        }
        assert!(
            !eval_leaf_decay(LeafDecayInput {
                persistent: true,
                distance: 7,
                random_roll: 0
            })
            .decay
        );
        for roll in [0, 19, 20, 39, 40] {
            let result = eval_leaf_decay(LeafDecayInput {
                persistent: false,
                distance: 7,
                random_roll: roll,
            });
            assert!(result.drop_item, "roll {roll} must still offer the loot");
        }
    }

    #[test]
    fn snow_and_ice_boundaries_for_light_roll_support_and_source_water() {
        use SnowIceTickResult::*;
        let base = SnowIceTickInput {
            cold_biome: true,
            sky_exposed: true,
            light: 9,
            support_is_full_solid: false,
            water_source: true,
            random_roll: 0,
        };
        for roll in [0, 15, 16, 31, 32] {
            let accumulate =
                eval_snow_accumulation(SnowIceTickInput { random_roll: roll, ..base });
            assert_eq!(accumulate == AccumulateSnow, roll % 16 == 0, "roll {roll}");
        }
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput { light: 10, ..base }),
            NoChange
        );
        assert_eq!(
            eval_snow_accumulation(SnowIceTickInput {
                support_is_full_solid: true,
                ..base
            }),
            NoChange
        );
        // `IceBlock.randomTick` melts on `blockLight > 11 - lightBlock(ice)`;
        // ice passes skylight, so its own light block is 0 and the boundary is
        // a strict `> 11` — a block light of exactly 11 does not melt.
        assert_eq!(eval_ice_freeze_melt(SnowIceTickInput { light: 10, ..base }, true), NoChange);
        assert_eq!(eval_ice_freeze_melt(SnowIceTickInput { light: 11, ..base }, true), NoChange);
        assert_eq!(eval_ice_freeze_melt(SnowIceTickInput { light: 12, ..base }, true), MeltIce);
        assert_eq!(eval_ice_freeze_melt(SnowIceTickInput { light: 15, ..base }, true), MeltIce);
        // Freezing does not consult light; melting does not consult water source.
        assert_eq!(
            eval_ice_freeze_melt(SnowIceTickInput { light: 15, ..base }, false),
            FreezeWater
        );
        for changed in [
            SnowIceTickInput { cold_biome: false, ..base },
            SnowIceTickInput { sky_exposed: false, ..base },
            SnowIceTickInput { water_source: false, ..base },
        ] {
            assert_eq!(eval_ice_freeze_melt(changed, false), NoChange);
        }
    }
}

#[cfg(all(test, megu_vanilla_data))]
fn world_mechanism_test_client(name: &str, eid: i32, uuid: [u8; 16], game_mode: u8) -> Arc<Client> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = std::net::TcpStream::connect(addr).unwrap();
    let _accepted = listener.accept().unwrap();
    Arc::new(Client {
        eid,
        uuid,
        name: name.to_string(),
        player_attack_damage_id: None,
        pos: Mutex::new((0.5, 65.0, 0.5, 0.0, 0.0, true)),
        teleport: Mutex::new(Default::default()),
        hp: Mutex::new(20.0),
        sock: Mutex::new(stream),
        inv: Mutex::new(HashMap::new()),
        cursor: Mutex::new((0, 0, Vec::new())),
        drag: Mutex::new((0, Vec::new())),
        open_chest: Mutex::new(None),
        chest_sync: Mutex::new(None),
        open_furnace: Mutex::new(None),
        craft: Mutex::new(HashMap::new()),
        craft9: Mutex::new(HashMap::new()),
        open_table: Mutex::new(false),
        bow_draw: Mutex::new(None),
        dig: Mutex::new(None),
        eat_start: Mutex::new(None),
        blocking: Mutex::new(false),
        sprinting: Mutex::new(false),
        sneaking: Mutex::new(false),
        last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
        fall_fly: Mutex::new(false),
        invulnerable: Mutex::new(0),
        last_hurt: Mutex::new(0.0),
        shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
        absorb: Mutex::new(0.0),
        pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
        xp: Mutex::new(0),
        skin: Mutex::new(None),
        seen: Mutex::new(HashSet::new()),
        chunks: Mutex::new(HashSet::from([(-1, -1), (-1, 0), (0, -1), (0, 0)])),
        chunk_ack: Mutex::new(ChunkFeedback::new(1)),
        gen_sources: Mutex::new(GenSources::default()),
        gm: Mutex::new(game_mode),
        fall_from: Mutex::new(65.0),
        food: Mutex::new(20),
        air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
        armor_pts: Mutex::new(0),
        sat: Mutex::new(5.0),
        walk_acc: Mutex::new(0.0),
        lastp: Mutex::new((0.5, 65.0, 0.5)),
        spawn_pt: Mutex::new(None),
        dim: Mutex::new(DimId::Overworld),
        spawn_dim: Mutex::new(DimId::Overworld),
        view: Mutex::new(2),
        in_portal: Mutex::new(false),
        portal_at: Mutex::new(None),
        held: Mutex::new(0),
        effs: Mutex::new(Vec::new()),
        lod_v1_enabled: AtomicBool::new(false),
        underground_revealed: AtomicBool::new(false),
        sleeping: Mutex::new(None),
        inv_state_id: AtomicI32::new(0),
        generic_kill_pending: AtomicBool::new(false),
        use_on_resend: Mutex::new(None),
        chunk_warm: Mutex::new(HashMap::new()),
    })
}

/// P1-A live wiring tests: production `on_random_tick` and the live gamerule
/// atomics, not just the pure evaluators.
#[cfg(all(test, megu_vanilla_data))]
mod p1a_random_tick_and_gamerule_tests {
    use super::*;

    /// Records the original state of every cell a test writes and restores
    /// them on drop, so a failed assertion cannot leak world edits into the
    /// next test under the world lock.
    struct Cells(Vec<(i32, i32, i32, u32)>);
    impl Cells {
        fn new() -> Self {
            Cells(Vec::new())
        }
        fn set(&mut self, x: i32, y: i32, z: i32, st: u32) {
            self.record(x, y, z);
            set_block(x, y, z, st);
        }
        fn record(&mut self, x: i32, y: i32, z: i32) {
            self.0.push((x, y, z, block_at(x, y, z)));
        }
    }
    impl std::ops::Drop for Cells {
        fn drop(&mut self) {
            for (x, y, z, st) in self.0.drain(..).rev() {
                set_block(x, y, z, st);
            }
        }
    }

    /// Restores the gamerule atomics a test changed, on every exit path.
    struct Rules(Vec<(&'static str, i32)>);
    impl Rules {
        fn take(names: &[&'static str]) -> Self {
            Rules(
                names
                    .iter()
                    .map(|name| (*name, gamerule_atomic_value(name).unwrap_or(0)))
                    .collect(),
            )
        }
    }
    impl std::ops::Drop for Rules {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                gamerule_atomic_store(name, value);
            }
        }
    }

    fn prop_u8(reg: &crate::block_registry::BReg, st: u32, key: &str) -> Option<u8> {
        reg.get_prop(st, key).and_then(|v| v.parse().ok())
    }

    /// Calls `on_random_tick` until `done` holds, returning false when the cap
    /// was hit first. Random-tick outcomes are rolls; the caps sit orders of
    /// magnitude past the expected count so a miss means the wiring broke, not
    /// that the roll was unlucky.
    fn tick_until(
        reg: &crate::block_registry::BReg,
        x: i32,
        y: i32,
        z: i32,
        cap: usize,
        done: impl Fn() -> bool,
    ) -> bool {
        for _ in 0..cap {
            on_random_tick(reg, x, y, z);
            if done() {
                return true;
            }
        }
        false
    }

    fn moist_farmland(reg: &crate::block_registry::BReg) -> u32 {
        reg.with_prop(reg.state_of("minecraft:farmland", None), "moisture", "7")
    }

    fn new_mob(eid: i32, etype: i64, x: f64, y: f64, z: f64, hp: f32, air: i32) -> Arc<Mob> {
        let last_action = Instant::now() - Duration::from_secs(10);
        let mut uuid = [0; 16];
        uuid[12..].copy_from_slice(&eid.to_be_bytes());
        Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid,
            etype,
            pos: Mutex::new((x, y, z, 0.0, 0.0)),
            hp: Mutex::new(hp),
            last_hit: Mutex::new(last_action),
            hurt_at: Mutex::new(last_action),
            last_hurt_tick: Mutex::new(None),
            vel: Mutex::new([0.0; 3]),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(air),
        })
    }

    #[test]
    fn random_tick_wires_crops_fire_leaves_snow_ice_saplings_and_grass() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let mut cells = Cells::new();
        let old_rain = RAINING.swap(0, Ordering::Relaxed);
        let rules = Rules::take(&["doFireTick"]);

        let name = |x: i32, y: i32, z: i32| reg.name_of(block_at(x, y, z)).to_owned();
        let age = |x: i32, y: i32, z: i32| prop_u8(reg, block_at(x, y, z), "age");

        // --- crops: wheat and carrots on hydrated farmland, nether wart on
        // soul sand. All sit well above the surface, so the sky-light arm
        // supplies the >=9 the evaluator asks for.
        let farmland = moist_farmland(reg);
        cells.set(0, 149, 0, farmland);
        cells.set(0, 150, 0, reg.state_of("minecraft:wheat", None));
        assert!(
            tick_until(reg, 0, 150, 0, 5000, || {
                age(0, 150, 0).is_some_and(|a| a > 0)
            }),
            "production on_random_tick must grow wheat on farmland"
        );
        cells.set(4, 149, 0, farmland);
        cells.set(4, 150, 0, reg.state_of("minecraft:carrots", None));
        assert!(
            tick_until(reg, 4, 150, 0, 5000, || {
                age(4, 150, 0).is_some_and(|a| a > 0)
            }),
            "production on_random_tick must grow carrots on farmland"
        );
        cells.set(8, 149, 0, reg.state_of("minecraft:soul_sand", None));
        cells.set(8, 150, 0, reg.state_of("minecraft:nether_wart", None));
        assert!(
            tick_until(reg, 8, 150, 0, 3000, || {
                age(8, 150, 0).is_some_and(|a| a > 0)
            }),
            "production on_random_tick must grow nether wart on soul sand"
        );

        // --- fire: rain extinguishes a sky-exposed fire; a fire with no
        // flammable neighbour burns out; doFireTick=false freezes both. Clear
        // the neighbourhoods first so the fixture does not depend on whatever
        // the generator happened to leave in the air cells.
        for x in 12..=15 {
            for y in 149..=151 {
                for z in -1..=1 {
                    cells.set(x, y, z, 0);
                }
            }
        }
        cells.set(12, 150, 0, reg.state_of("minecraft:fire", None));
        RAINING.store(60, Ordering::Relaxed);
        // Vanilla rain extinction is a probability roll, not a deterministic
        // one-tick result; a single-roll assertion flakes when another test
        // consumes RNG first. The bounded run still fails if the production
        // rain wire disappears.
        assert!(
            tick_until(reg, 12, 150, 0, 64, || block_at(12, 150, 0) == 0),
            "rain on a sky-exposed fire must extinguish it"
        );
        RAINING.store(0, Ordering::Relaxed);

        cells.set(13, 150, 0, reg.state_of("minecraft:fire", None));
        assert!(
            tick_until(reg, 13, 150, 0, 200, || block_at(13, 150, 0) == 0),
            "a fire with no flammable neighbours must burn out"
        );

        let fire = reg.state_of("minecraft:fire", None);
        cells.set(14, 150, 0, fire);
        cells.set(14, 150, 1, reg.state_of("minecraft:oak_planks", None));
        GR_DO_FIRE_TICK.store(0, Ordering::Relaxed);
        for _ in 0..64 {
            on_random_tick(reg, 14, 150, 0);
        }
        assert_eq!(
            block_at(14, 150, 0),
            fire,
            "doFireTick=false must freeze the fire tick entirely"
        );
        assert_eq!(
            name(14, 150, 1),
            "minecraft:oak_planks",
            "doFireTick=false must stop spread onto flammable neighbours"
        );
        GR_DO_FIRE_TICK.store(1, Ordering::Relaxed);
        // ...and re-enabled, the same fixture must ignite the planks.
        assert!(
            tick_until(reg, 14, 150, 0, 4000, || block_at(14, 150, 1) == fire),
            "doFireTick=true must let fire spread to a flammable neighbour"
        );

        // --- leaves: a distance-7 non-persistent leaf decays; a persistent one
        // does not.
        let mut decaying = reg.state_of("minecraft:oak_leaves", None);
        decaying = reg.with_prop(decaying, "persistent", "false");
        decaying = reg.with_prop(decaying, "distance", "7");
        cells.set(20, 150, 0, decaying);
        on_random_tick(reg, 20, 150, 0);
        assert_eq!(
            block_at(20, 150, 0),
            0,
            "non-persistent distance-7 leaves must decay to air on one tick"
        );
        let mut persistent = reg.state_of("minecraft:oak_leaves", None);
        persistent = reg.with_prop(persistent, "persistent", "true");
        persistent = reg.with_prop(persistent, "distance", "7");
        cells.set(21, 150, 0, persistent);
        for _ in 0..8 {
            on_random_tick(reg, 21, 150, 0);
        }
        assert_eq!(
            block_at(21, 150, 0),
            persistent,
            "persistent leaves must survive random ticks"
        );

        // --- ice: block light >= 11 melts it to a water source.
        cells.set(24, 150, 0, reg.state_of("minecraft:ice", None));
        cells.set(25, 150, 0, reg.state_of("minecraft:torch", None));
        on_random_tick(reg, 24, 150, 0);
        assert_eq!(
            name(24, 150, 0),
            "minecraft:water",
            "ice next to a torch must melt into water"
        );

        // --- sapling: stage 0 -> stage 1 -> grown tree.
        cells.set(28, 150, 0, reg.state_of("minecraft:oak_sapling", None));
        for dy in 1..6 {
            cells.set(28, 150 + dy, 0, 0);
        }
        assert!(
            tick_until(reg, 28, 150, 0, 30000, || {
                name(28, 150, 0) == "minecraft:oak_log"
            }),
            "a lit sapling must grow into a tree through production ticks"
        );
        assert_eq!(name(28, 151, 0), "minecraft:oak_log");
        assert_eq!(
            name(29, 152, 0),
            "minecraft:oak_leaves",
            "the grown tree must carry a leaf canopy"
        );

        // --- grass: spreads to adjacent dirt in the light, dies to dirt under
        // an opaque cap in the dark.
        cells.set(32, 150, 0, reg.state_of("minecraft:grass_block", None));
        cells.set(33, 150, 0, reg.state_of("minecraft:dirt", None));
        assert!(
            tick_until(reg, 32, 150, 0, 2000, || {
                name(33, 150, 0) == "minecraft:grass_block"
            }),
            "lit grass must spread to adjacent dirt"
        );
        cells.set(36, 5, 0, reg.state_of("minecraft:grass_block", None));
        cells.set(36, 6, 0, reg.state_of("minecraft:stone", None));
        assert!(
            tick_until(reg, 36, 5, 0, 8, || name(36, 5, 0) == "minecraft:dirt"),
            "grass buried under an opaque block must die back to dirt"
        );

        RAINING.store(old_rain, Ordering::Relaxed);
        drop(rules);
    }

    #[test]
    fn gamerule_random_tick_speed_and_damage_rules_take_effect_live() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let mut cells = Cells::new();
        let rules = Rules::take(&[
            "randomTickSpeed",
            "doFireTick",
            "fallDamage",
            "fireDamage",
            "drowningDamage",
            "commandModificationBlockLimit",
            "waterSourceConversion",
            "lavaSourceConversion",
        ]);
        let ctx = CmdCtx {
            me: None,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        };
        let mut sink: Option<&Client> = None;
        let name = |x: i32, y: i32, z: i32| reg.name_of(block_at(x, y, z)).to_owned();
        let gamerule = |sink: &mut Option<&Client>, name: &str| {
            let (cmd, value) = name.split_once(' ').unwrap();
            run_command_ctx(&ctx, &format!("/gamerule {cmd} {value}"), sink)
        };
        assert_eq!(
            gamerule(&mut sink, "randomTickSpeed 0"),
            "Gamerule randomTickSpeed is now set to: 0"
        );

        // randomTickSpeed 0: the pass leaves the world untouched; a non-zero
        // speed reaches the cells the pass samples.
        let farmland = moist_farmland(reg);
        cells.set(0, 149, 0, farmland);
        cells.set(0, 150, 0, reg.state_of("minecraft:wheat", None));
        let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
        quiescent_chunk_tick();
        for _ in 0..3 {
            random_tick_pass();
        }
        assert_eq!(
            prop_u8(reg, block_at(0, 150, 0), "age"),
            Some(0),
            "randomTickSpeed=0 must stop every random tick"
        );
        assert_eq!(
            gamerule(&mut sink, "randomTickSpeed 4096"),
            "Gamerule randomTickSpeed is now set to: 4096"
        );
        assert_eq!(gr_random_tick_speed(), 4096);
        let mut grew = false;
        for _ in 0..80 {
            random_tick_pass();
            if prop_u8(reg, block_at(0, 150, 0), "age").is_some_and(|a| a > 0) {
                grew = true;
                break;
            }
        }
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
        assert!(grew, "a non-zero randomTickSpeed must reach the wheat");

        // doFireTick false: production on_random_tick leaves fire alone.
        gamerule(&mut sink, "doFireTick false");
        let fire = reg.state_of("minecraft:fire", None);
        for x in 4..=5 {
            for z in -1..=1 {
                cells.set(x, 150, z, 0);
            }
        }
        cells.set(4, 150, 0, fire);
        cells.set(4, 150, 1, reg.state_of("minecraft:oak_planks", None));
        for _ in 0..40 {
            on_random_tick(reg, 4, 150, 0);
        }
        assert_eq!(block_at(4, 150, 0), fire, "doFireTick=false froze the fire");
        assert_eq!(name(4, 150, 1), "minecraft:oak_planks");

        // fallDamage: mob_snap_y's fall arm honors it.
        gamerule(&mut sink, "fallDamage false");
        let ground = surface_y(48, 0) as i32;
        for dy in 0..14 {
            cells.set(48, ground + dy, 0, 0);
        }
        let safe = new_mob(9601, 22, 48.5, ground as f64 + 12.0, 0.5, 20.0, 300);
        let mut pos = *safe.pos.lock().unwrap_or_else(|e| e.into_inner());
        mob_snap_y(&safe, &mut pos);
        assert_eq!(
            *safe.hp.lock().unwrap_or_else(|e| e.into_inner()),
            20.0,
            "fallDamage=false suppresses mob fall damage"
        );
        gamerule(&mut sink, "fallDamage true");
        let hurt = new_mob(9602, 22, 48.5, ground as f64 + 12.0, 0.5, 20.0, 300);
        let mut pos = *hurt.pos.lock().unwrap_or_else(|e| e.into_inner());
        mob_snap_y(&hurt, &mut pos);
        assert!(
            *hurt.hp.lock().unwrap_or_else(|e| e.into_inner()) < 20.0,
            "fallDamage=true must let the same fall hurt: {}",
            *hurt.hp.lock().unwrap_or_else(|e| e.into_inner())
        );

        // Exercise the live mob tick's fire and drowning damage.
        let dummy_client = world_mechanism_test_client("gamerule_tester", 9999, [9u8; 16], 1);
        let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_tick = TICK.load(Ordering::Relaxed);
        let old_world_time = WORLD_TIME.load(Ordering::Relaxed);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(dummy_client);
        TICK.store(server_ticks(20), Ordering::Relaxed);
        WORLD_TIME.store(6000, Ordering::Relaxed);

        let pig_in_lava = |eid: i32| {
            let mob = new_mob(
                eid,
                77,
                -2.5,
                60.0,
                -2.5,
                10.0,
                server_ticks(AIR_SUPPLY_GT) as i32,
            );
            mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
            mob
        };
        let submerged_chicken = |eid: i32| {
            let mob = new_mob(eid, 19, 0.5, 60.0, 0.5, 4.0, 0);
            mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
            mob
        };
        cells.set(-3, 60, -3, 102); // flowing lava under the pig
        cells.set(0, 60, 0, 81); // water at the chicken's eye level
        cells.set(0, 61, 0, 81);
        gamerule(&mut sink, "fireDamage false");
        gamerule(&mut sink, "drowningDamage false");
        let pig = pig_in_lava(9610);
        let chicken = submerged_chicken(9611);
        refresh_hot();
        mob_tick();
        assert_eq!(
            *pig.hp.lock().unwrap_or_else(|e| e.into_inner()),
            10.0,
            "fireDamage=false suppresses lava damage"
        );
        assert_eq!(
            *chicken.hp.lock().unwrap_or_else(|e| e.into_inner()),
            4.0,
            "drowningDamage=false suppresses drowning"
        );
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        gamerule(&mut sink, "fireDamage true");
        gamerule(&mut sink, "drowningDamage true");
        let pig = pig_in_lava(9612);
        let chicken = submerged_chicken(9613);
        mob_tick();
        assert!(
            *pig.hp.lock().unwrap_or_else(|e| e.into_inner()) < 10.0,
            "fireDamage=true must let lava hurt: {}",
            *pig.hp.lock().unwrap_or_else(|e| e.into_inner())
        );
        assert!(
            *chicken.hp.lock().unwrap_or_else(|e| e.into_inner()) < 4.0,
            "drowningDamage=true must let drowning hurt: {}",
            *chicken.hp.lock().unwrap_or_else(|e| e.into_inner())
        );
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = old_mobs;
        TICK.store(old_tick, Ordering::Relaxed);
        WORLD_TIME.store(old_world_time, Ordering::Relaxed);

        // commandModificationBlockLimit: /fill honors it.
        gamerule(&mut sink, "commandModificationBlockLimit 4");
        for x in 0..5 {
            cells.set(x, 150, 4, 0);
        }
        let reply = run_command_ctx(&ctx, "/fill 0 150 4 4 150 4 stone", &mut sink);
        assert!(
            reply.contains("Too many blocks"),
            "a 5-block fill over a limit of 4 must be refused: {reply}"
        );
        gamerule(&mut sink, "commandModificationBlockLimit 32768");
        let reply = run_command_ctx(&ctx, "/fill 0 150 4 4 150 4 stone", &mut sink);
        assert!(
            !reply.contains("Too many blocks"),
            "the default limit must allow a 5-block fill: {reply}"
        );
        assert_eq!(name(0, 150, 4), "minecraft:stone");

        check_source_conversion_rules(reg, &mut cells, &mut sink, gamerule);
        drop(rules);
    }

    fn check_source_conversion_rules(
        reg: &crate::block_registry::BReg,
        cells: &mut Cells,
        sink: &mut Option<&Client>,
        gamerule: impl Fn(&mut Option<&Client>, &str) -> String,
    ) {
        // Source conversion: a flowing cell flanked by two same-kind sources
        // over solid ground converts to a source only while the rule is on.
        // Ticking the cell itself runs `FlowingFluid.getNewLiquid`, the exact
        // place the gamerule feeds.
        let run_fluid = |cells: &mut Cells, pos: (i32, i32, i32), kind: flowing_fluid::Kind| {
            let plan = flowing_fluid::tick(
                &mut FluidReader,
                pos,
                kind,
                false,
                source_conversion_enabled(kind),
            )
            .expect("fluid tick over a stone floor must not be refused");
            for (p, cell) in plan.writes {
                cells.record(p.0, p.1, p.2);
                match cell {
                    flowing_fluid::Cell::Fluid(f) => {
                        let base = if f.kind == flowing_fluid::Kind::Water {
                            80
                        } else {
                            96
                        };
                        set_block(p.0, p.1, p.2, base + u32::from(f.level));
                    }
                    flowing_fluid::Cell::Air => set_block(p.0, p.1, p.2, 0),
                    _ => {}
                }
            }
        };
        cells.set(52, 150, 0, 80);
        cells.set(53, 149, 0, reg.state_of("minecraft:stone", None));
        cells.set(53, 150, 0, 81);
        cells.set(53, 151, 0, 0);
        cells.set(54, 150, 0, 80);
        gamerule(sink, "waterSourceConversion false");
        run_fluid(cells, (53, 150, 0), flowing_fluid::Kind::Water);
        assert_ne!(
            block_at(53, 150, 0),
            80,
            "waterSourceConversion=false must leave the gap flowing"
        );
        cells.set(52, 150, 0, 80);
        cells.set(53, 150, 0, 81);
        cells.set(54, 150, 0, 80);
        gamerule(sink, "waterSourceConversion true");
        run_fluid(cells, (53, 150, 0), flowing_fluid::Kind::Water);
        assert_eq!(
            block_at(53, 150, 0),
            80,
            "waterSourceConversion=true must convert the gap to a source"
        );

        cells.set(58, 150, 0, 96);
        cells.set(59, 149, 0, reg.state_of("minecraft:stone", None));
        cells.set(59, 150, 0, 100);
        cells.set(59, 151, 0, 0);
        cells.set(60, 150, 0, 96);
        run_fluid(cells, (59, 150, 0), flowing_fluid::Kind::Lava);
        assert_ne!(
            block_at(59, 150, 0),
            96,
            "lavaSourceConversion=false must leave the gap flowing"
        );
        cells.set(58, 150, 0, 96);
        cells.set(59, 150, 0, 100);
        cells.set(60, 150, 0, 96);
        gamerule(sink, "lavaSourceConversion true");
        run_fluid(cells, (59, 150, 0), flowing_fluid::Kind::Lava);
        assert_eq!(
            block_at(59, 150, 0),
            96,
            "lavaSourceConversion=true must convert the gap to a source"
        );
    }

    #[test]
    fn gamerule_save_v2_syncs_new_runtime_atomics() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let rules = Rules::take(&[
            "randomTickSpeed",
            "doFireTick",
            "commandModificationBlockLimit",
            "lavaSourceConversion",
            "fallDamage",
            "showDeathMessages",
        ]);
        // Change rules, save, flip them back, then load: the atomics must come
        // back to the saved values without any further writes.
        let changed: Vec<(&'static str, i32)> = vec![
            ("randomTickSpeed", 7),
            ("doFireTick", 0),
            ("commandModificationBlockLimit", 64),
            ("lavaSourceConversion", 1),
            ("fallDamage", 0),
            ("showDeathMessages", 0),
        ];
        for (name, value) in &changed {
            gamerule_atomic_store(name, *value);
            command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert(name, *value);
        }
        let mut saved = Vec::new();
        save_world_into(&mut saved);
        for (name, _) in &changed {
            gamerule_atomic_store(name, 12345);
        }
        load_world_from(&saved).expect("a save written by save_world_into must load");
        for (name, value) in &changed {
            assert_eq!(
                gamerule_atomic_value(name),
                Some(*value),
                "loading a save must restore {name} into its runtime atomic"
            );
        }
        drop(rules);
    }
}

/// P2 parity tests: the plant random ticks, the remaining gamerule reads and
/// the advancement rewards grant path.
#[cfg(all(test, megu_vanilla_data))]
mod p2_parity_world_tests {
    use super::*;

    /// Records the original state of every cell a test writes and restores
    /// them on drop, so a failed assertion cannot leak world edits into the
    /// next test under the world lock.
    struct Cells(Vec<(i32, i32, i32, u32)>);
    impl Cells {
        fn new() -> Self {
            Cells(Vec::new())
        }
        fn set(&mut self, x: i32, y: i32, z: i32, st: u32) {
            self.0.push((x, y, z, block_at(x, y, z)));
            set_block(x, y, z, st);
        }
        fn record(&mut self, x: i32, y: i32, z: i32) {
            self.0.push((x, y, z, block_at(x, y, z)));
        }
    }
    impl std::ops::Drop for Cells {
        fn drop(&mut self) {
            for (x, y, z, st) in self.0.drain(..).rev() {
                set_block(x, y, z, st);
            }
        }
    }

    /// Restores gamerule atomics a test changed, on every exit path.
    struct Rules(Vec<(&'static str, i32)>);
    impl Rules {
        fn take(names: &[&'static str]) -> Self {
            Rules(
                names
                    .iter()
                    .map(|name| (*name, gamerule_atomic_value(name).unwrap_or(0)))
                    .collect(),
            )
        }
    }
    impl std::ops::Drop for Rules {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                gamerule_atomic_store(name, value);
            }
        }
    }

    /// Restores stored-only gamerule map entries a test changed.
    struct StoredRules(Vec<(&'static str, i32)>);
    impl StoredRules {
        fn take(names: &[&'static str]) -> Self {
            let map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            StoredRules(
                names
                    .iter()
                    .map(|name| (*name, map.get(*name).copied().unwrap_or(0)))
                    .collect(),
            )
        }
        fn set(&self, name: &'static str, value: i32) {
            command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert(name, value);
        }
    }
    impl std::ops::Drop for StoredRules {
        fn drop(&mut self) {
            let mut map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            for (name, value) in self.0.drain(..) {
                map.insert(name, value);
            }
        }
    }

    fn prop(reg: &crate::block_registry::BReg, st: u32, key: &str) -> Option<String> {
        reg.get_prop(st, key)
    }

    #[test]
    fn p2_parity_cactus_age_growth_height_cap_and_side_block_check() {
        let eval = |age: u8, height: u8, space: bool, solid: bool| {
            eval_cactus_random_tick(CactusTickInput {
                age,
                column_height: height,
                space_above: space,
                solid_touching_growth: solid,
            })
        };
        assert_eq!(eval(0, 1, true, false), CactusTickResult::AdvanceAge(1));
        assert_eq!(eval(14, 1, true, false), CactusTickResult::AdvanceAge(15));
        assert_eq!(eval(15, 1, true, false), CactusTickResult::GrowSegment);
        assert_eq!(eval(15, 3, true, false), CactusTickResult::NoChange);
        assert_eq!(eval(15, 2, true, true), CactusTickResult::NoChange);
        assert_eq!(eval(15, 1, false, false), CactusTickResult::NoChange);

        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let cactus = reg.state_of("minecraft:cactus", None);
        if reg.name_of(cactus) != "minecraft:cactus" {
            return; // registry without cactus: evaluator assertions above still ran
        }
        let sand = reg.state_of("minecraft:sand", None);
        let stone = reg.state_of("minecraft:stone", None);
        let mut cells = Cells::new();

        // One cactus at age 15 grows a fresh segment and resets its age.
        cells.set(0, 99, 0, sand);
        cells.set(0, 100, 0, reg.with_prop(cactus, "age", "15"));
        for y in 100..=102 {
            cells.record(0, y, 0);
        }
        cactus_random_tick(reg, DimId::Overworld, 0, 100, 0, block_at(0, 100, 0));
        assert_eq!(reg.name_of(block_at(0, 101, 0)), "minecraft:cactus");
        assert_eq!(prop(reg, block_at(0, 100, 0), "age").as_deref(), Some("0"));

        // A three-high column is capped: no fourth segment.
        cells.set(4, 99, 0, sand);
        for y in 100..=102 {
            cells.set(4, y, 0, reg.with_prop(cactus, "age", "15"));
        }
        cells.record(4, 103, 0);
        cactus_random_tick(reg, DimId::Overworld, 4, 100, 0, block_at(4, 100, 0));
        assert!(
            reg.is_air(block_at(4, 103, 0)),
            "height-3 cactus must not grow a fourth segment"
        );

        // A solid block touching the growth cell sideways blocks the segment.
        cells.set(8, 99, 0, sand);
        cells.set(8, 100, 0, reg.with_prop(cactus, "age", "15"));
        cells.set(9, 101, 0, stone);
        cells.record(8, 101, 0);
        cactus_random_tick(reg, DimId::Overworld, 8, 100, 0, block_at(8, 100, 0));
        assert!(
            reg.is_air(block_at(8, 101, 0)),
            "a solid side neighbor at growth level must block cactus growth"
        );
    }

    #[test]
    fn p2_parity_bamboo_sapling_stalk_growth_height_cap_and_leaves() {
        let eval = |is_sapling: bool, stage: u8, height: u8, light: u8, space: bool, roll: u8| {
            eval_bamboo_random_tick(BambooTickInput {
                is_sapling,
                stage,
                column_height: height,
                light_above: light,
                space_above: space,
                random_roll: roll,
            })
        };
        assert_eq!(eval(true, 0, 1, 15, true, 0), BambooTickResult::SaplingToStalk);
        assert_eq!(eval(true, 0, 1, 8, true, 0), BambooTickResult::NoChange);
        assert_eq!(eval(true, 0, 1, 15, true, 1), BambooTickResult::NoChange);
        assert_eq!(eval(false, 0, 4, 15, true, 3), BambooTickResult::GrowStalk);
        assert_eq!(eval(false, 0, 16, 15, true, 0), BambooTickResult::NoChange);
        assert_eq!(eval(false, 1, 4, 15, true, 0), BambooTickResult::NoChange);
        assert_eq!(eval(false, 0, 4, 15, false, 0), BambooTickResult::NoChange);

        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let sapling = reg.state_of("minecraft:bamboo_sapling", None);
        let bamboo = reg.state_of("minecraft:bamboo", None);
        if reg.name_of(sapling) != "minecraft:bamboo_sapling"
            || reg.name_of(bamboo) != "minecraft:bamboo"
        {
            return;
        }
        let mut cells = Cells::new();

        // High above the surface so the growth cell is sky-lit; a sapling
        // turns into a small-leaved stalk on the one-in-three roll.
        cells.set(0, 149, 0, reg.state_of("minecraft:dirt", None));
        cells.set(0, 150, 0, sapling);
        let mut grew = false;
        for _ in 0..64 {
            bamboo_random_tick(reg, DimId::Overworld, 0, 150, 0, block_at(0, 150, 0));
            if reg.name_of(block_at(0, 150, 0)) == "minecraft:bamboo" {
                grew = true;
                break;
            }
        }
        assert!(grew, "sapling must transition to a bamboo stalk");
        assert_eq!(prop(reg, block_at(0, 150, 0), "leaves").as_deref(), Some("small"));

        // A stage-0 stalk grows a new top with leaves=large; the old top
        // relaxes to leaves=small.
        cells.set(4, 149, 0, reg.state_of("minecraft:dirt", None));
        cells.set(4, 150, 0, reg.with_prop(bamboo, "stage", "0"));
        let mut grew = false;
        for _ in 0..64 {
            bamboo_random_tick(reg, DimId::Overworld, 4, 150, 0, block_at(4, 150, 0));
            if reg.name_of(block_at(4, 151, 0)) == "minecraft:bamboo" {
                grew = true;
                break;
            }
        }
        assert!(grew, "a stage-0 stalk must grow a new top");
        assert_eq!(prop(reg, block_at(4, 151, 0), "leaves").as_deref(), Some("large"));
        assert_eq!(prop(reg, block_at(4, 150, 0), "leaves").as_deref(), Some("small"));

        // A 16-high column is capped.
        cells.set(8, 149, 0, reg.state_of("minecraft:dirt", None));
        for y in 135..=150 {
            cells.set(8, y, 0, bamboo);
        }
        for _ in 0..64 {
            bamboo_random_tick(reg, DimId::Overworld, 8, 150, 0, block_at(8, 150, 0));
        }
        assert!(
            reg.is_air(block_at(8, 151, 0)),
            "a 16-high bamboo column must not grow"
        );
    }

    #[test]
    fn p2_parity_kelp_grows_into_water_only_and_ages_out_at_25() {
        let eval = |age: u8, water: bool| {
            eval_kelp_random_tick(KelpTickInput {
                age,
                above_is_water_source: water,
            })
        };
        assert_eq!(eval(0, true), KelpTickResult::GrowIntoWater { new_age: 1 });
        assert_eq!(eval(24, true), KelpTickResult::GrowIntoWater { new_age: 25 });
        assert_eq!(eval(25, true), KelpTickResult::NoChange);
        assert_eq!(eval(0, false), KelpTickResult::NoChange);

        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let kelp = reg.state_of("minecraft:kelp", None);
        if reg.name_of(kelp) != "minecraft:kelp" {
            return;
        }
        let water = reg.state_of("minecraft:water", None);
        let mut cells = Cells::new();

        // A young head under a water source grows; the old head becomes body.
        cells.set(0, 100, 0, reg.with_prop(kelp, "age", "5"));
        cells.set(0, 101, 0, water);
        kelp_random_tick(reg, DimId::Overworld, 0, 100, 0, block_at(0, 100, 0));
        assert_eq!(reg.name_of(block_at(0, 101, 0)), "minecraft:kelp");
        assert_eq!(prop(reg, block_at(0, 101, 0), "age").as_deref(), Some("6"));

        // Age 25 is the cap, and air above is not a growth cell.
        cells.set(4, 100, 0, reg.with_prop(kelp, "age", "25"));
        cells.set(4, 101, 0, water);
        kelp_random_tick(reg, DimId::Overworld, 4, 100, 0, block_at(4, 100, 0));
        assert_eq!(
            reg.name_of(block_at(4, 101, 0)),
            "minecraft:water",
            "age-25 kelp must not grow"
        );
        cells.set(8, 100, 0, reg.with_prop(kelp, "age", "5"));
        cells.record(8, 101, 0);
        kelp_random_tick(reg, DimId::Overworld, 8, 100, 0, block_at(8, 100, 0));
        assert!(
            reg.is_air(block_at(8, 101, 0)),
            "kelp must not grow into air"
        );

        // Vanilla 1.21.1 `KelpBlock.canGrowInto`: kelp also grows upward into
        // flowing water (`level > 0`), turning the new head into kelp (water
        // source) and the previous tip into `kelp_plant`.
        let flowing_water = reg.with_prop(water, "level", "5");
        cells.set(12, 100, 0, reg.with_prop(kelp, "age", "3"));
        cells.set(12, 101, 0, flowing_water);
        kelp_random_tick(reg, DimId::Overworld, 12, 100, 0, block_at(12, 100, 0));
        assert_eq!(reg.name_of(block_at(12, 101, 0)), "minecraft:kelp");
        assert_eq!(prop(reg, block_at(12, 101, 0), "age").as_deref(), Some("4"));
        assert_eq!(reg.name_of(block_at(12, 100, 0)), "minecraft:kelp_plant");
    }

    #[test]
    fn p2_parity_vine_spread_obeys_do_vines_spread() {
        let eval = |allowed: bool, roll: u8, below: bool, side: bool| {
            eval_vine_random_tick(VineTickInput {
                spread_allowed: allowed,
                random_roll: roll,
                space_below: below,
                side_can_attach: side,
            })
        };
        assert_eq!(eval(false, 0, true, false), VineTickResult::NoChange);
        assert_eq!(eval(true, 1, true, true), VineTickResult::NoChange);
        assert_eq!(eval(true, 0, true, true), VineTickResult::SpreadDown);
        assert_eq!(eval(true, 0, false, true), VineTickResult::SpreadSide);
        assert_eq!(eval(true, 0, false, false), VineTickResult::NoChange);

        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _rules = Rules::take(&["doVinesSpread"]);
        let reg = crate::block_registry::breg().unwrap();
        let vine = reg.state_of("minecraft:vine", None);
        if reg.name_of(vine) != "minecraft:vine" {
            return;
        }
        let mut cells = Cells::new();

        // doVinesSpread=false: a hanging vine never creeps down.
        gamerule_atomic_store("doVinesSpread", 0);
        cells.set(0, 100, 0, vine);
        cells.record(0, 99, 0);
        for _ in 0..64 {
            vine_random_tick(reg, DimId::Overworld, 0, 100, 0, block_at(0, 100, 0));
        }
        assert!(
            reg.is_air(block_at(0, 99, 0)),
            "doVinesSpread=false must block every spread attempt"
        );

        // doVinesSpread=true: the same vine creeps down on the one-in-four
        // roll.
        gamerule_atomic_store("doVinesSpread", 1);
        let mut spread = false;
        for _ in 0..64 {
            vine_random_tick(reg, DimId::Overworld, 0, 100, 0, block_at(0, 100, 0));
            if reg.name_of(block_at(0, 99, 0)) == "minecraft:vine" {
                spread = true;
                break;
            }
        }
        assert!(spread, "doVinesSpread=true must let the vine creep down");
    }

    #[test]
    fn p2_parity_plant_tick_driver_claims_only_the_four_blocks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        // The driver claims the four P2 plants and nothing else; on a live
        // cell it also performs the block's own tick.
        for name in [
            "minecraft:cactus",
            "minecraft:bamboo",
            "minecraft:bamboo_sapling",
            "minecraft:kelp",
            "minecraft:vine",
        ] {
            let st = reg.state_of(name, None);
            if reg.name_of(st) != name {
                continue;
            }
            assert!(
                p2_plant_random_tick(reg, DimId::Overworld, 64, 200, 64, st),
                "{name} must be claimed by the P2 random-tick arm"
            );
        }
        let stone = reg.state_of("minecraft:stone", None);
        assert!(
            !p2_plant_random_tick(reg, DimId::Overworld, 64, 200, 64, stone),
            "unrelated blocks must fall through to other dispatch arms"
        );
    }

    #[test]
    fn p2_parity_random_tick_dispatch_classifies_the_new_plants() {
        let sections = [RandomTickSection {
            chunk_x: 0,
            section_y: 0,
            chunk_z: 0,
        }];
        let names = [
            "minecraft:cactus",
            "minecraft:bamboo",
            "minecraft:bamboo_sapling",
            "minecraft:kelp",
            "minecraft:vine",
            "minecraft:stone",
        ];
        let mut index = 0usize;
        let samples = eval_random_ticks(&sections, 6, 7, |_| {
            let name = names[index % names.len()];
            index += 1;
            name.to_string()
        });
        let dispatches: Vec<RandomTickDispatch> =
            samples.iter().map(|sample| sample.dispatch).collect();
        assert_eq!(dispatches.len(), 6);
        assert_eq!(dispatches[0], RandomTickDispatch::Cactus);
        assert_eq!(dispatches[1], RandomTickDispatch::Bamboo);
        assert_eq!(dispatches[2], RandomTickDispatch::Bamboo);
        assert_eq!(dispatches[3], RandomTickDispatch::Kelp);
        assert_eq!(dispatches[4], RandomTickDispatch::Vine);
        assert_eq!(dispatches[5], RandomTickDispatch::Other);
    }

    #[test]
    fn p2_parity_source_conversion_rules_stay_live() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _rules = Rules::take(&["waterSourceConversion", "lavaSourceConversion"]);
        gamerule_atomic_store("waterSourceConversion", 0);
        assert!(!source_conversion_enabled(flowing_fluid::Kind::Water));
        gamerule_atomic_store("waterSourceConversion", 1);
        assert!(source_conversion_enabled(flowing_fluid::Kind::Water));
        gamerule_atomic_store("lavaSourceConversion", 1);
        assert!(source_conversion_enabled(flowing_fluid::Kind::Lava));
        gamerule_atomic_store("lavaSourceConversion", 0);
        assert!(!source_conversion_enabled(flowing_fluid::Kind::Lava));
        // And the unified live read agrees with the atomics.
        gamerule_atomic_store("waterSourceConversion", 0);
        assert_eq!(gamerule_live_value("waterSourceConversion"), 0);
        gamerule_atomic_store("waterSourceConversion", 1);
        assert_eq!(gamerule_live_value("waterSourceConversion"), 1);
    }

    #[test]
    fn p2_parity_explosion_drop_decay_rules_and_roll() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _stored = StoredRules::take(&[
            "blockExplosionDropDecay",
            "mobExplosionDropDecay",
            "tntExplosionDropDecay",
        ]);
        _stored.set("blockExplosionDropDecay", 0);
        assert!(!explosion_drop_decay_enabled(ExplosionDropKind::Block));
        _stored.set("blockExplosionDropDecay", 1);
        assert!(explosion_drop_decay_enabled(ExplosionDropKind::Block));
        _stored.set("mobExplosionDropDecay", 0);
        assert!(!explosion_drop_decay_enabled(ExplosionDropKind::Mob));
        _stored.set("tntExplosionDropDecay", 1);
        assert!(explosion_drop_decay_enabled(ExplosionDropKind::Tnt));
        _stored.set("tntExplosionDropDecay", 0);
        assert!(!explosion_drop_decay_enabled(ExplosionDropKind::Tnt));

        // DESTROY drops everything; DESTROY_WITH_DECAY rolls under 1/power.
        assert!(eval_explosion_block_drop(false, 4.0, 0.99));
        assert!(eval_explosion_block_drop(true, 4.0, 0.2));
        assert!(!eval_explosion_block_drop(true, 4.0, 0.3));
        assert!(eval_explosion_block_drop(true, 0.5, 0.99));
        // `ExplosionCondition#test` is `nextFloat() <= 1.0F / radius`, so the
        // exact boundary still drops.
        assert!(eval_explosion_block_drop(true, 4.0, 0.25));
        assert!(!eval_explosion_block_drop(true, 4.0, 0.26));
        assert!(eval_explosion_block_drop(true, 2.0, 0.5));
        assert!(!eval_explosion_block_drop(true, 2.0, 0.5001));
    }

    #[test]
    fn p2_parity_world_griefing_rule_reads_the_live_atomic() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _rules = Rules::take(&["mobGriefing"]);
        gamerule_atomic_store("mobGriefing", 0);
        assert!(!world_griefing_enabled());
        gamerule_atomic_store("mobGriefing", 1);
        assert!(world_griefing_enabled());
    }

    #[test]
    fn p2_parity_advancement_rewards_match_vanilla_and_fire_once() {
        // Vanilla 1.21.1 ships 23 `rewards` blocks and every one of them pays
        // experience only. The list pins the catalogue so an accidental edit to
        // the definition table fails here instead of changing live payouts.
        const EXPECTED: &[(&str, i32)] = &[
            ("minecraft:adventure/adventuring_time", 500),
            ("minecraft:adventure/arbalistic", 85),
            ("minecraft:adventure/blowback", 40),
            ("minecraft:adventure/bullseye", 50),
            ("minecraft:adventure/hero_of_the_village", 100),
            ("minecraft:adventure/kill_all_mobs", 100),
            ("minecraft:adventure/overoverkill", 50),
            ("minecraft:adventure/sniper_duel", 50),
            ("minecraft:adventure/trim_with_all_exclusive_armor_patterns", 150),
            ("minecraft:adventure/two_birds_one_arrow", 65),
            ("minecraft:end/levitate", 50),
            ("minecraft:husbandry/balanced_diet", 100),
            ("minecraft:husbandry/bred_all_animals", 100),
            ("minecraft:husbandry/complete_catalogue", 50),
            ("minecraft:husbandry/obtain_netherite_hoe", 100),
            ("minecraft:husbandry/whole_pack", 50),
            ("minecraft:nether/all_effects", 1000),
            ("minecraft:nether/all_potions", 100),
            ("minecraft:nether/explore_nether", 500),
            ("minecraft:nether/fast_travel", 100),
            ("minecraft:nether/netherite_armor", 100),
            ("minecraft:nether/return_to_sender", 50),
            ("minecraft:nether/uneasy_alliance", 100),
        ];
        let paid: Vec<(&str, i32)> = CORE_ADVANCEMENTS
            .iter()
            .filter_map(|definition| {
                definition
                    .rewards
                    .map(|rewards| (definition.id, rewards.experience))
            })
            .collect();
        assert_eq!(paid.len(), EXPECTED.len(), "vanilla rewards blocks");
        let mut expected = EXPECTED.to_vec();
        expected.sort_unstable();
        let mut paid_sorted = paid;
        paid_sorted.sort_unstable();
        assert_eq!(paid_sorted, expected, "vanilla rewards payouts");
        for (id, spec) in CORE_ADVANCEMENTS
            .iter()
            .filter_map(|definition| definition.rewards.map(|rewards| (definition.id, rewards)))
        {
            assert_eq!(advancement_reward_spec(id), Some(spec), "{id} reward");
            assert!(spec.recipes.is_empty(), "{id} unlocks no recipes in vanilla");
            assert!(spec.loot.is_empty(), "{id} rolls no loot in vanilla");
            assert!(spec.function.is_none(), "{id} runs no function in vanilla");
        }
        // No `story/*` JSON carries a `rewards` block, so a milestone pays no
        // XP and unlocks no recipes.
        for id in [
            "minecraft:story/root",
            "minecraft:story/mine_stone",
            "minecraft:story/smelt_iron",
            "minecraft:story/obtain_armor",
            "minecraft:story/lava_bucket",
            "minecraft:story/form_obsidian",
            "minecraft:story/enter_the_nether",
        ] {
            assert!(
                advancement_reward_spec(id).is_none(),
                "{id} pays nothing in vanilla"
            );
        }
        // `Advancement.performRewards` runs on the false->true completion edge
        // only: the second grant of a completed definition adds no criteria, so
        // `live_grant_advancement_rewards` cannot pay twice.
        let mut tracker = AdvancementTracker::default();
        let id = "minecraft:husbandry/balanced_diet";
        let definition = tracker.definition(id).unwrap();
        assert!(
            !tracker.criteria_complete("Alex", definition),
            "no completion edge before the first grant"
        );
        assert!(tracker.grant_only("Alex", id, 0) > 0);
        let definition = tracker.definition(id).unwrap();
        assert!(
            tracker.criteria_complete("Alex", definition),
            "the first grant takes the completion edge"
        );
        assert_eq!(
            tracker.grant_only("Alex", id, 0),
            0,
            "a regrant must not take a second edge"
        );
    }
}

// ------------------------------------------------- O(1) sleeping hopper engine
//
// Inventory and suction changes wake the hoppers that can see them.
// A settled array has no awake positions to visit.

/// Vanilla `HopperBlockEntity.setCooldown(8)`: one item per eight ticks.
const HOPPER_TRANSFER_COOLDOWN: i64 = 8;

/// Vanilla hopper inventory size.
const HOPPER_INVENTORY_SIZE: usize = 5;

/// The `facing` block-state direction a hopper pushes toward — the same 0..4
/// encoding `hopper_tick` reads out of block states 9225..=9229. A hopper
/// never points up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HopperFacing {
    Down,
    North,
    South,
    West,
    East,
}

impl HopperFacing {
    /// Unit vector from the hopper toward its push target.
    fn offset(self) -> BlockPos {
        let [down, _, north, south, west, east] = LEAF_NEIGHBORS;
        match self {
            Self::Down => down,
            Self::North => north,
            Self::South => south,
            Self::West => west,
            Self::East => east,
        }
    }
}

#[cfg(test)]
struct SleepingHopper {
    facing: HopperFacing,
    redstone_locked: bool,
    /// Vanilla `cooldownTime`: decremented every tick, attempts run at <= 0,
    /// reset to [`HOPPER_TRANSFER_COOLDOWN`] on a successful transfer.
    cooldown_ticks: i64,
    /// The hopper's own five vanilla inventory slots.
    slots: Vec<Option<Stack>>,
}

#[cfg(test)]
impl SleepingHopper {
    fn new(facing: HopperFacing) -> Self {
        Self {
            facing,
            redstone_locked: false,
            cooldown_ticks: 0,
            slots: vec![None; HOPPER_INVENTORY_SIZE],
        }
    }

    fn above(pos: DimBlockPos) -> DimBlockPos {
        (pos.0, pos.1, pos.2 + 1, pos.3)
    }

    fn target(pos: DimBlockPos, facing: HopperFacing) -> DimBlockPos {
        let (dx, dy, dz) = facing.offset();
        (pos.0, pos.1 + dx, pos.2 + dy, pos.3 + dz)
    }
}

/// Per-tick accounting proving the sleep is real: how many hoppers ran the
/// scan path, how many were skipped while asleep, and how many items moved.
/// `slot_reads` counts individual slot inspections — a fully settled array
/// reports zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(test)]
struct HopperTickStats {
    active_scanned: u64,
    sleeping_skipped: u64,
    items_transferred: u64,
    slot_reads: u64,
}

/// The scheduler. It owns a world image of the inventories it can touch —
/// hopper slots live on their [`SleepingHopper`], other block containers in
/// `containers`, and item entities waiting in suction cells in `suction` — so
/// every inventory mutation can wake its dependent hoppers here.
#[derive(Default)]
#[cfg(test)]
struct SleepingHopperEngine {
    awake: std::collections::BTreeSet<DimBlockPos>,
    hoppers: BTreeMap<DimBlockPos, SleepingHopper>,
    containers: HashMap<DimBlockPos, Vec<Option<Stack>>>,
    /// Item entities resting in each hopper's suction cell, keyed by hopper pos.
    suction: HashMap<DimBlockPos, Vec<Stack>>,
    /// Slot inspections performed inside transfer attempts — the counter the
    /// "0 slot scans while asleep" claim reads.
    slot_reads: u64,
}

#[cfg(test)]
impl SleepingHopperEngine {
    /// Place a hopper. It starts awake at cooldown 0: the world around it may
    /// already hold items, which is exactly what the first tick must look at.
    fn place_hopper(&mut self, pos: DimBlockPos, facing: HopperFacing) {
        self.hoppers.insert(pos, SleepingHopper::new(facing));
        self.awake.insert(pos);
        // The new inventory also wakes its neighbours.
        self.notify_container_changed(pos);
    }

    fn remove_hopper(&mut self, pos: DimBlockPos) -> bool {
        self.suction.remove(&pos);
        self.awake.remove(&pos);
        let removed = self.hoppers.remove(&pos).is_some();
        if removed {
            // The block changed for neighbours: a hopper above may have been
            // pushing into it, one below pulling from it.
            self.notify_container_changed(pos);
        }
        removed
    }

    /// Install or replace a non-hopper container's slot array and wake watchers.
    fn set_container(&mut self, pos: DimBlockPos, slots: Vec<Option<Stack>>) {
        self.containers.insert(pos, slots);
        self.notify_container_changed(pos);
    }

    fn remove_container(&mut self, pos: DimBlockPos) -> bool {
        let removed = self.containers.remove(&pos).is_some();
        if removed {
            self.notify_container_changed(pos);
        }
        removed
    }

    /// Write one inventory slot — container or hopper; `mutate_slots`
    /// resolves the store. This is the world's mutation point — every write
    /// wakes the hoppers that can see this inventory.
    fn set_slot(&mut self, pos: DimBlockPos, index: usize, stack: Option<Stack>) -> bool {
        self.mutate_slots(pos, |slots| {
            let Some(slot) = slots.get_mut(index) else {
                return (false, false);
            };
            *slot = stack;
            (true, true)
        })
        .unwrap_or(false)
    }

    /// Slots at `pos`, whichever store owns them: a hopper's own inventory
    /// first, then the container map (hoppers are containers to other hoppers,
    /// which is what makes a chain of hoppers work at all).
    fn slots_of(&self, pos: DimBlockPos) -> Option<&[Option<Stack>]> {
        if let Some(hopper) = self.hoppers.get(&pos) {
            Some(&hopper.slots)
        } else {
            self.containers.get(&pos).map(Vec::as_slice)
        }
    }

    /// Read one slot, counting the read — `slot_reads` is the number that
    /// must stay at zero while an array sleeps.
    fn read_slot(&mut self, pos: DimBlockPos, index: usize) -> Option<&Stack> {
        self.slot_reads += 1;
        self.slots_of(pos).and_then(|slots| slots.get(index)).and_then(Option::as_ref)
    }

    /// Inventory changes wake the hopper here, the one pulling from above,
    /// and adjacent hoppers pushing toward this position.
    fn notify_container_changed(&mut self, pos: DimBlockPos) {
        let (dim, x, y, z) = pos;
        let neighbors = LEAF_NEIGHBORS.into_iter().map(|(dx, dy, dz)| (dim, x + dx, y + dy, z + dz));
        for candidate in std::iter::once(pos).chain(neighbors) {
            if let Some(hopper) = self.hoppers.get(&candidate) {
                if candidate == pos
                    || SleepingHopper::above(candidate) == pos
                    || SleepingHopper::target(candidate, hopper.facing) == pos
                {
                    self.awake.insert(candidate);
                }
            }
        }
    }

    /// An item entity entering the suction cell wakes its hopper.
    fn notify_item_entered_cell(&mut self, hopper_pos: DimBlockPos, stack: Stack) {
        self.suction.entry(hopper_pos).or_default().push(stack);
        if self.hoppers.contains_key(&hopper_pos) {
            self.awake.insert(hopper_pos);
        }
    }

    /// Unlocking wakes the hopper. Powered hoppers still count down.
    fn set_redstone_locked(&mut self, pos: DimBlockPos, locked: bool) {
        if let Some(hopper) = self.hoppers.get_mut(&pos) {
            hopper.redstone_locked = locked;
            if !locked {
                self.awake.insert(pos);
            }
        }
    }

    /// One item of `stack` into `slots`: merge onto a same-item partial first
    /// (vanilla `addItem` order), else the first empty slot.
    fn insert_one(slots: &mut [Option<Stack>], item: i64, comps: &Comps, max: u8) -> bool {
        if let Some(slot) = slots.iter_mut().find(|slot| {
            matches!(slot, Some((it, count, c)) if *it == item && *c == *comps && *count < max)
        }) {
            if let Some(stack) = slot {
                stack.1 += 1;
            }
            return true;
        }
        if let Some(slot) = slots.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((item, 1, comps.clone()));
            return true;
        }
        false
    }

    /// Resolve the same inventory as `slots_of` and wake watchers after a write.
    fn mutate_slots<R>(
        &mut self,
        pos: DimBlockPos,
        f: impl FnOnce(&mut Vec<Option<Stack>>) -> (R, bool),
    ) -> Option<R> {
        let slots = match self.hoppers.get_mut(&pos) {
            Some(hopper) => &mut hopper.slots,
            None => self.containers.get_mut(&pos)?,
        };
        let (out, changed) = f(slots);
        if changed {
            self.notify_container_changed(pos);
        }
        Some(out)
    }

    fn insert_at(&mut self, pos: DimBlockPos, item: i64, comps: &Comps, max: u8) -> bool {
        self.mutate_slots(pos, |slots| {
            let inserted = Self::insert_one(slots, item, comps, max);
            (inserted, inserted)
        })
        .unwrap_or(false)
    }

    /// Remove one item from slot `index` at `pos` — a prior read found it
    /// non-empty, so the decrement always lands.
    fn take_one(&mut self, pos: DimBlockPos, index: usize) {
        self.mutate_slots(pos, |slots| {
            if let Some(stack) = slots.get_mut(index).and_then(Option::as_mut) {
                stack.1 -= 1;
                if stack.1 == 0 {
                    slots[index] = None;
                }
            }
            ((), true)
        });
    }

    /// Push: the first non-empty own slot loses one item into the facing
    /// container. Vanilla `ejectItems` — runs before any pull.
    fn attempt_push(&mut self, pos: DimBlockPos, target: DimBlockPos) -> bool {
        if self.slots_of(target).is_none() {
            return false;
        }
        let own_len = self.hoppers.get(&pos).map(|h| h.slots.len()).unwrap_or(0);
        for index in 0..own_len {
            let Some((item, _, comps)) = self.read_slot(pos, index).cloned() else {
                continue;
            };
            let max = item_stack_max(item, &comps).clamp(1, 255) as u8;
            if self.insert_at(target, item, &comps, max) {
                self.take_one(pos, index);
                return true;
            }
        }
        false
    }

    /// Pull: one item from the first extractable slot of the container above
    /// into the hopper's own inventory. Vanilla `suckInItems`' container half:
    /// source slots are tried in order until one can be placed.
    fn attempt_pull(&mut self, pos: DimBlockPos, above: DimBlockPos) -> bool {
        let Some(above_len) = self.slots_of(above).map(<[_]>::len) else {
            return false;
        };
        let own_len = self.hoppers.get(&pos).map(|h| h.slots.len()).unwrap_or(0);
        for index in 0..above_len {
            let Some((item, _, comps)) = self.read_slot(above, index).cloned() else {
                continue;
            };
            let max = item_stack_max(item, &comps).clamp(1, 255) as u8;
            let mut room = false;
            for own_index in 0..own_len {
                match self.read_slot(pos, own_index) {
                    None => {
                        room = true;
                        break;
                    }
                    Some((it, count, c)) if *it == item && *c == comps && *count < max => {
                        room = true;
                        break;
                    }
                    _ => {}
                }
            }
            if !room {
                continue;
            }
            // Room was just verified, so the insert cannot fail — take first,
            // then place, and a bug that breaks that pairing debug-asserts.
            self.take_one(above, index);
            let inserted = self.insert_at(pos, item, &comps, max);
            debug_assert!(inserted, "pull destination lost room between probe and insert");
            return true;
        }
        false
    }

    /// Suck: pending item entities in the cell are inserted into the hopper's
    /// inventory, as much of the stack as fits, like vanilla
    /// `addItem(Hopper, ItemEntity)` — entities are tried in order until one
    /// fits, one entity per activation.
    fn attempt_suck(&mut self, pos: DimBlockPos) -> u64 {
        let pending = self.suction.get(&pos).map(|items| items.len()).unwrap_or(0);
        for index in 0..pending {
            let Some((item, mut count, comps)) = self
                .suction
                .get(&pos)
                .and_then(|items| items.get(index))
                .cloned()
            else {
                continue;
            };
            let max = item_stack_max(item, &comps).clamp(1, 255) as u8;
            let moved = self
                .mutate_slots(pos, |slots| {
                    let mut moved = 0u64;
                    while count > 0 && Self::insert_one(slots, item, &comps, max) {
                        count -= 1;
                        moved += 1;
                    }
                    (moved, moved > 0)
                })
                .unwrap_or(0);
            if moved == 0 {
                continue;
            }
            let items = self.suction.get_mut(&pos).unwrap();
            if count == 0 {
                items.remove(index);
            } else {
                items[index].1 = count;
            }
            if items.is_empty() {
                self.suction.remove(&pos);
            }
            return moved;
        }
        0
    }

    /// Vanilla `tryMoveItems`: `ejectItems | supplier` is an *eager* OR — a
    /// hopper with a buffered item and a non-empty source does both in one
    /// activation (the push first). The supplier half is `suckInItems`: pull
    /// from the container above, else item entities in the cell.
    fn attempt_transfers(&mut self, pos: DimBlockPos, facing: HopperFacing) -> u64 {
        let target = SleepingHopper::target(pos, facing);
        let above = SleepingHopper::above(pos);
        let mut moved = u64::from(self.attempt_push(pos, target));
        if self.attempt_pull(pos, above) {
            moved += 1;
        } else {
            moved += self.attempt_suck(pos);
        }
        moved
    }

    /// Advance awake hoppers in block-position order. A transfer can wake a
    /// later position for this tick, or an earlier one for the next tick.
    fn tick(&mut self) -> HopperTickStats {
        use std::ops::Bound::{Excluded, Unbounded};

        let mut stats = HopperTickStats {
            sleeping_skipped: self.hoppers.len() as u64,
            ..HopperTickStats::default()
        };
        self.slot_reads = 0;
        let mut lower = Unbounded;
        while let Some(pos) = self.awake.range((lower, Unbounded)).next().copied() {
            lower = Excluded(pos);
            stats.sleeping_skipped -= 1;
            let hopper = self.hoppers.get_mut(&pos).expect("awake hopper must exist");
            hopper.cooldown_ticks -= 1;
            if hopper.redstone_locked || hopper.cooldown_ticks > 0 {
                continue;
            }
            let facing = hopper.facing;
            stats.active_scanned += 1;
            let moved = self.attempt_transfers(pos, facing);
            if moved > 0 {
                stats.items_transferred += moved;
                self.hoppers.get_mut(&pos).unwrap().cooldown_ticks = HOPPER_TRANSFER_COOLDOWN;
            } else {
                self.awake.remove(&pos);
            }
        }
        stats.slot_reads = self.slot_reads;
        stats
    }
}

#[cfg(test)]
mod perf1_sleeping_hopper_tests {
    use super::*;

    const DIM: DimId = DimId::Overworld;
    const IRON: i64 = 811; // minecraft:iron_ingot in the item table

    fn stack(count: u8) -> Stack {
        (IRON, count, Vec::new())
    }

    fn pos(x: i32, y: i32, z: i32) -> DimBlockPos {
        (DIM, x, y, z)
    }

    /// A classic sorting-system row: `n` hoppers at y=64, each fed by an input
    /// chest directly above and pushing Down into its own output chest below.
    /// No hopper feeds another hopper, so wakes are attributable one-to-one.
    fn sorting_array(n: i32) -> SleepingHopperEngine {
        let mut engine = SleepingHopperEngine::default();
        for x in 0..n {
            engine.place_hopper(pos(x, 64, 0), HopperFacing::Down);
            engine.set_container(pos(x, 65, 0), vec![None; 27]);
            engine.set_container(pos(x, 63, 0), vec![None; 27]);
        }
        engine
    }

    fn settle(engine: &mut SleepingHopperEngine, ticks: usize) {
        for _ in 0..ticks {
            engine.tick();
        }
    }

    fn container_item_count(engine: &SleepingHopperEngine, at: DimBlockPos) -> u64 {
        engine
            .slots_of(at)
            .map(|slots| {
                slots
                    .iter()
                    .flatten()
                    .map(|(_, count, _)| u64::from(*count))
                    .sum()
            })
            .unwrap_or(0)
    }

    #[test]
    fn perf1_idle_1000_hopper_sorting_array_sleeps_with_zero_slot_reads() {
        let mut engine = sorting_array(1000);
        settle(&mut engine, 3);

        let stats = engine.tick();
        assert_eq!(
            stats.active_scanned, 0,
            "a settled array must run no scans at all"
        );
        assert_eq!(stats.sleeping_skipped, 1000);
        assert_eq!(stats.items_transferred, 0);
        assert_eq!(stats.slot_reads, 0, "sleeping means literally 0 slot scans");

        // Stays settled: one hundred more ticks, still zero work.
        for _ in 0..100 {
            let stats = engine.tick();
            assert_eq!(stats.active_scanned, 0);
            assert_eq!(stats.sleeping_skipped, 1000);
            assert_eq!(stats.slot_reads, 0);
        }
    }

    #[test]
    fn perf1_hopper_wake_during_tick_preserves_position_order() {
        for (facing, step, moves_on_push_tick) in
            [(HopperFacing::East, 1, 2), (HopperFacing::West, -1, 1)]
        {
            let mut engine = SleepingHopperEngine::default();
            let (source, next, output) = (pos(0, 64, 0), pos(step, 64, 0), pos(2 * step, 64, 0));
            engine.place_hopper(source, facing);
            engine.place_hopper(next, facing);
            engine.set_container(output, vec![None]);
            assert_eq!(engine.tick().active_scanned, 2);
            assert_eq!(engine.tick().sleeping_skipped, 2);

            assert!(engine.set_slot(source, 0, Some(stack(1))));
            assert_eq!(engine.tick().items_transferred, moves_on_push_tick);
            assert_eq!(container_item_count(&engine, output), moves_on_push_tick - 1);
            assert_eq!(engine.tick().items_transferred, 2 - moves_on_push_tick);
            assert_eq!(container_item_count(&engine, output), 1);
        }
    }

    #[test]
    fn perf1_chest_insert_wakes_only_the_adjacent_hopper() {
        let mut engine = sorting_array(1000);
        settle(&mut engine, 3);
        assert_eq!(engine.tick().sleeping_skipped, 1000);

        // One item lands in input chest #42.
        assert!(engine.set_slot(pos(42, 65, 0), 0, Some(stack(3))));
        let stats = engine.tick();
        assert_eq!(
            stats.active_scanned, 1,
            "only hopper #42 may wake — the other 999 stay asleep"
        );
        assert_eq!(stats.sleeping_skipped, 999);
        assert_eq!(stats.items_transferred, 1, "the wake tick pulls one item");

        // The pull went chest -> hopper inventory.
        assert_eq!(container_item_count(&engine, pos(42, 65, 0)), 2);
        assert_eq!(container_item_count(&engine, pos(42, 64, 0)), 1);
        assert_eq!(container_item_count(&engine, pos(42, 63, 0)), 0);

        // Vanilla moves at the exact 8-tick cadence, and each activation does
        // the *eager* push+pull pair once the buffer is primed: t8 pushes the
        // pulled item down AND pulls item two (2 items), t16 the same (2),
        // t24 pushes the last item (1).
        for _ in 0..7 {
            assert_eq!(engine.tick().items_transferred, 0, "cooldown must hold");
        }
        assert_eq!(engine.tick().items_transferred, 2);
        assert_eq!(container_item_count(&engine, pos(42, 63, 0)), 1);
        assert_eq!(container_item_count(&engine, pos(42, 64, 0)), 1);
        for _ in 0..7 {
            assert_eq!(engine.tick().items_transferred, 0);
        }
        assert_eq!(engine.tick().items_transferred, 2);
        for _ in 0..7 {
            assert_eq!(engine.tick().items_transferred, 0);
        }
        assert_eq!(engine.tick().items_transferred, 1);
        assert_eq!(container_item_count(&engine, pos(42, 65, 0)), 0);
        assert_eq!(container_item_count(&engine, pos(42, 63, 0)), 3);
        assert_eq!(container_item_count(&engine, pos(42, 64, 0)), 0);

        // Drained: the last push put hopper 42 on cooldown — after those 8
        // ticks its empty-handed scan fails and the whole array re-sleeps.
        settle(&mut engine, 12);
        let stats = engine.tick();
        assert_eq!(stats.active_scanned, 0);
        assert_eq!(stats.sleeping_skipped, 1000);
        assert_eq!(stats.slot_reads, 0);
    }

    #[test]
    fn perf1_hopper_chain_matches_vanilla_8_tick_order_exactly() {
        // chest -> hopper -> chest: three items must move one per activation,
        // push first then pull, at the vanilla 8-tick cooldown.
        let mut engine = SleepingHopperEngine::default();
        let chest = pos(0, 66, 0);
        let hopper = pos(0, 65, 0);
        let output = pos(0, 64, 0);
        engine.place_hopper(hopper, HopperFacing::Down);
        engine.set_container(chest, vec![Some(stack(3)), None]);
        engine.set_container(output, vec![None; 27]);

        // Push order: seed the hopper's own slot — vanilla ejects that first
        // even with a full source above it.
        engine
            .hoppers
            .get_mut(&hopper)
            .unwrap()
            .slots[0] = Some(stack(1));

        let mut pull_ticks = Vec::new();
        let mut push_ticks = Vec::new();
        for tick in 0..40 {
            let before_above = container_item_count(&engine, chest);
            let before_out = container_item_count(&engine, output);
            engine.tick();
            if container_item_count(&engine, chest) < before_above {
                pull_ticks.push(tick);
            }
            if container_item_count(&engine, output) > before_out {
                push_ticks.push(tick);
            }
        }
        // Activation ticks: t0 pushes the seeded own item AND pulls item one
        // (the eager pair); t8 pushes item one and pulls item two; t16 pushes
        // two and pulls three; t24 pushes three and the chest is drained.
        assert_eq!(pull_ticks, vec![0, 8, 16], "pull cadence");
        assert_eq!(push_ticks, vec![0, 8, 16, 24], "push cadence");
        assert_eq!(container_item_count(&engine, chest), 0);
        assert_eq!(container_item_count(&engine, output), 4);
        assert_eq!(container_item_count(&engine, hopper), 0);
    }

    #[test]
    fn perf1_redstone_locked_hopper_holds_items_and_unlock_resumes() {
        let mut engine = SleepingHopperEngine::default();
        let chest = pos(0, 66, 0);
        let hopper = pos(0, 65, 0);
        let output = pos(0, 64, 0);
        engine.place_hopper(hopper, HopperFacing::Down);
        engine.set_container(chest, vec![Some(stack(2)), None]);
        engine.set_container(output, vec![None; 27]);

        engine.set_redstone_locked(hopper, true);
        for _ in 0..20 {
            let stats = engine.tick();
            assert_eq!(stats.items_transferred, 0, "a powered hopper holds items");
        }
        assert_eq!(container_item_count(&engine, chest), 2);

        engine.set_redstone_locked(hopper, false);
        let stats = engine.tick();
        assert_eq!(stats.items_transferred, 1, "unlock resumes on the next tick");
    }

    #[test]
    fn perf1_dropped_item_in_suction_cell_wakes_sleeping_hopper() {
        let mut engine = SleepingHopperEngine::default();
        let hopper = pos(0, 65, 0);
        let output = pos(0, 64, 0);
        engine.place_hopper(hopper, HopperFacing::Down);
        engine.set_container(output, vec![None; 27]);
        settle(&mut engine, 2);
        assert_eq!(engine.tick().sleeping_skipped, 1);
        assert!(!engine.awake.contains(&hopper));

        // A drop lands on the hopper: only that hopper wakes, and the entity
        // is sucked into its inventory on the wake tick.
        engine.notify_item_entered_cell(hopper, stack(5));
        assert!(engine.awake.contains(&hopper));
        let stats = engine.tick();
        assert_eq!(stats.items_transferred, 5, "the whole entity stack is sucked");
        assert_eq!(container_item_count(&engine, hopper), 5);

        // It flows out on the normal 8-tick cadence.
        for _ in 0..7 {
            assert_eq!(engine.tick().items_transferred, 0);
        }
        assert_eq!(engine.tick().items_transferred, 1);
    }

    #[test]
    fn perf1_sleeping_hopper_wakes_when_a_watched_container_is_removed() {
        let mut engine = sorting_array(4);
        settle(&mut engine, 2);
        assert_eq!(engine.tick().sleeping_skipped, 4);

        // Breaking the input chest above hopper 1 must wake it — vanilla would
        // re-scan and find the source gone.
        assert!(engine.remove_container(pos(1, 65, 0)));
        let stats = engine.tick();
        assert_eq!(stats.active_scanned, 1, "only hopper 1 re-scans");
        assert_eq!(stats.items_transferred, 0);
        // ... and having found nothing, it goes back to sleep.
        assert_eq!(engine.tick().sleeping_skipped, 4);
    }
}

#[cfg(test)]
mod perf1_sleeping_hopper_facing_tests {
    use super::*;

    const DIM: DimId = DimId::Overworld;
    const IRON: i64 = 811;

    fn pos(x: i32, y: i32, z: i32) -> DimBlockPos {
        (DIM, x, y, z)
    }

    #[test]
    fn perf1_every_facing_pushes_to_its_vanilla_target() {
        // One hopper per facing, each seeded with one item and a chest on the
        // matching side — the offset table is the wire facing order.
        let mut engine = SleepingHopperEngine::default();
        let cases = [
            (HopperFacing::Down, (0, -1, 0)),
            (HopperFacing::North, (0, 0, -1)),
            (HopperFacing::South, (0, 0, 1)),
            (HopperFacing::West, (-1, 0, 0)),
            (HopperFacing::East, (1, 0, 0)),
        ];
        for (i, (facing, (dx, dy, dz))) in cases.iter().enumerate() {
            let at = pos(i as i32 * 4, 64, 0);
            engine.place_hopper(at, *facing);
            let target = pos(at.1 + dx, at.2 + dy, at.3 + dz);
            engine.set_container(target, vec![None; 27]);
            engine.hoppers.get_mut(&at).unwrap().slots[0] = Some((IRON, 1, Vec::new()));
            engine.notify_container_changed(at);
        }
        engine.tick();
        for (i, (_, (dx, dy, dz))) in cases.iter().enumerate() {
            let at = pos(i as i32 * 4, 64, 0);
            let target = pos(at.1 + dx, at.2 + dy, at.3 + dz);
            let moved: u64 = engine
                .slots_of(target)
                .unwrap()
                .iter()
                .flatten()
                .map(|(_, c, _)| u64::from(*c))
                .sum();
            assert_eq!(moved, 1, "hopper at {at:?} pushed the wrong way");
        }
    }

    #[test]
    fn perf1_removing_a_hopper_wakes_the_hopper_pulling_from_it() {
        // Hopper B pulls from hopper A above it; A is then broken. Vanilla B
        // re-scans and finds the source gone — sleeping B must do the same.
        let mut engine = SleepingHopperEngine::default();
        let a = pos(0, 66, 0);
        let b = pos(0, 65, 0);
        let out = pos(0, 64, 0);
        engine.place_hopper(a, HopperFacing::Down);
        engine.place_hopper(b, HopperFacing::Down);
        engine.set_container(out, vec![None; 27]);
        // A pushes nowhere (no container below it other than B's inventory —
        // which it will fill): let the pair settle into sleep with A empty.
        for _ in 0..3 {
            engine.tick();
        }
        assert_eq!(engine.tick().sleeping_skipped, 2);

        assert!(engine.remove_hopper(a));
        let stats = engine.tick();
        assert_eq!(stats.active_scanned, 1, "only B re-scans when A vanishes");
        assert_eq!(engine.tick().sleeping_skipped, 1, "B settles again");
        assert!(!engine.remove_hopper(a), "second removal is a no-op");
    }
}

// ============================================================================
// VANILLA-BLOCKS lane — native mechanisms recovered from Minecraft 1.21.1:
// note blocks, cauldrons, composters, respawn anchors, lodestone compasses,
// and the sponge 65-block BFS water absorption.
// ============================================================================

/// Vanilla `NoteBlockInstrument` (1.21.1 `dud`), in the pinned `instrument`
/// state-property order: the 16 tunable instruments, six mob heads, then
/// `custom_head` for player heads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteBlockInstrument {
    Harp,
    Basedrum,
    Snare,
    Hat,
    Bass,
    Flute,
    Bell,
    Guitar,
    Chime,
    Xylophone,
    IronXylophone,
    CowBell,
    Didgeridoo,
    Bit,
    Banjo,
    Pling,
    Zombie,
    Skeleton,
    Creeper,
    Dragon,
    WitherSkeleton,
    Piglin,
    CustomHead,
}

impl NoteBlockInstrument {
    /// `note_block[instrument=...]` state value.
    pub(crate) fn state_name(self) -> &'static str {
        match self {
            NoteBlockInstrument::Harp => "harp",
            NoteBlockInstrument::Basedrum => "basedrum",
            NoteBlockInstrument::Snare => "snare",
            NoteBlockInstrument::Hat => "hat",
            NoteBlockInstrument::Bass => "bass",
            NoteBlockInstrument::Flute => "flute",
            NoteBlockInstrument::Bell => "bell",
            NoteBlockInstrument::Guitar => "guitar",
            NoteBlockInstrument::Chime => "chime",
            NoteBlockInstrument::Xylophone => "xylophone",
            NoteBlockInstrument::IronXylophone => "iron_xylophone",
            NoteBlockInstrument::CowBell => "cow_bell",
            NoteBlockInstrument::Didgeridoo => "didgeridoo",
            NoteBlockInstrument::Bit => "bit",
            NoteBlockInstrument::Banjo => "banjo",
            NoteBlockInstrument::Pling => "pling",
            NoteBlockInstrument::Zombie => "zombie",
            NoteBlockInstrument::Skeleton => "skeleton",
            NoteBlockInstrument::Creeper => "creeper",
            NoteBlockInstrument::Dragon => "dragon",
            NoteBlockInstrument::WitherSkeleton => "wither_skeleton",
            NoteBlockInstrument::Piglin => "piglin",
            NoteBlockInstrument::CustomHead => "custom_head",
        }
    }

    /// Every instrument, in vanilla's declaration order. The enum's own members: the
    /// per-block membership lives in `assets/block_behaviour_facts_1211.json`, this is
    /// only the name <-> variant codec `state_name` is the other half of.
    const ALL: [NoteBlockInstrument; 23] = [
        NoteBlockInstrument::Harp,
        NoteBlockInstrument::Basedrum,
        NoteBlockInstrument::Snare,
        NoteBlockInstrument::Hat,
        NoteBlockInstrument::Bass,
        NoteBlockInstrument::Flute,
        NoteBlockInstrument::Bell,
        NoteBlockInstrument::Guitar,
        NoteBlockInstrument::Chime,
        NoteBlockInstrument::Xylophone,
        NoteBlockInstrument::IronXylophone,
        NoteBlockInstrument::CowBell,
        NoteBlockInstrument::Didgeridoo,
        NoteBlockInstrument::Bit,
        NoteBlockInstrument::Banjo,
        NoteBlockInstrument::Pling,
        NoteBlockInstrument::Zombie,
        NoteBlockInstrument::Skeleton,
        NoteBlockInstrument::Creeper,
        NoteBlockInstrument::Dragon,
        NoteBlockInstrument::WitherSkeleton,
        NoteBlockInstrument::Piglin,
        NoteBlockInstrument::CustomHead,
    ];

    /// The inverse of [`Self::state_name`], matching vanilla's serialized enum names.
    pub(crate) fn from_state_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|instrument| instrument.state_name() == name)
    }

    /// `NoteBlockInstrument.worksAboveNoteBlock()`: head instruments play the
    /// skull's ambient sound from the mob head sitting on the note block; the
    /// note block itself does not play a pitched note for them.
    pub(crate) fn works_above_note_block(self) -> bool {
        matches!(
            self,
            NoteBlockInstrument::Zombie
                | NoteBlockInstrument::Skeleton
                | NoteBlockInstrument::Creeper
                | NoteBlockInstrument::Dragon
                | NoteBlockInstrument::WitherSkeleton
                | NoteBlockInstrument::Piglin
                | NoteBlockInstrument::CustomHead
        )
    }

    /// `NoteBlockInstrument.isTunable()`: the sixteen player-tunable
    /// instruments — exactly the non-head instruments.
    #[cfg(test)]
    pub(crate) fn is_tunable(self) -> bool {
        !self.works_above_note_block()
    }
}

/// Vanilla `BlockState.instrument()` for 1.21.1: the per-block `instrument` field
/// `BlockBehaviour.Properties.instrument(...)` bakes into `Blocks`.
///
/// The value is `assets/block_behaviour_facts_1211.json`'s `instrument` column, read from
/// `BlockStateBase.instrument()` on the pinned jar. The 612 blocks that set one and the
/// HARP default are the jar's registrations, not a list beside them; wall heads never
/// register an instrument, so they resolve to HARP the same way.
pub(crate) fn note_block_instrument_from_below(block_name: &str) -> NoteBlockInstrument {
    block_behaviour_facts()
        .and_then(|facts| facts.block(vanilla_id_path(block_name)))
        .and_then(|fact| NoteBlockInstrument::from_state_name(fact.instrument))
        .unwrap_or(NoteBlockInstrument::Harp)
}

/// Vanilla `NoteBlock.updateNoteBlockState` (`dlh.b`): a mob head directly
/// above supplies the instrument; otherwise the block directly below does,
/// falling back to HARP when that block is itself a head.
pub(crate) fn note_block_update_instrument(
    above_block: &str,
    below_block: &str,
) -> NoteBlockInstrument {
    let above = note_block_instrument_from_below(above_block);
    if above.works_above_note_block() {
        return above;
    }
    let below = note_block_instrument_from_below(below_block);
    if below.works_above_note_block() {
        NoteBlockInstrument::Harp
    } else {
        below
    }
}

/// Vanilla `NoteBlock.getPitchFromNote` (`dlh`): `2^((note - 12) / 12)` for
/// note values 0..=24, i.e. F#1 through F#3.
pub(crate) fn note_block_pitch(note: u8) -> f32 {
    2.0_f32.powf((note as f32 - 12.0) / 12.0)
}

/// Right-click tuning: `useWithoutItem` cycles `(note + 1) % 25` and resets
/// `powered`; returns the new note and its pitch.
pub(crate) fn note_block_tune(note: u8) -> (u8, f32) {
    let next = (note + 1) % 25;
    (next, note_block_pitch(next))
}

/// Vanilla `playNote`/`triggerEvent` gate: the block event fires when the
/// block above is air; with a head instrument it targets the head above and
/// plays the skull's ambient sound instead.
pub(crate) fn note_block_trigger(instrument: NoteBlockInstrument, above_is_air: bool) -> bool {
    above_is_air || instrument.works_above_note_block()
}

/// Vanilla `neighborUpdate`: persist the new `powered` flag and fire only on
/// the rising edge (unpowered -> powered). Returns `(new_powered, trigger)`.
pub(crate) fn note_block_neighbor_update(powered: bool, has_signal: bool) -> (bool, bool) {
    (has_signal, has_signal && !powered)
}

/// Resolve the effective instrument for the note block at `pos`, mirroring
/// `updateNoteBlockState`: mob head above wins, else the block below.
pub(crate) fn note_block_instrument_at_dim(
    dim: DimId,
    pos: BlockPos,
) -> Option<NoteBlockInstrument> {
    let reg = breg()?;
    let above = reg.name_of(block_at_dim(dim, pos.0, pos.1 + 1, pos.2));
    let below = reg.name_of(block_at_dim(dim, pos.0, pos.1 - 1, pos.2));
    Some(note_block_update_instrument(above, below))
}

/// Recompute and persist the `instrument` property of the note block at `pos`
/// and queue the visible update — the vanilla `updateNoteBlockState` effect.
pub(crate) fn note_block_refresh_instrument_dim(
    dim: DimId,
    pos: BlockPos,
) -> Option<NoteBlockInstrument> {
    let reg = breg()?;
    let st = block_at_dim(dim, pos.0, pos.1, pos.2);
    if reg.name_of(st) != "minecraft:note_block" {
        return None;
    }
    let inst = note_block_instrument_at_dim(dim, pos)?;
    let new_st = reg.with_prop(st, "instrument", inst.state_name());
    // Vanilla `updateNoteBlockState` only writes when the recomputed state
    // differs; an unchanged instrument must not rebroadcast a block update.
    if new_st != st {
        set_and_note_world_block(dim, pos, new_st);
    }
    Some(inst)
}

/// Right-click (`useWithoutItem`) a note block: cycle `note`, clear `powered`,
/// refresh `instrument`, then play iff the gate passes. Returns
/// `(instrument, new_note, pitch, played)`; None when `pos` is not a note block.
pub(crate) fn note_block_use_dim(
    dim: DimId,
    pos: BlockPos,
) -> Option<(NoteBlockInstrument, u8, f32, bool)> {
    let reg = breg()?;
    let st = block_at_dim(dim, pos.0, pos.1, pos.2);
    if reg.name_of(st) != "minecraft:note_block" {
        return None;
    }
    let note: u8 = reg.get_prop(st, "note")?.parse().ok()?;
    let (next, pitch) = note_block_tune(note);
    let inst = note_block_instrument_at_dim(dim, pos)?;
    let new_st = reg.with_prop(
        reg.with_prop(reg.with_prop(st, "note", &next.to_string()), "instrument", inst.state_name()),
        "powered",
        "false",
    );
    set_and_note_world_block(dim, pos, new_st);
    let above_is_air = reg.is_air(block_at_dim(dim, pos.0, pos.1 + 1, pos.2));
    let played = note_block_trigger(inst, above_is_air);
    Some((inst, next, pitch, played))
}

/// Redstone handling for `neighborUpdate`: flip `powered` to `has_signal`,
/// refresh the instrument, and report whether the block event fired (rising
/// edge plus the `playNote` gate). Returns `(new_powered, played)`.
pub(crate) fn note_block_power_dim(
    dim: DimId,
    pos: BlockPos,
    has_signal: bool,
) -> Option<(bool, bool)> {
    let reg = breg()?;
    let st = block_at_dim(dim, pos.0, pos.1, pos.2);
    if reg.name_of(st) != "minecraft:note_block" {
        return None;
    }
    let powered = reg.get_prop(st, "powered").as_deref() == Some("true");
    let (next_powered, rising) = note_block_neighbor_update(powered, has_signal);
    if next_powered == powered {
        return Some((powered, false));
    }
    let inst = note_block_instrument_at_dim(dim, pos)?;
    let new_st = reg.with_prop(st, "powered", if next_powered { "true" } else { "false" });
    set_and_note_world_block(dim, pos, new_st);
    let above_is_air = reg.is_air(block_at_dim(dim, pos.0, pos.1 + 1, pos.2));
    let played = rising && note_block_trigger(inst, above_is_air);
    Some((next_powered, played))
}

/// `NoteBlock.playNote`'s world effect at `pos`: refresh the instrument from
/// the block below, apply the vanilla `above is air || custom_head` gate,
/// fire the `level.blockEvent(pos, this, 0, 0)` packet the client turns into
/// the note sound, and refresh every allay inside the 48-block hearing
/// radius. Both trigger paths — the redstone pass's rising edge and the
/// wind-charge burst — run through this one effect so the audible half
/// stays identical.
///
/// Returns `true` when a note actually played.
pub(crate) fn note_block_play_effect_dim(dim: DimId, pos: BlockPos) -> bool {
    let Some(reg) = breg() else { return false };
    if reg.name_of(block_at_dim(dim, pos.0, pos.1, pos.2)) != "minecraft:note_block" {
        return false;
    }
    let Some(instrument) = note_block_refresh_instrument_dim(dim, pos) else {
        return false;
    };
    let above_is_air = reg.is_air(block_at_dim(dim, pos.0, pos.1 + 1, pos.2));
    if !note_block_trigger(instrument, above_is_air) {
        return false;
    }
    // `NoteBlock.playNote` fires `level.blockEvent(pos, this, 0, 0)` — the
    // client derives instrument, note and pitch (`2^((note-12)/12)`) from the
    // synced blockstate, including the custom-head `note_block_sound`
    // override; the server never sends a sound packet for a note block.
    broadcast_block_event_dim(&client_snapshot(), dim, pos, 0, 0);
    let tick = TICK.load(Ordering::Relaxed);
    for mob in lk(mobs()).iter() {
        if Some(mob.etype) != name_to_etype("allay") {
            continue;
        }
        let (mx, my, mz, ..) = *lk(&mob.pos);
        let near = (mx - f64::from(pos.0)).powi(2)
            + (my - f64::from(pos.1)).powi(2)
            + (mz - f64::from(pos.2)).powi(2)
            <= 48.0_f64.powi(2);
        if mob.dim == dim && near {
            live_allay_note(mob.eid, pos, tick);
        }
    }
    true
}

/// Vanilla cauldron contents (1.21.1 `dgt`/`dkh`/`dkg`): plain cauldron, and
/// the layered water / powder-snow cauldrons at level 1..=3, plus full lava.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CauldronState {
    Empty,
    Water(u8),
    Lava,
    PowderSnow(u8),
}

impl CauldronState {
    pub(crate) fn block_name(self) -> &'static str {
        match self {
            CauldronState::Empty => "minecraft:cauldron",
            CauldronState::Water(_) => "minecraft:water_cauldron",
            CauldronState::Lava => "minecraft:lava_cauldron",
            CauldronState::PowderSnow(_) => "minecraft:powder_snow_cauldron",
        }
    }

    /// `LayeredCauldronBlock.LEVEL` value (None for non-layered contents).
    pub(crate) fn level(self) -> Option<u8> {
        match self {
            CauldronState::Water(l) | CauldronState::PowderSnow(l) => Some(l),
            _ => None,
        }
    }

    /// `AbstractCauldronBlock.getAnalogOutputSignal`: layered cauldrons emit
    /// their level; lava emits 3; an empty cauldron emits 0.
    pub(crate) fn comparator_signal(self) -> u8 {
        match self {
            CauldronState::Empty => 0,
            CauldronState::Water(l) | CauldronState::PowderSnow(l) => l,
            CauldronState::Lava => 3,
        }
    }

    /// Registry block state for this content.
    pub(crate) fn to_state(self, reg: &crate::block_registry::BReg) -> Option<u32> {
        let st = reg.state_of(self.block_name(), None);
        if reg.is_air(st) && self.block_name() != "minecraft:air" && reg.name_of(st) == "minecraft:air" {
            return None;
        }
        Some(match self.level() {
            Some(l) => reg.with_prop(st, "level", &l.to_string()),
            None => st,
        })
    }
}

/// Read the cauldron content from a registry block state; None for non-cauldrons.
pub(crate) fn cauldron_state_of(reg: &crate::block_registry::BReg, st: u32) -> Option<CauldronState> {
    let level = |name: &str| {
        reg.get_prop(st, "level")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|l| (1..=3).contains(l))
            .unwrap_or(if name == "minecraft:lava_cauldron" { 3 } else { 1 })
    };
    match reg.name_of(st) {
        "minecraft:cauldron" => Some(CauldronState::Empty),
        "minecraft:water_cauldron" => Some(CauldronState::Water(level("minecraft:water_cauldron"))),
        "minecraft:lava_cauldron" => Some(CauldronState::Lava),
        "minecraft:powder_snow_cauldron" => {
            Some(CauldronState::PowderSnow(level("minecraft:powder_snow_cauldron")))
        }
        _ => None,
    }
}

/// The result of a `CauldronInteraction`: the cauldron's next content plus the
/// item the player's stack becomes (`returns`, e.g. an emptied bucket or a
/// filled bottle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CauldronOutcome {
    pub new_state: CauldronState,
    pub returns: Option<String>,
}

/// Vanilla `CauldronInteraction` map (1.21.1 `kj`): the bucket fills apply on
/// every content map; empties apply only to their own content at the right
/// level; bottle/potion fills and the dye wash families live on the water map.
/// Returns None when the interaction is a PASS (state untouched).
///
/// The wash families need facts this name-only entry point cannot see, so it
/// assumes the decorated case (one banner pattern layer, a dyed stack) to keep
/// the historical behaviour of callers that only hold an item id. Callers that
/// hold the real stack should use [`cauldron_use_stack`].
#[cfg(test)]
pub(crate) fn cauldron_use(state: CauldronState, item_name: &str) -> Option<CauldronOutcome> {
    cauldron_use_stack(state, item_name, 1, true)
}

/// `#minecraft:dyeable`: the only item family the water map's dye wash accepts.
fn cauldron_item_is_dyeable(item: &str) -> bool {
    matches!(
        item,
        "leather_helmet"
            | "leather_chestplate"
            | "leather_leggings"
            | "leather_boots"
            | "leather_horse_armor"
            | "wolf_armor"
    )
}

/// Vanilla `CauldronInteraction` with the component facts the wash families
/// read: `pattern_layers` is the banner's `banner_patterns` layer count and
/// `has_dyed_color` is the presence of the `dyed_color` component.
pub(crate) fn cauldron_use_stack(
    state: CauldronState,
    item_name: &str,
    pattern_layers: usize,
    has_dyed_color: bool,
) -> Option<CauldronOutcome> {
    let item = vanilla_id_path(item_name);
    let outcome = |new_state, returns: Option<&str>| {
        Some(CauldronOutcome { new_state, returns: returns.map(str::to_owned) })
    };
    let lower_water = |state| match state {
        CauldronState::Water(1) => Some(CauldronState::Empty),
        CauldronState::Water(l) => Some(CauldronState::Water(l - 1)),
        _ => None,
    };
    match item {
        // Default bucket fills are registered on every map.
        "water_bucket" => outcome(CauldronState::Water(3), Some("minecraft:bucket")),
        "lava_bucket" => outcome(CauldronState::Lava, Some("minecraft:bucket")),
        "powder_snow_bucket" => outcome(CauldronState::PowderSnow(3), Some("minecraft:bucket")),
        "bucket" => match state {
            CauldronState::Water(3) => outcome(CauldronState::Empty, Some("minecraft:water_bucket")),
            CauldronState::Lava => outcome(CauldronState::Empty, Some("minecraft:lava_bucket")),
            CauldronState::PowderSnow(3) => {
                outcome(CauldronState::Empty, Some("minecraft:powder_snow_bucket"))
            }
            _ => None,
        },
        "glass_bottle" => match state {
            CauldronState::Water(1) => outcome(CauldronState::Empty, Some("minecraft:potion")),
            CauldronState::Water(l) => outcome(CauldronState::Water(l - 1), Some("minecraft:potion")),
            _ => None,
        },
        "potion" => match state {
            CauldronState::Empty => outcome(CauldronState::Water(1), Some("minecraft:glass_bottle")),
            CauldronState::Water(l) if l < 3 => {
                outcome(CauldronState::Water(l + 1), Some("minecraft:glass_bottle"))
            }
            _ => None,
        },
        // `DYED_ITEM` (`kj.a`): a `#minecraft:dyeable` stack is washed only when
        // it actually carries a `dyed_color` component; an undyed one is a PASS
        // and costs no water. Washing clears the component and keeps the item.
        _ if cauldron_item_is_dyeable(item) => has_dyed_color
            .then(|| lower_water(state))
            .flatten()
            .map(|next| CauldronOutcome { new_state: next, returns: Some(item_name.to_owned()) }),
        // `BANNER` (`kj.b`): an undecorated banner is a PASS; a decorated one
        // loses exactly one pattern layer on the top of the list, so the base
        // colour and the remaining layers survive.
        _ if item.ends_with("_banner") => (pattern_layers > 0)
            .then(|| lower_water(state))
            .flatten()
            .map(|next| CauldronOutcome { new_state: next, returns: Some(item_name.to_owned()) }),
        _ if item.ends_with("_shulker_box") => lower_water(state).map(|next| CauldronOutcome {
            new_state: next,
            returns: Some("minecraft:shulker_box".to_owned()),
        }),
        _ => None,
    }
}

/// Precipitation kinds for `CauldronBlock.handlePrecipitation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CauldronPrecip {
    Rain,
    Snow,
}

/// Vanilla `handlePrecipitation` (`dgt`/`dkh`): with the pre-rolled random
/// `roll` under the 0.05 (rain) / 0.10 (snow) chance, rain grows only water
/// cauldrons and snow only powder-snow cauldrons (each while level < 3); an
/// empty cauldron takes level 1 of the matching content.
pub(crate) fn cauldron_weather_fill(
    state: CauldronState,
    precip: CauldronPrecip,
    roll: f64,
) -> CauldronState {
    let chance = match precip {
        CauldronPrecip::Rain => 0.05,
        CauldronPrecip::Snow => 0.10,
    };
    if roll >= chance {
        return state;
    }
    match (state, precip) {
        (CauldronState::Empty, CauldronPrecip::Rain) => CauldronState::Water(1),
        (CauldronState::Empty, CauldronPrecip::Snow) => CauldronState::PowderSnow(1),
        (CauldronState::Water(l), CauldronPrecip::Rain) if l < 3 => CauldronState::Water(l + 1),
        (CauldronState::PowderSnow(l), CauldronPrecip::Snow) if l < 3 => {
            CauldronState::PowderSnow(l + 1)
        }
        _ => state,
    }
}

/// Fluids a pointed dripstone can drip into a cauldron.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CauldronDripFluid {
    Water,
    Lava,
}

/// Vanilla `receiveStalactiteDrip`/`canReceiveStalactiteDrip` (`dgt`/`dkh`):
/// an empty cauldron accepts water -> Water(1) or lava -> Lava; a water
/// cauldron below full accepts water drips (+1). Powder-snow and lava
/// cauldrons receive nothing.
pub(crate) fn cauldron_drip_fill(state: CauldronState, fluid: CauldronDripFluid) -> CauldronState {
    match (state, fluid) {
        (CauldronState::Empty, CauldronDripFluid::Water) => CauldronState::Water(1),
        (CauldronState::Empty, CauldronDripFluid::Lava) => CauldronState::Lava,
        (CauldronState::Water(l), CauldronDripFluid::Water) if l < 3 => CauldronState::Water(l + 1),
        _ => state,
    }
}

/// `LayeredCauldronBlock.handleEntityOnFireInside` (`dkh.e`): a burning entity
/// inside water or powder snow extinguishes and calls `lowerFillLevel` (`dkh.d`).
/// Powder snow converts to water *before* `lowerFillLevel`, so level 1 empties
/// and levels 2..=3 become `Water(l - 1)`.
pub(crate) fn cauldron_extinguish(state: CauldronState) -> CauldronState {
    match state {
        CauldronState::Water(1) | CauldronState::PowderSnow(1) => CauldronState::Empty,
        CauldronState::Water(l) | CauldronState::PowderSnow(l) => {
            CauldronState::Water(l.saturating_sub(1))
        }
        s => s,
    }
}

/// Vanilla `ComposterBlock.COMPOSTABLES` (1.21.1 `dhj` clinit): the item -> chance
/// table, read from `assets/block_behaviour_facts_1211.json`'s `composterChance`
/// column. `None` means the item is not compostable.
pub(crate) fn composter_chance(item_name: &str) -> Option<f64> {
    Some(f64::from(
        block_behaviour_facts()?
            .item(vanilla_id_path(item_name))?
            .composter_chance?,
    ))
}

/// Result of a composter insert attempt (`dhj` use path).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ComposterInsert {
    /// Item not compostable, or the composter already reads level 7+ — the
    /// interaction is a PASS and nothing is consumed.
    Rejected,
    /// Compostable consumed but the chance roll failed — level unchanged.
    ConsumedNoAdvance,
    /// Compostable consumed and the roll passed: `level -> level + 1`. When
    /// the new level is 7 vanilla schedules the ~20-tick maturation that later
    /// shows level 8.
    Advanced { new_level: u8, schedules_maturation: bool },
}

/// Vanilla `addItem`: accepts a compostable only while level < 7 and bumps the
/// level when the roll passes the item's chance — except on an empty composter,
/// where any positive chance always advances so the first item is never wasted
/// (`if ((i != 0 || f <= 0.0F) && !(random.nextDouble() < f)) { /* no advance */ }`).
pub(crate) fn composter_insert(level: u8, item_name: &str, roll: f64) -> ComposterInsert {
    if level >= 7 {
        return ComposterInsert::Rejected;
    }
    let Some(chance) = composter_chance(item_name) else {
        return ComposterInsert::Rejected;
    };
    if level != 0 && roll >= chance {
        return ComposterInsert::ConsumedNoAdvance;
    }
    let new_level = level + 1;
    ComposterInsert::Advanced { new_level, schedules_maturation: new_level == 7 }
}

/// Scheduled-tick maturation (`dhj.tick`): level 7 becomes 8 — the "ready"
/// state a player harvests.
pub(crate) fn composter_mature(level: u8) -> u8 {
    if level == 7 {
        8
    } else {
        level
    }
}

/// `extractProduce` on level 8: pop one `minecraft:bone_meal` and reset to 0.
/// Returns the new level and produced item, or None below level 8.
pub(crate) fn composter_harvest(level: u8) -> Option<(u8, &'static str)> {
    if level == 8 {
        Some((0, "minecraft:bone_meal"))
    } else {
        None
    }
}

/// `ComposterBlock.getAnalogOutputSignal`: the level itself (0..=8).
pub(crate) fn composter_comparator(level: u8) -> u8 {
    level
}

/// Vanilla `RespawnAnchorBlock` (1.21.1 `dmh`) interact outcome. `charges` is
/// the block's `charges` property (0..=4) before the interaction.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AnchorOutcome {
    /// Glowstone accepted: `charges -> charges + 1`.
    Charged { charges: u8 },
    /// Charged anchor clicked where anchors work (`respawnAnchorWorks`, i.e.
    /// the Nether): the player respawn point is set; the charge is only
    /// consumed on the actual respawn.
    RespawnSet,
    /// Charged anchor clicked where anchors don't work (Overworld/End):
    /// power-5 explosion and the anchor is destroyed.
    Explode { power: f32 },
    /// Uncharged anchor: PASS, nothing happens.
    Pass,
}

/// `dmh` interact: `held_item` is the used stack's item name (None = empty
/// hand); `anchors_work` is `dimensionType.respawnAnchorWorks` (true for the
/// Nether and nether-like custom dimensions).
pub(crate) fn respawn_anchor_use(
    charges: u8,
    held_item: Option<&str>,
    anchors_work: bool,
) -> AnchorOutcome {
    let is_glowstone = held_item
        .map(|i| vanilla_id_path(i) == "glowstone")
        .unwrap_or(false);
    // `RespawnAnchorBlock.useItemOn`: only `isRespawnFuel && canBeCharged`
    // (`charges < 4`) charges and consumes glowstone; at `charges >= 4` it
    // returns `PASS_TO_DEFAULT_BLOCK_INTERACTION`, falling through to
    // `useWithoutItem` (`RespawnSet` in Nether, `Explode` in Overworld/End).
    if is_glowstone && charges < 4 {
        return AnchorOutcome::Charged { charges: charges + 1 };
    }
    if charges == 0 {
        return AnchorOutcome::Pass;
    }
    if anchors_work {
        AnchorOutcome::RespawnSet
    } else {
        AnchorOutcome::Explode { power: 5.0 }
    }
}

/// One charge is consumed when the player actually respawns at the anchor.
pub(crate) fn respawn_anchor_consume(charges: u8) -> u8 {
    charges.saturating_sub(1)
}

/// `RespawnAnchorBlock.getAnalogOutputSignal`: `min(15, charges * 4 - 1)` —
/// exactly `[0, 3, 7, 11, 15]` for charges 0..=4.
pub(crate) fn respawn_anchor_comparator(charges: u8) -> u8 {
    [0, 3, 7, 11, 15][charges.min(4) as usize]
}

/// What the lodestone dimension+position binding stores on the compass (the
/// 1.21.1 `lodestone_target` component's tracked pos and dimension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LodestoneTarget {
    pub dim: DimId,
    pub pos: BlockPos,
}

/// Vanilla `LodestoneTracker` (compass component): a compass bound by
/// right-clicking a lodestone. `validate` mirrors `LodestoneTracker.tick` — the
/// binding clears (and the needle spins) once the block at the target is no
/// longer a lodestone.
#[derive(Debug, Clone, Default)]
pub(crate) struct LodestoneTracker {
    pub target: Option<LodestoneTarget>,
    /// `tracked`: whether the component is ticked at all. Vanilla binds with
    /// `true` and keeps it `true` after the target clears, so the item stays a
    /// lodestone compass with a spinning needle.
    pub(crate) tracked: bool,
}

impl LodestoneTracker {
    /// Right-click `lodestone` with a `compass`: store `(dim, x, y, z)`.
    /// `CompassItem.useOn` builds a fresh tracker with `Optional.of(GlobalPos)`
    /// and `tracked = true`, so a rebind simply overwrites the old target.
    pub(crate) fn bind(&mut self, dim: DimId, pos: BlockPos) -> LodestoneTarget {
        let target = LodestoneTarget { dim, pos };
        self.target = Some(target);
        self.tracked = true;
        target
    }

    /// True while the tracked block is still `minecraft:lodestone`; clears the
    /// binding and returns false once it is broken or replaced.
    pub(crate) fn validate(&mut self, reg: &crate::block_registry::BReg) -> bool {
        let Some(target) = self.target else { return false };
        let st = block_at_dim(target.dim, target.pos.0, target.pos.1, target.pos.2);
        if reg.name_of(st) == "minecraft:lodestone" {
            true
        } else {
            self.target = None;
            false
        }
    }

    /// The `minecraft:lodestone_tracker` component payload: an optional
    /// present-byte with the dimension id and the packed position, then the
    /// `tracked` flag — `GlobalPos`'s stream codec order, the same one
    /// `decode_lodestone_tracker` reads.
    pub(crate) fn to_component(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(32);
        match self.target {
            Some(target) => {
                data.push(1);
                comp_write_string(&mut data, target.dim.dimension_id());
                data.extend_from_slice(&pack_block_pos(target.pos).to_be_bytes());
            }
            None => data.push(0),
        }
        data.push(u8::from(self.tracked));
        data
    }

    /// Decode a `minecraft:lodestone_tracker` payload. A malformed blob, or a
    /// dimension this build cannot resolve, yields `None` so the caller leaves
    /// the item untouched instead of rewriting unknown data.
    pub(crate) fn from_component(data: &[u8]) -> Option<Self> {
        let (target, tracked) = decode_lodestone_tracker(data)?;
        let target = match target {
            None => None,
            Some((dimension, packed)) => {
                let dim = DimId::parse_dimension_id(&dimension)?;
                Some(LodestoneTarget {
                    dim,
                    pos: unpack_block_pos(packed),
                })
            }
        };
        Some(Self { target, tracked })
    }
}

/// `BlockPos.asLong`: `x` in the top 26 bits, `z` in the next 26, `y` in the
/// low 12, each sign-extended back out by [`unpack_block_pos`].
fn pack_block_pos((x, y, z): BlockPos) -> i64 {
    ((i64::from(x) & 0x3FF_FFFF) << 38)
        | ((i64::from(z) & 0x3FF_FFFF) << 12)
        | (i64::from(y) & 0xFFF)
}

/// `BlockPos.of(long)`: the inverse of [`pack_block_pos`], using vanilla's own
/// shift pair so each 26/26/12-bit field sign-extends out of the packed long.
fn unpack_block_pos(packed: i64) -> BlockPos {
    (
        (packed >> 38) as i32,
        ((packed << 52) >> 52) as i32,
        ((packed << 26) >> 38) as i32,
    )
}

/// Vanilla `SpongeBlock` (1.21.1 `dno`): `BlockPos.breadthFirstTraversal`
/// from the sponge — Manhattan depth <= 6, at most 65 visited cells, and only
/// cells whose contents pass the absorb predicate expand the frontier. The
/// sponge position itself always expands. Returns the absorbed positions in
/// BFS order (does not include the sponge cell).
/// What a sponge replaces one wet cell with: drying `waterlogged=true` in
/// place, clearing water/aquatic plants/bubble columns to air, or `None` when
/// the cell holds no absorbable water.
fn sponge_dry_replacement(reg: &crate::block_registry::BReg, st: u32) -> Option<u32> {
    if reg.is_air(st) {
        return None;
    }
    if reg.get_prop(st, "waterlogged").as_deref() == Some("true") {
        return Some(reg.with_prop(st, "waterlogged", "false"));
    }
    let removable = matches!(
        reg.name_of(st),
        "minecraft:water"
            | "minecraft:kelp"
            | "minecraft:kelp_plant"
            | "minecraft:seagrass"
            | "minecraft:tall_seagrass"
            | "minecraft:bubble_column"
    );
    removable.then(|| reg.state_of("minecraft:air", None))
}

pub(crate) fn sponge_absorb_water(dim: DimId, sponge: BlockPos) -> Vec<BlockPos> {
    let Some(reg) = breg() else { return Vec::new() };
    let mut reader = DimFluidReader(dim);
    let Ok(plan) = flowing_fluid::sponge_absorb_water(&mut reader, sponge) else {
        return Vec::new();
    };
    let mut absorbed = Vec::with_capacity(plan.len());
    for &(x, y, z) in plan.iter() {
        let st = block_at_dim(dim, x, y, z);
        let Some(next) = sponge_dry_replacement(reg, st) else {
            continue;
        };
        set_block_dim(dim, x, y, z, next);
        note_block_update_dim(dim, x, y, z, next);
        absorbed.push((x, y, z));
    }
    absorbed
}

/// `WetSpongeBlock.onPlace` / `SpongeBlock` nether behavior: in an ultrawarm
/// dimension (`dimension_type.ultrawarm`, i.e. the Nether) a placed sponge
/// instantly dries — `wet_sponge` evaporates back to `sponge` rather than
/// staying wet.
pub(crate) fn sponge_nether_dries(dim: DimId) -> bool {
    dim_ultrawarm(dim)
}

#[cfg(test)]
mod vanilla_blocks_tests {
    use super::*;
    #[cfg(megu_vanilla_data)]
    use crate::block_registry::BReg;

    #[cfg(megu_vanilla_data)]
    fn reg() -> &'static BReg {
        breg().expect("block registry")
    }
    #[cfg(megu_vanilla_data)]
    fn state(name: &str) -> u32 {
        reg().state_of(name, None)
    }
    #[cfg(megu_vanilla_data)]
    fn name_at(dim: DimId, x: i32, y: i32, z: i32) -> String {
        reg().name_of(block_at_dim(dim, x, y, z)).to_owned()
    }

    #[test]
    fn vanilla_blocks_note_instrument_table() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        use NoteBlockInstrument::*;
        assert_eq!(note_block_instrument_from_below("minecraft:stone"), Basedrum);
        assert_eq!(note_block_instrument_from_below("minecraft:netherrack"), Basedrum);
        assert_eq!(note_block_instrument_from_below("minecraft:oak_log"), Bass);
        assert_eq!(note_block_instrument_from_below("minecraft:oak_planks"), Bass);
        assert_eq!(note_block_instrument_from_below("minecraft:note_block"), Bass);
        assert_eq!(note_block_instrument_from_below("minecraft:sand"), Snare);
        assert_eq!(note_block_instrument_from_below("minecraft:gravel"), Snare);
        assert_eq!(note_block_instrument_from_below("minecraft:glass"), Hat);
        assert_eq!(note_block_instrument_from_below("minecraft:gold_block"), Bell);
        assert_eq!(note_block_instrument_from_below("minecraft:clay"), Flute);
        assert_eq!(note_block_instrument_from_below("minecraft:packed_ice"), Chime);
        assert_eq!(note_block_instrument_from_below("minecraft:white_wool"), Guitar);
        assert_eq!(note_block_instrument_from_below("minecraft:bone_block"), Xylophone);
        assert_eq!(note_block_instrument_from_below("minecraft:iron_block"), IronXylophone);
        assert_eq!(note_block_instrument_from_below("minecraft:soul_sand"), CowBell);
        assert_eq!(note_block_instrument_from_below("minecraft:pumpkin"), Didgeridoo);
        assert_eq!(note_block_instrument_from_below("minecraft:emerald_block"), Bit);
        assert_eq!(note_block_instrument_from_below("minecraft:hay_block"), Banjo);
        assert_eq!(note_block_instrument_from_below("minecraft:glowstone"), Pling);
        assert_eq!(note_block_instrument_from_below("minecraft:zombie_head"), Zombie);
        assert_eq!(note_block_instrument_from_below("minecraft:skeleton_skull"), Skeleton);
        assert_eq!(note_block_instrument_from_below("minecraft:creeper_head"), Creeper);
        assert_eq!(note_block_instrument_from_below("minecraft:dragon_head"), Dragon);
        assert_eq!(note_block_instrument_from_below("minecraft:wither_skeleton_skull"), WitherSkeleton);
        assert_eq!(note_block_instrument_from_below("minecraft:piglin_head"), Piglin);
        assert_eq!(note_block_instrument_from_below("minecraft:player_head"), CustomHead);
        // 1.21.1 fallbacks: wall heads and unlisted blocks are HARP
        assert_eq!(note_block_instrument_from_below("minecraft:zombie_wall_head"), Harp);
        assert_eq!(note_block_instrument_from_below("minecraft:wither_skeleton_wall_skull"), Harp);
        assert_eq!(note_block_instrument_from_below("minecraft:dirt"), Harp);
        assert_eq!(note_block_instrument_from_below("minecraft:air"), Harp);
        assert_eq!(note_block_instrument_from_below("minecraft:copper_block"), Harp);
        // isTunable: the 16 player instruments only; heads are not tunable.
        for inst in [
            Harp, Basedrum, Snare, Hat, Bass, Flute, Bell, Guitar, Chime, Xylophone,
            IronXylophone, CowBell, Didgeridoo, Bit, Banjo, Pling,
        ] {
            assert!(inst.is_tunable(), "{inst:?}");
            assert!(!inst.works_above_note_block(), "{inst:?}");
        }
        for inst in [Zombie, Skeleton, Creeper, Dragon, WitherSkeleton, Piglin, CustomHead] {
            assert!(!inst.is_tunable(), "{inst:?}");
            assert!(inst.works_above_note_block(), "{inst:?}");
        }
    }

    #[test]
    fn vanilla_blocks_note_update_instrument_prefers_head_above() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        use NoteBlockInstrument::*;
        assert_eq!(
            note_block_update_instrument("minecraft:creeper_head", "minecraft:oak_log"),
            Creeper
        );
        assert_eq!(
            note_block_update_instrument("minecraft:player_head", "minecraft:stone"),
            CustomHead
        );
        assert_eq!(
            note_block_update_instrument("minecraft:air", "minecraft:oak_log"),
            Bass
        );
        // A head *below* is not a valid host: falls back to HARP.
        assert_eq!(
            note_block_update_instrument("minecraft:air", "minecraft:zombie_head"),
            Harp
        );
    }

    #[test]
    fn vanilla_blocks_note_pitch_and_tune() {
        assert!((note_block_pitch(12) - 1.0).abs() < 1e-6);
        assert!((note_block_pitch(24) - 2.0).abs() < 1e-6);
        assert!((note_block_pitch(0) - 0.5).abs() < 1e-6);
        let (n13, p13) = note_block_tune(12);
        assert_eq!(n13, 13);
        assert!((p13 - note_block_pitch(13)).abs() < 1e-6);
        // note wraps at 25
        assert_eq!(note_block_tune(24).0, 0);
        assert!((note_block_tune(24).1 - 0.5).abs() < 1e-6);
    }

    #[test]
    fn vanilla_blocks_note_trigger_gate() {
        use NoteBlockInstrument::*;
        assert!(note_block_trigger(Harp, true));
        assert!(!note_block_trigger(Harp, false));
        // Head instruments fire even though the block above isn't air.
        assert!(note_block_trigger(Zombie, false));
        assert!(note_block_trigger(CustomHead, false));
        assert_eq!(note_block_neighbor_update(false, true), (true, true));
        assert_eq!(note_block_neighbor_update(true, true), (true, false));
        assert_eq!(note_block_neighbor_update(true, false), (false, false));
        assert_eq!(note_block_neighbor_update(false, false), (false, false));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_blocks_note_dim_use_power_and_obstruction() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let reg = reg();
        let dim = DimId::Overworld;
        let pos = (24300, 210, 24300);
        let nb = state("minecraft:note_block");
        set_block_dim(dim, pos.0, pos.1, pos.2, reg.with_prop(nb, "note", "12"));
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, state("minecraft:gold_block"));
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, state("minecraft:air"));

        let (inst, note, pitch, played) = note_block_use_dim(dim, pos).unwrap();
        assert_eq!(inst, NoteBlockInstrument::Bell);
        assert_eq!(note, 13);
        assert!((pitch - note_block_pitch(13)).abs() < 1e-6);
        assert!(played);
        assert_eq!(reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "note").unwrap(), "13");
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "instrument").unwrap(),
            "bell"
        );

        // Obstructed above: no playback.
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, state("minecraft:stone"));
        let (_, _, _, played2) = note_block_use_dim(dim, pos).unwrap();
        assert!(!played2);

        // Powered rising edge only. `NoteBlock.neighborChanged` reads
        // `hasNeighborSignal` and owns `POWERED` through the live pass, so the
        // high state comes from a real source instead of a poked property —
        // the pass reconciles a state written behind its back.
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, state("minecraft:air"));
        set_block_dim(dim, pos.0 + 1, pos.1, pos.2, state("minecraft:redstone_block"));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "powered").as_deref(),
            Some("true"),
            "the live pass latches POWERED from the adjacent redstone block"
        );
        assert_eq!(note_block_power_dim(dim, pos, true), Some((true, false)));
        set_block_dim(dim, pos.0 + 1, pos.1, pos.2, state("minecraft:air"));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "powered").as_deref(),
            Some("false"),
            "losing the signal clears the latch"
        );
        assert_eq!(note_block_power_dim(dim, pos, false), Some((false, false)));
        // A fresh rising edge reports the play again; the poked write is
        // reconciled back to the real (signal-less) state by the pass, so the
        // latch itself stays provable only through a wired source above.
        assert_eq!(note_block_power_dim(dim, pos, true), Some((true, true)));
        // Not a note block -> None.
        set_block_dim(dim, pos.0 + 4, pos.1, pos.2, state("minecraft:stone"));
        assert_eq!(note_block_use_dim(dim, (pos.0 + 4, pos.1, pos.2)), None);

        // updateNoteBlockState refresh: swap the host below and the stored
        // instrument follows.
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, state("minecraft:oak_log"));
        assert_eq!(note_block_refresh_instrument_dim(dim, pos), Some(NoteBlockInstrument::Bass));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "instrument").unwrap(),
            "bass"
        );
        // A mob head above overrides the host below.
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, state("minecraft:creeper_head"));
        assert_eq!(note_block_refresh_instrument_dim(dim, pos), Some(NoteBlockInstrument::Creeper));
        set_block_dim(dim, pos.0, pos.1 + 1, pos.2, state("minecraft:air"));
        assert_eq!(
            note_block_refresh_instrument_dim(dim, (pos.0 + 4, pos.1, pos.2)),
            None
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_blocks_cauldron_state_and_comparator() {
        use CauldronState::*;
        let reg = reg();
        let w2 = reg.with_prop(state("minecraft:water_cauldron"), "level", "2");
        assert_eq!(cauldron_state_of(reg, w2), Some(Water(2)));
        assert_eq!(cauldron_state_of(reg, state("minecraft:lava_cauldron")), Some(Lava));
        assert_eq!(
            cauldron_state_of(reg, reg.with_prop(state("minecraft:powder_snow_cauldron"), "level", "3")),
            Some(PowderSnow(3))
        );
        assert_eq!(cauldron_state_of(reg, state("minecraft:cauldron")), Some(Empty));
        assert_eq!(cauldron_state_of(reg, state("minecraft:stone")), None);
        assert_eq!(Empty.comparator_signal(), 0);
        assert_eq!(Water(1).comparator_signal(), 1);
        assert_eq!(Water(3).comparator_signal(), 3);
        assert_eq!(PowderSnow(2).comparator_signal(), 2);
        assert_eq!(Lava.comparator_signal(), 3);
        // Round-trip through the registry: block_name/level/to_state.
        assert_eq!(Water(2).block_name(), "minecraft:water_cauldron");
        assert_eq!(Water(2).level(), Some(2));
        assert_eq!(Lava.level(), None);
        let st = Water(2).to_state(reg).unwrap();
        assert_eq!(reg.name_of(st), "minecraft:water_cauldron");
        assert_eq!(reg.get_prop(st, "level").unwrap(), "2");
        assert_eq!(cauldron_state_of(reg, st), Some(Water(2)));
        let st = Lava.to_state(reg).unwrap();
        assert_eq!(reg.name_of(st), "minecraft:lava_cauldron");
    }

    #[test]
    fn vanilla_blocks_cauldron_bucket_and_bottle() {
        use CauldronState::*;
        // Bucket fills work on every content map and overwrite.
        assert_eq!(
            cauldron_use(Empty, "minecraft:water_bucket"),
            Some(CauldronOutcome { new_state: Water(3), returns: Some("minecraft:bucket".into()) })
        );
        assert_eq!(cauldron_use(Empty, "minecraft:lava_bucket").unwrap().new_state, Lava);
        assert_eq!(
            cauldron_use(Empty, "minecraft:powder_snow_bucket").unwrap().new_state,
            PowderSnow(3)
        );
        assert_eq!(cauldron_use(Water(2), "minecraft:lava_bucket").unwrap().new_state, Lava);
        assert_eq!(
            cauldron_use(Lava, "minecraft:powder_snow_bucket").unwrap().new_state,
            PowderSnow(3)
        );
        // Empty buckets take their own content only at the full level.
        assert_eq!(
            cauldron_use(Water(3), "minecraft:bucket").unwrap().returns.unwrap(),
            "minecraft:water_bucket"
        );
        assert_eq!(cauldron_use(Water(3), "minecraft:bucket").unwrap().new_state, Empty);
        assert_eq!(cauldron_use(Water(2), "minecraft:bucket"), None);
        assert_eq!(
            cauldron_use(Lava, "minecraft:bucket").unwrap().returns.unwrap(),
            "minecraft:lava_bucket"
        );
        assert_eq!(
            cauldron_use(PowderSnow(3), "minecraft:bucket").unwrap().returns.unwrap(),
            "minecraft:powder_snow_bucket"
        );
        assert_eq!(cauldron_use(PowderSnow(2), "minecraft:bucket"), None);
        assert_eq!(cauldron_use(Empty, "minecraft:bucket"), None);
        // Glass bottle draws one level.
        assert_eq!(
            cauldron_use(Water(3), "minecraft:glass_bottle"),
            Some(CauldronOutcome { new_state: Water(2), returns: Some("minecraft:potion".into()) })
        );
        assert_eq!(cauldron_use(Water(1), "minecraft:glass_bottle").unwrap().new_state, Empty);
        assert_eq!(cauldron_use(Empty, "minecraft:glass_bottle"), None);
        // Water potion fills empty -> 1 or partial -> +1.
        assert_eq!(cauldron_use(Empty, "minecraft:potion").unwrap().new_state, Water(1));
        assert_eq!(cauldron_use(Water(2), "minecraft:potion").unwrap().new_state, Water(3));
        assert_eq!(cauldron_use(Water(3), "minecraft:potion"), None);
    }

    #[test]
    fn vanilla_blocks_cauldron_wash_weather_drip_extinguish() {
        use CauldronState::*;
        // Washing costs one water level.
        assert_eq!(cauldron_use(Water(3), "minecraft:leather_chestplate").unwrap().new_state, Water(2));
        assert_eq!(cauldron_use(Water(2), "minecraft:red_banner").unwrap().new_state, Water(1));
        assert_eq!(cauldron_use(Water(1), "minecraft:blue_shulker_box").unwrap().new_state, Empty);
        assert_eq!(
            cauldron_use(Water(1), "minecraft:blue_shulker_box").unwrap().returns.unwrap(),
            "minecraft:shulker_box"
        );
        // Lava and powder snow don't wash.
        assert_eq!(cauldron_use(Lava, "minecraft:red_banner"), None);
        assert_eq!(cauldron_use(PowderSnow(2), "minecraft:leather_boots"), None);
        assert_eq!(cauldron_use(Empty, "minecraft:red_banner"), None);

        use CauldronPrecip::*;
        assert_eq!(cauldron_weather_fill(Empty, Rain, 0.01), Water(1));
        assert_eq!(cauldron_weather_fill(Empty, Snow, 0.09), PowderSnow(1));
        assert_eq!(cauldron_weather_fill(Water(1), Rain, 0.049), Water(2));
        assert_eq!(cauldron_weather_fill(Water(3), Rain, 0.01), Water(3));
        assert_eq!(cauldron_weather_fill(PowderSnow(1), Rain, 0.01), PowderSnow(1));
        assert_eq!(cauldron_weather_fill(PowderSnow(2), Snow, 0.099), PowderSnow(3));
        assert_eq!(cauldron_weather_fill(Empty, Rain, 0.05), Empty);
        assert_eq!(cauldron_weather_fill(Empty, Snow, 0.10), Empty);

        assert_eq!(cauldron_drip_fill(Empty, CauldronDripFluid::Water), Water(1));
        assert_eq!(cauldron_drip_fill(Empty, CauldronDripFluid::Lava), Lava);
        assert_eq!(cauldron_drip_fill(Water(2), CauldronDripFluid::Water), Water(3));
        assert_eq!(cauldron_drip_fill(Water(3), CauldronDripFluid::Water), Water(3));
        assert_eq!(
            cauldron_drip_fill(PowderSnow(1), CauldronDripFluid::Water),
            PowderSnow(1)
        );
        assert_eq!(cauldron_drip_fill(Lava, CauldronDripFluid::Water), Lava);

        assert_eq!(cauldron_extinguish(Water(3)), Water(2));
        assert_eq!(cauldron_extinguish(Water(1)), Empty);
        assert_eq!(cauldron_extinguish(PowderSnow(3)), Water(2));
        assert_eq!(cauldron_extinguish(PowderSnow(2)), Water(1));
        assert_eq!(cauldron_extinguish(PowderSnow(1)), Empty);
        assert_eq!(cauldron_extinguish(Lava), Lava);
        assert_eq!(cauldron_extinguish(Empty), Empty);
    }

    #[test]
    fn dripstone_finds_fillable_cauldron_up_to_eleven_blocks_below_tip() {
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, tip_y, z) = (321, 90, 321);
        let air = reg.state_of("minecraft:air", None);
        let cauldron = reg.state_of("minecraft:cauldron", None);
        let stone = reg.state_of("minecraft:stone", None);
        for dy in 1..=12 {
            set_block_dim(dim, x, tip_y - dy, z, air);
        }
        // Cauldron 11 blocks below the stalactite tip is within Vanilla's search range.
        set_block_dim(dim, x, tip_y - 11, z, cauldron);
        assert_eq!(
            dripstone_find_fillable_cauldron(reg, dim, x, tip_y, z, CauldronDripFluid::Lava),
            Some((tip_y - 11, CauldronState::Empty))
        );
        // A solid block in between occludes the drip.
        set_block_dim(dim, x, tip_y - 5, z, stone);
        assert_eq!(
            dripstone_find_fillable_cauldron(reg, dim, x, tip_y, z, CauldronDripFluid::Lava),
            None
        );
        // Distance 12 is beyond `MAX_SEARCH_LENGTH_BETWEEN_STALACTITE_TIP_AND_CAULDRON`.
        set_block_dim(dim, x, tip_y - 5, z, air);
        set_block_dim(dim, x, tip_y - 11, z, air);
        set_block_dim(dim, x, tip_y - 12, z, cauldron);
        assert_eq!(
            dripstone_find_fillable_cauldron(reg, dim, x, tip_y, z, CauldronDripFluid::Water),
            None
        );
        for dy in 1..=12 {
            set_block_dim(dim, x, tip_y - dy, z, air);
        }
    }

    #[test]
    fn vanilla_blocks_cauldron_wash_needs_the_stack_components() {
        use CauldronState::*;
        // `CauldronInteraction.BANNER`: an undecorated banner is a PASS and
        // costs no water.
        assert_eq!(
            cauldron_use_stack(Water(3), "minecraft:red_banner", 0, false),
            None
        );
        // `CauldronInteraction.DYED_ITEM`: only a dyed `#minecraft:dyeable`
        // stack is washed; an undyed one is a PASS and costs no water.
        assert_eq!(
            cauldron_use_stack(Water(3), "minecraft:leather_chestplate", 0, false),
            None
        );
        assert_eq!(
            cauldron_use_stack(Water(3), "minecraft:leather_boots", 0, false),
            None
        );
        // A decorated banner loses one pattern layer but keeps its base colour
        // and its item, and the wash costs exactly one water level.
        let decorated = cauldron_use_stack(Water(3), "minecraft:red_banner", 2, false).unwrap();
        assert_eq!(decorated.new_state, Water(2));
        assert_eq!(decorated.returns.as_deref(), Some("minecraft:red_banner"));
        let last = cauldron_use_stack(Water(1), "minecraft:blue_banner", 1, false).unwrap();
        assert_eq!(last.new_state, Empty);
        assert_eq!(last.returns.as_deref(), Some("minecraft:blue_banner"));
        // A dyed dyable item is cleared and keeps its item id.
        let dyed = cauldron_use_stack(Water(2), "minecraft:leather_helmet", 0, true).unwrap();
        assert_eq!(dyed.new_state, Water(1));
        assert_eq!(dyed.returns.as_deref(), Some("minecraft:leather_helmet"));
        // A stack outside `#minecraft:dyeable` is never washed, whatever the
        // component flag says.
        assert_eq!(
            cauldron_use_stack(Water(3), "minecraft:iron_helmet", 0, true),
            None
        );
        // The name-only entry point still assumes a decorated/dyed stack, which
        // is what a caller that holds only the item id can observe.
        assert_eq!(
            cauldron_use(Water(1), "minecraft:red_banner")
                .unwrap()
                .new_state,
            Empty
        );
        assert_eq!(
            cauldron_use(Water(2), "minecraft:leather_leggings")
                .unwrap()
                .new_state,
            Water(1)
        );
    }

    #[test]
    fn grass_dies_under_an_opaque_cover_regardless_of_light() {
        let input = |covered_opaque, light_above, target_is_dirt, target_above_blocks| {
            GrassSpreadInput {
                covered_opaque,
                light_above,
                target_is_dirt,
                target_above_blocks,
            }
        };
        // `SpreadingSnowyDirtBlock.canBeGrass` is an opacity test: any full cover
        // kills the grass even at light 15, and a bright covered cell dies too.
        assert_eq!(
            eval_grass_spread(input(true, 15, false, false)),
            GrassSpreadResult::DieToDirt
        );
        assert_eq!(
            eval_grass_spread(input(true, 0, false, false)),
            GrassSpreadResult::DieToDirt
        );
        // Without a cover the light level gates only the spread half.
        assert_eq!(
            eval_grass_spread(input(false, 0, false, false)),
            GrassSpreadResult::NoChange
        );
        assert_eq!(
            eval_grass_spread(input(false, 8, true, false)),
            GrassSpreadResult::NoChange
        );
        assert_eq!(
            eval_grass_spread(input(false, 9, true, false)),
            GrassSpreadResult::SpreadToNeighbor
        );
        assert_eq!(
            eval_grass_spread(input(false, 15, true, true)),
            GrassSpreadResult::NoChange
        );
        assert_eq!(
            eval_grass_spread(input(false, 15, false, false)),
            GrassSpreadResult::NoChange
        );
    }

    #[test]
    fn vanilla_blocks_composter_chance_table() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        fn chance_at(actual: Option<f64>, expected: f32) {
            assert!(
                actual.is_some_and(|actual| (actual - f64::from(expected)).abs() <= f64::from(f32::EPSILON)),
                "expected {expected}, got {actual:?}"
            );
        }
        chance_at(composter_chance("minecraft:wheat_seeds"), 0.3);
        chance_at(composter_chance("minecraft:oak_leaves"), 0.3);
        chance_at(composter_chance("minecraft:kelp"), 0.3);
        chance_at(composter_chance("minecraft:pumpkin_seeds"), 0.3);
        chance_at(composter_chance("minecraft:melon_seeds"), 0.3);
        chance_at(composter_chance("minecraft:cactus"), 0.5);
        chance_at(composter_chance("minecraft:sugar_cane"), 0.5);
        chance_at(composter_chance("minecraft:melon_slice"), 0.5);
        chance_at(composter_chance("minecraft:apple"), 0.65);
        chance_at(composter_chance("minecraft:wheat"), 0.65);
        chance_at(composter_chance("minecraft:potato"), 0.65);
        chance_at(composter_chance("minecraft:pumpkin"), 0.65);
        chance_at(composter_chance("minecraft:baked_potato"), 0.85);
        chance_at(composter_chance("minecraft:bread"), 0.85);
        chance_at(composter_chance("minecraft:hay_block"), 0.85);
        chance_at(composter_chance("minecraft:cookie"), 0.85);
        chance_at(composter_chance("minecraft:cake"), 1.0);
        chance_at(composter_chance("minecraft:pumpkin_pie"), 1.0);
        // `ComposterBlock.COMPOSTABLES` stops at cake and pumpkin pie at 1.0;
        // bone meal is not compostable in 1.21.1.
        assert_eq!(composter_chance("minecraft:bone_meal"), None);
        assert_eq!(composter_chance("minecraft:stick"), None);
        assert_eq!(composter_chance("minecraft:stone"), None);
        assert_eq!(composter_chance("minecraft:poisonous_potato"), None);
    }

    #[test]
    fn vanilla_blocks_composter_lifecycle_rng_and_comparator() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        use ComposterInsert::*;
        // Level >= 7 or non-compostable: PASS — the RNG is not advanced for it.
        assert_eq!(composter_insert(7, "minecraft:apple", 0.0), Rejected);
        assert_eq!(composter_insert(8, "minecraft:apple", 0.0), Rejected);
        assert_eq!(composter_insert(0, "minecraft:stick", 0.0), Rejected);
        assert_eq!(composter_insert(0, "minecraft:bone_meal", 0.0), Rejected);
        // The first item always advances: `addItem` skips the roll when the
        // composter is still empty and the item's chance is positive.
        assert_eq!(
            composter_insert(0, "minecraft:wheat_seeds", 0.31),
            Advanced { new_level: 1, schedules_maturation: false }
        );
        assert_eq!(
            composter_insert(0, "minecraft:cake", 0.99),
            Advanced { new_level: 1, schedules_maturation: false }
        );
        // Above level 0 the chance decides: roll >= chance is consumed but
        // does not advance (the roll was still spent).
        assert_eq!(composter_insert(1, "minecraft:wheat_seeds", 0.31), ConsumedNoAdvance);
        // roll < chance: level advances.
        assert_eq!(
            composter_insert(1, "minecraft:wheat_seeds", 0.29),
            Advanced { new_level: 2, schedules_maturation: false }
        );
        // roll == chance fails (strict <).
        assert_eq!(composter_insert(1, "minecraft:cake", 1.0), ConsumedNoAdvance);
        // Reaching 7 schedules the ~20-tick maturation delay.
        assert_eq!(
            composter_insert(6, "minecraft:cake", 0.5),
            Advanced { new_level: 7, schedules_maturation: true }
        );
        assert_eq!(composter_mature(7), 8);
        assert_eq!(composter_mature(6), 6);
        assert_eq!(composter_harvest(8), Some((0, "minecraft:bone_meal")));
        assert_eq!(composter_harvest(7), None);
        assert_eq!(
            (0..=8).map(composter_comparator).collect::<Vec<_>>(),
            (0u8..=8).collect::<Vec<_>>()
        );
    }

    #[test]
    fn vanilla_blocks_respawn_anchor_use_and_comparator() {
        use AnchorOutcome::*;
        assert_eq!(respawn_anchor_use(0, Some("minecraft:glowstone"), true), Charged { charges: 1 });
        assert_eq!(respawn_anchor_use(3, Some("minecraft:glowstone"), true), Charged { charges: 4 });
        assert_eq!(respawn_anchor_use(4, Some("minecraft:glowstone"), true), RespawnSet);
        assert_eq!(respawn_anchor_use(4, Some("minecraft:glowstone"), false), Explode { power: 5.0 });
        // Nether: charged anchor sets the respawn point; charge is kept until
        // the player actually respawns.
        assert_eq!(respawn_anchor_use(0, None, true), Pass);
        assert_eq!(respawn_anchor_use(2, None, true), RespawnSet);
        assert_eq!(respawn_anchor_use(2, Some("minecraft:stick"), true), RespawnSet);
        // Overworld/End: charged anchor explodes at power 5.0.
        assert_eq!(respawn_anchor_use(1, None, false), Explode { power: 5.0 });
        assert_eq!(respawn_anchor_use(4, Some("minecraft:diamond"), false), Explode { power: 5.0 });
        assert_eq!(respawn_anchor_use(0, None, false), Pass);
        // Respawn consumption.
        assert_eq!(respawn_anchor_consume(4), 3);
        assert_eq!(respawn_anchor_consume(1), 0);
        // Comparator table [0, 3, 7, 11, 15].
        assert_eq!(
            (0..=4).map(respawn_anchor_comparator).collect::<Vec<_>>(),
            vec![0, 3, 7, 11, 15]
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_blocks_lodestone_bind_and_break() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let reg = reg();
        let dim = DimId::End;
        let pos = (24400, 120, 24400);
        set_block_dim(dim, pos.0, pos.1, pos.2, state("minecraft:lodestone"));
        let mut tracker = LodestoneTracker::default();
        assert!(!tracker.validate(reg));
        let target = tracker.bind(dim, pos);
        assert_eq!(target, LodestoneTarget { dim, pos });
        assert!(tracker.validate(reg));
        // Breaking the lodestone clears the binding (compass spins).
        set_block_dim(dim, pos.0, pos.1, pos.2, state("minecraft:air"));
        assert!(!tracker.validate(reg));
        assert_eq!(tracker.target, None);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_blocks_sponge_bfs_depth_and_connectivity() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let sponge = (24500, 210, 24500);
        set_block_dim(dim, sponge.0, sponge.1, sponge.2, state("minecraft:sponge"));
        // A line of water along +x, plus a disconnected pool behind an air gap.
        for i in 1..=10 {
            set_block_dim(dim, sponge.0 + i, sponge.1, sponge.2, state("minecraft:water"));
        }
        set_block_dim(dim, sponge.0 - 2, sponge.1, sponge.2, state("minecraft:water"));
        set_block_dim(dim, sponge.0 - 1, sponge.1, sponge.2, state("minecraft:air"));
        let absorbed = sponge_absorb_water(dim, sponge);
        // Contiguous water absorbed through Manhattan depth <= 6.
        for i in 1..=6 {
            assert!(absorbed.contains(&(sponge.0 + i, sponge.1, sponge.2)));
            assert_eq!(name_at(dim, sponge.0 + i, sponge.1, sponge.2), "minecraft:air");
        }
        // Depth 7 is never reached.
        assert!(!absorbed.contains(&(sponge.0 + 7, sponge.1, sponge.2)));
        assert_eq!(name_at(dim, sponge.0 + 7, sponge.1, sponge.2), "minecraft:water");
        // Disconnected water behind an air gap is not absorbed.
        assert!(!absorbed.contains(&(sponge.0 - 2, sponge.1, sponge.2)));
        assert_eq!(name_at(dim, sponge.0 - 2, sponge.1, sponge.2), "minecraft:water");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_blocks_sponge_visited_cap_and_waterlogged() {
        // Writes into the shared live `world()` overlay — must
        // not run beside other world fixtures.
        let _guard = world_guard();
        let reg = reg();
        let dim = DimId::Overworld;
        let sponge = (24600, 210, 24600);
        set_block_dim(dim, sponge.0, sponge.1, sponge.2, state("minecraft:sponge"));
        // A 5x5x5 water cube swallows the sponge; only 65 cells may be visited.
        for dx in -2..=2 {
            for dy in -2..=2 {
                for dz in -2..=2 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    set_block_dim(dim, sponge.0 + dx, sponge.1 + dy, sponge.2 + dz,
                        state("minecraft:water"));
                }
            }
        }
        let absorbed = sponge_absorb_water(dim, sponge);
        assert!(absorbed.len() <= 64, "root + <=64 absorbed under the 65-cell cap");
        assert!(!absorbed.is_empty());
        let remaining_water = (-2..=2)
            .flat_map(|dx| (-2..=2).flat_map(move |dy| (-2..=2).map(move |dz| (dx, dy, dz))))
            .filter(|&(dx, dy, dz)| {
                name_at(dim, sponge.0 + dx, sponge.1 + dy, sponge.2 + dz) == "minecraft:water"
            })
            .count();
        assert!(remaining_water > 0, "cap leaves unabsorbed water behind");

        // A waterlogged slab is dried in place, not removed.
        let slab = reg.with_prop(state("minecraft:oak_slab"), "waterlogged", "true");
        let at2 = (24620, 210, 24620);
        set_block_dim(dim, at2.0, at2.1, at2.2, state("minecraft:sponge"));
        set_block_dim(dim, at2.0 + 1, at2.1, at2.2, slab);
        let absorbed2 = sponge_absorb_water(dim, at2);
        assert!(absorbed2.contains(&(at2.0 + 1, at2.1, at2.2)));
        assert_eq!(name_at(dim, at2.0 + 1, at2.1, at2.2), "minecraft:oak_slab");
        assert_eq!(
            reg.get_prop(block_at_dim(dim, at2.0 + 1, at2.1, at2.2), "waterlogged").unwrap(),
            "false"
        );
    }

    #[test]
    fn vanilla_blocks_sponge_nether_dry() {
        assert!(sponge_nether_dries(DimId::Nether));
        assert!(!sponge_nether_dries(DimId::Overworld));
        assert!(!sponge_nether_dries(DimId::End));
    }

    /// XPOLL-REDSTONE-TICKS: the sponge BFS rides the bounded thread-local
    /// scratch; two identical water shells must absorb in the identical
    /// relative BFS order, and the retained scratch stays tiny.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn xpoll_redstone_ticks_sponge_bfs_reuses_scratch_bit_identical() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let shell = |origin: BlockPos| {
            for dx in -2..=2 {
                for dy in -2..=2 {
                    for dz in -2..=2 {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        set_block_dim(
                            dim,
                            origin.0 + dx,
                            origin.1 + dy,
                            origin.2 + dz,
                            state("minecraft:water"),
                        );
                    }
                }
            }
        };
        let sponge_a = (24700, 210, 24700);
        let sponge_b = (24800, 210, 24800);
        set_block_dim(dim, sponge_a.0, sponge_a.1, sponge_a.2, state("minecraft:sponge"));
        shell(sponge_a);
        let first = sponge_absorb_water(dim, sponge_a);
        set_block_dim(dim, sponge_b.0, sponge_b.1, sponge_b.2, state("minecraft:sponge"));
        shell(sponge_b);
        let second = sponge_absorb_water(dim, sponge_b);

        let relative = |sponge: BlockPos, absorbed: &[BlockPos]| -> Vec<(i32, i32, i32)> {
            absorbed
                .iter()
                .map(|p| (p.0 - sponge.0, p.1 - sponge.1, p.2 - sponge.2))
                .collect()
        };
        assert!(!first.is_empty());
        assert_eq!(
            relative(sponge_a, &first),
            relative(sponge_b, &second),
            "reused BFS scratch changed the absorption order"
        );
        // Vanilla bounds the walk at 65 visited cells (stack-allocated
        // `flowing_fluid::SpongeAbsorb`, zero heap scratch).
        assert!(first.len() < flowing_fluid::SPONGE_MAX_CELLS);
        assert!(second.len() < flowing_fluid::SPONGE_MAX_CELLS);
    }

    /// XPOLL-REDSTONE-TICKS: recomputing an unchanged instrument must not
    /// rewrite the block or queue a neighbor broadcast; a real change still
    /// does, and the next identical refresh is silent again.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn xpoll_redstone_ticks_unchanged_state_skips_broadcast() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (24900, 210, 24900);
        set_block_dim(dim, pos.0, pos.1, pos.2, state("minecraft:note_block"));
        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, state("minecraft:air"));
        let section = (
            dim,
            pos.0.div_euclid(16),
            pos.1.div_euclid(16),
            pos.2.div_euclid(16),
        );
        let pending_len = || {
            pending_blocks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&section)
                .map_or(0, |entries| entries.len())
        };

        let before = pending_len();
        assert_eq!(
            note_block_refresh_instrument_dim(dim, pos),
            Some(NoteBlockInstrument::Harp),
            "air below resolves to the default harp instrument"
        );
        assert_eq!(
            pending_len(),
            before,
            "an unchanged instrument queued a redundant block update"
        );

        set_block_dim(dim, pos.0, pos.1 - 1, pos.2, state("minecraft:gold_block"));
        assert_eq!(
            note_block_refresh_instrument_dim(dim, pos),
            Some(NoteBlockInstrument::Bell)
        );
        let changed = pending_len();
        assert!(changed > before, "a real instrument change still broadcasts");
        assert_eq!(
            note_block_refresh_instrument_dim(dim, pos),
            Some(NoteBlockInstrument::Bell)
        );
        assert_eq!(
            pending_len(),
            changed,
            "the settled instrument must not rebroadcast"
        );
    }

    /// XPOLL-REDSTONE-TICKS: the per-tick block-entity pass reuses its
    /// bounded scratch; two identical ticks over an identical registry emit
    /// identical events and the scratch stays under the 256 KiB bound.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn xpoll_redstone_ticks_be_tick_scratch_bounded_and_deterministic() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let campfire = || {
            VanillaBlockEntity::Campfire(CampfireBlockEntity {
                slots: std::array::from_fn(|i| {
                    (i == 0).then(|| ("minecraft:beef".to_string(), 0, 1))
                }),
            })
        };
        let positions = [(25200, 210, 25200), (25201, 210, 25200), (25202, 210, 25200)];
        for (i, pos) in positions.iter().enumerate() {
            let (entity, block) = match i {
                0 => (
                    campfire(),
                    reg().with_prop(
                        reg().state_of("minecraft:campfire", None),
                        "lit",
                        "true",
                    ),
                ),
                1 => (
                    VanillaBlockEntity::Jukebox(JukeboxBlockEntity::default()),
                    reg().state_of("minecraft:jukebox", None),
                ),
                _ => (
                    VanillaBlockEntity::Crafter(CrafterBlockEntity::default()),
                    reg().state_of("minecraft:crafter", None),
                ),
            };
            register_world_block_entity(dim, *pos, entity);
            set_block_dim(dim, pos.0, pos.1, pos.2, block);
        }

        let first = tick_world_block_entities(dim, 7, &[], 42);
        // Re-arm the finished campfire slot so the second tick is identical.
        register_world_block_entity(dim, positions[0], campfire());
        let second = tick_world_block_entities(dim, 7, &[], 42);
        assert_eq!(first, second, "reused scratch changed the tick's events");
        assert!(
            first.iter().any(|event| matches!(event, WorldBlockEntityEvent::Cooked { .. })),
            "the lit campfire cooked through the live tick"
        );
        BE_TICK_SCRATCH.with(|cell| {
            let scratch = cell.borrow();
            assert!(
                scratch.live_mobs.capacity() * std::mem::size_of::<LiveMobSnapshot>()
                    <= 256 * 1024
            );
            assert!(
                scratch.crafter_power.capacity() * std::mem::size_of::<(BlockPos, bool)>()
                    <= 256 * 1024
            );
        });
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod parity_live_wire_world_tests {
    use super::*;

    #[test]
    fn parity_live_wire_world_mechanisms() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (x, y, z) = (34_000, 90, 34_000);

        // Composter: the live random-tick dispatcher (`p2_plant_random_tick`,
        // called by `on_random_tick_dim` in main.rs) matures a level-7
        // composter to its harvestable level 8 through composter_random_tick.
        let composter7 = reg.with_prop(
            reg.state_of("minecraft:composter", None),
            "level",
            "7",
        );
        set_block_dim(DimId::Overworld, x, y, z, composter7);
        assert!(p2_plant_random_tick(reg, DimId::Overworld, x, y, z, composter7));
        assert_eq!(
            reg.get_prop(block_at_dim(DimId::Overworld, x, y, z), "level").as_deref(),
            Some("8"),
            "level-7 composter matures through the live random tick",
        );

        // Wet sponge: carried into the Nether it dries through the same arm.
        let wet = reg.state_of("minecraft:wet_sponge", None);
        set_block_dim(DimId::Nether, x, y, z, wet);
        assert!(p2_plant_random_tick(reg, DimId::Nether, x, y, z, wet));
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Nether, x, y, z)),
            "minecraft:sponge",
            "wet sponge dries in the Nether through the live random tick",
        );

        // Turtle and sniffer eggs: the dispatcher routes them into the live
        // incubation path (`egg_random_tick` -> `tick_incubation`).
        for egg in ["minecraft:turtle_egg", "minecraft:sniffer_egg"] {
            let st = reg.state_of(egg, None);
            set_block_dim(DimId::Overworld, x + 4, y, z, st);
            assert!(
                p2_plant_random_tick(reg, DimId::Overworld, x + 4, y, z, st),
                "{egg} must be claimed by the live random-tick dispatch",
            );
        }

        // Cauldron and dripstone arms claim their blocks even when the
        // weather/lava rolls produce no fill this tick.
        let cauldron = reg.state_of("minecraft:cauldron", None);
        set_block_dim(DimId::Overworld, x + 8, y, z, cauldron);
        assert!(p2_plant_random_tick(reg, DimId::Overworld, x + 8, y, z, cauldron));
        let dripstone = reg.with_prop(
            reg.state_of("minecraft:pointed_dripstone", None),
            "thickness",
            "tip",
        );
        set_block_dim(DimId::Overworld, x + 8, y + 2, z, dripstone);
        assert!(p2_plant_random_tick(reg, DimId::Overworld, x + 8, y + 2, z, dripstone));

        // Comparator analog-output fallback (`getAnalogOutputSignal`): blocks
        // without a block-entity record read the signal straight off state —
        // composter level and respawn-anchor charges.
        let composter3 = reg.with_prop(composter7, "level", "3");
        set_block_dim(DimId::Overworld, x, y + 4, z, composter3);
        assert_eq!(
            comparator_signal_at_be(DimId::Overworld, (x, y + 4, z)),
            Some(composter_comparator(3)),
        );
        let anchor2 = reg.with_prop(
            reg.state_of("minecraft:respawn_anchor", None),
            "charges",
            "2",
        );
        set_block_dim(DimId::Nether, x, y + 4, z, anchor2);
        assert_eq!(
            comparator_signal_at_be(DimId::Nether, (x, y + 4, z)),
            Some(respawn_anchor_comparator(2)),
        );

        // Note block: `note_block_power_dim` — the power-state write the live
        // wind-charge trigger performs — runs `note_block_neighbor_update`;
        // only a rising edge plays the note. `POWERED` belongs to the live
        // pass (`NoteBlock.neighborChanged` reads `hasNeighborSignal`), so the
        // high state is wired through a real source rather than poked.
        let note = reg.state_of("minecraft:note_block", None);
        set_block_dim(DimId::Overworld, x, y + 6, z, note);
        set_block_dim(
            DimId::Overworld,
            x + 1,
            y + 6,
            z,
            reg.state_of("minecraft:redstone_block", None),
        );
        assert_eq!(
            reg.get_prop(block_at_dim(DimId::Overworld, x, y + 6, z), "powered")
                .as_deref(),
            Some("true"),
            "the live pass latches POWERED from the adjacent redstone block",
        );
        assert_eq!(
            note_block_power_dim(DimId::Overworld, (x, y + 6, z), true),
            Some((true, false)),
            "a held-high signal is not a new trigger",
        );
        set_block_dim(
            DimId::Overworld,
            x + 1,
            y + 6,
            z,
            reg.state_of("minecraft:air", None),
        );
        assert_eq!(
            reg.get_prop(block_at_dim(DimId::Overworld, x, y + 6, z), "powered")
                .as_deref(),
            Some("false"),
            "losing the signal clears the latch",
        );
        assert_eq!(
            note_block_power_dim(DimId::Overworld, (x, y + 6, z), false),
            Some((false, false)),
        );
        // A fresh rising edge reports the play again — the same
        // `note_block_neighbor_update` contract the first assert pinned.
        assert_eq!(
            note_block_power_dim(DimId::Overworld, (x, y + 6, z), true),
            Some((true, true)),
        );

        // Lazy block-entity reconcile: the dispatcher materializes a jukebox
        // record the first time a live tick visits its cell, and the
        // comparator then reads the entity signal instead of state.
        let jukebox = reg.state_of("minecraft:jukebox", None);
        set_block_dim(DimId::Overworld, x, y + 8, z, jukebox);
        p2_plant_random_tick(reg, DimId::Overworld, x, y + 8, z, jukebox);
        assert!(
            comparator_signal_at_be(DimId::Overworld, (x, y + 8, z)).is_some(),
            "the reconciled jukebox record answers comparator queries",
        );
    }

    /// `FarmBlock.updateShape` -> `tick` -> `turnToDirt` on the live write
    /// ingress: `set_block_dim` -> `live_block_changed` ->
    /// `quiescent_note_block_mutation` -> `farmland_update_shape`. A fence gate
    /// above keeps the soil viable (`dix`), a plain solid turns it to dirt.
    #[test]
    fn placing_a_solid_block_over_farmland_turns_it_to_dirt() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let (x, y, z) = (34_016, 90, 34_016);
        let farmland = reg.state_of("minecraft:farmland", None);
        let air = reg.state_of("minecraft:air", None);
        set_block_dim(DimId::Overworld, x, y + 1, z, air);
        set_block_dim(DimId::Overworld, x, y, z, farmland);
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
            "minecraft:farmland"
        );

        // A fence gate above keeps the soil viable, so the cascade stays quiet.
        let gate = reg.state_of("minecraft:oak_fence_gate", None);
        set_block_dim(DimId::Overworld, x, y + 1, z, gate);
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
            "minecraft:farmland",
            "a fence gate above farmland keeps it",
        );

        // A plain solid above reverts it through the same live write path.
        let stone = reg.state_of("minecraft:stone", None);
        set_block_dim(DimId::Overworld, x, y + 1, z, stone);
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
            "minecraft:dirt",
            "a solid block above turns the farmland to dirt",
        );
        // Restore the cells the test wrote.
        set_block_dim(DimId::Overworld, x, y + 1, z, air);
        set_block_dim(DimId::Overworld, x, y, z, air);
    }

    // ---- v1211_adv_loot: vanilla 1.21.1 advancement catalogue ----

    #[test]
    fn v1211_adv_loot_catalogue_covers_all_five_vanilla_tabs() {
        // The complete 1.21.1 advancement set: 16 story + 24 nether + 9 end +
        // 44 adventure + 29 husbandry.
        assert_eq!(CORE_ADVANCEMENTS.len(), 122);
        for tab in ["story", "nether", "end", "adventure", "husbandry"] {
            let prefix = format!("minecraft:{tab}/");
            assert!(
                CORE_ADVANCEMENTS.iter().any(|d| d.id.starts_with(&prefix)),
                "tab {tab} missing from the catalogue"
            );
        }
        // Every definition is ordered parent-before-child and every parent
        // resolves inside the catalogue.
        let mut placed = std::collections::HashSet::new();
        for definition in CORE_ADVANCEMENTS {
            if let Some(parent) = definition.parent {
                assert!(
                    placed.contains(parent),
                    "{} listed before its parent {parent}",
                    definition.id
                );
            }
            placed.insert(definition.id);
        }
        assert_eq!(placed.len(), 122, "duplicate advancement ids");
        // Every requirement group is non-empty and names real criteria.
        for definition in CORE_ADVANCEMENTS {
            assert!(!definition.requirements.is_empty(), "{}", definition.id);
            for group in definition.requirements {
                assert!(!group.is_empty(), "{} has an empty group", definition.id);
                for criterion in *group {
                    assert!(!criterion.is_empty(), "{} empty criterion", definition.id);
                }
            }
        }
        // Every vanilla gameplay advancement is live: the default definition
        // set is the whole catalogue, not a prefix of it.
        let live = AdvancementTracker::default();
        assert_eq!(live.definitions.len(), 122, "live advancement coverage");
        assert_eq!(
            live.definitions.iter().map(|d| d.id).collect::<Vec<_>>(),
            CORE_ADVANCEMENTS.iter().map(|d| d.id).collect::<Vec<_>>(),
            "the live set is the whole catalogue, in catalogue order"
        );
        for root in [
            "minecraft:story/root",
            "minecraft:nether/root",
            "minecraft:end/root",
            "minecraft:adventure/root",
            "minecraft:husbandry/root",
        ] {
            assert!(
                live.definition(root).is_some(),
                "tab root {root} is grantable"
            );
        }
    }

    #[test]
    fn v1211_adv_loot_trigger_firing_completion_and_parent_chain() {
        let mut tracker = AdvancementTracker::default();
        // adventure/root fires on either kill direction (one OR group).
        assert!(tracker.grant_criterion(
            "Alex",
            "minecraft:adventure/root",
            "killed_something",
            10
        ));
        assert!(tracker.completed("Alex", "minecraft:adventure/root"));
        // adventure/kill_a_mob completes on any single mob criterion; its
        // parent must already be complete for `completed` to see it.
        assert!(!tracker.completed("Alex", "minecraft:adventure/kill_a_mob"));
        assert!(tracker.grant_criterion(
            "Alex",
            "minecraft:adventure/kill_a_mob",
            "minecraft:creeper",
            11
        ));
        assert!(tracker.completed("Alex", "minecraft:adventure/kill_a_mob"));
        // kill_all_mobs requires every mob group; grant them all.
        let mobs = [
            "minecraft:blaze", "minecraft:bogged", "minecraft:breeze",
            "minecraft:cave_spider", "minecraft:creeper", "minecraft:drowned",
            "minecraft:elder_guardian", "minecraft:ender_dragon",
            "minecraft:enderman", "minecraft:endermite", "minecraft:evoker",
            "minecraft:ghast", "minecraft:guardian", "minecraft:hoglin",
            "minecraft:husk", "minecraft:magma_cube", "minecraft:phantom",
            "minecraft:piglin", "minecraft:piglin_brute", "minecraft:pillager",
            "minecraft:ravager", "minecraft:shulker", "minecraft:silverfish",
            "minecraft:skeleton", "minecraft:slime", "minecraft:spider",
            "minecraft:stray", "minecraft:vex", "minecraft:vindicator",
            "minecraft:witch", "minecraft:wither_skeleton", "minecraft:wither",
            "minecraft:zoglin", "minecraft:zombie_villager", "minecraft:zombie",
            "minecraft:zombified_piglin",
        ];
        for mob in mobs {
            assert!(tracker.grant_criterion(
                "Alex",
                "minecraft:adventure/kill_all_mobs",
                mob,
                12
            ));
        }
        assert!(tracker.completed("Alex", "minecraft:adventure/kill_all_mobs"));
        // A criterion outside the requirement groups is rejected.
        assert!(!tracker.grant_criterion(
            "Alex",
            "minecraft:adventure/kill_all_mobs",
            "not_a_mob",
            13
        ));
        // Parent-chain traversal on the catalogue: grant_until walks
        // whole_pack -> tame_an_animal -> root.
        let mut chain = AdvancementTracker::default();
        // whole_pack's nine wolf-variant groups plus the two single-criterion
        // ancestors = 11 criterion grants.
        assert_eq!(
            chain.grant_until("Bob", "minecraft:husbandry/whole_pack", 20),
            11
        );
        for id in [
            "minecraft:husbandry/root",
            "minecraft:husbandry/tame_an_animal",
            "minecraft:husbandry/whole_pack",
        ] {
            assert!(chain.completed("Bob", id), "{id}");
        }
        assert!(!chain.completed("Bob", "minecraft:husbandry/breed_an_animal"));
        // has_ancestor resolves deep catalogue chains.
        assert!(chain.has_ancestor(
            "minecraft:adventure/spyglass_at_dragon",
            "minecraft:adventure/root"
        ));
        assert!(!chain.has_ancestor(
            "minecraft:adventure/spyglass_at_dragon",
            "minecraft:husbandry/root"
        ));
    }

    #[test]
    fn v1211_adv_loot_xp_rewards_and_trigger_registry() {
        // Vanilla 1.21.1 rewards.experience payouts.
        for (id, xp) in [
            ("minecraft:nether/all_effects", 1000),
            ("minecraft:nether/explore_nether", 500),
            ("minecraft:adventure/adventuring_time", 500),
            ("minecraft:adventure/kill_all_mobs", 100),
            ("minecraft:adventure/hero_of_the_village", 100),
            ("minecraft:end/levitate", 50),
            ("minecraft:husbandry/balanced_diet", 100),
            ("minecraft:husbandry/whole_pack", 50),
        ] {
            assert_eq!(
                advancement_reward_spec(id).map(|spec| spec.experience),
                Some(xp),
                "{id} XP reward"
            );
        }
        // Advancements without a vanilla rewards block stay unspecified, and no
        // story milestone has one: 1.21.1 ships zero `rewards` blocks under
        // `data/minecraft/advancement/story/`.
        assert!(advancement_reward_spec("minecraft:adventure/root").is_none());
        for definition in CORE_ADVANCEMENTS
            .iter()
            .filter(|definition| definition.id.starts_with("minecraft:story/"))
        {
            assert!(
                advancement_reward_spec(definition.id).is_none(),
                "{} must not fabricate rewards",
                definition.id
            );
        }
        // Every trigger type the 1.21.1 `CriterionTriggers` registry holds, with
        // and without the minecraft: prefix. The literal list pins the registry
        // so a typo or an invented trigger fails here instead of silently
        // rejecting a criterion at runtime.
        const EXPECTED_TRIGGERS: &[&str] = &[
            "minecraft:allay_drop_item_on_block",
            "minecraft:any_block_use",
            "minecraft:avoid_vibration",
            "minecraft:bee_nest_destroyed",
            "minecraft:bred_animals",
            "minecraft:brewed_potion",
            "minecraft:changed_dimension",
            "minecraft:channeled_lightning",
            "minecraft:construct_beacon",
            "minecraft:consume_item",
            "minecraft:crafter_recipe_crafted",
            "minecraft:cured_zombie_villager",
            "minecraft:default_block_use",
            "minecraft:effects_changed",
            "minecraft:enchanted_item",
            "minecraft:enter_block",
            "minecraft:entity_hurt_player",
            "minecraft:entity_killed_player",
            "minecraft:fall_after_explosion",
            "minecraft:fall_from_height",
            "minecraft:filled_bucket",
            "minecraft:fishing_rod_hooked",
            "minecraft:hero_of_the_village",
            "minecraft:impossible",
            "minecraft:inventory_changed",
            "minecraft:item_durability_changed",
            "minecraft:item_used_on_block",
            "minecraft:kill_mob_near_sculk_catalyst",
            "minecraft:killed_by_crossbow",
            "minecraft:levitation",
            "minecraft:lightning_strike",
            "minecraft:location",
            "minecraft:nether_travel",
            "minecraft:placed_block",
            "minecraft:player_generates_container_loot",
            "minecraft:player_hurt_entity",
            "minecraft:player_interacted_with_entity",
            "minecraft:player_killed_entity",
            "minecraft:recipe_crafted",
            "minecraft:recipe_unlocked",
            "minecraft:ride_entity_in_lava",
            "minecraft:shot_crossbow",
            "minecraft:slept_in_bed",
            "minecraft:slide_down_block",
            "minecraft:started_riding",
            "minecraft:summoned_entity",
            "minecraft:tame_animal",
            "minecraft:target_hit",
            "minecraft:thrown_item_picked_up_by_entity",
            "minecraft:thrown_item_picked_up_by_player",
            "minecraft:tick",
            "minecraft:used_ender_eye",
            "minecraft:used_totem",
            "minecraft:using_item",
            "minecraft:villager_trade",
            "minecraft:voluntary_exile",
        ];
        assert_eq!(VANILLA_ADVANCEMENT_TRIGGERS, EXPECTED_TRIGGERS);
        for trigger in EXPECTED_TRIGGERS {
            assert!(advancement_trigger_supported(trigger), "{trigger}");
            assert!(
                advancement_trigger_supported(trigger.trim_start_matches("minecraft:")),
                "bare {trigger}"
            );
        }
        // The three registry entries the old table dropped are real triggers.
        for trigger in [
            "minecraft:recipe_unlocked",
            "minecraft:tick",
            "minecraft:impossible",
        ] {
            assert!(advancement_trigger_supported(trigger), "{trigger}");
        }
        assert!(!advancement_trigger_supported("minecraft:not_a_trigger"));
        assert!(!advancement_trigger_supported("not_a_trigger"));
    }

}

/// Sparse wake scheduler for live chunk activity (`megu_core::quiescent`).
///
/// Every live mutation enters through `quiescent_note_block_mutation`: the
/// canonical section/chunk revision bump, horizontal border wakes, and the
/// lazy-schedule backoff reset share one ingress. Tick-scoped systems then
/// read dense active slices instead of scanning loaded-but-idle columns.
fn quiescent_scheduler() -> &'static Mutex<megu_core::quiescent::QuiescentChunkScheduler> {
    static SCHEDULER: OnceLock<Mutex<megu_core::quiescent::QuiescentChunkScheduler>> =
        OnceLock::new();
    SCHEDULER.get_or_init(|| Mutex::new(megu_core::quiescent::QuiescentChunkScheduler::new()))
}

/// Generic live-mutation wake bit. Vanilla categories are added when the old
/// or replacement state identifies a more specific owner.
fn quiescent_mutation_bit() -> megu_core::quiescent::ActivityMask {
    megu_core::quiescent::ActivityMask::custom(6)
}

/// Wake bits introduced by the block-mutation edge itself. They are valid for
/// the current scheduler round and are cleared on the next one; long-running
/// systems must re-wake chunks from their own persistent state rather than
/// relying on one historical edit to keep the column active forever.
fn quiescent_transient_mutation_bits() -> megu_core::quiescent::ActivityMask {
    use megu_core::quiescent::ActivityMask;
    quiescent_mutation_bit() | ActivityMask::FLUID | ActivityMask::REDSTONE | ActivityMask::BLOCK_ENTITY
}

fn quiescent_activity_for_mutation(
    reg: Option<&crate::block_registry::BReg>,
    dim: DimId,
    pos: (i32, i32, i32),
    old: u32,
    new: u32,
) -> megu_core::quiescent::ActivityMask {
    use megu_core::quiescent::ActivityMask;
    let mut bits = quiescent_mutation_bit();
    let Some(reg) = reg else {
        return bits;
    };
    if redstone_component(reg, old)
        || redstone_component(reg, new)
        || nearby_redstone(reg, dim, RsPos(pos.0, pos.1, pos.2))
    {
        bits.insert(ActivityMask::REDSTONE);
    }
    for state in [old, new] {
        let name = reg.name_of(state);
        if matches!(name, "minecraft:water" | "minecraft:lava")
            || name.ends_with("_water")
            || name.ends_with("_lava")
        {
            bits.insert(ActivityMask::FLUID);
        }
        if name.contains("sign")
            || name.contains("chest")
            || name.contains("furnace")
            || name.contains("hopper")
            || name.contains("spawner")
            || name.contains("beacon")
        {
            bits.insert(ActivityMask::BLOCK_ENTITY);
        }
    }
    bits
}

/// Wake the owning chunk and every touched horizontal border neighbor, bump
/// the shared revision spine exactly once, invalidate the shared chunk-packet
/// backing cache, and reset the documented lazy-schedule backoff cell plus
/// its six neighbors. Returns the canonical `(section_rev, chunk_rev)` pair.
///
/// This is also the neighbour-update ingress: `live_block_changed` calls it for
/// every committed write, so the `updateShape` reactions that own a cell in
/// this file run from here. They run **first**, before any of the locks below,
/// because their writes re-enter this function through `live_block_changed`.
fn quiescent_note_block_mutation(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    old: u32,
    new: u32,
) -> (u64, u64) {
    let registry = breg();
    if let Some(reg) = registry {
        if old != new {
            // `FarmBlock.updateShape`: the cell that changed is the block above
            // the farmland that has to re-check its support.
            farmland_update_shape(reg, dim, x, y, z, new);
        }
    }
    let bits = quiescent_activity_for_mutation(registry, dim, (x, y, z), old, new);
    let dim_index = megu_core::coords::DimIndex(dim.raw());
    let revs = {
        let mut rev_table = shared_section_revs()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        quiescent_scheduler()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_block_mutated(dim_index, x, y, z, bits, &mut rev_table)
    };
    #[cfg(feature = "mod-suite")]
    state_chunk_packet_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bump_block(dim.raw(), x, z);

    // The backoff contract above the registry says any neighbor block change
    // invalidates the cell back to full rate. The scheduler wake is the
    // mutation ingress for that reset; removing exact positions keeps the
    // reset precise rather than chunk-coarse.
    let mut backoff = backoff().lock().unwrap_or_else(|e| e.into_inner());
    if !backoff.is_empty() {
        backoff.remove(&(dim, x, y, z));
        for (dx, dy, dz) in LEAF_NEIGHBORS {
            backoff.remove(&(dim, x + dx, y + dy, z + dz));
        }
    }
    revs
}

fn quiescent_random_snapshot_store() -> &'static Mutex<Vec<(DimId, i32, i32)>> {
    static SNAPSHOT: OnceLock<Mutex<Vec<(DimId, i32, i32)>>> = OnceLock::new();
    SNAPSHOT.get_or_init(|| Mutex::new(Vec::new()))
}

fn quiescent_random_tick_chunks() -> Vec<(DimId, i32, i32)> {
    quiescent_random_snapshot_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Advance the scheduler once per server tick and publish the dense active
/// random-tick slice. Chunks outside the hot/forceloaded input are never
/// inserted at all; a chunk leaving the input has its random-tick bit removed
/// and physically leaves the dense set when no other wake source remains.
fn quiescent_chunk_tick() {
    use megu_core::coords::{ChunkKey, DimIndex};
    use megu_core::quiescent::ActivityMask;

    // Mod-armed cell-overlay weather/sunlight pass (snow/season mods). Runs
    // before the scheduler lock is taken; while no mod has armed the rule it
    // returns on one mutex read and never touches the overlay store's cells.
    block_overlay::weather_sunlight_tick_all();

    let ticked = ticked_chunks();
    let dims = if ticked.is_empty() {
        Vec::new()
    } else {
        DimId::all_registered()
    };
    // `ServerChunkCache`/`DistanceManager`: a chunk only random-ticks while a
    // non-spectator player of the same dimension stands within 128 blocks
    // horizontally of the chunk centre (`anyPlayerCloseEnoughForSpawning`,
    // `euclideanDistanceSquared < 16384.0`). Forceloaded chunks tick
    // regardless, matching vanilla's forceload ticket.
    let forced: HashSet<(i32, i32)> = if ticked.is_empty() {
        HashSet::new()
    } else {
        forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    };
    let any_unforced = ticked.iter().any(|c| !forced.contains(c));
    let mut wanted = std::collections::HashSet::with_capacity(ticked.len() * dims.len());
    let mut wanted_keys = Vec::with_capacity(ticked.len() * dims.len());
    for dim in &dims {
        let dim_index = DimIndex(dim.raw());
        let players = if any_unforced {
            chunk_random_tick_players(*dim)
        } else {
            Vec::new()
        };
        for &(cx, cz) in &ticked {
            if !forced.contains(&(cx, cz))
                && !chunk_in_random_tick_range(cx, cz, &players)
            {
                continue;
            }
            let key = ChunkKey { dim: dim_index, cx, cz };
            wanted.insert(key);
            wanted_keys.push(key);
        }
    }

    let mut woken = Vec::new();
    let mut scheduler = quiescent_scheduler()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    scheduler.advance_tick(&mut woken);
    if wanted.is_empty() && scheduler.active_chunks().is_empty() {
        // A published random-tick chunk stays active until this pass clears it.
        return;
    }
    let current_tick = scheduler.current_tick();
    let active: Vec<_> = scheduler.active_chunks().to_vec();
    for entry in active {
        if entry.mask.intersects(ActivityMask::RANDOM_TICK) && !wanted.contains(&entry.key) {
            scheduler.clear_bits(entry.key, ActivityMask::RANDOM_TICK);
        }
        // Mutation wakes are one-tick edge events. The bit is cleared on the
        // next scheduler round so a single edit does not keep a column in the
        // dense active set forever; persistent owners re-wake themselves.
        if entry.last_woken_tick < current_tick {
            scheduler.clear_bits(entry.key, quiescent_transient_mutation_bits());
        }
    }
    for key in wanted_keys {
        scheduler.wake(key, ActivityMask::RANDOM_TICK);
    }
    let mut snapshot: Vec<(DimId, i32, i32)> = scheduler
        .active_chunks()
        .iter()
        .filter(|entry| entry.mask.intersects(ActivityMask::RANDOM_TICK))
        .filter_map(|entry| {
            DimId::from_index(entry.key.dim.0 as usize)
                .map(|dim| (dim, entry.key.cx, entry.key.cz))
        })
        .collect();
    snapshot.sort_by_key(|&(dim, cx, cz)| (dim.raw(), cx, cz));
    *quiescent_random_snapshot_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = snapshot;
    // The scheduler guard must drop before any world write: `set_block_dim`
    // re-enters `quiescent_scheduler` through the mutation ingress.
    drop(scheduler);

    // `ServerLevel.tickChunk`'s "iceandsnow" profiler stage: per ticking
    // chunk, `random.nextInt(48) == 0` inside the `randomTickSpeed` loop
    // samples one column — about one sample in sixteen per chunk per tick.
    // Vanilla draws the column at random; the staggered scan below covers
    // every column in turn without touching the world's random stream (the
    // stream's draw order is pinned by the save digest). Snow-layer
    // accumulation stays with `precipitation_snow_pass`; this pass owns the
    // freeze and cauldron halves of `tickPrecipitation`.
    for &(dim, cx, cz) in quiescent_random_tick_chunks().iter() {
        // Only the overworld level precipitates; `precipitation_snow_pass`
        // makes the same dimension cut. Skip unmaterialized frontier chunks so
        // the 20 TPS tick loop never stalls waiting on background worldgen.
        if dim != DimId::Overworld || !chunk_is_materialized_for_tick(dim, cx, cz) {
            continue;
        }
        // One sample per chunk per sixteen scheduler ticks, staggered by
        // chunk coordinates so neighbouring chunks do not fire together.
        let slot = (current_tick as i64 + i64::from(cx) * 31 + i64::from(cz) * 17)
            .rem_euclid(16);
        if slot != 0 {
            continue;
        }
        let step = current_tick / 16;
        let x = cx * 16 + (step % 16) as i32;
        let z = cz * 16 + ((step / 16) % 16) as i32;
        precipitation_tick_at(dim, x, z);
    }
}

// ---------- mod-driven cell overlays + weather/sunlight/season tick seam ----------
//
// Snow! Real Magic!-style snowlogging, moss, frost, volcanic ash and Create
// casings are *overlays*: a mod attaches a layer to a cell without replacing
// the vanilla block underneath, so the host block keeps its state, drops and
// collisions while the overlay carries the mod's visual/state layer. The
// store is bounded per dimension and `clear_chunk` drops a chunk's overlays
// on unload. Nothing here runs unless a mod arms the weather/sunlight pass —
// vanilla snow rules stay bit-identical while the rule is `None`.
//
// contract snow and season mods code against; the first consumer lanes land
// separately, so the seam is intentionally wider than today's call graph.
mod block_overlay {
    use super::*;

    /// One overlay layer a mod attached to a cell.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct BlockOverlayEntry {
        /// Namespaced overlay kind, e.g. `snow_real_magic:snowlog`.
        pub overlay_id: String,
        /// Overlay depth; the weather/sunlight pass decrements it toward
        /// removal. `0` marks a non-meltable overlay (moss, casing, ...) the
        /// pass skips.
        pub layers: u8,
        /// Mod-defined payload (moss stage, casing variant, ...).
        pub metadata: u16,
    }

    /// Cells one dimension may hold before `set_overlay` refuses *new*
    /// positions. Existing cells can still be updated or removed at the cap,
    /// so a full dimension degrades to "no new overlays" rather than silent
    /// eviction.
    pub(crate) const BLOCK_OVERLAY_MAX_CELLS_PER_DIM: usize = 1 << 15;

    /// Longest accepted `overlay_id`; longer ids are rejected, not truncated.
    const BLOCK_OVERLAY_ID_MAX: usize = 256;

    /// Bounded per-dimension overlay table. Keyed by block position inside
    /// each dimension; `clear_chunk` is the unload path so overlay cells
    /// never outlive their chunk.
    #[derive(Default)]
    pub(crate) struct BlockOverlayStore {
        dims: HashMap<DimId, HashMap<BlockPos, BlockOverlayEntry>>,
    }

    impl BlockOverlayStore {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        /// Attach or replace the overlay on `pos`. Returns `false` — leaving
        /// the store unchanged — when the id is empty/oversized or the
        /// dimension is at [`BLOCK_OVERLAY_MAX_CELLS_PER_DIM`] and `pos`
        /// holds no overlay yet.
        pub(crate) fn set_overlay(
            &mut self,
            dim: DimId,
            pos: BlockPos,
            entry: BlockOverlayEntry,
        ) -> bool {
            if entry.overlay_id.is_empty() || entry.overlay_id.len() > BLOCK_OVERLAY_ID_MAX {
                return false;
            }
            let cells = self.dims.entry(dim).or_default();
            if !cells.contains_key(&pos) && cells.len() >= BLOCK_OVERLAY_MAX_CELLS_PER_DIM {
                return false;
            }
            cells.insert(pos, entry);
            true
        }

        #[cfg(test)]
        pub(crate) fn get_overlay(&self, dim: DimId, pos: BlockPos) -> Option<&BlockOverlayEntry> {
            self.dims.get(&dim)?.get(&pos)
        }

        /// Remove the overlay on `pos`, answering what was there.
        pub(crate) fn remove_overlay(
            &mut self,
            dim: DimId,
            pos: BlockPos,
        ) -> Option<BlockOverlayEntry> {
            self.dims.get_mut(&dim)?.remove(&pos)
        }

        /// Drop every overlay whose block column sits inside chunk `(cx, cz)`
        /// of `dim` — the chunk-unload path. All y layers of the column go
        /// together.
        pub(crate) fn clear_chunk(&mut self, dim: DimId, cx: i32, cz: i32) {
            if let Some(cells) = self.dims.get_mut(&dim) {
                cells.retain(|&(x, _, z), _| x >> 4 != cx || z >> 4 != cz);
            }
        }

        /// Live cell count for `dim`; used by tests and mod diagnostics.
        #[cfg(test)]
        pub(crate) fn len(&self, dim: DimId) -> usize {
            self.dims.get(&dim).map_or(0, HashMap::len)
        }

        /// Snapshot of `dim`'s overlays as owned entries, so a caller can
        /// read world state without holding the store lock.
        pub(crate) fn overlay_cells(&self, dim: DimId) -> Vec<(BlockPos, BlockOverlayEntry)> {
            self.dims.get(&dim).map_or_else(Vec::new, |cells| {
                cells
                    .iter()
                    .map(|(&pos, entry)| (pos, entry.clone()))
                    .collect()
            })
        }
    }

    fn block_overlay_store() -> &'static Mutex<BlockOverlayStore> {
        static STORE: OnceLock<Mutex<BlockOverlayStore>> = OnceLock::new();
        STORE.get_or_init(|| Mutex::new(BlockOverlayStore::new()))
    }

    /// Mod-facing attach point: overlay `entry` onto `pos` in `dim` without
    /// touching the block state underneath. `false` means rejected (see
    /// [`BlockOverlayStore::set_overlay`]).
    #[cfg(test)]
    pub(crate) fn block_overlay_set(dim: DimId, pos: BlockPos, entry: BlockOverlayEntry) -> bool {
        block_overlay_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_overlay(dim, pos, entry)
    }

    /// Mod-facing query: the overlay on `pos`, cloned, or `None`.
    #[cfg(test)]
    pub(crate) fn block_overlay_get(dim: DimId, pos: BlockPos) -> Option<BlockOverlayEntry> {
        block_overlay_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_overlay(dim, pos)
            .cloned()
    }

    /// Chunk-unload hook: drop every overlay in chunk `(cx, cz)` of `dim`.
    pub(crate) fn block_overlay_clear_chunk(dim: DimId, cx: i32, cz: i32) {
        block_overlay_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_chunk(dim, cx, cz);
    }

    /// Everything [`eval_sunny_snow_melt`] needs for one overlay cell.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) struct WeatherSunlightContext {
        pub dim: DimId,
        /// The cell the overlay sits on.
        pub pos: BlockPos,
        /// Whether precipitation is falling at the cell's dimension.
        pub is_raining: bool,
        /// Sky light level at the cell, 0..=15. `>= 12` is direct sun; lower
        /// values are shade — a roof, tree canopy or overhang — and spare
        /// the overlay from melting.
        pub sky_light: u8,
        pub block_light: u8,
        /// The biome's datapack `temperature`, unmodified by season.
        pub base_temp: f32,
        /// Seasonal delta a season mod adds on top of `base_temp` (e.g.
        /// `-0.3` for winter), so `base_temp + season_temp_offset` is the
        /// temperature the melt rule compares.
        pub season_temp_offset: f32,
        pub is_daytime: bool,
    }

    /// Sunny-day melt rule for snow-type overlays, shared by snow/season
    /// mods.
    ///
    /// Answers `Some(remaining_layers)` — one melt step — only when the cell
    /// is dry (`!is_raining`), sunlit (`sky_light >= 12`, so shaded snow
    /// under roofs and trees is preserved) and warm enough
    /// (`base_temp + season_temp_offset > melt_temp_threshold`, strict, and
    /// `is_daytime` holds). `Some(0)` means the last layer is gone and the
    /// overlay should be removed; `None` means no melt this tick.
    /// Non-finite inputs never melt: `NaN > threshold` is false, and a
    /// `current_layers` of 0 has nothing to remove.
    pub(crate) fn eval_sunny_snow_melt(
        ctx: WeatherSunlightContext,
        current_layers: u8,
        melt_temp_threshold: f32,
    ) -> Option<u8> {
        if current_layers == 0 || ctx.is_raining || !ctx.is_daytime || ctx.sky_light < 12 {
            return None;
        }
        let effective_temp = ctx.base_temp + ctx.season_temp_offset;
        (effective_temp > melt_temp_threshold).then_some(current_layers - 1)
    }

    /// The armed weather/sunlight rule `(season_temp_offset, melt_temp_threshold)`
    /// a mod installs. `None` — the default — keeps [`weather_sunlight_tick`] a
    /// no-op, which is what leaves vanilla snow behaviour untouched.
    type WeatherSunlightRule = (f32, f32);

    fn weather_sunlight_rule() -> &'static Mutex<Option<WeatherSunlightRule>> {
        static RULE: OnceLock<Mutex<Option<WeatherSunlightRule>>> = OnceLock::new();
        RULE.get_or_init(|| Mutex::new(None))
    }

    /// Arm the pass with the mod's seasonal offset and melt threshold.
    /// Non-finite values are rejected: they could only produce a rule that
    /// never melts.
    #[cfg(feature = "mod-suite")]
    pub(crate) fn arm_weather_sunlight_rule(season_temp_offset: f32, melt_temp_threshold: f32) {
        if !season_temp_offset.is_finite() || !melt_temp_threshold.is_finite() {
            return;
        }
        *weather_sunlight_rule()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((season_temp_offset, melt_temp_threshold));
    }

    /// Disarm the pass; the next `weather_sunlight_tick` is a no-op again.
    #[cfg(feature = "mod-suite")]
    pub(crate) fn disarm_weather_sunlight_rule() {
        *weather_sunlight_rule()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn weather_sunlight_tick_armed() -> bool {
        weather_sunlight_rule()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// The biome `namespace:path` a cell resolves to, through the same
    /// blended quart lookup `cold_biome_at` uses.
    fn overlay_biome_name_at(dim: DimId, x: i32, y: i32, z: i32) -> Option<String> {
        worldgen::with_gen_dim(dim, |g| {
            let (_, leaf) = g.biome_blended(x, y, z)?;
            g.biome_name_of_leaf(leaf)
        })
        .flatten()
    }

    /// `namespace:path` -> datapack `temperature` for every biome JSON the
    /// resolved packs declare (vanilla jar plus enabled datapacks, custom
    /// namespaces included). Parsed once per tick pass; a biome whose JSON
    /// lacks a finite `temperature` has no entry and its overlay cells skip.
    fn overlay_biome_temperatures() -> HashMap<String, f32> {
        worldgen::Gen::dp_files("biome")
            .into_iter()
            .filter_map(|(name, bytes)| {
                let value = jparse(&bytes)?;
                match value.get("temperature") {
                    Some(J::Num(t)) if t.is_finite() => Some((name, *t as f32)),
                    _ => None,
                }
            })
            .collect()
    }

    /// One weather/sunlight/season pass over every overlay cell in `dim`.
    ///
    /// Strictly opt-in: returns immediately while no mod has armed the
    /// rule, so the vanilla snow path is bit-identical. Each meltable cell
    /// (`layers > 0`) loses one layer when [`eval_sunny_snow_melt`] fires;
    /// reaching 0 removes the overlay. The underlying block state is never
    /// written — the overlay is the only thing that melts. `is_raining`
    /// follows the overworld rain flag, matching
    /// `precipitation_tick_at`'s dimension cut; a mod driving weather in a
    /// custom dimension supplies its own [`WeatherSunlightContext`] to
    /// [`eval_sunny_snow_melt`] instead.
    pub(crate) fn weather_sunlight_tick(dim: DimId) {
        let rule = *weather_sunlight_rule()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some((season_temp_offset, melt_temp_threshold)) = rule else {
            return;
        };
        let cells = block_overlay_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .overlay_cells(dim);
        if cells.is_empty() {
            return;
        }
        let Some(reg) = breg() else {
            return;
        };
        let temperatures = overlay_biome_temperatures();
        let is_daytime = WORLD_TIME.load(Ordering::Relaxed) % 24_000 < 12_000;
        let is_raining = dim == DimId::Overworld && RAINING.load(Ordering::Relaxed) != 0;
        // Sky light sections are per chunk column; build each once per pass.
        let mut sky_sections: HashMap<(i32, i32), Vec<[u8; 2048]>> = HashMap::new();
        let mut updates: Vec<(BlockPos, BlockOverlayEntry, u8)> = Vec::new();
        for (pos, entry) in cells {
            if entry.layers == 0 {
                continue;
            }
            let (x, y, z) = pos;
            let Some(biome) = overlay_biome_name_at(dim, x, y, z) else {
                continue;
            };
            let Some(&base_temp) = temperatures.get(biome.as_str()) else {
                continue;
            };
            let sky_light = {
                let key = (x >> 4, z >> 4);
                let sections = sky_sections
                    .entry(key)
                    .or_insert_with(|| sky_light_sections_dim(dim, key.0, key.1));
                nibble_at_dim(sections.as_slice(), dim, x, y, z) as u8
            };
            let ctx = WeatherSunlightContext {
                dim,
                pos,
                is_raining,
                sky_light,
                block_light: random_tick_block_light(reg, dim, x, y, z),
                base_temp,
                season_temp_offset,
                is_daytime,
            };
            if let Some(remaining) =
                eval_sunny_snow_melt(ctx, entry.layers, melt_temp_threshold)
            {
                updates.push((pos, entry, remaining));
            }
        }
        if updates.is_empty() {
            return;
        }
        let mut store = block_overlay_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (pos, mut entry, remaining) in updates {
            if remaining == 0 {
                store.remove_overlay(dim, pos);
            } else {
                entry.layers = remaining;
                store.set_overlay(dim, pos, entry);
            }
        }
    }

    /// All-dimensions form of [`weather_sunlight_tick`]: one pass per
    /// registered dimension. This is the hook the world tick calls once per
    /// tick (`quiescent_chunk_tick`); while no mod has armed the rule every
    /// call returns before touching the store.
    pub(crate) fn weather_sunlight_tick_all() {
        if !weather_sunlight_tick_armed() {
            return;
        }
        for dim in DimId::all_registered() {
            weather_sunlight_tick(dim);
        }
    }

    #[cfg(test)]
    mod block_overlay_weather_tests {
        use super::*;
        use crate::worldgen::DimId;

        fn block_overlay_remove(dim: DimId, pos: BlockPos) -> Option<BlockOverlayEntry> {
            block_overlay_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove_overlay(dim, pos)
        }

        fn entry(id: &str, layers: u8) -> BlockOverlayEntry {
            BlockOverlayEntry {
                overlay_id: id.to_string(),
                layers,
                metadata: 0,
            }
        }

        fn ctx(sky_light: u8) -> WeatherSunlightContext {
            WeatherSunlightContext {
                dim: DimId::Overworld,
                pos: (0, 64, 0),
                is_raining: false,
                sky_light,
                block_light: 0,
                base_temp: 0.8,
                season_temp_offset: 0.0,
                is_daytime: true,
            }
        }

        #[test]
        fn block_overlay_store_set_get_remove_and_chunk_clear() {
            let mut store = BlockOverlayStore::new();
            let pos = (4, 70, -3);
            assert!(store.set_overlay(
                DimId::Overworld,
                pos,
                entry("snow_real_magic:snowlog", 3)
            ));
            assert_eq!(
                store.get_overlay(DimId::Overworld, pos),
                Some(&entry("snow_real_magic:snowlog", 3))
            );
            // The overlay is per-dimension: the same position in the Nether
            // is empty.
            assert!(store.get_overlay(DimId::Nether, pos).is_none());
            // set_overlay replaces in place without growing the table.
            assert!(store.set_overlay(DimId::Overworld, pos, entry("moss:cover", 1)));
            assert_eq!(store.len(DimId::Overworld), 1);
            assert_eq!(
                store.remove_overlay(DimId::Overworld, pos),
                Some(entry("moss:cover", 1))
            );
            assert!(store.get_overlay(DimId::Overworld, pos).is_none());
            assert!(store.remove_overlay(DimId::Overworld, pos).is_none());

            // clear_chunk drops every y layer of the chunk's columns, both
            // signs of the coordinate.
            store.set_overlay(DimId::Overworld, (16, 64, 16), entry("frost:rimed", 2));
            store.set_overlay(DimId::Overworld, (31, 200, 31), entry("ash:coat", 1));
            store.set_overlay(DimId::Overworld, (32, 64, 16), entry("casing:plate", 0));
            store.set_overlay(DimId::Overworld, (16, 64, 32), entry("other:cell", 1));
            store.clear_chunk(DimId::Overworld, 1, 1);
            assert!(store.get_overlay(DimId::Overworld, (16, 64, 16)).is_none());
            assert!(store.get_overlay(DimId::Overworld, (31, 200, 31)).is_none());
            assert!(store.get_overlay(DimId::Overworld, (32, 64, 16)).is_some());
            assert!(store.get_overlay(DimId::Overworld, (16, 64, 32)).is_some());
            // Clearing an unwritten dimension or chunk is a no-op.
            store.clear_chunk(DimId::End, 9, 9);
            store.clear_chunk(DimId::Overworld, 40, 40);
            assert_eq!(store.len(DimId::Overworld), 2);
        }

        #[test]
        fn block_overlay_store_is_bounded_and_validates_ids() {
            let mut store = BlockOverlayStore::new();
            // Empty and oversized ids are rejected before any capacity
            // question.
            assert!(!store.set_overlay(DimId::Overworld, (0, 0, 0), entry("", 1)));
            let long_id = "m".repeat(BLOCK_OVERLAY_ID_MAX + 1);
            assert!(!store.set_overlay(
                DimId::Overworld,
                (0, 0, 0),
                entry(&long_id, 1)
            ));
            assert_eq!(store.len(DimId::Overworld), 0);

            // Fill the dimension to its bound: every new position is
            // refused, but an existing cell still updates and a freed slot
            // accepts a new overlay again.
            for i in 0..BLOCK_OVERLAY_MAX_CELLS_PER_DIM {
                assert!(store.set_overlay(
                    DimId::Overworld,
                    (i as i32, 0, 0),
                    entry("mod:layer", 1)
                ));
            }
            assert!(!store.set_overlay(
                DimId::Overworld,
                (BLOCK_OVERLAY_MAX_CELLS_PER_DIM as i32, 0, 0),
                entry("mod:layer", 1)
            ));
            assert!(store.set_overlay(
                DimId::Overworld,
                (0, 0, 0),
                entry("mod:layer", 5)
            ));
            assert!(store.remove_overlay(DimId::Overworld, (0, 0, 0)).is_some());
            assert!(store.set_overlay(
                DimId::Overworld,
                (BLOCK_OVERLAY_MAX_CELLS_PER_DIM as i32, 0, 0),
                entry("mod:layer", 1)
            ));
        }

        #[test]
        #[cfg(megu_vanilla_data)]
        fn block_overlay_coexists_with_the_underlying_block_state() {
            let _guard = crate::world_guard();
            crate::test_support::require_vanilla_data();
            let reg = crate::block_registry::breg().unwrap();
            let fence = reg.state_of("minecraft:oak_fence", None);
            let (x, y, z) = (512, 80, 512);
            let before = crate::block_at_dim(DimId::Overworld, x, y, z);
            crate::set_block_dim(DimId::Overworld, x, y, z, fence);
            // The overlay attaches to the cell; the block underneath is
            // untouched.
            assert!(block_overlay_set(
                DimId::Overworld,
                (x, y, z),
                BlockOverlayEntry {
                    overlay_id: "snow_real_magic:snowlog".to_string(),
                    layers: 2,
                    metadata: 7,
                }
            ));
            assert_eq!(
                crate::block_at_dim(DimId::Overworld, x, y, z),
                fence,
                "the host block must keep its state under an overlay"
            );
            assert_eq!(
                block_overlay_get(DimId::Overworld, (x, y, z)),
                Some(BlockOverlayEntry {
                    overlay_id: "snow_real_magic:snowlog".to_string(),
                    layers: 2,
                    metadata: 7,
                })
            );
            // Removing the overlay leaves the fence exactly as placed.
            assert!(block_overlay_remove(DimId::Overworld, (x, y, z)).is_some());
            assert_eq!(crate::block_at_dim(DimId::Overworld, x, y, z), fence);
            assert!(block_overlay_get(DimId::Overworld, (x, y, z)).is_none());
            // Restore the cell so no fixture leaks into later world tests.
            crate::set_block_dim(DimId::Overworld, x, y, z, before);
        }

        #[test]
        fn sunny_snow_melt_spares_shade_rain_and_winter() {
            // Exposed, dry, daytime sun on a warm biome melts one layer per
            // pass.
            assert_eq!(eval_sunny_snow_melt(ctx(15), 3, 0.0), Some(2));
            assert_eq!(eval_sunny_snow_melt(ctx(12), 1, 0.0), Some(0));
            // Shaded snow — sky light under 12 — never melts, however warm.
            for sky in [0, 4, 11] {
                assert_eq!(eval_sunny_snow_melt(ctx(sky), 3, 0.0), None, "sky {sky}");
            }
            // Rain and night both stop the melt even in full sun.
            assert_eq!(
                eval_sunny_snow_melt(
                    WeatherSunlightContext {
                        is_raining: true,
                        ..ctx(15)
                    },
                    3,
                    0.0
                ),
                None
            );
            assert_eq!(
                eval_sunny_snow_melt(
                    WeatherSunlightContext {
                        is_daytime: false,
                        ..ctx(15)
                    },
                    3,
                    0.0
                ),
                None
            );
            // Winter: the seasonal offset pulls the effective temperature
            // under the threshold, so the same sunlit cell keeps its snow.
            assert_eq!(
                eval_sunny_snow_melt(
                    WeatherSunlightContext {
                        season_temp_offset: -0.5,
                        ..ctx(15)
                    },
                    3,
                    0.5
                ),
                None
            );
            // The threshold comparison is strict: exactly at it does not
            // melt.
            assert_eq!(
                eval_sunny_snow_melt(
                    WeatherSunlightContext {
                        base_temp: 0.5,
                        ..ctx(15)
                    },
                    3,
                    0.5
                ),
                None
            );
            // Nothing to melt, and non-finite temperatures fail closed.
            assert_eq!(eval_sunny_snow_melt(ctx(15), 0, 0.0), None);
            assert_eq!(
                eval_sunny_snow_melt(
                    WeatherSunlightContext {
                        base_temp: f32::NAN,
                        ..ctx(15)
                    },
                    3,
                    0.0
                ),
                None
            );
        }

        #[test]
        fn weather_sunlight_tick_is_inert_until_a_mod_arms_it() {
            // Touches process-global server state; serialized on the world guard.

            let _guard = crate::world_guard();

            *weather_sunlight_rule()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            assert!(!weather_sunlight_tick_armed());
            // Unarmed: even with overlays present the pass must not touch
            // them.
            let pos = (700, 90, 700);
            block_overlay_set(DimId::Overworld, pos, entry("snow_real_magic:snowlog", 4));
            weather_sunlight_tick(DimId::Overworld);
            weather_sunlight_tick_all();
            assert_eq!(
                block_overlay_get(DimId::Overworld, pos).map(|e| e.layers),
                Some(4)
            );
            block_overlay_remove(DimId::Overworld, pos);

            // Arming with non-finite parameters is rejected rather than
            // stored.
            #[cfg(feature = "mod-suite")]
            {
                arm_weather_sunlight_rule(f32::NAN, 0.0);
                assert!(!weather_sunlight_tick_armed());
                arm_weather_sunlight_rule(-0.2, 0.4);
                assert!(weather_sunlight_tick_armed());
                disarm_weather_sunlight_rule();
                assert!(!weather_sunlight_tick_armed());
            }
        }
    }
}


#[cfg(all(test, megu_vanilla_data))]
mod w14_server_dedup_tags_tests {
    use super::*;

    #[test]
    fn beacon_base_block_uses_vanilla_tag() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        for name in [
            "minecraft:iron_block",
            "minecraft:gold_block",
            "minecraft:diamond_block",
            "minecraft:emerald_block",
            "minecraft:netherite_block",
        ] {
            assert!(
                beacon_base_block(reg, reg.state_of(name, None)),
                "{name} must be in #minecraft:beacon_base_blocks"
            );
        }
        assert!(!beacon_base_block(reg, reg.state_of("minecraft:stone", None)));
    }

    #[test]
    fn sponge_dry_replacement_dries_waterlogged_and_clears_water() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        let air = reg.state_of("minecraft:air", None);
        let water = reg.state_of("minecraft:water", None);
        let seagrass = reg.state_of("minecraft:seagrass", None);
        let stone = reg.state_of("minecraft:stone", None);
        let wet_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "waterlogged", "true");
        let dry_slab = reg.with_prop(wet_slab, "waterlogged", "false");

        assert_eq!(sponge_dry_replacement(reg, water), Some(air));
        assert_eq!(sponge_dry_replacement(reg, seagrass), Some(air));
        assert_eq!(sponge_dry_replacement(reg, wet_slab), Some(dry_slab));
        assert_eq!(sponge_dry_replacement(reg, dry_slab), None);
        assert_eq!(sponge_dry_replacement(reg, stone), None);
        assert_eq!(sponge_dry_replacement(reg, air), None);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod w24_world_mechanisms_tests {
    use super::*;

    #[test]
    fn budding_amethyst_advances_all_stages_and_respects_facing() {
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:air", true, false, false),
            Some("minecraft:small_amethyst_bud")
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:water", false, true, false),
            Some("minecraft:small_amethyst_bud")
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:small_amethyst_bud", false, false, true),
            Some("minecraft:medium_amethyst_bud")
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:medium_amethyst_bud", false, false, true),
            Some("minecraft:large_amethyst_bud")
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:large_amethyst_bud", false, false, true),
            Some("minecraft:amethyst_cluster")
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:small_amethyst_bud", false, false, false),
            None
        );
        assert_eq!(
            eval_budding_amethyst_next_stage("minecraft:amethyst_cluster", false, false, true),
            None
        );
    }

    #[test]
    fn chorus_flower_grows_upward_on_end_stone() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let dim = DimId::End;
        let (x, y, z) = (4100, 120, 4100);
        let air = reg.state_of("minecraft:air", None);
        for dx in -2..=2 {
            for dz in -2..=2 {
                for dy in -1..=3 {
                    set_block_dim(dim, x + dx, y + dy, z + dz, air);
                }
            }
        }
        set_block_dim(dim, x, y - 1, z, reg.state_of("minecraft:end_stone", None));
        let flower = reg.with_prop(reg.state_of("minecraft:chorus_flower", None), "age", "0");
        set_block_dim(dim, x, y, z, flower);
        assert!(p2_plant_random_tick(reg, dim, x, y, z, flower));
        assert_eq!(reg.name_of(block_at_dim(dim, x, y, z)), "minecraft:chorus_plant");
        assert_eq!(reg.name_of(block_at_dim(dim, x, y + 1, z)), "minecraft:chorus_flower");
    }

    #[test]
    fn growing_plant_heads_dispatch_and_extend() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        assert_eq!(
            growing_plant_head_spec("minecraft:cave_vines"),
            Some((-1, "minecraft:cave_vines_plant"))
        );
        assert_eq!(
            growing_plant_head_spec("minecraft:weeping_vines"),
            Some((-1, "minecraft:weeping_vines_plant"))
        );
        assert_eq!(
            growing_plant_head_spec("minecraft:twisting_vines"),
            Some((1, "minecraft:twisting_vines_plant"))
        );
        let dim = DimId::Overworld;
        let (x, y, z) = (4120, 180, 4120);
        let air = reg.state_of("minecraft:air", None);
        set_block_dim(dim, x, y + 1, z, air);
        let twisting = reg.with_prop(reg.state_of("minecraft:twisting_vines", None), "age", "0");
        set_block_dim(dim, x, y, z, twisting);
        let mut grew = false;
        for _ in 0..128 {
            let cur = block_at_dim(dim, x, y, z);
            assert!(p2_plant_random_tick(reg, dim, x, y, z, cur));
            if reg.name_of(block_at_dim(dim, x, y + 1, z)) == "minecraft:twisting_vines" {
                assert_eq!(
                    reg.name_of(block_at_dim(dim, x, y, z)),
                    "minecraft:twisting_vines_plant"
                );
                grew = true;
                break;
            }
        }
        assert!(grew, "twisting_vines must extend upward into air");
    }

    #[test]
    fn mangrove_propagule_hanging_advances_age() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, y, z) = (4140, 180, 4140);
        let mut prop = reg.state_of("minecraft:mangrove_propagule", None);
        prop = reg.with_prop(prop, "hanging", "true");
        prop = reg.with_prop(prop, "age", "0");
        set_block_dim(dim, x, y, z, prop);
        let mut advanced = false;
        for _ in 0..128 {
            let cur = block_at_dim(dim, x, y, z);
            assert!(p2_plant_random_tick(reg, dim, x, y, z, cur));
            if reg.get_prop(block_at_dim(dim, x, y, z), "age").as_deref() == Some("1") {
                advanced = true;
                break;
            }
        }
        assert!(advanced, "hanging mangrove_propagule must mature age");
    }

    #[test]
    fn mushroom_spreads_on_mycelium_and_respects_density_cap() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, y, z) = (4160, 180, 4160);
        let air = reg.state_of("minecraft:air", None);
        let mycelium = reg.state_of("minecraft:mycelium", None);
        let mushroom = reg.state_of("minecraft:red_mushroom", None);
        for dx in -4..=4 {
            for dz in -4..=4 {
                set_block_dim(dim, x + dx, y - 1, z + dz, mycelium);
                for dy in 0..=1 {
                    set_block_dim(dim, x + dx, y + dy, z + dz, air);
                }
            }
        }
        set_block_dim(dim, x, y, z, mushroom);
        let mut spread = false;
        for _ in 0..512 {
            assert!(p2_plant_random_tick(reg, dim, x, y, z, mushroom));
            let count: usize = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
                .filter(|&(dx, dz)| {
                    reg.name_of(block_at_dim(dim, x + dx, y, z + dz)) == "minecraft:red_mushroom"
                })
                .count();
            if count > 1 {
                spread = true;
                break;
            }
        }
        assert!(spread, "red_mushroom must spread onto adjacent mycelium");
    }

    #[test]
    fn nether_portal_nylium_redstone_ore_and_lava_random_ticks() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (x, y, z) = (4180, 180, 4180);

        // Nylium decays to netherrack under an opaque block.
        let nylium = reg.state_of("minecraft:crimson_nylium", None);
        set_block_dim(dim, x, y, z, nylium);
        set_block_dim(dim, x, y + 1, z, reg.state_of("minecraft:stone", None));
        assert!(p2_plant_random_tick(reg, dim, x, y, z, nylium));
        assert_eq!(reg.name_of(block_at_dim(dim, x, y, z)), "minecraft:netherrack");

        // Lit redstone ore extinguishes on random tick.
        let lit_ore = reg.with_prop(reg.state_of("minecraft:redstone_ore", None), "lit", "true");
        set_block_dim(dim, x + 2, y, z, lit_ore);
        assert!(p2_plant_random_tick(reg, dim, x + 2, y, z, lit_ore));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, x + 2, y, z), "lit").as_deref(),
            Some("false")
        );

        // Nether portal claims random-tick dispatch without panicking under Peaceful.
        let prev_diff = DIFFICULTY.swap(0, Ordering::Relaxed);
        let portal = reg.state_of("minecraft:nether_portal", None);
        set_block_dim(dim, x + 4, y, z, portal);
        assert!(p2_plant_random_tick(reg, dim, x + 4, y, z, portal));
        DIFFICULTY.store(prev_diff, Ordering::Relaxed);

        // Lava ignites adjacent flammable planks when doFireTick=1.
        let prev_fire = GR_DO_FIRE_TICK.swap(1, Ordering::Relaxed);
        let lava = reg.state_of("minecraft:lava", None);
        let planks = reg.state_of("minecraft:oak_planks", None);
        let air = reg.state_of("minecraft:air", None);
        for dx in -1..=1 {
            for dz in -1..=1 {
                set_block_dim(dim, x + 10 + dx, y, z + dz, planks);
                set_block_dim(dim, x + 10 + dx, y + 1, z + dz, air);
                set_block_dim(dim, x + 10 + dx, y + 2, z + dz, air);
            }
        }
        set_block_dim(dim, x + 10, y, z, lava);
        let mut ignited = false;
        for _ in 0..128 {
            assert!(p2_plant_random_tick(reg, dim, x + 10, y, z, lava));
            if (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    (1..=2).any(|dy| {
                        reg.name_of(block_at_dim(dim, x + 10 + dx, y + dy, z + dz))
                            == "minecraft:fire"
                    })
                })
            }) {
                ignited = true;
                break;
            }
        }
        GR_DO_FIRE_TICK.store(prev_fire, Ordering::Relaxed);
        assert!(ignited, "lava random tick must ignite nearby flammable planks");
    }

    #[test]
    fn bell_and_sculk_catalyst_block_entity_server_ticks() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };

        // BellBlockEntity: 5-tick shake delay -> 40-tick resonation -> HighlightRaiders; stops shaking at 50 ticks.
        let mut bell = BellBlockEntity {
            ticks: 0,
            shaking: true,
            resonating: false,
            resonation_ticks: 0,
        };
        let mut highlighted = false;
        for _ in 0..55 {
            if bell.server_tick(true) == BellTickOutcome::HighlightRaiders {
                highlighted = true;
            }
        }
        assert!(highlighted, "bell must emit HighlightRaiders after resonation");
        assert!(!bell.shaking && !bell.resonating);
        assert_eq!(bell.server_tick(true), BellTickOutcome::Idle);

        // SculkCatalystBlockEntity: bloom decays bloom=true -> bloom=false and cursor converts sculk_replaceable stone to sculk.
        let dim = DimId::Overworld;
        let (x, y, z) = (4200, 180, 4200);
        let cat = reg.with_prop(reg.state_of("minecraft:sculk_catalyst", None), "bloom", "true");
        set_block_dim(dim, x, y, z, cat);
        set_block_dim(dim, x, y - 1, z, reg.state_of("minecraft:stone", None));
        {
            let mut catalysts = sculk_catalyst_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            catalysts.insert(
                (dim, x, y, z),
                SculkCatalystBlockEntity {
                    bloom_ticks: 2,
                    cursors: vec![SculkChargeCursor {
                        pos: (x, y, z),
                        charge: 1,
                        update_delay: 0,
                    }],
                },
            );
        }
        tick_sculk_catalyst_block_entities(Some(reg), dim);
        assert_eq!(reg.name_of(block_at_dim(dim, x, y - 1, z)), "minecraft:sculk");
        assert_eq!(
            reg.get_prop(block_at_dim(dim, x, y, z), "bloom").as_deref(),
            Some("true")
        );
        tick_sculk_catalyst_block_entities(Some(reg), dim);
        assert_eq!(
            reg.get_prop(block_at_dim(dim, x, y, z), "bloom").as_deref(),
            Some("false")
        );
        sculk_catalyst_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(dim, x, y, z));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn phase22_ice_wither_conduit_and_sculk_catalyst_contracts() {
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().expect("vanilla block registry");
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let ice = reg.state_of("minecraft:ice", None);
        let water = reg.state_of("minecraft:water", None);

        // 1) Ice break: melts over solid/liquid in survival without Silk Touch, stays air over air, Silk Touch, or Nether.
        let (ix, iy, iz) = (4300, 180, 4300);
        set_block_dim(dim, ix, iy - 1, iz, stone);
        assert_eq!(break_replacement_state_with_context(dim, (ix, iy, iz), ice, false, false), water);
        assert_eq!(break_replacement_state_with_context(dim, (ix, iy, iz), ice, false, true), 0);
        assert_eq!(break_replacement_state_with_context(dim, (ix, iy, iz), ice, true, false), 0);
        set_block_dim(dim, ix, iy - 1, iz, air);
        assert_eq!(break_replacement_state_with_context(dim, (ix, iy, iz), ice, false, false), 0);
        set_block_dim(DimId::Nether, ix, iy - 1, iz, stone);
        assert_eq!(break_replacement_state_with_context(DimId::Nether, (ix, iy, iz), ice, false, false), 0);
        set_block_dim(DimId::Nether, ix, iy - 1, iz, air);

        // 2) Wither summon: refused in Peaceful, succeeds in Normal using #minecraft:wither_summon_base_blocks (soul_soil).
        let prev_diff = DIFFICULTY.swap(0, Ordering::Relaxed);
        let (wx, wy, wz) = (4320, 180, 4320);
        let soul_soil = reg.state_of("minecraft:soul_soil", None);
        let skull = reg.state_of("minecraft:wither_skeleton_skull", None);
        for dx in 0..3 {
            set_block_dim(dim, wx + dx, wy + 2, wz, skull);
            set_block_dim(dim, wx + dx, wy + 1, wz, soul_soil);
        }
        set_block_dim(dim, wx + 1, wy, wz, soul_soil);
        set_block_dim(dim, wx, wy, wz, air);
        set_block_dim(dim, wx + 2, wy, wz, air);
        assert!(!consume_wither_pattern_at(dim, (wx + 1, wy + 2, wz)));
        DIFFICULTY.store(2, Ordering::Relaxed);
        assert!(consume_wither_pattern_at(dim, (wx + 1, wy + 2, wz)));
        assert_eq!(block_at_dim(dim, wx + 1, wy + 2, wz), air);
        DIFFICULTY.store(prev_diff, Ordering::Relaxed);
        let wither_eids: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|m| m.etype == 119 && m.dim == dim)
            .map(|m| m.eid)
            .collect();
        for eid in wither_eids {
            if let Some((mob, _)) = remove_live_mob(eid) {
                live_mount_forget(mob.eid);
            }
        }

        // 3) Conduit: set_block_dim immediately registers VanillaBlockEntity::Conduit and removes on break.
        let (cx, cy, cz) = (4340, 180, 4340);
        let conduit = reg.with_prop(reg.state_of("minecraft:conduit", None), "waterlogged", "true");
        set_block_dim(dim, cx, cy, cz, conduit);
        assert!(matches!(
            lock_world_block_entities().get(&(dim, cx, cy, cz)),
            Some(VanillaBlockEntity::Conduit(_))
        ));
        set_block_dim(dim, cx, cy, cz, air);
        assert!(!lock_world_block_entities().contains_key(&(dim, cx, cy, cz)));

        // 4) Sculk catalyst: set_block_dim registers catalyst, mob death triggers bloom=true and sculk spread.
        let (sx, sy, sz) = (4360, 180, 4360);
        let catalyst = reg.with_prop(reg.state_of("minecraft:sculk_catalyst", None), "bloom", "false");
        set_block_dim(dim, sx, sy - 1, sz, stone);
        set_block_dim(dim, sx + 1, sy - 1, sz, stone);
        set_block_dim(dim, sx, sy, sz, catalyst);
        assert!(notify_sculk_catalyst_mob_death(dim, [f64::from(sx) + 1.5, f64::from(sy), f64::from(sz) + 0.5], 5));
        assert_eq!(reg.get_prop(block_at_dim(dim, sx, sy, sz), "bloom").as_deref(), Some("true"));
        tick_sculk_catalyst_block_entities(Some(reg), dim);
        assert_eq!(reg.name_of(block_at_dim(dim, sx + 1, sy - 1, sz)), "minecraft:sculk");
        set_block_dim(dim, sx, sy, sz, air);
        set_block_dim(dim, sx, sy - 1, sz, air);
        set_block_dim(dim, sx + 1, sy - 1, sz, air);
    }
}
