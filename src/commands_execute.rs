use crate::brigadier::{
    ExecuteAnchor, ExecuteBlocksMode, ExecuteBossbarField, ExecuteCheck, ExecuteClause,
    ExecuteCommand, ExecuteConditionKind, ExecuteConditional, ExecuteCoordinate, ExecuteDataTarget,
    ExecuteHeightmap, ExecuteItemsTarget, ExecuteModifier, ExecuteNbtType, ExecutePosition,
    ExecuteRelation, ExecuteScoreComparison, ExecuteScoreTest, ExecuteStore, ExecuteStoreKind,
    ExecuteStoreTarget,
};
use crate::nbt::{NbtString, Tag as ExecTag};

// Legacy command handlers read the branch dimension and anchor through
// `cmd_dim` / `cmd_anchor`. Both overrides live only for the duration of
// their dispatch.
thread_local! {
    static EXEC_DIM: std::cell::Cell<Option<DimId>> = const { std::cell::Cell::new(None) };
    static EXEC_ANCHOR: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}
fn cmd_dim(ctx: &CmdCtx) -> DimId {
    EXEC_DIM
        .with(|d| d.get())
        .or_else(|| ctx.me.as_ref().map(|c| *c.dim.lock().unwrap_or_else(|e| e.into_inner())))
        .unwrap_or(DimId::Overworld)
}
fn cmd_anchor() -> u8 {
    EXEC_ANCHOR
        .with(std::cell::Cell::get)
        .unwrap_or(TP_ANCHOR_FEET)
}

/// Side-table recording `victim_eid -> last_attacker_eid` for
/// `LivingEntity#getLastHurtByMob` (`execute on attacker`).
const MAX_LAST_HURT_BY: usize = 4096;
static LAST_HURT_BY: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
fn last_hurt_by_store() -> &'static Mutex<HashMap<i32, i32>> {
    LAST_HURT_BY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn execute_last_attacker(victim_eid: i32) -> Option<i32> {
    last_hurt_by_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&victim_eid)
        .copied()
}

pub(crate) fn execute_note_last_attacker(victim_eid: i32, attacker_eid: i32) {
    if victim_eid == attacker_eid || attacker_eid < 0 {
        return;
    }
    let mut map = last_hurt_by_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_LAST_HURT_BY && !map.contains_key(&victim_eid) {
        map.clear();
    }
    map.insert(victim_eid, attacker_eid);
}

pub(crate) fn execute_clear_last_attacker(victim_eid: i32) {
    last_hurt_by_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&victim_eid);
}

// datapack `predicate/*.json` evaluation. The evaluator is
// `crate::chest_loot::condition_holds` — one owner for the whole 1.21.1
// `LootItemConditions` registry — and this module only projects an
// `/execute` source into the loot context vanilla seeds for it.
/// One datapack `predicate/*.json` document, evaluated by the single loot
/// condition owner in [`crate::chest_loot`].
///
/// Vanilla's `execute if predicate` seeds exactly two loot params — see
/// `ExecuteCommand.lambda$static$..(CommandSourceStack, Holder<LootItemCondition>)`:
/// `new LootParams.Builder(source.getLevel())
///      .withParameter(LootContextParams.ORIGIN, source.getPosition())
///      .withOptionalParameter(LootContextParams.THIS_ENTITY, source.getEntity())
///      .create(LootContextParamSets.COMMAND)` — so a condition needing any other
/// param (`TOOL`, `BLOCK_STATE`, `EXPLOSION_RADIUS`, the damage-source params,
/// `ENCHANTMENT_ACTIVE`) fails closed here exactly as it does in vanilla.
/// Everything the level supplies — `location_check` blocks and biomes,
/// `time_check`, `weather_check` — is read from the live world.
fn pred_eval(body: &str, source: &ExecuteSource) -> bool {
    let Some(condition) = crate::chest_loot::jparse(body.as_bytes()) else {
        return false;
    };
    let ctx = execute_loot_context(&condition, source);
    let resolvers = crate::chest_loot::builtin_loot_resolvers();
    // `new LootContext.Builder(params).create(Optional.empty())` leaves the
    // random source unseeded, so each evaluation draws fresh. The retired private
    // evaluator instead hashed the source position and the tick into a pseudo
    // probability, which made `random_chance` depend on where the command ran.
    let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
    crate::chest_loot::condition_holds(&condition, &ctx, &mut rng, &resolvers)
}

/// The loot context `/execute if predicate` evaluates against:
/// `LootContextParamSets.COMMAND`'s `ORIGIN` + `THIS_ENTITY` on top of the level
/// facts the same `LootContext` reaches through `getLevel()`.
fn execute_loot_context(
    condition: &crate::chest_loot::J,
    source: &ExecuteSource,
) -> crate::chest_loot::LootContext {
    let mut ctx = crate::chest_loot::LootContext::default();
    let [x, y, z] = source.position();
    let (bx, by, bz) = execute_block_pos([x, y, z]);
    let dim = source.dimension;
    ctx.world_time = Some(WORLD_TIME.load(Ordering::Relaxed) as i64);
    ctx.raining = Some(RAINING.load(Ordering::Relaxed) > 0);
    ctx.thundering = Some(THUNDERING.load(Ordering::Relaxed) > 0);
    // `location_check.predicate.biomes` reads the biome at `ORIGIN`; the world
    // keeps biomes on the 4x4x4 quart grid, the same cell `/fillbiome` writes.
    ctx.biome = effective_biome_name(dim, bx >> 2, by >> 2, bz >> 2);
    // `LocationCheck` reads `level.getBlockState(ORIGIN.offset(offsetX, offsetY,
    // offsetZ))`, so resolve exactly the offsets the document names plus the
    // origin itself.
    let mut offsets = std::collections::BTreeSet::new();
    offsets.insert((0, 0, 0));
    collect_location_offsets(condition, &mut offsets);
    for (ox, oy, oz) in offsets {
        if let Some(block) = execute_location_block(dim, bx + ox, by + oy, bz + oz) {
            ctx.location_blocks.insert((ox, oy, oz), block);
        }
    }
    let Some(entity) = source.entity.as_ref() else {
        return ctx;
    };
    // `THIS_ENTITY`.
    ctx.this_entity_type = Some(entity.kind().to_string());
    ctx.entity_scores
        .insert("this".to_string(), execute_scores_of(&entity.score_holder()));
    match entity {
        ExecuteEntity::Player(player) => {
            ctx.this_on_fire = player_fire_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&player.eid)
                .copied()
                .unwrap_or(0)
                > 0;
            ctx.this_is_baby = false;
            ctx.luck = attr_of(&format!("p:{}", player.name), "generic.luck") as f32;
            ctx.entity_names.insert("this".to_string(), player.name.clone());
        }
        ExecuteEntity::Mob(mob) => {
            ctx.this_on_fire =
                *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) > 0;
            ctx.this_is_baby = is_baby(mob.eid);
            if let Some(ExecTag::String(name)) = execute_entity_extra_nbt()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|m| m.get(&NbtString::text("CustomName")))
            {
                if let Ok(text) = name.to_utf8() {
                    ctx.entity_names.insert("this".to_string(), text);
                }
            }
        }
        // Drops, projectiles and the other tracked non-living entities carry
        // neither fact.
        ExecuteEntity::Other { .. } => {
            ctx.unproven_entity_flags.push("is_on_fire".to_string());
            ctx.unproven_entity_flags.push("is_baby".to_string());
        }
    }
    ctx
}

/// Bound on the block offsets one predicate may probe. `LocationCheck` offsets
/// are tiny in practice, and a document naming thousands of them is a pack bug
/// rather than a reason to fence a level read per offset.
const MAX_LOCATION_OFFSETS: usize = 64;

/// Every `(offsetX, offsetY, offsetZ)` triple a predicate document names.
///
/// Deliberately structural: it reads those three keys wherever they appear
/// instead of re-dispatching on condition ids, so what a condition *means* stays
/// in the one evaluator while what it needs from the world is one level up.
fn collect_location_offsets(
    value: &crate::chest_loot::J,
    out: &mut std::collections::BTreeSet<(i32, i32, i32)>,
) {
    use crate::chest_loot::J;
    if out.len() >= MAX_LOCATION_OFFSETS {
        return;
    }
    match value {
        J::Obj(fields) => {
            let offset = |key: &str| {
                fields
                    .iter()
                    .find(|(name, _)| name == key)
                    .map_or(0.0, |(_, held)| held.num()) as i32
            };
            if fields
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "offsetX" | "offsetY" | "offsetZ"))
            {
                out.insert((offset("offsetX"), offset("offsetY"), offset("offsetZ")));
            }
            for (_, held) in fields {
                collect_location_offsets(held, out);
            }
        }
        J::Arr(items) => {
            for item in items {
                collect_location_offsets(item, out);
            }
        }
        _ => {}
    }
}

/// `LocationCheck`'s `BlockPredicate` input at one world position: the block id
/// and the state properties the block registry reports for that state.
fn execute_location_block(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> Option<(String, std::collections::BTreeMap<String, String>)> {
    let state = block_at_dim(dim, x, y, z);
    let reg = breg()?;
    Some((
        reg.name_of(state).to_string(),
        reg.properties_of(state)?.into_iter().collect(),
    ))
}

/// `EntityHasScoreCondition`'s input: every objective the holder actually holds
/// a score in. An objective it holds none in is absent from the map, which the
/// evaluator reads as `Scoreboard.getPlayerScoreInfo` answering `null`.
fn execute_scores_of(holder: &str) -> std::collections::BTreeMap<String, i32> {
    let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = std::collections::BTreeMap::new();
    for (objective, scores) in &board.scores {
        if let Some(score) = scores.get(holder) {
            out.insert(objective.clone(), score.value);
        }
    }
    out
}

const EXECUTE_DEPTH_LIMIT: u32 = 16;

thread_local! {
    static EXEC_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
enum ExecuteEntity {
    Player(Arc<Client>),
    Mob(Arc<Mob>),
    Other {
        id: i32,
        kind: &'static str,
        pos: [f64; 3],
        owner: Option<i32>,
        dimension: DimId,
    },
}

impl ExecuteEntity {
    fn id(&self) -> i32 {
        match self {
            Self::Player(player) => player.eid,
            Self::Mob(mob) => mob.eid,
            Self::Other { id, .. } => *id,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Player(_) => "minecraft:player",
            Self::Mob(mob) => {
                entity_spec_by_id(mob.etype).map_or("minecraft:unknown", |spec| spec.name)
            }
            Self::Other { kind, .. } => kind,
        }
    }

    fn dimension(&self) -> DimId {
        match self {
            Self::Player(player) => *player.dim.lock().unwrap_or_else(|e| e.into_inner()),
            Self::Mob(mob) => mob.dim,
            Self::Other { dimension, .. } => *dimension,
        }
    }

    fn location(&self) -> ([f64; 3], [f64; 2]) {
        let (x, y, z, yaw, pitch) = match self {
            Self::Player(player) => {
                let (x, y, z, yaw, pitch, _) = *player.pos.lock().unwrap_or_else(|e| e.into_inner());
                (x, y, z, yaw, pitch)
            }
            Self::Mob(mob) => *mob.pos.lock().unwrap_or_else(|e| e.into_inner()),
            Self::Other { pos, .. } => return (*pos, [0.0; 2]),
        };
        ([x, y, z], [f64::from(yaw), f64::from(pitch)])
    }

    fn eye_height(&self) -> f64 {
        f64::from(match self {
            Self::Player(player) => {
                let sneaking = *player.sneaking.lock().unwrap_or_else(|e| e.into_inner());
                let flying = *player.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
                player_eye_height(sneaking, flying)
            }
            Self::Mob(mob) => entity_eye_height_1211(mob.etype),
            Self::Other { kind, .. } => {
                entity_spec_by_name(kind).map_or(0.0, |spec| spec.eye_height)
            }
        })
    }

    fn health(&self) -> Option<f32> {
        match self {
            Self::Player(player) => Some(*player.hp.lock().unwrap_or_else(|e| e.into_inner())),
            Self::Mob(mob) => entity_spec_by_id(mob.etype)
                .is_some_and(|spec| spec.max_health > 0.0)
                .then(|| *mob.hp.lock().unwrap_or_else(|e| e.into_inner())),
            Self::Other { .. } => None,
        }
    }

    fn tag_key(&self) -> String {
        match self {
            Self::Player(player) => format!("p:{}", player.name),
            Self::Mob(mob) => format!("e:{}", mob.eid),
            Self::Other { id, kind, .. } => {
                let prefix = match *kind {
                    "minecraft:item" => 'd',
                    "minecraft:tnt" => 't',
                    "minecraft:arrow" | "minecraft:trident" | "minecraft:spectral_arrow" => 'a',
                    "minecraft:ender_pearl" => 'p',
                    "minecraft:fishing_bobber" => 'b',
                    "minecraft:experience_orb" => 'x',
                    "minecraft:snowball" | "minecraft:egg" | "minecraft:experience_bottle" => 's',
                    "minecraft:eye_of_ender" => 'y',
                    "minecraft:firework_rocket" => 'f',
                    "minecraft:area_effect_cloud" => 'c',
                    "minecraft:potion" => 'o',
                    "minecraft:wind_charge"
                    | "minecraft:fireball"
                    | "minecraft:small_fireball"
                    | "minecraft:dragon_fireball"
                    | "minecraft:wither_skull" => 'l',
                    _ => 'e',
                };
                format!("{prefix}:{id}")
            }
        }
    }

    fn score_holder(&self) -> String {
        let uuid = match self {
            Self::Player(player) => return player.name.clone(),
            Self::Mob(mob) => u128::from_be_bytes(mob.uuid),
            Self::Other { id, .. } => *id as u128,
        };
        format!(
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            uuid >> 96,
            (uuid >> 80) & 0xffff,
            (uuid >> 64) & 0xffff,
            (uuid >> 48) & 0xffff,
            uuid & 0xffff_ffff_ffff
        )
    }

    /// Vanilla `execute on <relation>`: the entities this one is related to.
    /// Every relation but `passengers` names at most one entity, and an empty
    /// answer means the relation has no target, so the clause forks no source.
    fn related(&self, relation: ExecuteRelation) -> Vec<i32> {
        use ExecuteRelation::*;
        let nbt_owner_eid = |eid: i32| -> Option<i32> {
            let owner_from = |tag: &ExecTag| -> Option<[u8; 16]> {
                match tag {
                    ExecTag::IntArray(a) if a.len() == 4 => {
                        let mut bytes = [0u8; 16];
                        for (i, w) in a.iter().enumerate() {
                            bytes[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
                        }
                        Some(bytes)
                    }
                    _ => None,
                }
            };
            let bytes = {
                let extra = execute_entity_extra_nbt()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                extra
                    .get(&eid)
                    .and_then(|fields| fields.get(&NbtString::text("Owner")))
                    .and_then(owner_from)
            }
            .or_else(|| {
                let extras = data_entity_extras()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                extras
                    .get(&self.tag_key())
                    .or_else(|| extras.get(&format!("e:{eid}")))
                    .and_then(|t| t.get("Owner"))
                    .and_then(owner_from)
            })?;
            if let Some(p) = client_snapshot().iter().find(|c| c.uuid == bytes) {
                return Some(p.eid);
            }
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|m| m.uuid == bytes)
                .map(|m| m.eid)
        };
        match relation {
            Origin => match self {
                Self::Other {
                    owner: Some(owner), ..
                } if *owner > 0 => vec![*owner],
                Self::Other { .. } | Self::Mob(_) => nbt_owner_eid(self.id()).into_iter().collect(),
                _ => Vec::new(),
            },
            Owner => self
                .pet_owner()
                .or_else(|| nbt_owner_eid(self.id()))
                .into_iter()
                .collect(),
            Target => self.mob_target().into_iter().collect(),
            // `LivingEntity#getLastHurtByMob`: resolves the most recent living
            // attacker recorded in `LAST_HURT_BY` (empty before any hurt lands).
            Attacker => execute_last_attacker(self.id()).into_iter().collect(),
            Controller => execute_controlling_passenger(self.id())
                .into_iter()
                .collect(),
            Leasher => execute_leasher(self.id()).into_iter().collect(),
            Passengers => execute_passengers(self.id()),
            Vehicle => vehicle_of(self.id()).into_iter().collect(),
        }
    }

    /// `OwnableEntity#getOwner` — the tamed pet whose live behavior state
    /// carries an owner (wolf, cat, parrot).
    fn pet_owner(&self) -> Option<i32> {
        let Self::Mob(mob) = self else {
            return None;
        };
        let owner = {
            let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            match states.get(&mob.eid)?.behavior.as_ref()? {
                MobBehaviorState::Wolf(pet)
                | MobBehaviorState::Cat(pet)
                | MobBehaviorState::Parrot(pet) => pet.owner?,
                _ => return None,
            }
        };
        client_snapshot()
            .iter()
            .find(|player| player.uuid == owner)
            .map(|player| player.eid)
    }

    /// `Mob#getTarget` — the warden is the only mob whose target is tracked as
    /// live state here.
    fn mob_target(&self) -> Option<i32> {
        let Self::Mob(mob) = self else {
            return None;
        };
        let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
        match states.get(&mob.eid)?.behavior.as_ref()? {
            MobBehaviorState::Warden(warden) => warden.target,
            _ => None,
        }
    }
}

/// `Entity#getControllingPassenger` over the live mount graph: Vanilla's boat,
/// minecart and rideable mob answer the first seat only when a player holds it,
/// which is the same driver the live vehicle tick steers by.
fn execute_controlling_passenger(vehicle: i32) -> Option<i32> {
    let first = execute_passengers(vehicle).into_iter().next()?;
    client_snapshot()
        .iter()
        .any(|player| player.eid == first)
        .then_some(first)
}

/// `Leashable#getLeashHolder` while the lead is tied to a live entity. A lead
/// hitched to a fence post holds a `leash_knot` entity, which this server keeps
/// out of the selector universe, so it answers "no leasher".
fn execute_leasher(eid: i32) -> Option<i32> {
    match entity_tethers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .map(|tether| tether.anchor)
    {
        Some(TetherAnchor::Entity(holder)) => Some(holder),
        _ => None,
    }
}

/// `Entity#getPassengers` in seat order — the one relation `execute on` fans
/// out over, one forked source per passenger.
fn execute_passengers(vehicle: i32) -> Vec<i32> {
    mounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry
        .passengers_of(vehicle)
        .to_vec()
}

fn execute_entities() -> Vec<ExecuteEntity> {
    let mut entities: Vec<_> = client_snapshot()
        .into_iter()
        .map(ExecuteEntity::Player)
        .collect();
    entities.extend(
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .map(ExecuteEntity::Mob),
    );
    macro_rules! add_entities {
        ($registry:ident, $kind:literal, $owner:expr) => {
            entities.extend(
                $registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|e| ExecuteEntity::Other {
                        id: e.eid,
                        kind: concat!("minecraft:", $kind),
                        pos: [e.x, e.y, e.z],
                        owner: ($owner)(e),
                        dimension: DimId::Overworld,
                    }),
            );
        };
    }
    add_entities!(drops, "item", |_: &Drop| None);
    add_entities!(primed, "tnt", |_: &Primed| None);
    add_entities!(falling, "falling_block", |_: &Fall| None);
    add_entities!(pearls, "ender_pearl", |p: &Pearl| Some(p.owner));
    add_entities!(bobbers, "fishing_bobber", |b: &Bobber| Some(b.owner));
    add_entities!(xps, "experience_orb", |_: &Xp| None);
    let arrow_raw: Vec<_> = arrows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|a| {
            (
                a.eid,
                match a.kind {
                    1 => "minecraft:trident",
                    2 => "minecraft:spectral_arrow",
                    _ => "minecraft:arrow",
                },
                [a.x, a.y, a.z],
                a.owner,
            )
        })
        .collect();
    let sb_raw: Vec<_> = snowballs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|s| {
            (
                s.eid,
                match s.kind {
                    ThrownKind::Snowball => "minecraft:snowball",
                    ThrownKind::Egg => "minecraft:egg",
                    ThrownKind::ExperienceBottle => "minecraft:experience_bottle",
                },
                [s.x, s.y, s.z],
                s.owner,
            )
        })
        .collect();
    let fw_raw: Vec<_> = fireworks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|f| (f.eid, [f.x, f.y, f.z], f.owner))
        .collect();
    if !arrow_raw.is_empty() || !sb_raw.is_empty() || !fw_raw.is_empty() {
        let dims = entity_dims().read().unwrap_or_else(|e| e.into_inner());
        for (id, kind, pos, owner) in arrow_raw {
            entities.push(ExecuteEntity::Other {
                id,
                kind,
                pos,
                owner: Some(owner),
                dimension: dims.get(&id).copied().unwrap_or(DimId::Overworld),
            });
        }
        for (id, kind, pos, owner) in sb_raw {
            entities.push(ExecuteEntity::Other {
                id,
                kind,
                pos,
                owner: Some(owner),
                dimension: dims.get(&id).copied().unwrap_or(DimId::Overworld),
            });
        }
        for (id, pos, owner) in fw_raw {
            entities.push(ExecuteEntity::Other {
                id,
                kind: "minecraft:firework_rocket",
                pos,
                owner: Some(owner),
                dimension: dims.get(&id).copied().unwrap_or(DimId::Overworld),
            });
        }
    }
    entities.extend(
        eyes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|e| ExecuteEntity::Other {
                id: e.eid,
                kind: "minecraft:eye_of_ender",
                pos: [e.x, e.y, e.z],
                owner: None,
                dimension: DimId::Overworld,
            }),
    );
    entities.extend(
        live_potion_clouds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|c| ExecuteEntity::Other {
                id: c.eid,
                kind: "minecraft:area_effect_cloud",
                pos: [c.x, c.y, c.z],
                owner: Some(c.owner),
                dimension: c.dim,
            }),
    );
    entities.extend(
        live_potion_projectiles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|p| ExecuteEntity::Other {
                id: p.eid,
                kind: "minecraft:potion",
                pos: [p.x, p.y, p.z],
                owner: Some(p.owner),
                dimension: p.dim,
            }),
    );
    entities.extend(
        live_mob_projectiles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|projectile| ExecuteEntity::Other {
                id: projectile.eid,
                kind: entity_spec_by_id(projectile.entity_type())
                    .map_or("minecraft:unknown", |spec| spec.name),
                pos: projectile.pos,
                owner: Some(projectile.owner),
                dimension: projectile.dim,
            }),
    );
    entities
}

#[derive(Clone)]
struct ExecuteSource {
    ctx: CmdCtx,
    entity: Option<ExecuteEntity>,
    dimension: DimId,
    rotation: [f64; 2],
    anchor: ExecuteAnchor,
    permission_level: u8,
}

impl ExecuteSource {
    fn new(ctx: &CmdCtx) -> Self {
        let entity = ctx.me.clone().map(ExecuteEntity::Player);
        let rotation = entity
            .as_ref()
            .map_or([0.0; 2], |entity| entity.location().1);
        Self {
            ctx: ctx.clone(),
            entity,
            rotation,
            dimension: cmd_dim(ctx),
            anchor: ExecuteAnchor::Feet,
            permission_level: command_permission_level(ctx.me.as_ref()),
        }
    }

    fn position(&self) -> [f64; 3] {
        [self.ctx.x, self.ctx.y, self.ctx.z]
    }

    fn set_position(&mut self, [x, y, z]: [f64; 3]) {
        (self.ctx.x, self.ctx.y, self.ctx.z) = (x, y, z);
    }

    fn set_entity(&mut self, entity: ExecuteEntity) {
        // Switching the executor entity updates `ctx.me` for `@s`/feedback
        // while `self.permission_level` stays pinned to the invoking source
        // (passed into `run_command_outcome_level` via `PINNED_COMMAND_LEVEL`),
        // so `execute as <non-op|mob>` keeps OP/console authority without
        // letting a non-OP escalate via `execute as <op>`.
        self.ctx.me = match &entity {
            ExecuteEntity::Player(player) => Some(player.clone()),
            _ => None,
        };
        self.entity = Some(entity);
    }

    fn anchor_position(&self) -> [f64; 3] {
        let [x, mut y, z] = self.position();
        if self.anchor == ExecuteAnchor::Eyes {
            y += self.entity.as_ref().map_or(0.0, ExecuteEntity::eye_height);
        }
        [x, y, z]
    }

    fn resolve_position(&self, pos: ExecutePosition) -> Result<[f64; 3], String> {
        use ExecuteCoordinate::*;
        let coords = [pos.x, pos.y, pos.z];
        let out = if let [Local(left), Local(up), Local(forward)] = coords {
            let [yaw, pitch] = self.rotation.map(f64::to_radians);
            let (sy, cy) = yaw.sin_cos();
            let (sp, cp) = pitch.sin_cos();
            let [x, y, z] = self.anchor_position();
            [
                x + left * cy - up * sy * sp - forward * sy * cp,
                y + up * cp - forward * sp,
                z + left * sy + up * cy * sp + forward * cy * cp,
            ]
        } else {
            let [x, y, z] = self.position();
            [
                execute_world_coordinate(pos.x, x)?,
                execute_world_coordinate(pos.y, y)?,
                execute_world_coordinate(pos.z, z)?,
            ]
        };
        if !out.into_iter().all(f64::is_finite) {
            return Err("Invalid execute position".into());
        }
        Ok(out)
    }

    fn block_position(&self, pos: ExecutePosition) -> Result<BlockPos, String> {
        Ok(execute_block_pos(self.resolve_position(pos)?))
    }

    fn face(&mut self, target: [f64; 3]) {
        let [x, y, z] = self.anchor_position();
        let [dx, dy, dz] = [target[0] - x, target[1] - y, target[2] - z];
        self.rotation = [
            -dx.atan2(dz).to_degrees(),
            -dy.atan2(dx.hypot(dz)).to_degrees(),
        ];
    }

    fn select(&self, target: &str) -> Result<Vec<ExecuteEntity>, String> {
        if target == "@s" {
            return Ok(self.entity.iter().cloned().collect());
        }
        if !target.starts_with('@') {
            return Ok(client_snapshot()
                .into_iter()
                .find(|player| player.name == target)
                .map(ExecuteEntity::Player)
                .into_iter()
                .collect());
        }
        let spec =
            brigadier::SelectorSpec::parse(target, |kind| entity_spec_by_name(kind).is_some())?;
        let mut entities = execute_entities();
        if let Some(entity) = self
            .entity
            .as_ref()
            .filter(|entity| !entities.iter().any(|other| other.id() == entity.id()))
        {
            entities.push(entity.clone());
        }

        let tag_snapshot = tags().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let entity_tags: Vec<Vec<&str>> = entities
            .iter()
            .map(|entity| {
                tag_snapshot
                    .get(&entity.tag_key())
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .collect()
            })
            .collect();
        let requested_type_tags: Vec<String> = spec
            .filters()
            .iter()
            .filter_map(|filter| match filter {
                brigadier::SelectorFilter::Type { id, tag: true, .. } => {
                    Some(canonical_resource_id(id))
                }
                _ => None,
            })
            .collect();
        let resolved_type_tags: Vec<(String, HashSet<String>)> = requested_type_tags
            .iter()
            .map(|tag_id| {
                let members: Vec<String> = datapack_tag_members_loaded("entity_type", tag_id)
                    .or_else(|| datapack_tag_members_loaded("entity_types", tag_id))
                    .unwrap_or_else(|| builtin_entity_type_tag_members(tag_id));
                let set = members
                    .into_iter()
                    .map(|m| canonical_resource_id(&m))
                    .collect();
                (tag_id.clone(), set)
            })
            .collect();
        let entity_type_tags: Vec<Vec<&str>> = if resolved_type_tags.is_empty() {
            Vec::new()
        } else {
            entities
                .iter()
                .map(|entity| {
                    let kind = canonical_resource_id(entity.kind());
                    resolved_type_tags
                        .iter()
                        .filter_map(|(tag_id, members)| {
                            members.contains(&kind).then_some(tag_id.as_str())
                        })
                        .collect()
                })
                .collect()
        };
        let score_filters: Vec<_> = spec
            .filters()
            .iter()
            .filter_map(|filter| match filter {
                brigadier::SelectorFilter::Scores(scores) => Some(scores.keys()),
                _ => None,
            })
            .flatten()
            .collect();
        let score_snapshot: Vec<HashMap<&str, i32>> = {
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            entities
                .iter()
                .map(|entity| {
                    let holder = entity.score_holder();
                    score_filters
                        .iter()
                        .filter_map(|objective| {
                            board
                                .get(&holder, objective)
                                .map(|score| (objective.as_str(), score))
                        })
                        .collect()
                })
                .collect()
        };

        let advancement_filters: Vec<&str> = spec
            .filters()
            .iter()
            .filter_map(|filter| match filter {
                brigadier::SelectorFilter::Advancements(map) => {
                    Some(map.keys().map(String::as_str))
                }
                _ => None,
            })
            .flatten()
            .collect();
        let entity_nbt: Vec<_> = if spec
            .filters()
            .iter()
            .any(|filter| matches!(filter, brigadier::SelectorFilter::Nbt { .. }))
        {
            entities
                .iter()
                .map(|entity| {
                    brigadier::SelectorNbt::parse(&execute_tag_snbt(&data_entity_root(entity)))
                        .ok()
                })
                .collect()
        } else {
            Vec::new()
        };
        // Vanilla `@a[team=red]` reads the scoreboard team that owns each
        // candidate's score-holder name; `p3b_team_of` is that registry.
        let entity_teams: Vec<Option<String>> = entities
            .iter()
            .map(|entity| p3b_team_of(&entity.score_holder()))
            .collect();
        let entity_names: Vec<String> = {
            let custom = mob_custom_names().lock().unwrap_or_else(|e| e.into_inner());
            entities
                .iter()
                .map(|entity| match entity {
                    ExecuteEntity::Player(player) => player.name.clone(),
                    ExecuteEntity::Mob(mob) => custom
                        .get(&mob.eid)
                        .map(|raw| {
                            let s = raw.trim();
                            match jparse(s.as_bytes()) {
                                Some(J::Str(t)) => return t,
                                Some(J::Obj(entries)) => {
                                    if let Some((_, J::Str(t))) =
                                        entries.into_iter().find(|(k, _)| k == "text")
                                    {
                                        return t;
                                    }
                                }
                                _ => {}
                            }
                            s.trim_matches('"').to_owned()
                        })
                        .unwrap_or_else(|| {
                            entity.kind().trim_start_matches("minecraft:").to_owned()
                        }),
                    _ => entity.kind().trim_start_matches("minecraft:").to_owned(),
                })
                .collect()
        };
        let candidates: Vec<_> = entities
            .iter()
            .zip(&entity_tags)
            .zip(score_snapshot)
            .enumerate()
            .map(|(index, ((entity, tags), scores))| {
                let (position, [yaw, pitch]) = entity.location();
                let (name, level, gamemode) = match entity {
                    ExecuteEntity::Player(player) => {
                        use brigadier::SelectorGameMode::*;
                        let mode = match *player.gm.lock().unwrap_or_else(|e| e.into_inner()) {
                            1 => Creative,
                            2 => Adventure,
                            3 => Spectator,
                            _ => Survival,
                        };
                        (
                            entity_names[index].as_str(),
                            Some(
                                player_mechanism_sessions()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&player.eid)
                                    .map_or(0, |session| session.xp_bar.0),
                            ),
                            Some(mode),
                        )
                    }
                    _ => (entity_names[index].as_str(), None, None),
                };
                let bounds = entity_spec_by_name(entity.kind()).map(|spec| {
                    let [x, y, z] = position;
                    let r = f64::from(spec.width) / 2.0;
                    [
                        [x - r, y, z - r],
                        [x + r, y + f64::from(spec.height), z + r],
                    ]
                });
                let health = entity.health();
                let advancements = match entity {
                    ExecuteEntity::Player(player) if !advancement_filters.is_empty() => {
                        let tracker = player_advancements()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let player_rows = tracker.progress.get(&player.name);
                        let mut map = HashMap::with_capacity(advancement_filters.len());
                        for &req_id in &advancement_filters {
                            if let Some(def) = tracker.definition(req_id) {
                                let done = tracker.criteria_complete(&player.name, def);
                                let earned = player_rows.and_then(|rows| rows.get(def.id));
                                let criteria = def
                                    .requirements
                                    .iter()
                                    .copied()
                                    .flatten()
                                    .map(|&c| (c, earned.is_some_and(|m| m.contains_key(c))))
                                    .collect();
                                map.insert(
                                    def.id,
                                    brigadier::SelectorAdvancementProgress { done, criteria },
                                );
                            }
                        }
                        map
                    }
                    _ => HashMap::new(),
                };
                brigadier::SelectorCandidate {
                    id: entity.id(),
                    name,
                    entity_type: entity.kind(),
                    position,
                    dimension: entity.dimension().dimension_id(),
                    bounds,
                    alive: health.is_none_or(|hp| hp > 0.0),
                    living: health.is_some(),
                    yaw: yaw as f32,
                    pitch: pitch as f32,
                    level,
                    gamemode,
                    tags,
                    type_tags: entity_type_tags
                        .get(index)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                    scores,
                    advancements,
                    nbt: entity_nbt.get(index).and_then(Option::as_ref),
                    team: entity_teams
                        .get(index)
                        .and_then(|team| team.as_deref()),
                }
            })
            .collect();
        let source = brigadier::SelectorSource {
            position: self.position(),
            dimension: self.dimension.dimension_id(),
            executor: self.entity.as_ref().map(ExecuteEntity::id),
        };
        let by_id: HashMap<_, _> = entities
            .iter()
            .map(|entity| (entity.id(), entity))
            .collect();
        Ok(brigadier::select_entities(
            &spec,
            &source,
            &candidates,
            |candidate, id| {
                let mut source = self.clone();
                source.set_entity((*by_id.get(&candidate.id)?).clone());
                source.set_position(candidate.position);
                source.dimension = source.entity.as_ref()?.dimension();
                execute_predicate(id, &source)
            },
            |len| (world_rng::next_u64() % len as u64) as usize,
        )
        .into_iter()
        .filter_map(|candidate| by_id.get(&candidate.id).map(|entity| (*entity).clone()))
        .collect())
    }

    fn score_holders(&self, target: &str, objective: &str) -> Result<Vec<String>, String> {
        if target.starts_with('@') {
            return Ok(self
                .select(target)?
                .iter()
                .map(ExecuteEntity::score_holder)
                .collect());
        }
        if target == "*" {
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            let mut holders: Vec<_> = board
                .scores
                .get(objective)
                .into_iter()
                .flat_map(|scores| scores.keys().cloned())
                .collect();
            holders.sort_unstable();
            return Ok(holders);
        }
        Ok(scoreboard_holders(target, self.ctx.me.as_ref()))
    }

    fn modify(mut self, modifier: &ExecuteModifier) -> Result<Vec<Self>, String> {
        use ExecuteModifier::*;
        match modifier {
            As { targets }
            | At { targets }
            | PositionedAs { targets }
            | RotatedAs { targets }
            | FacingEntity { targets, .. } => {
                return self.select(targets).map(|entities| {
                    entities
                        .into_iter()
                        .map(|entity| {
                            let mut source = self.clone();
                            let (mut position, rotation) = entity.location();
                            match modifier {
                                As { .. } => source.set_entity(entity),
                                At { .. } => {
                                    source.set_position(position);
                                    source.rotation = rotation;
                                    source.dimension = entity.dimension();
                                }
                                PositionedAs { .. } => source.set_position(position),
                                RotatedAs { .. } => source.rotation = rotation,
                                FacingEntity { anchor, .. } => {
                                    if *anchor == ExecuteAnchor::Eyes {
                                        position[1] += entity.eye_height();
                                    }
                                    source.face(position);
                                }
                                _ => unreachable!(),
                            }
                            source
                        })
                        .collect()
                });
            }
            Positioned { pos } => {
                self.set_position(self.resolve_position(*pos)?);
                self.anchor = ExecuteAnchor::Feet;
            }
            PositionedOver { heightmap } => {
                use crate::block_registry::HeightmapKind;
                let kind = match heightmap {
                    ExecuteHeightmap::WorldSurface => HeightmapKind::WorldSurface,
                    ExecuteHeightmap::OceanFloor => HeightmapKind::OceanFloor,
                    ExecuteHeightmap::MotionBlocking => HeightmapKind::MotionBlocking,
                    ExecuteHeightmap::MotionBlockingNoLeaves => {
                        HeightmapKind::MotionBlockingNoLeaves
                    }
                };
                let (x, _, z) = execute_block_pos(self.position());
                if !execute_chunk_loaded(self.dimension, x, z) {
                    return Err("Execute position is not loaded".into());
                }
                let reg = breg().ok_or("Block registry unavailable")?;
                let min = self.dimension.min_y();
                self.ctx.y = f64::from(
                    (min..min + self.dimension.height())
                        .rev()
                        .find(|&y| {
                            reg.heightmap_counts(block_at_dim(self.dimension, x, y, z), kind)
                        })
                        .map_or(min, |y| y + 1),
                );
            }
            Rotated { yaw, pitch } => {
                self.rotation = [
                    execute_world_coordinate(*yaw, self.rotation[0])?,
                    execute_world_coordinate(*pitch, self.rotation[1])?,
                ];
            }
            Facing { pos } => self.face(self.resolve_position(*pos)?),
            Align { axes } => {
                let mut position = self.position();
                for (value, align) in position.iter_mut().zip([axes.x, axes.y, axes.z]) {
                    if align {
                        *value = value.floor();
                    }
                }
                self.set_position(position);
            }
            Anchored { anchor } => self.anchor = *anchor,
            In { dimension } => {
                let dimension =
                    DimId::parse_dimension_id(dimension).ok_or("Unknown execute dimension")?;
                // Vanilla's `execute in` rescales x/z by the ratio of the two
                // dimension_types' coordinate_scale — 8 for the Nether, 1 for the
                // Overworld and the End, and whatever a custom type declares.
                let ratio = self.dimension.coordinate_scale() / dimension.coordinate_scale();
                self.ctx.x *= ratio;
                self.ctx.z *= ratio;
                self.dimension = dimension;
            }
            Summon { entity } => {
                let spec = entity_spec_by_name(entity)
                    .filter(|spec| spec.summonable)
                    .ok_or_else(|| format!("Unknown summonable entity {entity}"))?;
                let [x, y, z] = self.position();
                if ![x, y, z].into_iter().all(f64::is_finite)
                    || x.abs() >= 30_000_000.0
                    || z.abs() >= 30_000_000.0
                    || y.abs() > 30_000_000.0
                {
                    return Err("Invalid summon position".into());
                }
                let mut live = mobs().lock().unwrap_or_else(|e| e.into_inner());
                if live.len() >= MOB_CAP {
                    return Err("mob cap reached".into());
                }
                let mob = new_live_mob(
                    spec.id,
                    self.dimension,
                    (x, y, z, 0.0, 0.0),
                    default_mob_hp(entity),
                    None,
                );
                self.set_entity(ExecuteEntity::Mob(mob.clone()));
                live.push(mob);
            }
            On { relation } => {
                let related = self
                    .entity
                    .as_ref()
                    .map(|entity| entity.related(*relation))
                    .unwrap_or_default();
                if related.is_empty() {
                    return Ok(Vec::new());
                }
                // One source per related entity: `passengers` is the relation
                // that names several, so the clause forks the way `as @e` does.
                // Like `as`, the fork keeps the caller's position, rotation and
                // permission level and only rebinds the entity.
                let mut by_id: HashMap<i32, ExecuteEntity> = execute_entities()
                    .into_iter()
                    .map(|entity| (entity.id(), entity))
                    .collect();
                if let Some(entity) = self.entity.as_ref() {
                    by_id.entry(entity.id()).or_insert_with(|| entity.clone());
                }
                let sources: Vec<Self> = related
                    .into_iter()
                    .filter_map(|id| by_id.get(&id).cloned())
                    .map(|entity| {
                        let mut source = self.clone();
                        source.set_entity(entity);
                        source
                    })
                    .collect();
                if sources.is_empty() {
                    return Ok(Vec::new());
                }
                return Ok(sources);
            }
        }
        Ok(vec![self])
    }
}

fn execute_world_coordinate(value: ExecuteCoordinate, base: f64) -> Result<f64, String> {
    match value {
        ExecuteCoordinate::Absolute(value) => Ok(value),
        ExecuteCoordinate::Relative(value) => Ok(base + value),
        ExecuteCoordinate::Local(_) => {
            Err("Local coordinates require a full local position".into())
        }
    }
}

fn execute_block_pos([x, y, z]: [f64; 3]) -> BlockPos {
    (x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

fn execute_chunk_loaded(dim: DimId, x: i32, z: i32) -> bool {
    let chunk = (x >> 4, z >> 4);
    // The warm ring and the forceload set are dimension-agnostic server state: they
    // mark the chunks this server is actively ticking, whichever dimension asked.
    // Everything below is keyed by the queried dimension, so a Nether or End chunk
    // reports loaded on the same evidence an Overworld chunk does.
    region_guard().is_warm(x, z)
        || forceloaded().lock().unwrap_or_else(|e| e.into_inner()).contains(&chunk)
        || world()
            .read(&(dim, chunk.0, chunk.1))
            .get(&(dim, chunk.0, chunk.1))
            .is_some_and(|cells| !cells.is_empty())
        || band_for(dim, chunk.0, chunk.1).is_some()
        || {
            let store = section_store();
            store_is_current(store)
                && store
                    .map
                    .read(&(dim, chunk.0, chunk.1))
                    .get(&(dim, chunk.0, chunk.1))
                    .is_some_and(|sections| sections.iter().any(Option::is_some))
        }
        || worldgen::with_gen_dim(dim, |g| g.pop_done.contains(&chunk)).unwrap_or(false)
        || client_snapshot().iter().any(|client| {
            *client.dim.lock().unwrap_or_else(|e| e.into_inner()) == dim && client.chunks.lock().unwrap_or_else(|e| e.into_inner()).contains(&chunk)
        })
}

fn execute_predicate(id: &str, source: &ExecuteSource) -> Option<bool> {
    let body = predicates().lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()?;
    Some(pred_eval(&body, source))
}

/// `/execute if function`: Vanilla runs the function and accepts it when the
/// value its `/return` produced is non-zero. A function that never returns —
/// or that never runs at all — reports 0, so the check fails.
fn execute_if_function(id: &str, source: &ExecuteSource, s: &mut Option<&Client>) -> bool {
    execute_function_run(id, None, &mut |command| execute_run(source, command, s))
        .ok()
        .and_then(|(value, _)| value)
        .is_some_and(|value| value != 0)
}

/// One open `.mcfunction` call in [`execute_function_run`]'s frame stack.
///
/// Vanilla queues a function's lines on the shared command queue instead of
/// recursing on the Java stack, so a call tree is bounded only by
/// `maxCommandChainLength`, never by a fixed nesting depth. These heap frames
/// are that queue: one frame per open call, no host-stack recursion.
struct ExecuteFunctionFrame {
    /// The call's lines, macro variables already substituted.
    lines: Vec<String>,
    next: usize,
    /// Entered through `return run function`: the value this frame ends with is
    /// the parent's `/return` value, so the parent frame ends with it too.
    returns_to_parent: bool,
    /// Commands this frame ran, nested calls included — the result
    /// `execute run function` reports when no `/return` fires.
    ran: i32,
}

/// Instantiate one function call. `Err` when the id is unknown, or when a macro
/// line's `$(var)` is not bound by `args`: Vanilla fails that call as a whole
/// and runs none of its lines.
fn execute_function_frame(
    name: &str,
    args: Option<&BTreeMap<String, String>>,
) -> Result<ExecuteFunctionFrame, String> {
    let lines = lookup_function(name).ok_or_else(|| format!("Unknown function {name}"))?;
    let lines = execute_function_macro_lines(&lines, args)
        .ok_or_else(|| format!("Function {name} could not be instantiated"))?;
    Ok(ExecuteFunctionFrame {
        lines,
        next: 0,
        returns_to_parent: false,
        ran: 0,
    })
}

/// Vanilla instantiates a macro-bearing function before running it: each `$`
/// line is substituted from the call's compound, and a call that cannot bind
/// every variable is rejected whole — `FunctionLoader`'s "could not be
/// instantiated" contract, which runs no line at all.
fn execute_function_macro_lines(
    lines: &[String],
    args: Option<&BTreeMap<String, String>>,
) -> Option<Vec<String>> {
    if !lines.iter().any(|line| line.starts_with('$')) {
        return Some(lines.to_vec());
    }
    let args = args?;
    lines
        .iter()
        .map(|line| {
            if line.starts_with('$') {
                expand_mcfunction_macro(line, args).ok()
            } else {
                Some(line.clone())
            }
        })
        .collect()
}

/// Split a `function` command tail into the callee id and its `with` compound.
fn execute_function_call(rest: &str) -> Option<(String, Option<BTreeMap<String, String>>)> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let (name, compound) = match rest.split_once(" with ") {
        Some((name, compound)) => (name.trim(), Some(compound.trim())),
        None => (rest, None),
    };
    let args = match compound {
        Some(compound) => function_macro_args(&["with", compound]).ok()?,
        None => None,
    };
    Some((name.to_owned(), args))
}

/// Run `name` and report `(the /return value, the commands it ran)`.
///
/// Mirrors `run_function_lines` — macro instantiation, the
/// `maxCommandChainLength` budget, nested `function` lines and `return` ending
/// the frame — with the frame stack standing in for recursion. `run` executes
/// one instantiated command for the caller's command source; its `Ok` value is
/// what `return run <command>` reads. `Err` is the instantiation failure that
/// fails the calling command, with no line run.
fn execute_function_run(
    name: &str,
    args: Option<&BTreeMap<String, String>>,
    run: &mut dyn FnMut(&str) -> Result<i32, String>,
) -> Result<(Option<i32>, i32), String> {
    let root = execute_function_frame(name, args)?;
    Ok(with_command_chain_budget(|| {
        let mut frames = vec![root];
        // The value of the frame that ended most recently; a `return run
        // function` child hands its own to the parent.
        let mut ended: Option<i32> = None;
        // The frame on top ends with `ended` instead of running another line.
        let mut end_parent = false;
        loop {
            let Some(index) = frames.len().checked_sub(1) else {
                return (ended, 0);
            };
            if end_parent || frames[index].next >= frames[index].lines.len() {
                let frame = frames.remove(index);
                let Some(parent) = frames.last_mut() else {
                    return (ended, frame.ran);
                };
                parent.ran = parent.ran.saturating_add(frame.ran);
                end_parent = frame.returns_to_parent;
                if !frame.returns_to_parent {
                    // A call run for effect contributes its count, not a value.
                    ended = None;
                }
                continue;
            }
            if !command_chain_consume() {
                // `maxCommandChainLength` exhausted: Vanilla drops what is left
                // of the queue, so no remaining frame runs.
                return (None, 0);
            }
            let line = frames[index].lines[frames[index].next].clone();
            frames[index].next += 1;
            if let Some(rest) = line.strip_prefix("function ") {
                // A call run for effect: its value is only observable through
                // `return run function ...`, and a call that cannot be
                // instantiated just fails this line.
                if let Some((inner, args)) = execute_function_call(rest) {
                    if let Ok(child) = execute_function_frame(&inner, args.as_ref()) {
                        frames.push(child);
                    }
                }
                continue;
            }
            if let Some(rest) = line
                .strip_prefix("return")
                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            {
                let args: Vec<&str> = rest.split_whitespace().collect();
                ended = match parse_return_command(&args) {
                    Ok(FunctionReturn::Value(value)) => Some(value),
                    Ok(FunctionReturn::Fail) => None,
                    Ok(FunctionReturn::Run(command)) => {
                        let callee = command
                            .strip_prefix("function ")
                            .and_then(execute_function_call)
                            .and_then(|(inner, args)| {
                                execute_function_frame(&inner, args.as_ref()).ok()
                            });
                        match callee {
                            // `return run function <id> [with ...]`: the call's
                            // own value becomes this frame's.
                            Some(mut child) => {
                                child.returns_to_parent = true;
                                frames.push(child);
                                continue;
                            }
                            None => run(&command).ok(),
                        }
                    }
                    Err(_) => None,
                };
                // `return` ends the frame; the loop's finished check pops it.
                let end = frames[index].lines.len();
                frames[index].next = end;
                end_parent = false;
                continue;
            }
            let _ = run(&line);
            frames[index].ran += 1;
        }
    }))
}

/// `if biome`'s answer for one resolved biome. `None` when the generator cannot
/// name the biome at the position: Vanilla's `LevelReader.getBiome` always
/// answers, but this server has no biome data for every dimension/height, and
/// substituting one (the old `minecraft:plains` fallback) turned every
/// unresolvable position into a match for plains.
///
/// Vanilla's `BiomeArgument` is not a dimension test: `#<tag>` resolves against
/// the whole `worldgen/biome` tag registry, so every tag an enabled pack
/// defines is a legal filter (`#minecraft:is_forest`,
/// `#minecraft:has_structure/village_plains`, a datapack's own tag) and
/// `Holder.is(TagKey)` is the membership question. [`biome_tag_contains`] owns
/// that question — the loaded tag registry when the server mounted packs, the
/// pinned `tags/worldgen/biome` bodies otherwise — so this condition carries no
/// transcribed member list. A tag no source registers answers `false`, which is
/// what vanilla's `Holder.is` says for a tag no holder carries.
fn execute_biome_condition(actual: Option<String>, biome: &str) -> Option<i32> {
    actual
        .is_some_and(|actual| match biome.strip_prefix('#') {
            Some(tag) => biome_tag_contains(tag, &actual),
            None => dp_bare_id(&actual) == dp_bare_id(biome),
        })
        .then_some(1)
}

fn execute_condition(
    source: &ExecuteSource,
    condition: &ExecuteConditional,
    s: &mut Option<&Client>,
) -> Result<Option<i32>, String> {
    use ExecuteConditionKind::*;
    let count = match &condition.kind {
        Block { pos, predicate } => {
            let (x, y, z) = source.block_position(*pos)?;
            check_modification_bounds(source.dimension, (x, y, z))?;
            let (predicate, nbt) = predicate
                .split_once('{')
                .map_or((predicate.as_str(), None), |(pred, nbt)| {
                    (pred, Some(format!("{{{nbt}")))
                });
            let state = block_at_dim(source.dimension, x, y, z);
            let nbt_matches = if let Some(nbt) = nbt {
                let (_, pattern) = execute_nbt_matcher(&nbt)?;
                execute_block_data(source.dimension, (x, y, z))
                    .is_some_and(|data| execute_nbt_matches(&pattern, &data))
            } else {
                true
            };
            (block_pred_match(state, predicate) && nbt_matches).then_some(1)
        }
        Blocks {
            start,
            end,
            destination,
            mode,
        } => execute_compare_blocks(
            source.dimension,
            source.block_position(*start)?,
            source.block_position(*end)?,
            source.block_position(*destination)?,
            *mode,
        )?,
        Entity { targets } => {
            let count = source.select(targets)?.len() as i32;
            (count > 0).then_some(count)
        }
        Score {
            target,
            objective,
            test,
        } => {
            let holder = execute_single_score_holder(source, target, objective)?;
            let other = if let ExecuteScoreTest::Compare(_, rhs) = test {
                Some(execute_single_score_holder(
                    source,
                    &rhs.target,
                    &rhs.objective,
                )?)
            } else {
                None
            };
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            let get = |holder: Option<String>, objective: &str| board.get(&holder?, objective);
            let value = get(holder, objective);
            let matched = match test {
                ExecuteScoreTest::Matches(range) => value.is_some_and(|value| {
                    range.min.is_none_or(|min| value >= min)
                        && range.max.is_none_or(|max| value <= max)
                }),
                ExecuteScoreTest::Compare(op, rhs) => value
                    .zip(get(other.flatten(), &rhs.objective))
                    .is_some_and(|(a, b)| match op {
                        ExecuteScoreComparison::LessThan => a < b,
                        ExecuteScoreComparison::LessEquals => a <= b,
                        ExecuteScoreComparison::Equals => a == b,
                        ExecuteScoreComparison::GreaterEquals => a >= b,
                        ExecuteScoreComparison::GreaterThan => a > b,
                    }),
            };
            matched.then_some(1)
        }
        Biome { pos, biome } => {
            let (x, y, z) = source.block_position(*pos)?;
            let actual = biome_overrides()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&source.dimension)
                .and_then(|m| m.get(&(x >> 2, y >> 2, z >> 2)))
                .cloned()
                .or_else(|| worldgen::custom_biome_name_dim(source.dimension))
                .or_else(|| {
                    worldgen::with_gen_dim(source.dimension, |gen| {
                        let (_, leaf) = gen.biome_blended(x, y, z)?;
                        gen.biome_name_of_leaf(leaf)
                    })
                    .flatten()
                })
                .or_else(|| {
                    (source.dimension == DimId::Overworld
                        && worldgen::with_gen_dim(source.dimension, |_| ()).is_none())
                    .then(|| "minecraft:plains".to_owned())
                });
            execute_biome_condition(actual, biome)
        }
        Function { id } => execute_if_function(id, source, s).then_some(1),
        Dimension { dimension } => (source.dimension.dimension_id() == dimension).then_some(1),
        Loaded { pos } => {
            let (x, _, z) = source.block_position(*pos)?;
            execute_chunk_loaded(source.dimension, x, z).then_some(1)
        }
        Predicate { id } => execute_predicate(id, source).unwrap_or(false).then_some(1),
        Items {
            target,
            slot,
            predicate,
        } => execute_items_condition(source, target, slot, predicate)?,
        Data { target, path, nbt } => {
            let path = ExecuteNbtPath::parse(path)?;
            let data = execute_read_data(source, target)?;
            let values = data.as_ref().map_or_else(Vec::new, |data| path.get(data));
            let predicate = nbt.as_deref().map(execute_nbt_matcher).transpose()?;
            let count = values
                .iter()
                .filter(|value| {
                    predicate.as_ref().is_none_or(|(negated, pattern)| {
                        execute_nbt_matches(pattern, value) != *negated
                    })
                })
                .count() as i32;
            (count > 0).then_some(count)
        }
    };
    Ok(match condition.check {
        ExecuteCheck::If => count,
        ExecuteCheck::Unless => count.is_none().then_some(1),
    })
}

enum ExecuteItemPredTarget {
    Any,
    Tag(String),
    Item(i64),
}

fn parse_execute_item_predicate(
    arg: &str,
) -> Result<(ExecuteItemPredTarget, Vec<ClearCompTest>), String> {
    let (raw_head, body) = match arg.split_once('[') {
        Some((head, rest)) => match rest.strip_suffix(']') {
            Some(body) => (head, Some(body)),
            None => return Err(format!("Invalid item predicate '{arg}'")),
        },
        None => (arg, None),
    };
    let target = if raw_head == "*" {
        ExecuteItemPredTarget::Any
    } else if let Some(tag) = raw_head.strip_prefix('#') {
        if tag.is_empty() {
            return Err(format!("Invalid item tag predicate '{arg}'"));
        }
        let canonical = if tag.contains(':') {
            tag.to_owned()
        } else {
            format!("minecraft:{tag}")
        };
        ExecuteItemPredTarget::Tag(canonical)
    } else {
        let (item, tests) = clear_item_filter(arg)?;
        let target = match item {
            Some(id) => ExecuteItemPredTarget::Item(id),
            None => ExecuteItemPredTarget::Any,
        };
        return Ok((target, tests));
    };
    let tests = match body {
        Some(body) => parse_clear_comp_tests(body)?,
        None => Vec::new(),
    };
    Ok((target, tests))
}

fn execute_item_in_tag(item_id: i64, tag: &str) -> bool {
    item_in_tag(item_id, tag)
}

fn execute_item_matches_predicate(
    stack: &Stack,
    target: &ExecuteItemPredTarget,
    tests: &[ClearCompTest],
) -> bool {
    if stack.0 <= 0 || stack.1 == 0 {
        return false;
    }
    let id_ok = match target {
        ExecuteItemPredTarget::Any => true,
        ExecuteItemPredTarget::Item(id) => stack.0 == *id,
        ExecuteItemPredTarget::Tag(tag) => execute_item_in_tag(stack.0, tag),
    };
    id_ok && clear_stack_matches(stack, tests)
}

fn execute_player_slot_indices(slot: &str, held: i16) -> Vec<i16> {
    match slot {
        "container.*" | "contents" => (0..=45).collect(),
        "hotbar.*" => (36..=44).collect(),
        "inventory.*" => (9..=35).collect(),
        "armor.*" => vec![5, 6, 7, 8],
        "weapon.*" => vec![36 + held.clamp(0, 8), 45],
        _ => entity_window_slot(slot, held).into_iter().collect(),
    }
}

fn execute_mob_equipment_slots(slot: &str) -> Vec<EquipmentSlot> {
    match slot {
        "weapon" | "weapon.mainhand" => vec![EquipmentSlot::MainHand],
        "weapon.offhand" => vec![EquipmentSlot::OffHand],
        "weapon.*" => vec![EquipmentSlot::MainHand, EquipmentSlot::OffHand],
        "armor.feet" => vec![EquipmentSlot::Feet],
        "armor.legs" => vec![EquipmentSlot::Legs],
        "armor.chest" => vec![EquipmentSlot::Chest],
        "armor.head" => vec![EquipmentSlot::Head],
        "armor.body" | "horse.armor" => vec![EquipmentSlot::Body],
        "armor.*" => vec![
            EquipmentSlot::Feet,
            EquipmentSlot::Legs,
            EquipmentSlot::Chest,
            EquipmentSlot::Head,
        ],
        "container.*" | "contents" => vec![
            EquipmentSlot::MainHand,
            EquipmentSlot::OffHand,
            EquipmentSlot::Feet,
            EquipmentSlot::Legs,
            EquipmentSlot::Chest,
            EquipmentSlot::Head,
        ],
        _ => Vec::new(),
    }
}

/// `if|unless items` — Vanilla 1.21.1 item-predicate scan across single or
/// wildcard container/entity slots (`*`, `#tag`, item id, `[component=...]`).
/// Returns the total matching item count across all matched slots/targets.
fn execute_items_condition(
    source: &ExecuteSource,
    target: &ExecuteItemsTarget,
    slot: &str,
    predicate: &str,
) -> Result<Option<i32>, String> {
    let (item_target, tests) = parse_execute_item_predicate(predicate)?;
    let mut total: i32 = 0;
    match target {
        ExecuteItemsTarget::Block(pos) => {
            let (x, y, z) = source.block_position(*pos)?;
            let key = (source.dimension, x, y, z);
            let want_all = matches!(slot, "container.*" | "contents");
            let want_idx = slot.strip_prefix("container.").and_then(|n| n.parse::<i16>().ok());
            if !want_all && want_idx.is_none() {
                return Ok(None);
            }
            let mut checked_special = false;
            if is_furnace_at_dim(source.dimension, x, y, z) {
                checked_special = true;
                if let Some(f) = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).furnace(key) {
                    let stacks = [(0i16, &f.input), (1, &f.fuel), (2, &f.output)];
                    for (idx, stack) in stacks {
                        if (want_all || want_idx == Some(idx))
                            && execute_item_matches_predicate(stack, &item_target, &tests)
                        {
                            total = total.saturating_add(i32::from(stack.1));
                        }
                    }
                }
            } else if breg().is_some_and(|reg| {
                reg.name_of(block_at_dim(source.dimension, x, y, z)) == "minecraft:crafter"
            }) {
                checked_special = true;
                if let Some(reg) = breg() {
                    let st = block_at_dim(source.dimension, x, y, z);
                    let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(BlockEntity::Crafter(entry)) = store.at(reg, key, st) {
                        for (idx, item_opt) in entry.crafter.slots.iter().enumerate() {
                            if want_all || want_idx == Some(idx as i16) {
                                if let Some(stack) = item_opt.as_ref().and_then(|it| it.to_stack()) {
                                    if execute_item_matches_predicate(&stack, &item_target, &tests) {
                                        total = total.saturating_add(i32::from(stack.1));
                                    }
                                }
                            }
                        }
                    }
                }
            } else if breg().is_some_and(|reg| {
                reg.name_of(block_at_dim(source.dimension, x, y, z)) == "minecraft:brewing_stand"
            }) {
                checked_special = true;
                if let Some(entry) = unified_block_entities()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .brewing_stand(key)
                {
                    for (idx, stack) in entry.menu.slots.iter().enumerate() {
                        if (want_all || want_idx == Some(idx as i16))
                            && execute_item_matches_predicate(stack, &item_target, &tests)
                        {
                            total = total.saturating_add(i32::from(stack.1));
                        }
                    }
                }
            } else if breg().is_some_and(|reg| {
                reg.name_of(block_at_dim(source.dimension, x, y, z)) == "minecraft:decorated_pot"
            }) {
                checked_special = true;
                if want_all || want_idx == Some(0) {
                    if let Some(reg) = breg() {
                        let st = block_at_dim(source.dimension, x, y, z);
                        let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(BlockEntity::DecoratedPot(pot)) = store.at(reg, key, st) {
                            if let Some(stack) = pot.item.as_ref().and_then(|it| it.to_stack()) {
                                if execute_item_matches_predicate(&stack, &item_target, &tests) {
                                    total = total.saturating_add(i32::from(stack.1));
                                }
                            }
                        }
                    }
                }
            }
            if !checked_special {
                let store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
                let Some(slots) = store.container_items((source.dimension, x, y, z)) else {
                    return Ok(None);
                };
                if want_all {
                    for stack in slots.values() {
                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                            total = total.saturating_add(i32::from(stack.1));
                        }
                    }
                } else if let Some(idx) = want_idx {
                    if let Some(stack) = slots.get(&idx) {
                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                            total = total.saturating_add(i32::from(stack.1));
                        }
                    }
                }
            }
        }
        ExecuteItemsTarget::Entity(selector) => {
            let entities = source.select(selector)?;
            for entity in &entities {
                match entity {
                    ExecuteEntity::Player(player) => {
                        if slot == "enderchest.*" || slot.starts_with("enderchest.") {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(ec) = store.get(&EntityContainerKey::EnderChest(player.uuid)) {
                                if slot == "enderchest.*" {
                                    for stack in ec.values() {
                                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                                            total = total.saturating_add(i32::from(stack.1));
                                        }
                                    }
                                } else if let Some(idx) = slot
                                    .strip_prefix("enderchest.")
                                    .and_then(|n| n.parse::<i16>().ok())
                                {
                                    if let Some(stack) = ec.get(&idx) {
                                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                                            total = total.saturating_add(i32::from(stack.1));
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        let held = *player.held.lock().unwrap_or_else(|e| e.into_inner());
                        let indices = execute_player_slot_indices(slot, held);
                        let inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                        for idx in indices {
                            if let Some(stack) = inv.get(&idx) {
                                if execute_item_matches_predicate(stack, &item_target, &tests) {
                                    total = total.saturating_add(i32::from(stack.1));
                                }
                            }
                        }
                    }
                    ExecuteEntity::Mob(mob) => {
                        if slot == "horse.saddle" {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(stack) = store
                                .get(&EntityContainerKey::Cart(mob.uuid))
                                .and_then(|m| m.get(&400))
                            {
                                if execute_item_matches_predicate(stack, &item_target, &tests) {
                                    total = total.saturating_add(i32::from(stack.1));
                                }
                            }
                            continue;
                        }
                        if slot == "contents" {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(stack) = store
                                .get(&EntityContainerKey::Cart(mob.uuid))
                                .and_then(|m| m.get(&499))
                            {
                                if execute_item_matches_predicate(stack, &item_target, &tests) {
                                    total = total.saturating_add(i32::from(stack.1));
                                }
                            }
                            continue;
                        }
                        if slot == "villager.*" || slot.starts_with("villager.") {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(m) = store.get(&EntityContainerKey::Cart(mob.uuid)) {
                                if slot == "villager.*" {
                                    for idx in 300..308i16 {
                                        if let Some(stack) = m.get(&idx) {
                                            if execute_item_matches_predicate(stack, &item_target, &tests) {
                                                total = total.saturating_add(i32::from(stack.1));
                                            }
                                        }
                                    }
                                } else if let Some(v_idx) = slot
                                    .strip_prefix("villager.")
                                    .and_then(|n| n.parse::<i16>().ok())
                                {
                                    if let Some(stack) = m.get(&(300 + v_idx)) {
                                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                                            total = total.saturating_add(i32::from(stack.1));
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        if slot == "horse.*" || slot.starts_with("horse.") {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(m) = store.get(&EntityContainerKey::Cart(mob.uuid)) {
                                if slot == "horse.*" {
                                    for idx in 500..515i16 {
                                        if let Some(stack) = m.get(&idx) {
                                            if execute_item_matches_predicate(stack, &item_target, &tests) {
                                                total = total.saturating_add(i32::from(stack.1));
                                            }
                                        }
                                    }
                                } else if let Some(h_idx) = slot
                                    .strip_prefix("horse.")
                                    .and_then(|n| n.parse::<i16>().ok())
                                {
                                    if let Some(stack) = m.get(&(500 + h_idx)) {
                                        if execute_item_matches_predicate(stack, &item_target, &tests) {
                                            total = total.saturating_add(i32::from(stack.1));
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(c_idx) = slot
                            .strip_prefix("container.")
                            .and_then(|n| n.parse::<i16>().ok())
                        {
                            let store = entity_containers().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(stack) = store
                                .get(&EntityContainerKey::Cart(mob.uuid))
                                .and_then(|m| m.get(&c_idx))
                            {
                                if execute_item_matches_predicate(stack, &item_target, &tests) {
                                    total = total.saturating_add(i32::from(stack.1));
                                }
                            }
                            continue;
                        }
                        let eq_slots = execute_mob_equipment_slots(slot);
                        if !eq_slots.is_empty() {
                            let eq = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(loadout) = eq.get(&mob.eid) {
                                for eq_slot in eq_slots {
                                    let stack = loadout.get(eq_slot);
                                    if execute_item_matches_predicate(stack, &item_target, &tests) {
                                        total = total.saturating_add(i32::from(stack.1));
                                    }
                                }
                            }
                        }
                    }
                    ExecuteEntity::Other {
                        id,
                        kind: "minecraft:item",
                        ..
                    } if matches!(slot, "contents" | "container.0" | "container.*") => {
                        let ds = drops().lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(item) = ds.iter().find(|d| d.eid == *id) {
                            let stack: Stack = (item.item, item.cnt, item.comps.clone());
                            if execute_item_matches_predicate(&stack, &item_target, &tests) {
                                total = total.saturating_add(i32::from(stack.1));
                            }
                        }
                    }
                    ExecuteEntity::Other { .. } => {}
                }
            }
        }
    }
    Ok((total > 0).then_some(total))
}

fn execute_single_score_holder(
    source: &ExecuteSource,
    target: &str,
    objective: &str,
) -> Result<Option<String>, String> {
    let mut holders = source.score_holders(target, objective)?;
    if holders.len() > 1 {
        return Err("Expected a single score holder".into());
    }
    Ok(holders.pop())
}

fn execute_compare_blocks(
    dim: DimId,
    start: BlockPos,
    end: BlockPos,
    dest: BlockPos,
    mode: ExecuteBlocksMode,
) -> Result<Option<i32>, String> {
    let bounds = ModificationBox::between(start, end);
    check_modification_bounds(dim, bounds.min)?;
    check_modification_bounds(dim, bounds.max)?;
    check_modification_bounds(dim, dest)?;
    let (x0, y0, z0) = bounds.min;
    let (x1, y1, z1) = bounds.max;
    let volume = (i64::from(x1 - x0) + 1) * (i64::from(y1 - y0) + 1) * (i64::from(z1 - z0) + 1);
    if volume > 32_768 {
        return Err(format!(
            "Too many blocks to compare ({volume}, limit 32768)"
        ));
    }
    check_modification_bounds(dim, (dest.0 + x1 - x0, dest.1 + y1 - y0, dest.2 + z1 - z0))?;
    let mut count = 0;
    for z in z0..=z1 {
        for y in y0..=y1 {
            for x in x0..=x1 {
                let state = block_at_dim(dim, x, y, z);
                if mode == ExecuteBlocksMode::Masked
                    && breg().map_or(state == 0, |reg| reg.is_air(state))
                {
                    continue;
                }
                let to = (dest.0 + x - x0, dest.1 + y - y0, dest.2 + z - z0);
                if block_at_dim(dim, to.0, to.1, to.2) != state
                    || execute_block_data(dim, (x, y, z)) != execute_block_data(dim, to)
                {
                    return Ok(None);
                }
                count += 1;
            }
        }
    }
    Ok(Some(count))
}

#[derive(Clone)]
enum ExecuteNbtNode {
    Key(NbtString),
    Index(i32),
    All,
    Match(ExecTag, bool),
}

#[derive(Clone)]
struct ExecuteNbtPath(Vec<ExecuteNbtNode>);

impl ExecuteNbtPath {
    fn parse(path: &str) -> Result<Self, String> {
        use ExecuteNbtNode::*;
        let bad_path = || format!("Invalid NBT path '{path}'");
        let mut reader = brigadier::StringReader::new(path);
        let mut nodes = Vec::new();
        let mut need_key = true;
        while let Some(token) = reader.peek() {
            let node = match token {
                '.' if !need_key => {
                    reader.skip();
                    need_key = true;
                    continue;
                }
                '[' if !need_key => {
                    reader.skip();
                    let node = match reader.peek() {
                        Some(']') => All,
                        Some('{') => Match(
                            execute_read_snbt(&mut reader, 0).ok_or_else(bad_path)?,
                            true,
                        ),
                        _ => Index(reader.read_int().map_err(|_| bad_path())?),
                    };
                    reader.expect(']').map_err(|_| bad_path())?;
                    node
                }
                '{' if !need_key || nodes.is_empty() => Match(
                    execute_read_snbt(&mut reader, 0).ok_or_else(bad_path)?,
                    false,
                ),
                _ if need_key => {
                    let name = if matches!(token, '"' | '\'') {
                        reader.read_quoted_string().map_err(|_| bad_path())?
                    } else {
                        let start = reader.cursor();
                        while reader
                            .peek()
                            .is_some_and(|c| !c.is_whitespace() && !".[]{}\"'".contains(c))
                        {
                            reader.skip();
                        }
                        reader.read_text()[start..].to_owned()
                    };
                    if name.is_empty() {
                        return Err(bad_path());
                    }
                    Key(NbtString::text(&name))
                }
                _ => return Err(bad_path()),
            };
            nodes.push(node);
            if nodes.len() > 64 {
                return Err(bad_path());
            }
            need_key = false;
        }
        if need_key {
            return Err(bad_path());
        }
        Ok(Self(nodes))
    }

    fn get<'a>(&self, root: &'a ExecTag) -> Vec<std::borrow::Cow<'a, ExecTag>> {
        use std::borrow::Cow;
        use ExecuteNbtNode::*;
        let mut values = vec![Cow::Borrowed(root)];
        for node in &self.0 {
            values = values
                .into_iter()
                .flat_map(|value| {
                    let Cow::Borrowed(value) = value else {
                        return Vec::new();
                    };
                    match (node, value) {
                        (Key(key), ExecTag::Compound(fields)) => {
                            fields.get(key).into_iter().map(Cow::Borrowed).collect()
                        }
                        (Index(index), ExecTag::List(_, entries)) => {
                            execute_nbt_index(*index, entries.len())
                                .map(|i| Cow::Borrowed(&entries[i]))
                                .into_iter()
                                .collect()
                        }
                        (All, ExecTag::List(_, entries)) => {
                            entries.iter().map(Cow::Borrowed).collect()
                        }
                        (Index(index), ExecTag::IntArray(entries)) => {
                            execute_nbt_index(*index, entries.len())
                                .map(|i| Cow::Owned(ExecTag::Int(entries[i])))
                                .into_iter()
                                .collect()
                        }
                        (Index(index), ExecTag::ByteArray(entries)) => {
                            execute_nbt_index(*index, entries.len())
                                .map(|i| Cow::Owned(ExecTag::Byte(entries[i] as i8)))
                                .into_iter()
                                .collect()
                        }
                        (Index(index), ExecTag::LongArray(entries)) => {
                            execute_nbt_index(*index, entries.len())
                                .map(|i| Cow::Owned(ExecTag::Long(entries[i])))
                                .into_iter()
                                .collect()
                        }
                        (All, ExecTag::IntArray(entries)) => entries
                            .iter()
                            .map(|&v| Cow::Owned(ExecTag::Int(v)))
                            .collect(),
                        (All, ExecTag::ByteArray(entries)) => entries
                            .iter()
                            .map(|&v| Cow::Owned(ExecTag::Byte(v as i8)))
                            .collect(),
                        (All, ExecTag::LongArray(entries)) => entries
                            .iter()
                            .map(|&v| Cow::Owned(ExecTag::Long(v)))
                            .collect(),
                        (Match(pattern, true), ExecTag::List(_, entries)) => entries
                            .iter()
                            .filter(|value| execute_nbt_matches(pattern, value))
                            .map(Cow::Borrowed)
                            .collect(),
                        (Match(pattern, false), value) if execute_nbt_matches(pattern, value) => {
                            vec![Cow::Borrowed(value)]
                        }
                        _ => Vec::new(),
                    }
                })
                .collect();
        }
        values
    }

    fn set(&self, root: &mut ExecTag, value: &ExecTag) -> bool {
        self.set_count(root, value) > 0
    }

    fn set_count(&self, root: &mut ExecTag, value: &ExecTag) -> usize {
        fn set_at(root: &mut ExecTag, path: &[ExecuteNbtNode], value: &ExecTag) -> usize {
            use ExecuteNbtNode::*;
            let Some((node, rest)) = path.split_first() else {
                let changed = usize::from(root != value);
                *root = value.clone();
                return changed;
            };
            match (node, root) {
                (Key(key), ExecTag::Compound(fields)) => {
                    if rest.is_empty() {
                        let changed = usize::from(fields.get(key) != Some(value));
                        fields.insert(key.clone(), value.clone());
                        return changed;
                    }
                    let child = fields.entry(key.clone()).or_insert_with(|| match rest[0] {
                        Index(_) | All | Match(_, true) => ExecTag::List(0, Vec::new()),
                        _ => ExecTag::Compound(Default::default()),
                    });
                    set_at(child, rest, value)
                }
                (Index(index), ExecTag::List(kind, entries))
                    if !rest.is_empty() || *kind == value.id() =>
                {
                    execute_nbt_index(*index, entries.len())
                        .map_or(0, |i| set_at(&mut entries[i], rest, value))
                }
                (Index(index), ExecTag::ByteArray(entries)) if rest.is_empty() => {
                    let ExecTag::Byte(v) = value else { return 0 };
                    execute_nbt_index(*index, entries.len()).map_or(0, |i| {
                        let b = *v as u8;
                        let changed = usize::from(entries[i] != b);
                        entries[i] = b;
                        changed
                    })
                }
                (Index(index), ExecTag::IntArray(entries)) if rest.is_empty() => {
                    let ExecTag::Int(v) = value else { return 0 };
                    execute_nbt_index(*index, entries.len()).map_or(0, |i| {
                        let changed = usize::from(entries[i] != *v);
                        entries[i] = *v;
                        changed
                    })
                }
                (Index(index), ExecTag::LongArray(entries)) if rest.is_empty() => {
                    let ExecTag::Long(v) = value else { return 0 };
                    execute_nbt_index(*index, entries.len()).map_or(0, |i| {
                        let changed = usize::from(entries[i] != *v);
                        entries[i] = *v;
                        changed
                    })
                }
                (All, ExecTag::List(kind, entries)) if rest.is_empty() => {
                    if entries.is_empty() {
                        entries.push(value.clone());
                        *kind = value.id();
                        return 1;
                    }
                    let mut changed = 0;
                    for entry in entries.iter_mut() {
                        if entry != value {
                            *entry = value.clone();
                            changed += 1;
                        }
                    }
                    *kind = value.id();
                    changed
                }
                (All, ExecTag::List(_, entries)) => {
                    let mut changed = 0;
                    for entry in entries {
                        changed += set_at(entry, rest, value);
                    }
                    changed
                }
                (Match(pattern, true), ExecTag::List(kind, entries)) if !rest.is_empty() => {
                    let mut changed = 0;
                    let mut matched = false;
                    for entry in entries.iter_mut().filter(|entry| execute_nbt_matches(pattern, entry)) {
                        matched = true;
                        changed += set_at(entry, rest, value);
                    }
                    if !matched && matches!(pattern, ExecTag::Compound(_)) && (*kind == 0 || *kind == 10) {
                        let mut created = pattern.clone();
                        let c = set_at(&mut created, rest, value);
                        if c > 0 {
                            entries.push(created);
                            *kind = 10;
                            changed += c;
                        }
                    }
                    changed
                }
                (Match(pattern, false), entry)
                    if !rest.is_empty() && execute_nbt_matches(pattern, entry) =>
                {
                    set_at(entry, rest, value)
                }
                _ => 0,
            }
        }
        set_at(root, &self.0, value)
    }
}

fn execute_nbt_index(index: i32, len: usize) -> Option<usize> {
    let index = if index < 0 {
        len.checked_sub(index.unsigned_abs() as usize)?
    } else {
        index as usize
    };
    (index < len).then_some(index)
}

fn execute_nbt_compound(values: impl IntoIterator<Item = (&'static str, ExecTag)>) -> ExecTag {
    ExecTag::Compound(
        values
            .into_iter()
            .map(|(name, value)| (NbtString::text(name), value))
            .collect(),
    )
}

fn execute_nbt_matcher(input: &str) -> Result<(bool, ExecTag), String> {
    let (negated, text) = input
        .strip_prefix('!')
        .map_or((false, input), |text| (true, text));
    let mut reader = brigadier::StringReader::new(text);
    execute_read_snbt(&mut reader, 0)
        .filter(|_| !reader.can_read())
        .map(|tag| (negated, tag))
        .ok_or_else(|| format!("Invalid NBT predicate '{input}'"))
}

fn execute_read_snbt(reader: &mut brigadier::StringReader, depth: u32) -> Option<ExecTag> {
    if depth >= 64 {
        return None;
    }
    reader.skip_whitespace();
    match reader.peek()? {
        '{' => {
            reader.skip();
            reader.skip_whitespace();
            let mut fields = std::collections::BTreeMap::new();
            while reader.peek()? != '}' {
                let name = reader.read_string().ok()?;
                if name.is_empty() {
                    return None;
                }
                reader.skip_whitespace();
                reader.expect(':').ok()?;
                fields.insert(
                    NbtString::text(&name),
                    execute_read_snbt(reader, depth + 1)?,
                );
                reader.skip_whitespace();
                if reader.peek() != Some(',') {
                    break;
                }
                reader.skip();
                reader.skip_whitespace();
            }
            reader.expect('}').ok()?;
            Some(ExecTag::Compound(fields))
        }
        '[' => {
            reader.skip();
            reader.skip_whitespace();
            let array_kind = match (reader.peek(), reader.peek_at(1)) {
                (Some(kind @ ('B' | 'I' | 'L')), Some(';')) => {
                    reader.skip();
                    reader.skip();
                    reader.skip_whitespace();
                    Some(kind)
                }
                _ => None,
            };
            let mut entries = Vec::new();
            while reader.peek()? != ']' {
                let entry = execute_read_snbt(reader, depth + 1)?;
                if entries
                    .first()
                    .is_some_and(|first: &ExecTag| first.id() != entry.id())
                {
                    return None;
                }
                entries.push(entry);
                reader.skip_whitespace();
                if reader.peek() != Some(',') {
                    break;
                }
                reader.skip();
                reader.skip_whitespace();
            }
            reader.expect(']').ok()?;
            match array_kind {
                Some('B') => entries
                    .into_iter()
                    .map(|tag| {
                        if let ExecTag::Byte(v) = tag {
                            Some(v as u8)
                        } else {
                            None
                        }
                    })
                    .collect::<Option<_>>()
                    .map(ExecTag::ByteArray),
                Some('I') => entries
                    .into_iter()
                    .map(|tag| tag.int())
                    .collect::<Option<_>>()
                    .map(ExecTag::IntArray),
                Some('L') => entries
                    .into_iter()
                    .map(|tag| {
                        if let ExecTag::Long(v) = tag {
                            Some(v)
                        } else {
                            None
                        }
                    })
                    .collect::<Option<_>>()
                    .map(ExecTag::LongArray),
                _ => Some(ExecTag::List(
                    entries.first().map_or(0, ExecTag::id),
                    entries,
                )),
            }
        }
        '"' | '\'' => Some(ExecTag::String(NbtString::text(
            &reader.read_quoted_string().ok()?,
        ))),
        _ => {
            let value = reader.read_unquoted_string();
            if value.is_empty() {
                return None;
            }
            let (number, suffix) = value.split_at(value.len() - 1);
            let number = match suffix.to_ascii_lowercase().as_str() {
                "b" => number.parse().ok().map(ExecTag::Byte),
                "s" => number.parse().ok().map(ExecTag::Short),
                "l" => number.parse().ok().map(ExecTag::Long),
                "f" => number
                    .parse::<f32>()
                    .ok()
                    .map(|n| ExecTag::Float(n.to_bits())),
                "d" => number
                    .parse::<f64>()
                    .ok()
                    .map(|n| ExecTag::Double(n.to_bits())),
                _ if value.eq_ignore_ascii_case("true") => Some(ExecTag::Byte(1)),
                _ if value.eq_ignore_ascii_case("false") => Some(ExecTag::Byte(0)),
                _ => value.parse().ok().map(ExecTag::Int).or_else(|| {
                    value
                        .parse::<f64>()
                        .ok()
                        .map(|n| ExecTag::Double(n.to_bits()))
                }),
            };
            Some(number.unwrap_or_else(|| ExecTag::String(NbtString::text(&value))))
        }
    }
}

fn execute_tag_snbt(tag: &ExecTag) -> String {
    fn quoted(text: &NbtString) -> String {
        let text = String::from_utf16_lossy(&text.0);
        let mut quote = '\0';
        let mut out = String::with_capacity(text.len() + 2);
        out.push(' ');
        for ch in text.chars() {
            if ch == '\\' {
                out.push('\\');
            } else if ch == '"' || ch == '\'' {
                if quote == '\0' {
                    quote = if ch == '"' { '\'' } else { '"' };
                }
                if quote == ch {
                    out.push('\\');
                }
            }
            out.push(ch);
        }
        if quote == '\0' {
            quote = '"';
        }
        out.replace_range(0..1, &quote.to_string());
        out.push(quote);
        out
    }
    match tag {
        ExecTag::End => String::new(),
        ExecTag::Byte(n) => format!("{n}b"),
        ExecTag::Short(n) => format!("{n}s"),
        ExecTag::Int(n) => n.to_string(),
        ExecTag::Long(n) => format!("{n}L"),
        ExecTag::Float(n) => {
            let value = f32::from_bits(*n);
            let text = value.to_string();
            if value.is_finite()
                && !text.contains('.')
                && !text.contains('e')
                && !text.contains('E')
            {
                format!("{text}.0f")
            } else {
                format!("{text}f")
            }
        }
        ExecTag::Double(n) => {
            let value = f64::from_bits(*n);
            let text = value.to_string();
            if value.is_finite()
                && !text.contains('.')
                && !text.contains('e')
                && !text.contains('E')
            {
                format!("{text}.0d")
            } else {
                format!("{text}d")
            }
        }
        ExecTag::String(text) => quoted(text),
        ExecTag::List(_, tags) => format!(
            "[{}]",
            tags.iter()
                .map(execute_tag_snbt)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ExecTag::ByteArray(values) => format!(
            "[B;{}]",
            values
                .iter()
                .map(|n| format!("{}b", *n as i8))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ExecTag::IntArray(values) => format!(
            "[I;{}]",
            values
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ExecTag::LongArray(values) => format!(
            "[L;{}]",
            values
                .iter()
                .map(|n| format!("{n}L"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ExecTag::Compound(fields) => {
            // The map is sorted, but vanilla's container items print
            // `count, Slot, id` — `ItemStack` merges its CODEC fields into a
            // tag that already holds `Slot`, and 1.21.1's key order shakes
            // out to `count, Slot, id` (then any extras such as `components`).
            let slot_key = NbtString::text("Slot");
            let id_key = NbtString::text("id");
            let count_key = NbtString::text("count");
            let item_stack = matches!(fields.get(&slot_key), Some(ExecTag::Byte(_)))
                && matches!(fields.get(&id_key), Some(ExecTag::String(_)))
                && fields
                    .get(&count_key)
                    .is_some_and(|v| matches!(v, ExecTag::Int(_) | ExecTag::Byte(_) | ExecTag::Short(_)));
            let emit = |key: &NbtString, value: &ExecTag| {
                // Vanilla `SnbtPrinter`: keys stay bare when every char is a
                // legal unquoted-string char, and are quoted only when needed.
                let raw = String::from_utf16_lossy(&key.0);
                let bare = !raw.is_empty()
                    && raw
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '/'));
                format!(
                    "{}: {}",
                    if bare { raw } else { quoted(key) },
                    execute_tag_snbt(value)
                )
            };
            let mut parts: Vec<String> = Vec::with_capacity(fields.len());
            if item_stack {
                parts.push(emit(&count_key, &fields[&count_key]));
                parts.push(emit(&slot_key, &fields[&slot_key]));
                parts.push(emit(&id_key, &fields[&id_key]));
            }
            for (key, value) in fields {
                if item_stack && (key == &count_key || key == &slot_key || key == &id_key) {
                    continue;
                }
                parts.push(emit(key, value));
            }
            format!("{{{}}}", parts.join(", "))
        }
    }
}

fn execute_nbt_matches(pattern: &ExecTag, value: &ExecTag) -> bool {
    match (pattern, value) {
        (ExecTag::Compound(pattern), ExecTag::Compound(value)) => {
            pattern.iter().all(|(key, pattern)| {
                value
                    .get(key)
                    .is_some_and(|actual| execute_nbt_matches(pattern, actual))
            })
        }
        (ExecTag::List(_, pattern), ExecTag::List(_, actual)) if !pattern.is_empty() => {
            pattern.len() <= actual.len()
                && pattern.iter().all(|expected| {
                    actual
                        .iter()
                        .any(|value| execute_nbt_matches(expected, value))
                })
        }
        _ => pattern == value,
    }
}

fn execute_storage() -> &'static LockedMap<String, ExecTag> {
    static STORAGE: Registry<String, ExecTag> = OnceLock::new();
    STORAGE.get_or_init(Mutex::default)
}

const MAX_VANILLA_BLOCK_ENTITY_DEFAULTS: usize = 1024;

struct VanillaBlockEntityDefaults {
    by_block: HashMap<String, BTreeMap<NbtString, ExecTag>>,
}

fn vanilla_block_entity_defaults() -> &'static HashMap<String, BTreeMap<NbtString, ExecTag>> {
    static DEFAULTS: OnceLock<VanillaBlockEntityDefaults> = OnceLock::new();
    &DEFAULTS
        .get_or_init(|| {
            let mut by_block = HashMap::new();
            let Some(bytes) =
                load_vanilla_defaults_bytes("vanilla_block_entity_defaults_1211.json")
            else {
                return VanillaBlockEntityDefaults { by_block };
            };
            let Some(root) = jparse(&bytes) else {
                return VanillaBlockEntityDefaults { by_block };
            };
            let Some(J::Obj(be_entries)) = root.get("block_entities") else {
                return VanillaBlockEntityDefaults { by_block };
            };
            let parse_compound = |snbt: &str| -> Option<BTreeMap<NbtString, ExecTag>> {
                let mut reader = brigadier::StringReader::new(snbt);
                match execute_read_snbt(&mut reader, 0) {
                    Some(ExecTag::Compound(fields)) if !reader.can_read() => Some(fields),
                    _ => None,
                }
            };
            for (_be_id, entry) in be_entries {
                let Some(base_fields) = entry.get("snbt").map(J::str).and_then(parse_compound)
                else {
                    continue;
                };
                let mut overrides: HashMap<String, BTreeMap<NbtString, ExecTag>> = HashMap::new();
                if let Some(J::Obj(ov_entries)) = entry.get("per_block_overrides") {
                    for (blk, ov_entry) in ov_entries {
                        if let Some(ov_fields) =
                            ov_entry.get("snbt").map(J::str).and_then(parse_compound)
                        {
                            overrides.insert(blk.clone(), ov_fields);
                        }
                    }
                }
                if let Some(blocks) = entry.get("blocks").and_then(J::as_arr) {
                    for blk in blocks {
                        if by_block.len() >= MAX_VANILLA_BLOCK_ENTITY_DEFAULTS {
                            break;
                        }
                        let blk_name = blk.str();
                        if blk_name.is_empty() {
                            continue;
                        }
                        let fields = overrides
                            .get(blk_name)
                            .cloned()
                            .unwrap_or_else(|| base_fields.clone());
                        by_block.insert(blk_name.to_string(), fields);
                    }
                }
            }
            VanillaBlockEntityDefaults { by_block }
        })
        .by_block
}

fn execute_block_data(dim: DimId, pos @ (x, y, z): BlockPos) -> Option<ExecTag> {
    let ov = data_block_overrides()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(dim, x, y, z))
        .cloned();
    let live = execute_block_data_live(dim, pos);
    match (ov, live) {
        (Some(ExecTag::Compound(ov_fields)), Some(mut base)) => {
            if let ExecTag::Compound(base_fields) = &mut base {
                for (k, v) in ov_fields {
                    base_fields.insert(k, v);
                }
            }
            Some(base)
        }
        (Some(base), _) => Some(base),
        (None, live) => live,
    }
}

fn execute_block_data_live(dim: DimId, (x, y, z): BlockPos) -> Option<ExecTag> {
    let generated = generated_content().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tag) = generated.spawners.get(&(dim, (x, y, z))) {
        let mut tag = tag.clone();
        if let ExecTag::Compound(fields) = &mut tag {
            for key in ["x", "y", "z"] {
                fields.remove(&NbtString::text(key));
            }
        }
        return Some(tag);
    }
    drop(generated);
    let state = block_at_dim(dim, x, y, z);
    let block_full_name = breg().map(|reg| reg.name_of(state).to_string());
    let key = (dim, x, y, z);
    if let Some(furnace) = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).furnace(key) {
        let slots = HashMap::from([
            (0, furnace.input.clone()),
            (1, furnace.fuel.clone()),
            (2, furnace.output.clone()),
        ]);
        let mut fields = block_full_name
            .as_deref()
            .and_then(|full| vanilla_block_entity_defaults().get(full))
            .cloned()
            .unwrap_or_default();
        fields.insert(NbtString::text("Items"), stacks_to_items_nbt(&slots));
        fields.insert(
            NbtString::text("BurnTime"),
            ExecTag::Short((furnace.burn_left * GAME_TICKS_PER_TICK as i32) as i16),
        );
        fields.insert(
            NbtString::text("CookTime"),
            ExecTag::Short((furnace.progress * GAME_TICKS_PER_TICK as i32) as i16),
        );
        let cook_total = if furnace.cook_total > 0 {
            furnace.cook_total
        } else if furnace.input.1 > 0 {
            furnace_total_ticks(key, furnace.input.0)
        } else {
            0
        };
        fields.insert(
            NbtString::text("CookTimeTotal"),
            ExecTag::Short((cook_total * GAME_TICKS_PER_TICK as i32) as i16),
        );
        return Some(ExecTag::Compound(fields));
    }
    if let Some(stand) = unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .brewing_stand(key)
    {
        let slots: HashMap<i16, Stack> = stand
            .menu
            .slots
            .iter()
            .enumerate()
            .map(|(i, s)| (i as i16, s.clone()))
            .collect();
        let mut fields = block_full_name
            .as_deref()
            .and_then(|full| vanilla_block_entity_defaults().get(full))
            .cloned()
            .unwrap_or_default();
        fields.insert(NbtString::text("Items"), stacks_to_items_nbt(&slots));
        fields.insert(
            NbtString::text("Fuel"),
            ExecTag::Byte(stand.stand.fuel as i8),
        );
        fields.insert(
            NbtString::text("BrewTime"),
            ExecTag::Short(stand.stand.brew_time as i16),
        );
        return Some(ExecTag::Compound(fields));
    }
    if matches!(
        block_full_name.as_deref(),
        Some("minecraft:beehive" | "minecraft:bee_nest")
    ) {
        let existing = lock_world_block_entities()
            .get(key)
            .and_then(|be| match be {
                BlockEntity::Beehive(hive) => Some(hive.to_nbt()),
                _ => None,
            });
        if let Some(ExecTag::Compound(mut fields)) = existing {
            // Vanilla `BeehiveBlockEntity.saveAdditional` does not write
            // `honey_level` into block entity NBT (it is a blockstate property).
            fields.remove(&NbtString::text("honey_level"));
            fields.insert(
                NbtString::text("id"),
                ExecTag::String(NbtString::text("minecraft:beehive")),
            );
            fields
                .entry(NbtString::text("bees"))
                .or_insert_with(|| ExecTag::List(10, Vec::new()));
            return Some(ExecTag::Compound(fields));
        }
    }
    if let Some(slots) = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).container_items(key) {
        let mut fields = block_full_name
            .as_deref()
            .and_then(|full| vanilla_block_entity_defaults().get(full))
            .cloned()
            .unwrap_or_default();
        if block_full_name.as_deref() == Some("minecraft:decorated_pot") {
            if let Some(stack) = slots.get(&0).filter(|s| s.1 > 0) {
                if let Some(item_tag) = data_item_nbt(Some(stack)) {
                    fields.insert(NbtString::text("item"), item_tag);
                }
            }
        } else {
            fields.insert(NbtString::text("Items"), stacks_to_items_nbt(slots));
        }
        return Some(ExecTag::Compound(fields));
    }
    // Live block entities (beacon, lectern, banner, ...) snapshot through the same
    // store chunk packets and saves use; it is keyed by dimension already.
    if let Some((_, mut tag)) = live_block_entity_snapshot(key) {
        if let ExecTag::Compound(fields) = &mut tag {
            if matches!(
                fields.get(&NbtString::text("id")),
                Some(ExecTag::String(id)) if id.to_utf8().ok().as_deref() == Some("minecraft:jigsaw")
            ) {
                if let Some(ExecTag::String(joint)) = fields.get_mut(&NbtString::text("joint")) {
                    if let Ok(text) = joint.to_utf8() {
                        *joint = NbtString::text(&text.to_ascii_lowercase());
                    }
                }
            } else if block_full_name.as_deref() == Some("minecraft:crafter")
                && breg().and_then(|reg| reg.get_prop(state, "triggered")).as_deref()
                    == Some("true")
            {
                fields.insert(NbtString::text("triggered"), ExecTag::Int(1));
            }
        }
        return Some(tag);
    }
    if is_sign_block_state(state) {
        return Some(execute_sign_block_data(dim, (x, y, z), state));
    }
    if let Some(full_name) = block_full_name.as_deref().filter(|n| command_block_name(n)) {
        let rec = get_command_block_cloned((dim, x, y, z)).unwrap_or_else(|| {
                let mut r = CommandBlockRecord::new(dim, (x, y, z));
                if full_name == "minecraft:chain_command_block" {
                    r.automatic = true;
                }
                r
            });
        return Some(execute_nbt_compound([
            ("id", ExecTag::String(NbtString::text("minecraft:command_block"))),
            ("Command", ExecTag::String(NbtString::text(&rec.command))),
            ("SuccessCount", ExecTag::Int(rec.success_count)),
            ("auto", ExecTag::Byte(i8::from(rec.automatic))),
            ("TrackOutput", ExecTag::Byte(i8::from(rec.track_output))),
            ("powered", ExecTag::Byte(i8::from(rec.powered))),
            ("conditionMet", ExecTag::Byte(i8::from(rec.condition_met))),
            (
                "UpdateLastExecution",
                ExecTag::Byte(i8::from(rec.update_last_execution)),
            ),
            ("LastExecution", ExecTag::Long(rec.last_execution)),
            ("x", ExecTag::Int(x)),
            ("y", ExecTag::Int(y)),
            ("z", ExecTag::Int(z)),
        ]));
    }
    if block_full_name.as_deref() == Some("minecraft:comparator") {
        let sig = live_redstone()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&dim)
            .and_then(|rs| rs.comparator_outputs.get(&RsPos(x, y, z)).copied())
            .unwrap_or(0);
        return Some(execute_nbt_compound([
            ("id", ExecTag::String(NbtString::text("minecraft:comparator"))),
            ("OutputSignal", ExecTag::Int(i32::from(sig))),
        ]));
    }
    if let Some(full_name) = block_full_name.as_deref() {
        if let Some(defaults) = vanilla_block_entity_defaults().get(full_name) {
            let mut fields = defaults.clone();
            if full_name == "minecraft:crafter"
                && breg().and_then(|reg| reg.get_prop(state, "triggered")).as_deref()
                    == Some("true")
            {
                fields.insert(NbtString::text("triggered"), ExecTag::Int(1));
            }
            return Some(ExecTag::Compound(fields));
        }
    }
    let state_name = breg()?.canonical_state(state);
    let name = state_name
        .split('[')
        .next()?
        .trim_start_matches("minecraft:");
    if name.ends_with("_bed") {
        return Some(execute_nbt_compound([(
            "id",
            ExecTag::String(NbtString::text("minecraft:bed")),
        )]));
    }
    if name == "daylight_detector" {
        return Some(execute_nbt_compound([(
            "id",
            ExecTag::String(NbtString::text("minecraft:daylight_detector")),
        )]));
    }
    if matches!(name, "beehive" | "bee_nest") {
        return Some(execute_nbt_compound([
            ("id", ExecTag::String(NbtString::text("minecraft:beehive"))),
            ("bees", ExecTag::List(10, Vec::new())),
        ]));
    }
    // Fallback when `vanilla_block_entity_defaults_1211.json` is absent: every
    // multi-slot vanilla container (`container_slots > 1` in
    // `assets/block_behaviour_facts_1211.json`) serializes its inventory under
    // `Items` via `ContainerHelper.saveAllItems`, whereas single-slot blocks
    // (`decorated_pot` -> `item`, `jukebox` -> `RecordItem`) do not.
    block_behaviour_facts()
        .and_then(|facts| facts.block(name))
        .is_some_and(|block| block.container_slots > 1)
        .then(|| execute_nbt_compound([("Items", ExecTag::List(0, Vec::new()))]))
}

/// The sign's stored text projected into the same compound shape the chunk packet's
/// `front_text`/`back_text`/`is_waxed` carries, so `if data`/`store` see what a client
/// would. Lines are JSON-string components, matching `sign_side_nbt`.
fn execute_sign_block_data(dim: DimId, (x, y, z): BlockPos, state: u32) -> ExecTag {
    let id = breg()
        .and_then(|reg| block_entity_type_of(reg.name_of(state)))
        .unwrap_or("minecraft:sign");
    let (front_lines, back_lines) = sign_lines_at(dim, x, y, z);
    let meta = sign_meta_at(dim, x, y, z);
    let side = |lines: &[String; 4], side_meta: &SignSideMeta| {
        execute_nbt_compound([
            ("color", ExecTag::String(NbtString::text(&side_meta.color))),
            (
                "has_glowing_text",
                ExecTag::Byte(i8::from(side_meta.has_glowing_text)),
            ),
            (
                "messages",
                ExecTag::List(
                    8,
                    lines
                        .iter()
                        .map(|line| ExecTag::String(NbtString::text(&json_text(line))))
                        .collect(),
                ),
            ),
        ])
    };
    execute_nbt_compound([
        ("id", ExecTag::String(NbtString::text(id))),
        ("front_text", side(&front_lines, &meta.front)),
        ("back_text", side(&back_lines, &meta.back)),
        ("is_waxed", ExecTag::Byte(i8::from(meta.is_waxed))),
    ])
}

/// Extra writable entity NBT fields stored by `/execute store entity` (e.g.
/// `NoAI`, `Silent`, `CustomName`, `CustomNameVisible`, `Invulnerable`,
/// `Glowing`, `Age`, `ExplosionRadius`, `AbsorptionAmount`) and merged into
/// `execute_entity_data` so selector `nbt={...}` and `/data get` observe them.
const MAX_EXECUTE_ENTITY_EXTRA_NBT: usize = 8192;

static EXECUTE_ENTITY_EXTRA_NBT: OnceLock<Mutex<HashMap<i32, BTreeMap<NbtString, ExecTag>>>> =
    OnceLock::new();

fn execute_entity_extra_nbt() -> &'static Mutex<HashMap<i32, BTreeMap<NbtString, ExecTag>>> {
    EXECUTE_ENTITY_EXTRA_NBT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn execute_slot_item_nbt(stack: Option<&Stack>) -> ExecTag {
    stack
        .filter(|s| s.0 > 0 && s.1 > 0)
        .and_then(|s| stack_to_nbt(0, s))
        .unwrap_or_else(|| ExecTag::Compound(BTreeMap::new()))
}

fn execute_entity_data(entity: &ExecuteEntity) -> ExecTag {
    let (pos, rotation) = entity.location();
    let mut fields: BTreeMap<NbtString, ExecTag> = BTreeMap::new();
    fields.insert(
        NbtString::text("id"),
        ExecTag::String(NbtString::text(entity.kind())),
    );
    let uuid_bytes: [u8; 16] = match entity {
        ExecuteEntity::Player(player) => player.uuid,
        ExecuteEntity::Mob(mob) => mob.uuid,
        ExecuteEntity::Other { id, .. } => (*id as u128).to_be_bytes(),
    };
    fields.insert(
        NbtString::text("UUID"),
        ExecTag::IntArray(vec![
            i32::from_be_bytes([uuid_bytes[0], uuid_bytes[1], uuid_bytes[2], uuid_bytes[3]]),
            i32::from_be_bytes([uuid_bytes[4], uuid_bytes[5], uuid_bytes[6], uuid_bytes[7]]),
            i32::from_be_bytes([uuid_bytes[8], uuid_bytes[9], uuid_bytes[10], uuid_bytes[11]]),
            i32::from_be_bytes([uuid_bytes[12], uuid_bytes[13], uuid_bytes[14], uuid_bytes[15]]),
        ]),
    );
    fields.insert(
        NbtString::text("Pos"),
        ExecTag::List(6, pos.map(|n| ExecTag::Double(n.to_bits())).into()),
    );
    fields.insert(
        NbtString::text("Rotation"),
        ExecTag::List(
            5,
            rotation
                .map(|n| ExecTag::Float((n as f32).to_bits()))
                .into(),
        ),
    );
    let entity_tags_list: Vec<ExecTag> = ordered_entity_tags(&entity.tag_key())
        .into_iter()
        .map(|t| ExecTag::String(NbtString::text(&t)))
        .collect();
    if !entity_tags_list.is_empty() {
        fields.insert(NbtString::text("Tags"), ExecTag::List(8, entity_tags_list));
    }
    if let Some(hp) = entity.health() {
        fields.insert(NbtString::text("Health"), ExecTag::Float(hp.to_bits()));
    }
    match entity {
        ExecuteEntity::Player(player) => {
            fields.insert(
                NbtString::text("AbsorptionAmount"),
                ExecTag::Float((*player.absorb.lock().unwrap_or_else(|e| e.into_inner())).to_bits()),
            );
            let on_ground = player.pos.lock().unwrap_or_else(|e| e.into_inner()).5;
            fields.insert(
                NbtString::text("OnGround"),
                ExecTag::Byte(i8::from(on_ground)),
            );
            fields.insert(
                NbtString::text("Air"),
                ExecTag::Short(
                    (*player.air.lock().unwrap_or_else(|e| e.into_inner())
                        * GAME_TICKS_PER_TICK as i32) as i16,
                ),
            );
            let fire_gt = player_fire_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&player.eid)
                .copied()
                .unwrap_or(0)
                * GAME_TICKS_PER_TICK as i32;
            fields.insert(NbtString::text("Fire"), ExecTag::Short(fire_gt as i16));
            fields.insert(
                NbtString::text("playerGameType"),
                ExecTag::Int(i32::from(*player.gm.lock().unwrap_or_else(|e| e.into_inner()))),
            );
            if let Some((sx, sy, sz, yaw)) =
                *player.spawn_pt.lock().unwrap_or_else(|e| e.into_inner())
            {
                let sdim = *player.spawn_dim.lock().unwrap_or_else(|e| e.into_inner());
                fields.insert(NbtString::text("SpawnX"), ExecTag::Int(sx.floor() as i32));
                fields.insert(NbtString::text("SpawnY"), ExecTag::Int(sy.floor() as i32));
                fields.insert(NbtString::text("SpawnZ"), ExecTag::Int(sz.floor() as i32));
                fields.insert(NbtString::text("SpawnAngle"), ExecTag::Float(yaw.to_bits()));
                fields.insert(
                    NbtString::text("SpawnDimension"),
                    ExecTag::String(NbtString::text(sdim.dimension_id())),
                );
                fields.insert(NbtString::text("SpawnForced"), ExecTag::Byte(1));
            }
            let held = *player.held.lock().unwrap_or_else(|e| e.into_inner());
            fields.insert(
                NbtString::text("SelectedItemSlot"),
                ExecTag::Int(i32::from(held)),
            );
            let inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
            fields.insert(
                NbtString::text("Inventory"),
                stacks_to_items_nbt(&playerdata_slots_to_vanilla(&inv)),
            );
            let held_slot = 36 + held.clamp(0, 8);
            if let Some(sel_tag) = inv
                .get(&held_slot)
                .filter(|s| s.0 > 0 && s.1 > 0)
                .and_then(|s| stack_to_nbt(held_slot, s))
            {
                fields.insert(NbtString::text("SelectedItem"), sel_tag);
            }
            let armor_list = vec![
                execute_slot_item_nbt(inv.get(&8)),
                execute_slot_item_nbt(inv.get(&7)),
                execute_slot_item_nbt(inv.get(&6)),
                execute_slot_item_nbt(inv.get(&5)),
            ];
            fields.insert(NbtString::text("ArmorItems"), ExecTag::List(10, armor_list));
            drop(inv);
            let mut ender_items: Vec<ExecTag> = Vec::new();
            if let Some(slots) = entity_containers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&EntityContainerKey::EnderChest(player.uuid))
            {
                let mut ordered: Vec<(i16, Stack)> =
                    slots.iter().map(|(&s, st)| (s, st.clone())).collect();
                ordered.sort_by_key(|(s, _)| *s);
                for (slot, stack) in ordered {
                    if stack.0 > 0 && stack.1 > 0 {
                        if let Some(tag) = stack_to_nbt(slot, &stack) {
                            ender_items.push(tag);
                        }
                    }
                }
            }
            fields.insert(NbtString::text("EnderItems"), ExecTag::List(10, ender_items));
            let eff_list: Vec<ExecTag> = player
                .effs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter_map(|eff| {
                    let eff_name =
                        crate::effects::effect_registry_name(effect_wire_id(eff.id) as i32 + 1)?;
                    let full_id = format!("minecraft:{eff_name}");
                    let mut tag = execute_nbt_compound([
                        ("id", ExecTag::String(NbtString::text(&full_id))),
                        ("amplifier", ExecTag::Byte(eff.amp as i8)),
                        (
                            "duration",
                            ExecTag::Int(if eff.left == i32::MAX {
                                -1
                            } else {
                                eff.left * GAME_TICKS_PER_TICK as i32
                            }),
                        ),
                    ]);
                    if effect_particles_hidden(player.eid, eff.id) {
                        if let ExecTag::Compound(ref mut map) = tag {
                            map.insert(NbtString::text("show_particles"), ExecTag::Byte(0));
                        }
                    }
                    Some(tag)
                })
                .collect();
            if !eff_list.is_empty() {
                fields.insert(
                    NbtString::text("active_effects"),
                    ExecTag::List(10, eff_list.clone()),
                );
                fields.insert(NbtString::text("ActiveEffects"), ExecTag::List(10, eff_list));
            }
        }
        ExecuteEntity::Mob(mob) => {
            let kind = entity.kind();
            let is_living = entity_spec_by_id(mob.etype).is_some_and(|spec| spec.max_health > 0.0);
            fields.insert(NbtString::text("OnGround"), ExecTag::Byte(1));
            fields.insert(
                NbtString::text("Air"),
                ExecTag::Short(
                    (*mob.air.lock().unwrap_or_else(|e| e.into_inner())
                        * GAME_TICKS_PER_TICK as i32) as i16,
                ),
            );
            fields.insert(
                NbtString::text("Fire"),
                ExecTag::Short(
                    (*mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner())
                        * GAME_TICKS_PER_TICK as i32) as i16,
                ),
            );
            if matches!(kind, "minecraft:creeper" | "minecraft:tnt") {
                let fuse = *mob.fuse.lock().unwrap_or_else(|e| e.into_inner());
                let fuse_val = if kind == "minecraft:creeper" && fuse == 0 {
                    30
                } else {
                    fuse
                };
                fields.insert(
                    NbtString::text("Fuse"),
                    ExecTag::Short(fuse_val as i16),
                );
            }
            let vel = *mob.vel.lock().unwrap_or_else(|e| e.into_inner());
            fields.insert(
                NbtString::text("Motion"),
                ExecTag::List(6, vel.map(|n| ExecTag::Double(n.to_bits())).into()),
            );
            if is_living {
                fields.insert(
                    NbtString::text("AbsorptionAmount"),
                    ExecTag::Float(0.0f32.to_bits()),
                );
                if let Some(loadout) = mob_equipment()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob.eid)
                    .cloned()
                {
                    let armor_list = vec![
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::Feet))),
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::Legs))),
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::Chest))),
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::Head))),
                    ];
                    let hand_list = vec![
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::MainHand))),
                        execute_slot_item_nbt(Some(loadout.get(EquipmentSlot::OffHand))),
                    ];
                    fields.insert(NbtString::text("ArmorItems"), ExecTag::List(10, armor_list));
                    fields.insert(NbtString::text("HandItems"), ExecTag::List(10, hand_list));
                }
                let eff_list: Vec<ExecTag> = mob_effects()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob.eid)
                    .map(|list| {
                        list.iter()
                            .filter_map(|eff| {
                                let eff_name = crate::effects::effect_registry_name(
                                    effect_wire_id(eff.id) as i32 + 1,
                                )?;
                                let full_id = format!("minecraft:{eff_name}");
                                let duration = if eff.left == i32::MAX {
                                    -1
                                } else {
                                    eff.left.saturating_mul(GAME_TICKS_PER_TICK as i32)
                                };
                                let mut tag = execute_nbt_compound([
                                    ("id", ExecTag::String(NbtString::text(&full_id))),
                                    ("amplifier", ExecTag::Byte(eff.amp as i8)),
                                    ("duration", ExecTag::Int(duration)),
                                ]);
                                if effect_particles_hidden(mob.eid, eff.id) {
                                    if let ExecTag::Compound(ref mut map) = tag {
                                        map.insert(
                                            NbtString::text("show_particles"),
                                            ExecTag::Byte(0),
                                        );
                                    }
                                }
                                Some(tag)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !eff_list.is_empty() {
                    fields.insert(
                        NbtString::text("active_effects"),
                        ExecTag::List(10, eff_list.clone()),
                    );
                    fields.insert(NbtString::text("ActiveEffects"), ExecTag::List(10, eff_list));
                }
            }
            if matches!(kind, "minecraft:hopper_minecart" | "minecraft:chest_minecart") {
                let mut cart_items: Vec<ExecTag> = Vec::new();
                if let Some(slots) = entity_containers()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&EntityContainerKey::Cart(mob.uuid))
                {
                    let mut ordered: Vec<(i16, Stack)> =
                        slots.iter().map(|(&s, st)| (s, st.clone())).collect();
                    ordered.sort_by_key(|(s, _)| *s);
                    for (slot, stack) in ordered {
                        if stack.0 > 0 && stack.1 > 0 {
                            if let Some(tag) = stack_to_nbt(slot, &stack) {
                                cart_items.push(tag);
                            }
                        }
                    }
                }
                fields.insert(NbtString::text("Items"), ExecTag::List(10, cart_items));
            }
            if kind == "minecraft:hopper_minecart" {
                let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                let enabled = !hopper_cart_disabled_by_rail(mob.dim, [mx, my, mz]);
                fields.insert(NbtString::text("Enabled"), ExecTag::Byte(i8::from(enabled)));
            }
            if kind == "minecraft:furnace_minecart" {
                let fuel = furnace_minecarts()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob.eid)
                    .map(|fc| fc.fuel.clamp(0, i32::from(i16::MAX)) as i16)
                    .unwrap_or(0);
                fields.insert(NbtString::text("Fuel"), ExecTag::Short(fuel));
            }
            if kind == "minecraft:tnt_minecart" {
                let fuse = tnt_minecart_fuses()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob.eid)
                    .copied()
                    .unwrap_or(-1);
                fields.insert(NbtString::text("TNTFuse"), ExecTag::Int(fuse));
            }
            match kind {
                "minecraft:sheep" => {
                    if let Some(color) = w1_wool_colors()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&mob.eid)
                        .copied()
                    {
                        fields.insert(NbtString::text("Color"), ExecTag::Byte(color as i8));
                    }
                    let is_sheared = sheared()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&mob.eid);
                    fields.insert(NbtString::text("Sheared"), ExecTag::Byte(i8::from(is_sheared)));
                }
                "minecraft:mooshroom" => {
                    let is_brown = is_mooshroom_brown(mob.eid);
                    fields.insert(
                        NbtString::text("Type"),
                        ExecTag::String(NbtString::text(if is_brown { "brown" } else { "red" })),
                    );
                }
                "minecraft:snow_golem" => {
                    let has_pumpkin = snow_golem_pumpkin_byte(mob.eid) != 0;
                    fields.insert(NbtString::text("Pumpkin"), ExecTag::Byte(i8::from(has_pumpkin)));
                }
                "minecraft:bogged" => {
                    fields.insert(
                        NbtString::text("sheared"),
                        ExecTag::Byte(i8::from(is_bogged_sheared(mob.eid))),
                    );
                }
                "minecraft:creeper" => {
                    fields.insert(
                        NbtString::text("ignited"),
                        ExecTag::Byte(i8::from(is_creeper_ignited(mob.eid))),
                    );
                    fields.insert(
                        NbtString::text("powered"),
                        ExecTag::Byte(i8::from(creeper_powered(mob.eid))),
                    );
                }
                "minecraft:pig" | "minecraft:strider" => {
                    fields.insert(
                        NbtString::text("Saddle"),
                        ExecTag::Byte(i8::from(is_mob_saddled(mob.eid))),
                    );
                }
                "minecraft:wolf" => {
                    if let Some(armor) = live_wolf_body_armor(mob.eid) {
                        if let Some(tag) = data_item_nbt(Some(&armor)) {
                            fields.insert(NbtString::text("body_armor_item"), tag);
                        }
                    }
                }
                spec_name @ ("minecraft:horse"
                | "minecraft:donkey"
                | "minecraft:mule"
                | "minecraft:camel"
                | "minecraft:skeleton_horse"
                | "minecraft:zombie_horse"
                | "minecraft:llama"
                | "minecraft:trader_llama") => {
                    let equine_flags = live_native_utility_states()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&mob.eid)
                        .and_then(|state| match state {
                            NativeUtilityState::Equine(eq) => {
                                Some((eq.tamed, eq.saddled, eq.chested))
                            }
                            _ => None,
                        });
                    if let Some((tamed, _, _)) = equine_flags {
                        fields.insert(NbtString::text("Tame"), ExecTag::Byte(i8::from(tamed)));
                    }
                    let saddled = is_mob_saddled(mob.eid)
                        || equine_flags.is_some_and(|(_, s, _)| s);
                    if saddled && !matches!(spec_name, "minecraft:llama" | "minecraft:trader_llama")
                    {
                        fields.insert(
                            NbtString::text("SaddleItem"),
                            execute_nbt_compound([
                                ("count", ExecTag::Int(1)),
                                ("id", ExecTag::String(NbtString::text("minecraft:saddle"))),
                            ]),
                        );
                    }
                    if matches!(
                        spec_name,
                        "minecraft:llama"
                            | "minecraft:trader_llama"
                            | "minecraft:donkey"
                            | "minecraft:mule"
                    ) {
                        let chested = equine_flags.is_some_and(|(_, _, c)| c);
                        fields.insert(
                            NbtString::text("ChestedHorse"),
                            ExecTag::Byte(i8::from(chested)),
                        );
                    }
                    if matches!(
                        spec_name,
                        "minecraft:horse" | "minecraft:llama" | "minecraft:trader_llama"
                    ) {
                        if let Some(armor) = live_wolf_body_armor(mob.eid) {
                            if let Some(tag) = data_item_nbt(Some(&armor)) {
                                fields.insert(NbtString::text("body_armor_item"), tag);
                            }
                        }
                    }
                }
                "minecraft:slime" | "minecraft:magma_cube" => {
                    if let Some(edge) = live_mob_states()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&mob.eid)
                        .and_then(|st| match st.behavior.as_ref() {
                            Some(MobBehaviorState::Slime { behavior, .. }) => {
                                Some(behavior.size as i32)
                            }
                            _ => None,
                        })
                    {
                        fields.insert(
                            NbtString::text("Size"),
                            ExecTag::Int((edge - 1).max(0)),
                        );
                    }
                }
                _ => {}
            }
        }
        ExecuteEntity::Other {
            id,
            kind: "minecraft:item",
            ..
        } => {
            fields.insert(NbtString::text("OnGround"), ExecTag::Byte(1));
            if let Some(item) = drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|item| item.eid == *id)
                .and_then(|item| stack_to_nbt(0, &(item.item, item.cnt, item.comps.clone())))
            {
                fields.insert(NbtString::text("Item"), item);
            }
        }
        ExecuteEntity::Other { .. } => {
            fields.insert(NbtString::text("OnGround"), ExecTag::Byte(1));
        }
    }
    if let Some(extra) = execute_entity_extra_nbt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&entity.id())
        .cloned()
    {
        for (k, v) in extra {
            fields.insert(k, v);
        }
    }
    ExecTag::Compound(fields)
}

fn execute_read_data(
    source: &ExecuteSource,
    target: &ExecuteDataTarget,
) -> Result<Option<ExecTag>, String> {
    Ok(match target {
        ExecuteDataTarget::Block(pos) => {
            let (x, y, z) = source.block_position(*pos)?;
            let mut data = execute_block_data(source.dimension, (x, y, z));
            if let Some(ExecTag::Compound(fields)) = &mut data {
                for (key, value) in [("x", x), ("y", y), ("z", z)] {
                    fields.insert(NbtString::text(key), ExecTag::Int(value));
                }
            }
            data
        }
        ExecuteDataTarget::Entity(target) => {
            let selected = source.select(target)?;
            match selected.as_slice() {
                [entity] => Some(data_entity_root(entity)),
                [] => actors().lock().unwrap_or_else(|e| e.into_inner()).get(target).map(|actor| {
                    execute_nbt_compound([(
                        "Inventory",
                        stacks_to_items_nbt(&actor.inv.lock().unwrap_or_else(|e| e.into_inner())),
                    )])
                }),
                _ => return Err("Expected a single data entity".into()),
            }
        }
        ExecuteDataTarget::Storage(id) => execute_storage().lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned(),
    })
}

#[derive(Clone)]
enum BoundExecuteTarget {
    Score(Vec<String>, String),
    Bossbar(String, ExecuteBossbarField),
    Block(DimId, BlockPos, ExecuteNbtPath, ExecuteNbtType, f64),
    Entity(ExecuteEntity, ExecuteNbtPath, ExecuteNbtType, f64),
    Storage(String, ExecuteNbtPath, ExecuteNbtType, f64),
}

#[derive(Clone)]
struct BoundExecuteStore {
    kind: ExecuteStoreKind,
    target: BoundExecuteTarget,
}

impl BoundExecuteStore {
    fn bind(source: &ExecuteSource, store: &ExecuteStore) -> Result<Self, String> {
        let target = match &store.target {
            ExecuteStoreTarget::Score { targets, objective } => {
                let holders = source.score_holders(targets, objective)?;
                if holders.is_empty() {
                    return Err("No score holders found".into());
                }
                scoreboard()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .require_writable(objective)
                    .map_err(scoreboard_command_error)?;
                BoundExecuteTarget::Score(holders, objective.clone())
            }
            ExecuteStoreTarget::Bossbar { id, field } => {
                if !bossbars().lock().unwrap_or_else(|e| e.into_inner()).contains_key(id) {
                    return Err(format!("Unknown bossbar '{id}'"));
                }
                BoundExecuteTarget::Bossbar(id.clone(), *field)
            }
            ExecuteStoreTarget::Block {
                pos,
                path,
                nbt_type,
                scale,
            } => {
                let pos = source.block_position(*pos)?;
                if execute_block_data(source.dimension, pos).is_none() {
                    return Err("No block entity found".into());
                }
                BoundExecuteTarget::Block(
                    source.dimension,
                    pos,
                    ExecuteNbtPath::parse(path)?,
                    *nbt_type,
                    *scale,
                )
            }
            ExecuteStoreTarget::Entity {
                target,
                path,
                nbt_type,
                scale,
            } => {
                let selected = source.select(target)?;
                match selected.as_slice() {
                    [ExecuteEntity::Player(_)] => return Err("Cannot modify player data".into()),
                    [entity @ (ExecuteEntity::Mob(_) | ExecuteEntity::Other { .. })] => {
                        BoundExecuteTarget::Entity(
                            entity.clone(),
                            ExecuteNbtPath::parse(path)?,
                            *nbt_type,
                            *scale,
                        )
                    }
                    _ => return Err("Expected a single writable data entity".into()),
                }
            }
            ExecuteStoreTarget::Storage {
                id,
                path,
                nbt_type,
                scale,
            } => BoundExecuteTarget::Storage(
                id.clone(),
                ExecuteNbtPath::parse(path)?,
                *nbt_type,
                *scale,
            ),
        };
        Ok(Self {
            kind: store.kind,
            target,
        })
    }

    fn complete(&self, result: Option<i32>) -> Result<(), String> {
        let value = match self.kind {
            ExecuteStoreKind::Result => result.unwrap_or(0),
            ExecuteStoreKind::Success => i32::from(result.is_some()),
        };
        match &self.target {
            BoundExecuteTarget::Score(holders, objective) => {
                let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
                let available = board
                    .scores
                    .get(objective)
                    .map_or(SCOREBOARD_ENTRY_LIMIT, |scores| {
                        SCOREBOARD_ENTRY_LIMIT.saturating_sub(scores.len())
                    });
                let new_holders = holders
                    .iter()
                    .filter(|holder| board.get(holder, objective).is_none())
                    .count();
                if new_holders > available {
                    return Err("Too many scores for objective".into());
                }
                for holder in holders {
                    board
                        .set(holder, objective, value)
                        .map_err(scoreboard_command_error)?;
                    broadcast_score(&board, holder, objective);
                }
            }
            BoundExecuteTarget::Bossbar(id, field) => {
                let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
                let bar = bars
                    .get_mut(id)
                    .ok_or_else(|| format!("Unknown bossbar '{id}'"))?;
                match field {
                    ExecuteBossbarField::Value => bar.value = value,
                    ExecuteBossbarField::Max => bar.max = value,
                }
                let packet = bossbar_pkt(id, 2, Some(bar));
                for player in client_snapshot()
                    .iter()
                    .filter(|player| bar.shown_to(player))
                {
                    let _ = send_packet(&mut player.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x0a, packet.clone());
                }
            }
            BoundExecuteTarget::Storage(id, path, ty, scale) => {
                let mut storage = execute_storage().lock().unwrap_or_else(|e| e.into_inner());
                let mut data = storage
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| execute_nbt_compound([]));
                if !path.set(&mut data, &execute_scaled_tag(value, *ty, *scale)) {
                    return Err("Could not set storage NBT path".into());
                }
                storage.insert(id.clone(), data);
            }
            BoundExecuteTarget::Block(dim, pos, path, ty, scale) => {
                execute_write_block_data(
                    *dim,
                    *pos,
                    path,
                    &execute_scaled_tag(value, *ty, *scale),
                )?;
            }
            BoundExecuteTarget::Entity(entity, path, ty, scale) => {
                let tag = execute_scaled_tag(value, *ty, *scale);
                match entity {
                    ExecuteEntity::Mob(mob) => execute_write_mob_data(mob, path, &tag)?,
                    ExecuteEntity::Other { id, kind, .. } => {
                        execute_write_other_entity_data(*id, kind, path, &tag)?
                    }
                    ExecuteEntity::Player(_) => return Err("Cannot modify player data".into()),
                }
            }
        }
        Ok(())
    }
}

fn execute_scaled_tag(result: i32, nbt_type: ExecuteNbtType, scale: f64) -> ExecTag {
    let value = f64::from(result) * scale;
    match nbt_type {
        ExecuteNbtType::Byte => ExecTag::Byte(value as i32 as i8),
        ExecuteNbtType::Short => ExecTag::Short(value as i32 as i16),
        ExecuteNbtType::Int => ExecTag::Int(value as i32),
        ExecuteNbtType::Long => ExecTag::Long(value as i64),
        ExecuteNbtType::Float => ExecTag::Float((value as f32).to_bits()),
        ExecuteNbtType::Double => ExecTag::Double(value.to_bits()),
    }
}

fn execute_nbt_number(value: &ExecTag) -> Option<f64> {
    match value {
        ExecTag::Float(bits) => Some(f64::from(f32::from_bits(*bits))),
        ExecTag::Double(bits) => Some(f64::from_bits(*bits)),
        _ => nbt_int_val(value).map(|value| value as f64),
    }
}

fn execute_write_extra_entity_path(
    eid: i32,
    path: &ExecuteNbtPath,
    value: &ExecTag,
) -> Result<(), String> {
    let unsupported = || "Unsupported writable entity NBT path".to_owned();
    let Some(ExecuteNbtNode::Key(root_key)) = path.0.first() else {
        return Err(unsupported());
    };
    let root_name = root_key.to_utf8().map_err(|_| unsupported())?;
    if matches!(root_name.as_str(), "id" | "UUID") {
        return Err(unsupported());
    }
    let mut store = execute_entity_extra_nbt()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut compound = ExecTag::Compound(store.get(&eid).cloned().unwrap_or_default());
    if !path.set(&mut compound, value) {
        return Err(unsupported());
    }
    if let ExecTag::Compound(fields) = compound {
        if store.len() >= MAX_EXECUTE_ENTITY_EXTRA_NBT && !store.contains_key(&eid) {
            return Err("Entity NBT override store is full".to_owned());
        }
        store.insert(eid, fields.clone());
        drop(store);
        let mut extras = data_entity_extras().lock().unwrap_or_else(|e| e.into_inner());
        let entry = extras
            .entry(format!("e:{eid}"))
            .or_insert_with(|| ExecTag::Compound(Default::default()));
        if let ExecTag::Compound(ext_fields) = entry {
            for (k, v) in fields {
                ext_fields.insert(k, v);
            }
        }
    }
    Ok(())
}

fn execute_write_mob_data(mob: &Mob, path: &ExecuteNbtPath, value: &ExecTag) -> Result<(), String> {
    use ExecuteNbtNode::*;
    let unsupported = || "Unsupported writable entity NBT path".to_owned();
    with_save_guard(|| match path.0.as_slice() {
        [Key(key)] => {
            let k = key.to_utf8().map_err(|_| unsupported())?;
            match k.as_str() {
                "Health" => {
                    let number = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?;
                    let max =
                        entity_spec_by_id(mob.etype).map_or(f32::MAX, |spec| spec.max_health);
                    *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) =
                        (number as f32).clamp(0.0, max);
                    Ok(())
                }
                "Air" => {
                    let number = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?;
                    *mob.air.lock().unwrap_or_else(|e| e.into_inner()) =
                        number as i16 as i32;
                    Ok(())
                }
                "Fire" => {
                    let number = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?;
                    *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) =
                        number as i16 as i32 / GAME_TICKS_PER_TICK as i32;
                    Ok(())
                }
                "Fuse" => {
                    let number = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?;
                    *mob.fuse.lock().unwrap_or_else(|e| e.into_inner()) =
                        (number as i32).clamp(0, i16::MAX as i32);
                    Ok(())
                }
                "id" | "UUID" => Err(unsupported()),
                _ => execute_write_extra_entity_path(mob.eid, path, value),
            }
        }
        [Key(key), Index(index)] => {
            let k = key.to_utf8().map_err(|_| unsupported())?;
            if matches!(k.as_str(), "Pos" | "Rotation" | "Motion") {
                let number = execute_nbt_number(value)
                    .filter(|n| n.is_finite())
                    .ok_or("Invalid entity data value")?;
                match (k.as_str(), *index, value) {
                    ("Pos", 0 | -3, ExecTag::Double(_)) => {
                        mob.pos.lock().unwrap_or_else(|e| e.into_inner()).0 =
                            number.clamp(-30_000_000.0, 30_000_000.0);
                        return Ok(());
                    }
                    ("Pos", 1 | -2, ExecTag::Double(_)) => {
                        mob.pos.lock().unwrap_or_else(|e| e.into_inner()).1 =
                            number.clamp(-20_000_000.0, 20_000_000.0);
                        return Ok(());
                    }
                    ("Pos", 2 | -1, ExecTag::Double(_)) => {
                        mob.pos.lock().unwrap_or_else(|e| e.into_inner()).2 =
                            number.clamp(-30_000_000.0, 30_000_000.0);
                        return Ok(());
                    }
                    ("Rotation", 0 | -2, ExecTag::Float(_)) => {
                        mob.pos.lock().unwrap_or_else(|e| e.into_inner()).3 = number as f32;
                        return Ok(());
                    }
                    ("Rotation", 1 | -1, ExecTag::Float(_)) => {
                        mob.pos.lock().unwrap_or_else(|e| e.into_inner()).4 = number as f32;
                        return Ok(());
                    }
                    ("Motion", 0 | -3, ExecTag::Double(_)) => {
                        mob.vel.lock().unwrap_or_else(|e| e.into_inner())[0] =
                            number.clamp(-10.0, 10.0);
                        return Ok(());
                    }
                    ("Motion", 1 | -2, ExecTag::Double(_)) => {
                        mob.vel.lock().unwrap_or_else(|e| e.into_inner())[1] =
                            number.clamp(-10.0, 10.0);
                        return Ok(());
                    }
                    ("Motion", 2 | -1, ExecTag::Double(_)) => {
                        mob.vel.lock().unwrap_or_else(|e| e.into_inner())[2] =
                            number.clamp(-10.0, 10.0);
                        return Ok(());
                    }
                    _ => return Err(unsupported()),
                }
            }
            execute_write_extra_entity_path(mob.eid, path, value)
        }
        _ => execute_write_extra_entity_path(mob.eid, path, value),
    })
}

fn execute_write_other_entity_data(
    eid: i32,
    kind: &str,
    path: &ExecuteNbtPath,
    value: &ExecTag,
) -> Result<(), String> {
    use ExecuteNbtNode::*;
    let unsupported = || "Unsupported writable entity NBT path".to_owned();
    with_save_guard(|| {
        if kind == "minecraft:item" {
            if let [Key(k1), Key(k2)] = path.0.as_slice() {
                if k1.to_utf8().ok().as_deref() == Some("Item")
                    && matches!(k2.to_utf8().ok().as_deref(), Some("count" | "Count"))
                {
                    let count = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?
                        .clamp(1.0, 99.0) as u8;
                    let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(drop_item) = ds.iter_mut().find(|d| d.eid == eid) {
                        drop_item.cnt = count;
                        return Ok(());
                    }
                }
            }
            if let [Key(k), Index(index)] = path.0.as_slice() {
                if k.to_utf8().ok().as_deref() == Some("Pos") {
                    let number = execute_nbt_number(value)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid entity data value")?;
                    let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(drop_item) = ds.iter_mut().find(|d| d.eid == eid) {
                        match (*index, value) {
                            (0 | -3, ExecTag::Double(_)) => {
                                drop_item.x = number.clamp(-30_000_000.0, 30_000_000.0);
                                return Ok(());
                            }
                            (1 | -2, ExecTag::Double(_)) => {
                                drop_item.y = number.clamp(-20_000_000.0, 20_000_000.0);
                                return Ok(());
                            }
                            (2 | -1, ExecTag::Double(_)) => {
                                drop_item.z = number.clamp(-30_000_000.0, 30_000_000.0);
                                return Ok(());
                            }
                            _ => return Err(unsupported()),
                        }
                    }
                }
            }
        }
        execute_write_extra_entity_path(eid, path, value)
    })
}

fn execute_write_block_data(
    dim: DimId,
    pos: BlockPos,
    path: &ExecuteNbtPath,
    value: &ExecTag,
) -> Result<(), String> {
    let unsupported = || "Unsupported writable block NBT path".to_owned();
    with_save_guard(|| {
        let Some(ExecuteNbtNode::Key(key)) = path.0.first() else {
            return Err(unsupported());
        };
        let key = key.to_utf8().map_err(|_| unsupported())?;
        if matches!(key.as_str(), "id" | "x" | "y" | "z") {
            return Err(unsupported());
        }
        let mut generated = generated_content().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(data) = generated.spawners.get_mut(&(dim, pos)) {
            let mut updated = data.clone();
            if !path.set(&mut updated, value) {
                return Err(unsupported());
            }
            *data = updated;
            return Ok(());
        }
        drop(generated);
        let (x, y, z) = pos;
        if is_furnace_at_dim(dim, x, y, z) {
            unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).with_furnace_mut((dim, x, y, z), |furnace| {
                match (key.as_str(), path.0.len()) {
                    ("BurnTime", 1) | ("CookTime", 1) => {
                        let ticks = execute_nbt_number(value).ok_or_else(unsupported)? as i16;
                        *(if key == "BurnTime" { &mut furnace.burn_left } else { &mut furnace.progress }) =
                            i32::from(ticks) / GAME_TICKS_PER_TICK as i32;
                    }
                    ("Items", _) => {
                        let mut slots = HashMap::from([(0, furnace.input.clone()), (1, furnace.fuel.clone()), (2, furnace.output.clone())]);
                        execute_write_items(&mut slots, path, value)?;
                        furnace.input = slots.remove(&0).unwrap_or_default();
                        furnace.fuel = slots.remove(&1).unwrap_or_default();
                        furnace.output = slots.remove(&2).unwrap_or_default();
                    }
                    _ => return Err(unsupported()),
                }
                furnace.dirty = true;
                Ok(())
            }).unwrap_or_else(|| Err(unsupported()))?;
            wake_furnace_at(dim, x, y, z);
            return Ok(());
        }
        if key == "Items" {
            let mut containers = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slots) = containers.container_items_mut((dim, x, y, z)) {
                return execute_write_items(slots, path, value);
            }
        }
        // Live block entities (beacon, lectern, banner, ...) round-trip through the
        // same snapshot/restore pair chunk packets and saves use, in whichever
        // dimension the block lives.
        if let Some((_, mut data)) = live_block_entity_snapshot((dim, x, y, z)) {
            if path.set(&mut data, value) && restore_live_block_entity((dim, x, y, z), &data) {
                return Ok(());
            }
            return Err(unsupported());
        }
        if let Some(mut data) = execute_block_data(dim, (x, y, z)) {
            if path.set(&mut data, value) {
                data_block_overrides()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((dim, x, y, z), data.clone());
                data_sync_live_block_entity(dim, (x, y, z), &data);
                return Ok(());
            }
        }
        Err(unsupported())
    })
}

fn execute_write_items(
    slots: &mut HashMap<i16, Stack>,
    path: &ExecuteNbtPath,
    value: &ExecTag,
) -> Result<(), String> {
    let original = stacks_to_items_nbt(slots);
    let mut data = execute_nbt_compound([("Items", original.clone())]);
    if !path.set(&mut data, value) {
        return Err("Could not set Items NBT path".into());
    }
    let items = data.get("Items").ok_or("Missing Items tag")?;
    let mut updated = items_nbt_to_stacks(items)?;
    let decoded = items_nbt_to_stacks(&original)?;
    // The NBT projection represents a subset of wire components. A count or
    // slot edit must preserve the original components even when a stack moves.
    let slot = |entry: &ExecTag| {
        entry
            .get("Slot")
            .and_then(nbt_int_val)
            .map(|slot| slot as i16)
    };
    for (before, after) in original
        .list()
        .unwrap_or_default()
        .iter()
        .zip(items.list().unwrap_or_default())
    {
        let (Some(from), Some(to)) = (slot(before), slot(after)) else {
            continue;
        };
        let (Some(previous), Some(stack)) = (slots.get(&from), updated.get_mut(&to)) else {
            continue;
        };
        if before.get("components") == after.get("components") {
            stack.2.clone_from(&previous.2);
        } else if let Some(projected) = decoded.get(&from) {
            for (id, bytes) in &previous.2 {
                if !projected.2.iter().any(|(old, _)| old == id)
                    && !stack.2.iter().any(|(new, _)| new == id)
                {
                    stack.2.push((*id, bytes.clone()));
                }
            }
        }
    }
    *slots = updated;
    Ok(())
}

struct ExecuteReport {
    result: Option<i32>,
    feedback: String,
}

fn run_execute(ctx: &CmdCtx, args: &[&str], s: &mut Option<&Client>) -> String {
    run_execute_inner(ExecuteSource::new(ctx), &args.join(" "), s).feedback
}

fn run_execute_inner(source: ExecuteSource, input: &str, s: &mut Option<&Client>) -> ExecuteReport {
    let evaluated = with_execute_depth(|| {
        let mut command = parse_execute_pipeline(input)?;
        let terminal_feedback = command.run.is_none();
        let mut depth = EXEC_DEPTH.get();
        // A nested execute is another redirect on the same command chain.
        // Stores registered before the redirect still observe each fork.
        while let Some(tail) = command
            .run
            .as_deref()
            .and_then(|run| execute_command_tail(run, "execute"))
        {
            if depth >= EXECUTE_DEPTH_LIMIT {
                return Err("execute depth limit".into());
            }
            depth += 1;
            let nested = parse_execute_pipeline(tail)?;
            command.clauses.extend(nested.clauses);
            command.run = nested.run;
        }
        execute_pipeline(source, &command, terminal_feedback, s)
    });
    evaluated.unwrap_or_else(|feedback| ExecuteReport {
        result: None,
        feedback,
    })
}

fn parse_execute_pipeline(input: &str) -> Result<ExecuteCommand, String> {
    let error = match ExecuteCommand::parse(input) {
        Ok(command) => return Ok(command),
        Err(error) => error,
    };
    // Greedy commands can contain literal quotes or brackets. Retry with a
    // placeholder to let the parser identify the actual run boundary.
    for (index, _) in input.match_indices("run") {
        let (prefix, rest) = input.split_at(index);
        let tail = &rest[3..];
        if (!prefix.is_empty() && !prefix.ends_with(char::is_whitespace))
            || !tail.starts_with(char::is_whitespace)
            || tail.trim().is_empty()
        {
            continue;
        }
        if let Ok(mut command) = ExecuteCommand::parse(&format!("{prefix}run say")) {
            if command.run.as_deref() == Some("say") {
                command.run = Some(tail.trim().to_owned());
                return Ok(command);
            }
        }
    }
    Err(error)
}

fn execute_command_tail<'a>(command: &'a str, name: &str) -> Option<&'a str> {
    let tail = command.trim_start_matches('/').strip_prefix(name)?;
    (tail.is_empty() || tail.starts_with(char::is_whitespace)).then(|| tail.trim_start())
}

fn with_execute_depth<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let depth = EXEC_DEPTH.get();
    if depth >= EXECUTE_DEPTH_LIMIT {
        return Err("execute depth limit".into());
    }
    struct RestoreDepth(u32);
    impl std::ops::Drop for RestoreDepth {
        fn drop(&mut self) {
            EXEC_DEPTH.set(self.0);
        }
    }
    let _restore = RestoreDepth(EXEC_DEPTH.replace(depth + 1));
    run()
}

fn execute_pipeline(
    source: ExecuteSource,
    command: &ExecuteCommand,
    terminal_feedback: bool,
    s: &mut Option<&Client>,
) -> Result<ExecuteReport, String> {
    let mut branches = vec![(source, Vec::new())];
    // `maxCommandForkCount` bounds the fork queue (`as @e as @e` squares it):
    // the chain stops cleanly at the gamerule instead of pinning the tick.
    let fork_limit = gr_max_command_fork_count() as usize;
    let mut first_error = None;
    let mut tested = false;
    let mut succeeded = 0;
    let mut result = 0i32;
    let mut stored_score = None;
    let terminal = command.run.is_none();
    for (index, clause) in command.clauses.iter().enumerate() {
        let mut next = Vec::new();
        for (source, mut stores) in branches {
            match clause {
                ExecuteClause::Modifier(modifier) => match source.modify(modifier) {
                    Ok(sources) => {
                        next.extend(sources.into_iter().map(|source| (source, stores.clone())))
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                },
                ExecuteClause::Store(store) => match BoundExecuteStore::bind(&source, store) {
                    Ok(store) => {
                        stores.push(Arc::new(store));
                        next.push((source, stores));
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                },
                ExecuteClause::Condition(condition) => {
                    match execute_condition(&source, condition, s) {
                        Ok(value) if terminal && index + 1 == command.clauses.len() => {
                            if let Some(value) = value {
                                succeeded += 1;
                                result = result.wrapping_add(value);
                            }
                            complete_execute_stores(
                                &stores,
                                value,
                                &mut first_error,
                                &mut stored_score,
                            );
                        }
                        Ok(Some(_)) => next.push((source, stores)),
                        Ok(None) => {
                            tested = true;
                        }
                        Err(error) => {
                            if terminal && index + 1 == command.clauses.len() {
                                complete_execute_stores(
                                    &stores,
                                    None,
                                    &mut first_error,
                                    &mut stored_score,
                                );
                            }
                            first_error.get_or_insert(error);
                        }
                    }
                }
            }
            if next.len() > fork_limit {
                return Err("execute fork limit".into());
            }
        }
        branches = next;
    }

    if let Some(command) = command.run.as_deref() {
        for (source, stores) in branches {
            let value = match execute_run(&source, command, s) {
                Ok(value) => {
                    succeeded += 1;
                    result = result.wrapping_add(value);
                    Some(value)
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                    None
                }
            };
            complete_execute_stores(&stores, value, &mut first_error, &mut stored_score);
        }
    }

    let feedback = if let Some(error) = first_error {
        error
    } else if terminal_feedback && succeeded > 0 {
        if result > 1 {
            format!("Test passed, count: {result}")
        } else {
            "Test passed".into()
        }
    } else if (terminal || tested) && succeeded == 0 {
        "Test failed".into()
    } else {
        match (succeeded, stored_score) {
            (1, Some(stored_score)) => stored_score,
            _ => format!("executed {succeeded} command(s)"),
        }
    };
    Ok(ExecuteReport {
        result: (succeeded > 0).then_some(result),
        feedback,
    })
}

fn complete_execute_stores(
    stores: &[Arc<BoundExecuteStore>],
    result: Option<i32>,
    first_error: &mut Option<String>,
    stored_score: &mut Option<String>,
) {
    for store in stores {
        match store.complete(result) {
            Err(error) => {
                first_error.get_or_insert(error);
            }
            Ok(()) if stored_score.is_none() && store.kind == ExecuteStoreKind::Result => {
                if let BoundExecuteTarget::Score(holders, objective) = &store.target {
                    let value = result.unwrap_or(0);
                    *stored_score = Some(format!(
                        "Stored {value} in {objective} for {}",
                        holders.join(", ")
                    ));
                }
            }
            Ok(()) => {}
        }
    }
}

fn execute_run(
    source: &ExecuteSource,
    command: &str,
    s: &mut Option<&Client>,
) -> Result<i32, String> {
    let command = command.trim_start_matches('/');
    let (name, tail) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    match name {
        "execute" => {
            let report = run_execute_inner(source.clone(), tail, s);
            return report.result.ok_or(report.feedback);
        }
        "function" => {
            return with_execute_depth(|| {
                // `function <id> [with <compound>]`: a macro call is measured
                // against the arguments it is given, so a `$` line without them
                // fails the command instead of running the raw `$` text.
                let (callee, args) = execute_function_call(tail).ok_or("Unknown function")?;
                let (returned, ran) =
                    execute_function_run(&callee, args.as_ref(), &mut |command| {
                        execute_run(source, command, s)
                    })?;
                Ok(returned.unwrap_or(ran))
            });
        }
        _ => {}
    }
    // #98 — execute tails tokenize with the same quote/bracket-aware splitter
    // as top-level commands, so `execute run setblock x y z chest{...}` keeps
    // its SNBT and quoted arguments intact. Greedy tails (say/tellraw-style
    // malformed quotes) fall back to whitespace: the tokens only feed the
    // coordinate pre-resolution below, and the dispatched command string is
    // re-tokenized by `run_command_ctx`, which reports strict errors itself.
    let mut args: Vec<String> = split_command_args(tail)
        .unwrap_or_else(|_| tail.split_whitespace().map(str::to_owned).collect());
    let parts: Vec<&str> = args.iter().map(String::as_str).collect();
    match (name, parts.as_slice()) {
        ("scoreboard", ["players", _, _, ..]) => return execute_run_scoreboard(source, &parts, s),
        ("return", ["run", sub_cmd @ ..]) if !sub_cmd.is_empty() => {
            return execute_run(source, &sub_cmd.join(" "), s);
        }
        ("trigger", ..) if !matches!(source.entity, Some(ExecuteEntity::Player(_))) => {
            return Err("Only players can use /trigger".into());
        }
        ("tag", [target, "list"]) => {
            let entities = source.select(target)?;
            if entities.is_empty() {
                return Err("No entity was found".into());
            }
            let tags = tags().lock().unwrap_or_else(|e| e.into_inner());
            let mut unique: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for entity in &entities {
                if let Some(set) = tags.get(&entity.tag_key()) {
                    for t in set {
                        unique.insert(t.as_str());
                    }
                }
            }
            return Ok(unique.len() as i32);
        }
        ("tag", [target, action @ ("add" | "remove"), tag]) => {
            let entities = source.select(target)?;
            let mut tags = tags().lock().unwrap_or_else(|e| e.into_inner());
            let count = entities
                .iter()
                .filter(|entity| {
                    let key = entity.tag_key();
                    if *action == "add" {
                        tags.entry(key).or_default().insert((*tag).into())
                    } else {
                        tags.get_mut(&key).is_some_and(|entry| entry.remove(*tag))
                    }
                })
                .count() as i32;
            return if count > 0 {
                Ok(count)
            } else {
                Err("No entity tags changed".into())
            };
        }
        ("kill", [] | ["@s"]) => {
            if let Some(ExecuteEntity::Mob(mob)) = &source.entity {
                let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                kill_mob_memory_credit(mob.eid, mob.etype, x, y, z);
                return Ok(1);
            }
        }
        ("data", ["get", rest @ ..]) => {
            let (target, tail) = match rest {
                ["storage", id, tail @ ..] => {
                    (ExecuteDataTarget::Storage(block_registry::ns_name(id)), tail)
                }
                ["entity", selector, tail @ ..] => {
                    (ExecuteDataTarget::Entity((*selector).into()), tail)
                }
                ["block", x, y, z, tail @ ..] => (
                    ExecuteDataTarget::Block(ExecutePosition {
                        x: ExecuteCoordinate::parse(x)?,
                        y: ExecuteCoordinate::parse(y)?,
                        z: ExecuteCoordinate::parse(z)?,
                    }),
                    tail,
                ),
                _ => return Err("Expected a data target and path".into()),
            };
            let (path, scale) = match tail {
                [path] => (*path, None),
                [path, raw_scale] => (
                    *path,
                    Some(
                        raw_scale
                            .parse::<f64>()
                            .ok()
                            .filter(|v| v.is_finite())
                            .ok_or("Invalid data get scale")?,
                    ),
                ),
                _ => return Err("Expected a data target and path".into()),
            };
            let data = execute_read_data(source, &target)?.ok_or("No data target found")?;
            return execute_data_result(&ExecuteNbtPath::parse(path)?, &data, scale);
        }
        ("data", ["merge" | "modify" | "remove", ..]) => {
            run_data_command_with_source(source, &parts)?;
            return Ok(1);
        }
        _ => {}
    }

    // Legacy handlers take world coordinates. Resolve their position arguments
    // here so local coordinates see the branch's rotation and eye anchor.
    let positions: &[(usize, bool)] = match name {
        "setblock" => &[(0, true)],
        "summon" => &[(1, false)],
        "fill" => &[(0, true), (3, true)],
        "clone" => &[(0, true), (3, true), (6, true)],
        "tp" | "teleport" if args.len() >= 4 && ExecuteCoordinate::parse(&args[0]).is_err() => {
            &[(1, false)]
        }
        "tp" | "teleport" => &[(0, false)],
        "data" if parts.get(1) == Some(&"block") => &[(2, true)],
        _ => &[],
    };
    for &(start, block) in positions {
        if let Some(tokens) = args.get_mut(start..start + 3) {
            let position = source.resolve_position(ExecutePosition {
                x: ExecuteCoordinate::parse(&tokens[0])?,
                y: ExecuteCoordinate::parse(&tokens[1])?,
                z: ExecuteCoordinate::parse(&tokens[2])?,
            })?;
            if name == "setblock" {
                check_modification_bounds(source.dimension, execute_block_pos(position))?;
            }
            for (token, value) in tokens.iter_mut().zip(position) {
                *token = if block {
                    value.floor().to_string()
                } else {
                    value.to_string()
                };
            }
        }
    }
    if matches!(name, "tp" | "teleport")
        && args.len() >= 4
        && args[0] == "@s"
    {
        if let Some(ExecuteEntity::Mob(mob)) = &source.entity {
            if let (Ok(tx), Ok(ty), Ok(tz)) = (
                args[1].parse::<f64>(),
                args[2].parse::<f64>(),
                args[3].parse::<f64>(),
            ) {
                if tx.is_finite() && ty.is_finite() && tz.is_finite() {
                    let explicit_rot: Option<(f32, f32)> = if args.len() == 4 {
                        None
                    } else if args.len() == 6 {
                        let cur = {
                            let p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                            (p.3, p.4)
                        };
                        let parse_ang = |tok: &str, base: f32| -> Option<f32> {
                            if let Some(rest) = tok.strip_prefix('~') {
                                let off = if rest.is_empty() { 0.0 } else { rest.parse::<f32>().ok()? };
                                Some(base + off)
                            } else {
                                tok.parse::<f32>().ok()
                            }
                        };
                        match (parse_ang(&args[4], cur.0), parse_ang(&args[5], cur.1)) {
                            (Some(y), Some(p)) if y.is_finite() && p.is_finite() => {
                                Some((tp_wrap_degrees(y), p.clamp(-90.0, 90.0)))
                            }
                            _ => None,
                        }
                    } else if args.get(4).map(String::as_str) == Some("facing") && args.len() == 8 {
                        if let (Ok(fx), Ok(fy), Ok(fz)) = (
                            ExecuteCoordinate::parse(&args[5]),
                            ExecuteCoordinate::parse(&args[6]),
                            ExecuteCoordinate::parse(&args[7]),
                        ) {
                            source
                                .resolve_position(ExecutePosition { x: fx, y: fy, z: fz })
                                .ok()
                                .map(|target| tp_look_angles([tx, ty, tz], target))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if args.len() == 4 || explicit_rot.is_some() {
                        let (yaw, pitch) = {
                            let mut p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                            p.0 = tx;
                            p.1 = ty;
                            p.2 = tz;
                            if let Some((ny, np)) = explicit_rot {
                                p.3 = ny;
                                p.4 = np;
                            }
                            (p.3, p.4)
                        };
                        let mut tp_pkt = Vec::new();
                        write_varint(&mut tp_pkt, i64::from(mob.eid));
                        tp_pkt.extend_from_slice(&tx.to_be_bytes());
                        tp_pkt.extend_from_slice(&ty.to_be_bytes());
                        tp_pkt.extend_from_slice(&tz.to_be_bytes());
                        tp_pkt.push((yaw * 256.0 / 360.0) as i8 as u8);
                        tp_pkt.push((pitch * 256.0 / 360.0) as i8 as u8);
                        tp_pkt.push(1);
                        broadcast_seen(mob.eid, |_| (0x70, tp_pkt.clone()));
                        return Ok(1);
                    }
                }
            }
        }
    }
    let mut ctx = source.ctx.clone();
    // The outer execute command already passed the permission check. Commands
    // that use only the position can use the legacy console entry point.
    if matches!(name, "setblock" | "fill" | "clone" | "summon" | "say") {
        ctx.me = None;
    }
    struct RestoreExecuteContext(Option<DimId>, Option<u8>);
    impl std::ops::Drop for RestoreExecuteContext {
        fn drop(&mut self) {
            EXEC_DIM.set(self.0);
            EXEC_ANCHOR.set(self.1);
        }
    }
    let anchor_wire = match source.anchor {
        ExecuteAnchor::Feet => TP_ANCHOR_FEET,
        ExecuteAnchor::Eyes => TP_ANCHOR_EYES,
    };
    let _restore = RestoreExecuteContext(
        EXEC_DIM.replace(Some(source.dimension)),
        EXEC_ANCHOR.replace(Some(anchor_wire)),
    );
    let command = if positions.is_empty() {
        format!("/{command}")
    } else {
        format!("/{name} {}", args.join(" "))
    };
    // The dispatcher reports Vanilla's typed `CommandResult`, so `/execute store
    // result|success` records the integer the command produced instead of a
    // value recovered by pattern-matching its chat feedback.
    run_command_outcome_level(&ctx, &command, s, Some(source.permission_level)).into_result()
}

fn execute_run_scoreboard(
    source: &ExecuteSource,
    args: &[&str],
    s: &mut Option<&Client>,
) -> Result<i32, String> {
    let [_, action, target, tail @ ..] = args else {
        return Err("Expected a scoreboard player action and target".into());
    };
    let objective = tail.first().copied().unwrap_or("");
    let holders = source.score_holders(target, objective)?;
    let sources = match args {
        ["players", "operation", _, _, _, other, objective] => {
            source.score_holders(other, objective)?
        }
        _ => vec![String::new()],
    };
    if holders.is_empty() || sources.is_empty() {
        return Err("No score holders found".into());
    }
    let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    let mut result = 0i32;
    let mut replies = Vec::new();
    let mut resolved = args.to_vec();
    for holder in &holders {
        resolved[2] = holder;
        for other in &sources {
            if *action == "operation" && resolved.len() == 7 {
                resolved[5] = other;
            }
            let reply = apply_scoreboard_command(&mut board, &resolved)?;
            let value = match *action {
                "set" | "add" | "remove" | "get" | "operation" => {
                    board.get(holder, objective).unwrap_or(0)
                }
                "list" => board
                    .scores
                    .values()
                    .filter(|scores| scores.contains_key(holder.as_str()))
                    .count() as i32,
                // The board accepted the action (`?` above), so its result is
                // Vanilla's default of one changed entry.
                _ => 1,
            };
            result = result.wrapping_add(value);
            replies.push(reply);
        }
    }
    drop(board);
    if let Some(client) = s {
        let _ = send_packet(
            &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x6c,
            system_chat(&replies.join("; ")),
        );
    }
    Ok(result)
}

fn execute_data_result(
    path: &ExecuteNbtPath,
    data: &ExecTag,
    scale: Option<f64>,
) -> Result<i32, String> {
    let values = path.get(data);
    let [value] = values.as_slice() else {
        return Err("Expected one NBT value".into());
    };
    if let Some(factor) = scale {
        let num = execute_nbt_number(value.as_ref()).ok_or("Expected a numeric NBT value")?;
        return Ok((num * factor).floor() as i32);
    }
    Ok(match value.as_ref() {
        ExecTag::List(_, values) => values.len() as i32,
        ExecTag::Compound(values) => values.len() as i32,
        ExecTag::ByteArray(values) => values.len() as i32,
        ExecTag::IntArray(values) => values.len() as i32,
        ExecTag::LongArray(values) => values.len() as i32,
        ExecTag::String(value) => value.0.len() as i32,
        number => execute_nbt_number(number)
            .ok_or("Unsupported NBT result")?
            .floor() as i32,
    })
}

/// `data/<ns>/predicate/*.json` bodies keyed `ns:path`.
///
/// The registry belongs to the loot-condition owner (`chest_loot`), because
/// `minecraft:reference` resolves a predicate id from the very evaluator that
/// tests it; this accessor is only the datapack loader's handle on it, so both
/// consumers read one map instead of two that can drift.
fn predicates() -> &'static Mutex<HashMap<String, String>> {
    crate::chest_loot::predicate_bodies()
}

/// Vanilla 1.21.1 core `#minecraft:*` entity-type tags used as a fallback when
/// no datapack supplies `tags/entity_type/<name>.json`.
fn builtin_entity_type_tag_members(tag: &str) -> Vec<String> {
    let raw: &[&str] = match tag {
        "minecraft:skeletons" => &[
            "minecraft:skeleton",
            "minecraft:stray",
            "minecraft:wither_skeleton",
            "minecraft:skeleton_horse",
            "minecraft:bogged",
        ],
        "minecraft:zombies" => &[
            "minecraft:zombie_horse",
            "minecraft:zombie",
            "minecraft:zombie_villager",
            "minecraft:zombified_piglin",
            "minecraft:zoglin",
            "minecraft:drowned",
            "minecraft:husk",
        ],
        "minecraft:undead" => &[
            "minecraft:skeleton",
            "minecraft:stray",
            "minecraft:wither_skeleton",
            "minecraft:skeleton_horse",
            "minecraft:bogged",
            "minecraft:zombie_horse",
            "minecraft:zombie",
            "minecraft:zombie_villager",
            "minecraft:zombified_piglin",
            "minecraft:zoglin",
            "minecraft:drowned",
            "minecraft:husk",
            "minecraft:wither",
            "minecraft:phantom",
        ],
        "minecraft:arthropod" => &[
            "minecraft:bee",
            "minecraft:endermite",
            "minecraft:silverfish",
            "minecraft:spider",
            "minecraft:cave_spider",
        ],
        "minecraft:illager" => &[
            "minecraft:evoker",
            "minecraft:illusioner",
            "minecraft:pillager",
            "minecraft:vindicator",
        ],
        "minecraft:raiders" => &[
            "minecraft:evoker",
            "minecraft:pillager",
            "minecraft:ravager",
            "minecraft:vindicator",
            "minecraft:illusioner",
            "minecraft:witch",
        ],
        "minecraft:aquatic" => &[
            "minecraft:turtle",
            "minecraft:axolotl",
            "minecraft:guardian",
            "minecraft:elder_guardian",
            "minecraft:cod",
            "minecraft:pufferfish",
            "minecraft:salmon",
            "minecraft:tropical_fish",
            "minecraft:dolphin",
            "minecraft:squid",
            "minecraft:glow_squid",
            "minecraft:tadpole",
        ],
        "minecraft:arrows" => &["minecraft:arrow", "minecraft:spectral_arrow"],
        "minecraft:boat" => &["minecraft:boat", "minecraft:chest_boat"],
        _ => &[],
    };
    raw.iter().map(|s| (*s).to_owned()).collect()
}

fn block_tag_has(tag: &str, st: u32, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    let members = {
        let map = block_tags().lock().unwrap_or_else(|e| e.into_inner());
        map.get(tag).cloned()
    };
    let Some(members) = members else {
        return breg().is_some_and(|reg| reg.in_tag(st, tag));
    };
    for m in members {
        if let Some(inner) = m.strip_prefix('#') {
            if block_tag_has(inner, st, depth + 1) {
                return true;
            }
        } else if breg().is_some_and(|reg| state_is_block(reg, st, &m))
            || name_to_state(&m).map(|w| w == st).unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// Vanilla `BlockPredicateArgument` / `BlockStateArgument` for one predicate
/// against one state id. `#tag` resolves through the block tag registry (see
/// [`block_tag_has`]); `name[props]` is `BlockState.is(block)` plus the
/// property values `BlockStateParser` validated, both read from the loaded
/// registry so every 1.21.1 block answers instead of the nineteen the old
/// hand-written state ranges covered.
fn block_pred_match(st: u32, pred: &str) -> bool {
    if let Some(tag) = pred.strip_prefix('#') {
        return block_tag_has(&dp_norm_id(tag), st, 0);
    }
    let (name, props) = match pred.split_once('[') {
        Some((n, r)) => (n, r.trim_end_matches(']')),
        None => (pred, ""),
    };
    let name = name.trim();
    let Some(reg) = breg().filter(|reg| state_is_block(reg, st, name)) else {
        // Either no blockstate table or not this block. The only name that still
        // resolves without a registry row is an alias `name_to_state` carries
        // (`growth_lamp`), and vanilla has no property table for such an id.
        return name_to_state(name).map(|w| st == w).unwrap_or(false);
    };
    props
        .split(',')
        .filter(|p| !p.is_empty())
        .all(|p| match p.split_once('=') {
            Some((key, value)) => reg.get_prop(st, key.trim()).as_deref() == Some(value.trim()),
            None => false,
        })
}

#[cfg(test)]
mod execute_dimension_tests {
    #[cfg(megu_vanilla_data)]
    use super::*;

    fn execute_console(command: &str) -> String {
        let source = crate::CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        };
        crate::run_command_ctx(&source, command, &mut None)
    }

    /// Vanilla's `BiomeArgument` is not a three-way dimension test: `#<tag>`
    /// asks `Holder.is(TagKey)` over the whole `worldgen/biome` registry. Every
    /// tag other than the three dimension tags used to answer `false`, so
    /// `execute if biome <pos> #minecraft:is_forest` could never match a forest.
    /// The members now come from the tag bodies the packs and the vanilla-jar
    /// fallback carry (`biome_tag_contains`), including nested `#ref` entries.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn execute_if_biome_resolves_any_worldgen_biome_tag() {
        // The pinned fallback reads `datapacks/` through the process cwd, so the
        // tag lookups are serialized against the fixtures that change it.
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let condition = |biome: &str, filter: &str| {
            crate::execute_biome_condition(Some(biome.to_owned()), filter)
        };
        let yes = |biome: &str, filter: &str| {
            assert_eq!(
                condition(biome, filter),
                Some(1),
                "{biome} matches {filter}"
            );
        };
        let no = |biome: &str, filter: &str| {
            assert_eq!(condition(biome, filter), None, "{biome} misses {filter}");
        };
        // The three dimension tags keep their vanilla member sets.
        yes("minecraft:nether_wastes", "#minecraft:is_nether");
        no("minecraft:plains", "#minecraft:is_nether");
        yes("minecraft:plains", "#minecraft:is_overworld");
        no("minecraft:the_end", "#minecraft:is_overworld");
        // `the_void` is not an overworld biome in 1.21.1's `is_overworld` tag.
        no("minecraft:the_void", "#minecraft:is_overworld");
        yes("minecraft:the_end", "#minecraft:is_end");
        yes("minecraft:end_barrens", "#minecraft:is_end");
        no("minecraft:plains", "#minecraft:is_end");
        // A non-dimension tag is the former blind spot.
        yes("minecraft:dark_forest", "#minecraft:is_forest");
        no("minecraft:plains", "#minecraft:is_forest");
        no("minecraft:desert", "#minecraft:is_ocean");
        yes(
            "minecraft:plains",
            "#minecraft:has_structure/village_plains",
        );
        no(
            "minecraft:desert",
            "#minecraft:has_structure/village_plains",
        );
        // `#minecraft:has_structure/mineshaft` is a list of `#ref` entries:
        // membership follows the nested tag, not the literal member list.
        yes(
            "minecraft:dark_forest",
            "#minecraft:has_structure/mineshaft",
        );
        no("minecraft:badlands", "#minecraft:has_structure/mineshaft");
        // A tag no source registers carries no holders, so `Holder.is` is false.
        no("minecraft:plains", "#minecraft:no_such_biome_tag");
        // An unresolved position still answers "no match", tags included.
        assert_eq!(
            crate::execute_biome_condition(None, "#minecraft:is_overworld"),
            None
        );
    }

    #[test]
    fn execute_if_biome_never_matches_an_unresolved_position() {
        // P2-6: an unresolvable biome used to be substituted with plains, so
        // every such position matched `if biome ... plains`. The condition now
        // answers "no match" instead.
        assert_eq!(crate::execute_biome_condition(None, "minecraft:plains"), None);
        assert_eq!(
            crate::execute_biome_condition(Some("minecraft:the_end".into()), "minecraft:plains"),
            None
        );
        assert_eq!(
            crate::execute_biome_condition(Some("minecraft:plains".into()), "plains"),
            Some(1)
        );
        assert_eq!(
            crate::execute_biome_condition(Some("minecraft:plains".into()), "minecraft:plains"),
            Some(1)
        );
        // The End owns End biomes, so plains can never be its answer.
        if crate::test_support::isolated_world_test() {
            return;
        }
        assert_eq!(
            execute_console("/execute in minecraft:the_end if biome 0 80 0 minecraft:plains"),
            "Test failed"
        );
        assert_eq!(
            execute_console("/execute in minecraft:the_nether if biome 0 80 0 minecraft:plains"),
            "Test failed"
        );
    }

    /// P1-9: `if|unless function` runs the function and tests the value its
    /// `/return` produced, the `ExecuteCommand.IfFunction` contract.
    #[test]
    fn execute_if_function_reads_the_return_value() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let base = {
            let mut live = crate::packs().lock().unwrap_or_else(|e| e.into_inner());
            let base = live.len();
            let mut functions = std::collections::HashMap::new();
            for (id, lines) in [
                ("test:three", vec!["return 3"]),
                ("test:zero", vec!["return 0"]),
                ("test:fail", vec!["return fail"]),
                ("test:noreturn", vec!["say scored"]),
                ("test:nested", vec!["return run function test:three"]),
                ("test:macro", vec!["$return 1"]),
            ] {
                functions.insert(id.to_owned(), lines.into_iter().map(str::to_owned).collect());
            }
            live.push(crate::Datapack {
                name: "execute-if-function".to_owned(),
                functions,
                load: Vec::new(),
                tick: Vec::new(),
            });
            base
        };
        let run = |command: &str| execute_console(command);
        let replies = [
            run("/execute if function test:three"),
            run("/execute unless function test:three"),
            run("/execute if function test:zero"),
            run("/execute unless function test:zero"),
            run("/execute if function test:fail"),
            run("/execute if function test:noreturn"),
            run("/execute if function test:nested"),
            run("/execute if function test:macro"),
            run("/execute if function test:missing"),
        ];
        crate::packs().lock().unwrap_or_else(|e| e.into_inner()).truncate(base);
        assert_eq!(
            replies,
            [
                "Test passed",
                "Test failed",
                "Test failed",
                "Test passed",
                "Test failed",
                "Test failed",
                "Test passed",
                "Test failed",
                "Test failed",
            ]
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn execute_in_nether_and_end_if_block_reads_dimension_state() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        for (dimension, block_x) in [
            ("minecraft:the_nether", 48),
            ("minecraft:the_end", 52),
        ] {
            assert_eq!(
                execute_console(&format!(
                    "/execute in {dimension} run setblock {block_x} 80 40 minecraft:gold_block"
                )),
                "executed 1 command(s)"
            );
            assert_eq!(
                execute_console(&format!(
                    "/execute in {dimension} if block {block_x} 80 40 minecraft:gold_block"
                )),
                "Test passed"
            );
            assert_eq!(
                execute_console(&format!(
                    "/execute in {dimension} if block {block_x} 80 40 minecraft:stone"
                )),
                "Test failed"
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn execute_in_nether_if_loaded_and_data_block_use_dimension_state() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        assert_eq!(
            execute_console(
                "/execute in minecraft:the_nether run setblock 56 80 40 minecraft:oak_sign"
            ),
            "executed 1 command(s)"
        );
        // `if loaded` must see the dimension-scoped edit, not just Overworld state.
        assert_eq!(
            execute_console("/execute in minecraft:the_nether if loaded 56 80 40"),
            "Test passed"
        );
        // Sign text lives in the dimension-keyed sign store; the execute data
        // projection reads it the way the chunk packet writes it.
        let mut lines: SignLines = Default::default();
        lines[0] = "Hello".to_owned();
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .with_sign_mut((DimId::Nether, 56, 80, 40), false, |sign| {
                sign.front_lines = lines;
            });
        assert_eq!(
            execute_console(
                "/execute in minecraft:the_nether if data block 56 80 40 front_text.messages[0]"
            ),
            "Test passed"
        );
        assert_eq!(
            execute_console(
                "/execute in minecraft:the_nether if data block 56 80 40 front_text {color:\"black\"}"
            ),
            "Test passed"
        );
        assert_eq!(
            execute_console(
                "/execute in minecraft:the_nether if data block 56 80 40 front_text.messages[7]"
            ),
            "Test failed"
        );
    }
}

/// P0 lane: `/execute store result|success` reads Vanilla's typed
/// `CommandResult` from the dispatcher (`CommandOutcome`) instead of
/// pattern-matching chat feedback. The tests below pin the three cases the old
/// text mapping could not express: a successful non-zero result, a successful
/// zero result, and a failed command.
#[cfg(test)]
mod execute_store_tests {
    use super::*;

    fn console(command: &str) -> String {
        let source = crate::CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        };
        crate::run_command_ctx(&source, command, &mut None)
    }

    fn stored_score(holder: &str, objective: &str) -> Option<i32> {
        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(holder, objective)
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn execute_store_records_the_typed_command_result() {
        let _world = crate::world_guard();
        assert_eq!(
            console("/scoreboard objectives add typed dummy"),
            "Added objective typed"
        );
        // `/time query` reports the queried value, so `store result` records it.
        assert_eq!(console("/time set 1234"), "Set time to 1234");
        assert_eq!(
            console("/execute store result score holder typed run time query gametime"),
            "Stored 1234 in typed for holder"
        );
        assert_eq!(stored_score("holder", "typed"), Some(1234));
        // `store success` records completion, so the same command stores 1 and
        // a rejected one stores 0 — the two forms stay distinct.
        assert_eq!(
            console("/execute store success score holder typed run time query gametime"),
            "executed 1 command(s)"
        );
        assert_eq!(stored_score("holder", "typed"), Some(1));
        assert_eq!(
            console("/execute store result score holder typed run setblock 0 80 0 stone"),
            "Stored 1 in typed for holder"
        );
        // A rejected command is a failure: the reply carries the error and both
        // store forms record 0.
        assert_eq!(
            console("/execute store result score holder typed run setblock 0 80"),
            "usage: /setblock x y z <block>[states][{nbt}] [destroy|keep|replace]"
        );
        assert_eq!(stored_score("holder", "typed"), Some(0));
        assert_eq!(
            console("/execute store success score holder typed run setblock 0 80"),
            "usage: /setblock x y z <block>[states][{nbt}] [destroy|keep|replace]"
        );
        assert_eq!(stored_score("holder", "typed"), Some(0));
        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_objective("typed");
    }

    #[test]
    fn execute_store_result_sees_the_cleared_item_count() {
        let _world = crate::world_guard();
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = 7161;
        client.name = "typed_target".into();
        let player = Arc::new(client);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(player.clone());
        assert_eq!(
            console("/scoreboard objectives add typed dummy"),
            "Added objective typed"
        );
        assert_eq!(console("/give typed_target stone 5"), "Gave stone x5 to 1 target(s)");
        // `/clear` reports how many items it removed; that count — not a bare
        // success flag — is what `/execute store result` records.
        assert_eq!(
            console("/execute store result score holder typed run clear typed_target stone[]"),
            "Stored 5 in typed for holder"
        );
        assert_eq!(stored_score("holder", "typed"), Some(5));
        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_objective("typed");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 7161);
        drop(receiver);
    }
}

/// A9: `execute on <relation>` resolves the live relation graph — ride seats,
/// lead tethers, pet ownership, tracked targets — and `passengers` forks one
/// source per seat instead of naming a single entity.
#[cfg(test)]
mod execute_on_relation_tests {
    use super::*;

    /// A live mob so `execute_entities` can resolve relation ids by eid.
    fn spawn_test_mob(etype: i64) -> Arc<Mob> {
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (0.0, 80.0, 0.0, 0.0, 0.0),
            20.0,
            None,
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mob.clone());
        mob
    }

    fn forget_test_mob(eid: i32) {
        let _ = remove_live_mob(eid);
    }

    fn mount_test_passenger(vehicle: i32, passenger: i32) {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry
            .register_vehicle(vehicle, VehicleKind::Boat, [0.0, 80.0, 0.0]);
        live.registry.register_rider(passenger, [0.0, 80.0, 0.0]);
        live.registry
            .mount(vehicle, passenger)
            .expect("seat is free");
    }

    fn unmount_test_passenger(passenger: i32) {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry.dismount(passenger);
    }

    fn forget_test_vehicle(vehicle: i32) {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry.kinds.remove(&vehicle);
        live.registry.positions.remove(&vehicle);
        live.registry.passengers.remove(&vehicle);
    }

    fn console_source() -> ExecuteSource {
        let ctx = CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        };
        ExecuteSource::new(&ctx)
    }

    #[test]
    fn execute_on_passengers_forks_one_source_per_seat() {
        let _world = crate::world_guard();
        let boat = spawn_test_mob(10);
        let rider_a = spawn_test_mob(77);
        let rider_b = spawn_test_mob(53);
        mount_test_passenger(boat.eid, rider_a.eid);
        mount_test_passenger(boat.eid, rider_b.eid);
        let mut source = console_source();
        source.set_entity(ExecuteEntity::Mob(boat.clone()));

        assert_eq!(
            source
                .entity
                .as_ref()
                .map(|entity| entity.related(ExecuteRelation::Passengers)),
            Some(vec![rider_a.eid, rider_b.eid]),
            "`passengers` names every seat in order"
        );
        let forks = source
            .clone()
            .modify(&ExecuteModifier::On {
                relation: ExecuteRelation::Passengers,
            })
            .expect("a relation clause is never an error");
        let riders: Vec<i32> = forks
            .iter()
            .filter_map(|fork| fork.entity.as_ref().map(ExecuteEntity::id))
            .collect();
        assert_eq!(riders, vec![rider_a.eid, rider_b.eid]);
        assert_eq!(
            forks[0]
                .entity
                .as_ref()
                .map(|entity| entity.related(ExecuteRelation::Vehicle)),
            Some(vec![boat.eid]),
            "`vehicle` walks the same mount graph back"
        );
        // The clause runs the tail once per forked source.
        let report = run_execute_inner(source, "on passengers run time query gametime", &mut None);
        assert_eq!(report.feedback, "executed 2 command(s)");

        unmount_test_passenger(rider_a.eid);
        unmount_test_passenger(rider_b.eid);
        forget_test_vehicle(boat.eid);
        forget_test_mob(rider_b.eid);
        forget_test_mob(rider_a.eid);
        forget_test_mob(boat.eid);
    }

    #[test]
    fn execute_on_reads_the_live_ride_lead_and_pet_graph() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _world = crate::world_guard();

        let boat = spawn_test_mob(10);
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = 9611;
        client.name = "execute_on_holder".into();
        let player = Arc::new(client);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(player.clone());
        mount_test_passenger(boat.eid, player.eid);
        let boat_entity = ExecuteEntity::Mob(boat.clone());

        // The first seat is the controlling passenger when a player holds it.
        assert_eq!(
            boat_entity.related(ExecuteRelation::Controller),
            vec![player.eid]
        );
        assert_eq!(
            ExecuteEntity::Player(player.clone()).related(ExecuteRelation::Vehicle),
            vec![boat.eid]
        );

        // A lead tied to a live player names that player; a lead hitched to a
        // fence post holds a `leash_knot`, which is not a selector entity.
        entity_tethers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                boat.eid,
                vanilla_lead_tether(boat.eid, TetherAnchor::Entity(player.eid)),
            );
        assert_eq!(
            boat_entity.related(ExecuteRelation::Leasher),
            vec![player.eid]
        );
        entity_tethers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                boat.eid,
                vanilla_lead_tether(
                    boat.eid,
                    TetherAnchor::FenceKnot {
                        dim: DimId::Overworld,
                        pos: (0, 80, 0),
                        knot_eid: 9600,
                    },
                ),
            );
        assert!(boat_entity.related(ExecuteRelation::Leasher).is_empty());

        // `owner` is the tamed pet's owner uuid resolved to the live client.
        let wolf = spawn_test_mob(122);
        if let Some(MobBehaviorState::Wolf(pet)) = live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&wolf.eid)
            .and_then(|state| state.behavior.as_mut())
        {
            assert_eq!(
                pet.try_tame(player.uuid, "minecraft:bone", &mut |_| 0),
                PetTameResult::Tamed
            );
        }
        assert_eq!(
            ExecuteEntity::Mob(wolf.clone()).related(ExecuteRelation::Owner),
            vec![player.eid]
        );

        // `target` reads the warden's tracked target; a mob that is not
        // targeting anything names nobody.
        let warden = spawn_test_mob(116);
        assert!(ExecuteEntity::Mob(warden.clone())
            .related(ExecuteRelation::Target)
            .is_empty());
        if let Some(MobBehaviorState::Warden(behavior)) = live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&warden.eid)
            .and_then(|state| state.behavior.as_mut())
        {
            behavior.target = Some(player.eid);
        }
        assert_eq!(
            ExecuteEntity::Mob(warden.clone()).related(ExecuteRelation::Target),
            vec![player.eid]
        );
        // No store keeps a last attacker yet, so the relation never forks.
        assert!(boat_entity.related(ExecuteRelation::Attacker).is_empty());

        entity_tethers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&boat.eid);
        unmount_test_passenger(player.eid);
        forget_test_vehicle(boat.eid);
        forget_test_mob(warden.eid);
        forget_test_mob(wolf.eid);
        forget_test_mob(boat.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 9611);
        drop(receiver);
    }
}

/// A9: `.mcfunction` calls instantiate their macros from the call's `with`
/// compound, fail whole when they cannot, and are bounded by
/// `maxCommandChainLength` instead of a fixed nesting depth.
#[cfg(test)]
mod execute_function_frame_tests {
    use super::*;

    /// Install a throwaway datapack under a name only this test uses, so it can
    /// be dropped by name without disturbing another test's packs.
    fn install_pack(name: &str, functions: Vec<(String, Vec<String>)>) {
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Datapack {
                name: name.to_owned(),
                functions: functions.into_iter().collect(),
                load: Vec::new(),
                tick: Vec::new(),
            });
    }

    fn drop_pack(name: &str) {
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|pack| pack.name != name);
    }

    fn console() -> CmdCtx {
        CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        }
    }

    #[test]
    fn execute_function_macro_calls_instantiate_or_fail_whole() {
        let _world = crate::world_guard();
        install_pack(
            "a9f-macro",
            vec![("a9f:macro".to_owned(), vec!["$return $(value)".to_owned()])],
        );
        let mut ran: Vec<String> = Vec::new();
        // Called without `with`, the macro cannot be bound: no line runs and the
        // call reports no value, which is Vanilla's failed instantiation.
        let unbound = execute_function_run("a9f:macro", None, &mut |command| {
            ran.push(command.to_owned());
            Ok(1)
        });
        assert_eq!(
            unbound,
            Err("Function a9f:macro could not be instantiated".to_owned())
        );
        assert!(ran.is_empty(), "an uninstantiated call runs no line");
        // With the compound the `$` line is substituted before it runs.
        let args = BTreeMap::from([("value".to_owned(), "4".to_owned())]);
        let instantiated = execute_function_run("a9f:macro", Some(&args), &mut |command| {
            ran.push(command.to_owned());
            Ok(1)
        });
        assert_eq!(instantiated, Ok((Some(4), 0)));
        drop_pack("a9f-macro");
    }

    #[test]
    fn execute_function_frames_are_not_capped_at_a_fixed_depth() {
        let _world = crate::world_guard();
        // 24 `return run function` hops: the removed depth-16 truncation would
        // have ended the chain without the value.
        let mut functions = Vec::new();
        for level in 0..24 {
            let line = if level == 23 {
                "return 7".to_owned()
            } else {
                format!("return run function a9f:depth{}", level + 1)
            };
            functions.push((format!("a9f:depth{level}"), vec![line]));
        }
        install_pack("a9f-depth", functions);
        let mut ran: Vec<String> = Vec::new();
        let result = execute_function_run("a9f:depth0", None, &mut |command| {
            ran.push(command.to_owned());
            Ok(1)
        });
        let reply = run_command_ctx(&console(), "/execute if function a9f:depth0", &mut None);
        drop_pack("a9f-depth");
        assert_eq!(result, Ok((Some(7), 0)));
        assert!(ran.is_empty());
        assert_eq!(reply, "Test passed", "a deep chain still reports its value");
    }

    #[test]
    fn execute_function_recursion_stops_at_max_command_chain_length() {
        let _world = crate::world_guard();
        install_pack(
            "a9f-loop",
            vec![(
                "a9f:loop".to_owned(),
                vec!["return run function a9f:loop".to_owned()],
            )],
        );
        let previous = command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandChainLength", 32);
        let mut ran = 0usize;
        let result = execute_function_run("a9f:loop", None, &mut |_| {
            ran += 1;
            Ok(1)
        });
        match previous {
            Some(value) => {
                command_gamerules()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert("maxCommandChainLength", value);
            }
            None => {
                command_gamerules()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove("maxCommandChainLength");
            }
        }
        drop_pack("a9f-loop");
        // The chain budget, not a nesting cap, ends the recursion cleanly.
        assert_eq!(result, Ok((None, 0)));
        assert_eq!(ran, 0);
    }

    #[test]
    fn execute_run_function_reports_the_macro_return_value() {
        let _world = crate::world_guard();
        install_pack(
            "a9f-run",
            vec![("a9f:greet".to_owned(), vec!["$return $(value)".to_owned()])],
        );
        assert_eq!(
            run_command_ctx(
                &console(),
                "/scoreboard objectives add a9f dummy",
                &mut None
            ),
            "Added objective a9f"
        );
        // Unbound macro: the call fails instead of running the raw `$` line.
        let failed = run_command_ctx(&console(), "/execute run function a9f:greet", &mut None);
        // Bound: the substituted `/return` value is what `store result` records.
        let stored = run_command_ctx(
            &console(),
            "/execute store result score holder a9f run function a9f:greet with {value:5}",
            &mut None,
        );
        let score = scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("holder", "a9f");
        scoreboard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_objective("a9f");
        drop_pack("a9f-run");
        assert_eq!(failed, "Function a9f:greet could not be instantiated");
        assert_eq!(stored, "Stored 5 in a9f for holder");
        assert_eq!(score, Some(5));
    }
}

/// `predicate/*.json` has one owner. These tests pin that `commands_execute`
/// projects a source into the loot context and evaluates with
/// `chest_loot::condition_holds`, rather than carrying a second table that can
/// disagree with the loot tables about what a predicate means.
#[cfg(test)]
mod execute_predicate_owner_tests {
    use super::*;

    fn console() -> CmdCtx {
        CmdCtx {
            me: None,
            x: 0.5,
            y: 80.0,
            z: 0.5,
        }
    }

    fn console_source() -> ExecuteSource {
        ExecuteSource::new(&console())
    }

    /// The level facts the same world state produces, assembled here so the
    /// comparison target is `chest_loot` and not the adapter quoting itself.
    fn world_context() -> crate::chest_loot::LootContext {
        crate::chest_loot::LootContext {
            world_time: Some(WORLD_TIME.load(Ordering::Relaxed) as i64),
            raining: Some(RAINING.load(Ordering::Relaxed) > 0),
            thundering: Some(THUNDERING.load(Ordering::Relaxed) > 0),
            ..Default::default()
        }
    }

    fn chest_loot_verdict(body: &str) -> bool {
        let condition = crate::chest_loot::jparse(body.as_bytes()).expect("predicate parses");
        let resolvers = crate::chest_loot::builtin_loot_resolvers();
        let mut rng = crate::generation_math::Lcg::new(7);
        crate::chest_loot::condition_holds(&condition, &world_context(), &mut rng, &resolvers)
    }

    /// One document, two entry points, one verdict — including the condition
    /// types the retired private table never had.
    #[test]
    fn one_predicate_json_gets_one_verdict_from_both_owners() {
        let _world = crate::world_guard();
        let source = console_source();
        let day_time = WORLD_TIME.load(Ordering::Relaxed) as i64;
        let raining = RAINING.load(Ordering::Relaxed) > 0;
        let thundering = THUNDERING.load(Ordering::Relaxed) > 0;
        let cases: Vec<(String, bool)> = vec![
            (
                r#"{"condition":"minecraft:inverted","term":{"condition":"minecraft:random_chance","chance":0.0}}"#.to_string(),
                true,
            ),
            (
                r#"{"condition":"minecraft:random_chance","chance":0.0}"#.to_string(),
                false,
            ),
            (
                r#"{"condition":"minecraft:any_of","terms":[]}"#.to_string(),
                false,
            ),
            (
                r#"{"condition":"minecraft:all_of","terms":[]}"#.to_string(),
                true,
            ),
            (
                format!(r#"{{"condition":"minecraft:weather_check","raining":{raining}}}"#),
                true,
            ),
            (
                format!(r#"{{"condition":"minecraft:weather_check","thundering":{thundering}}}"#),
                true,
            ),
            (
                format!(
                    r#"{{"condition":"minecraft:time_check","value":{{"min":{day_time},"max":{day_time}}}}}"#
                ),
                true,
            ),
            // Previously absent from *both* evaluators.
            (
                r#"{"condition":"minecraft:enchantment_active_check","active":true}"#.to_string(),
                false,
            ),
            (
                r#"{"condition":"minecraft:value_check","value":3,"range":{"min":3,"max":3}}"#
                    .to_string(),
                true,
            ),
            // Needs a `BLOCK_STATE` param the COMMAND param set does not seed,
            // which is exactly vanilla's answer for `execute if predicate`.
            (
                r#"{"condition":"minecraft:block_state_property","block":"minecraft:stone"}"#
                    .to_string(),
                false,
            ),
        ];
        for (body, expected) in cases {
            let loot = chest_loot_verdict(&body);
            let execute = pred_eval(&body, &source);
            assert_eq!(loot, execute, "the two owners disagree on `{body}`");
            assert_eq!(loot, expected, "verdict for `{body}`");
        }
    }

    /// An unknown condition id is recorded on the one observable channel instead
    /// of the retired silent `_ => false`.
    #[test]
    fn an_unknown_condition_id_is_recorded_not_silently_false() {
        let _world = crate::world_guard();
        let source = console_source();
        assert!(!pred_eval(
            r#"{"condition":"mymod:not_installed"}"#,
            &source
        ));
        assert!(
            crate::chest_loot::unregistered_custom_loot_types()
                .contains(&"mymod:not_installed".to_string()),
            "the unknown type must be observable"
        );
    }

    /// `execute if predicate <id>` resolves `<id>` from the same registry a loot
    /// table's `reference` reads, because there is only one.
    #[test]
    fn execute_if_predicate_resolves_through_the_one_registry() {
        let _world = crate::world_guard();
        predicates()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "a9f:always".to_string(),
                r#"{"condition":"minecraft:inverted","term":{"condition":"minecraft:random_chance","chance":0.0}}"#
                    .to_string(),
            );
        let reply = run_command_ctx(&console(), "/execute if predicate a9f:always", &mut None);
        predicates()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("a9f:always");
        assert_eq!(reply, "Test passed");
    }

    /// A `reference` loop between two predicates fails closed and is recorded, so
    /// a pack bug is visible instead of a silent `false`.
    #[test]
    fn a_predicate_reference_cycle_is_recorded() {
        let _world = crate::world_guard();
        {
            let mut bodies = predicates().lock().unwrap_or_else(|e| e.into_inner());
            bodies.insert(
                "a9f:loop_a".to_string(),
                r#"{"condition":"minecraft:reference","name":"a9f:loop_b"}"#.to_string(),
            );
            bodies.insert(
                "a9f:loop_b".to_string(),
                r#"{"condition":"minecraft:reference","name":"a9f:loop_a"}"#.to_string(),
            );
        }
        let source = console_source();
        let verdict = pred_eval(
            r#"{"condition":"minecraft:reference","name":"a9f:loop_a"}"#,
            &source,
        );
        let cycles = crate::chest_loot::loot_test_support::loot_reference_cycles();
        {
            let mut bodies = predicates().lock().unwrap_or_else(|e| e.into_inner());
            bodies.remove("a9f:loop_a");
            bodies.remove("a9f:loop_b");
        }
        assert!(!verdict);
        assert!(
            cycles
                .iter()
                .any(|id| id == "predicate:a9f:loop_a" || id == "predicate:a9f:loop_b"),
            "the cycle is recorded: {cycles:?}"
        );
    }

    #[test]
    fn execute_source_preserves_permission_level_across_entity_switch() {
        let mut source = console_source();
        assert_eq!(source.permission_level, CONSOLE_SOURCE_LEVEL);
        source.set_entity(ExecuteEntity::Other {
            id: 77_001,
            kind: "armor_stand",
            pos: [0.0, 64.0, 0.0],
            owner: None,
            dimension: DimId::Overworld,
        });
        assert_eq!(source.permission_level, CONSOLE_SOURCE_LEVEL);
        assert!(source.ctx.me.is_none());

        // A level-0 source stays at level 0 even after switching executor.
        source.permission_level = 0;
        source.set_entity(ExecuteEntity::Other {
            id: 77_002,
            kind: "pig",
            pos: [1.0, 64.0, 1.0],
            owner: None,
            dimension: DimId::Overworld,
        });
        assert_eq!(source.permission_level, 0);
    }

    #[test]
    fn execute_on_attacker_resolves_recorded_attacker_and_cleans_up() {
        let victim = ExecuteEntity::Other {
            id: 88_101,
            kind: "zombie",
            pos: [0.0, 64.0, 0.0],
            owner: None,
            dimension: DimId::Overworld,
        };
        execute_clear_last_attacker(88_101);
        assert!(victim.related(ExecuteRelation::Attacker).is_empty());

        execute_note_last_attacker(88_101, 88_202);
        assert_eq!(victim.related(ExecuteRelation::Attacker), vec![88_202]);

        // Self-hurt is ignored.
        execute_note_last_attacker(88_101, 88_101);
        assert_eq!(victim.related(ExecuteRelation::Attacker), vec![88_202]);

        execute_clear_last_attacker(88_101);
        assert!(victim.related(ExecuteRelation::Attacker).is_empty());
    }

    #[test]
    fn execute_anchor_override_defaults_to_feet_and_restores() {
        assert_eq!(cmd_anchor(), TP_ANCHOR_FEET);
        let prev = EXEC_ANCHOR.replace(Some(TP_ANCHOR_EYES));
        assert_eq!(cmd_anchor(), TP_ANCHOR_EYES);
        EXEC_ANCHOR.set(prev);
        assert_eq!(cmd_anchor(), TP_ANCHOR_FEET);
    }

    #[test]
    fn execute_items_supports_wildcard_tag_and_container_ranges() {
        let parsed_block = ExecuteCommand::parse(
            "if items block 0 64 0 container.* * run say hi",
        )
        .expect("wildcard block items parses");
        assert!(matches!(
            parsed_block.clauses.first(),
            Some(ExecuteClause::Condition(ExecuteConditional {
                kind: ExecuteConditionKind::Items { slot, predicate, .. },
                ..
            })) if slot == "container.*" && predicate == "*"
        ));
        assert!(ExecuteCommand::parse(
            "if items entity @a weapon.* #minecraft:swords run say hi"
        )
        .is_ok());
        assert!(ExecuteCommand::parse(
            "if items block 0 64 0 invalid.slot * run say hi"
        )
        .is_err());

        let (any_target, any_tests) = parse_execute_item_predicate("*").expect("any pred");
        let diamond = name_to_item("minecraft:diamond").unwrap_or(1);
        let stack: Stack = (diamond, 5, Vec::new());
        assert!(execute_item_matches_predicate(&stack, &any_target, &any_tests));

        // Block container wildcard match.
        let key = (DimId::Overworld, 710, 64, 710);
        {
            let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let mut map = HashMap::new();
            map.insert(0i16, (diamond, 3, Vec::new()));
            map.insert(4i16, (diamond, 4, Vec::new()));
            store.insert_container_items(key, map);
        }
        let ctx = CmdCtx {
            me: None,
            x: 710.0,
            y: 64.0,
            z: 710.0,
        };
        let source = ExecuteSource::new(&ctx);
        let pos = ExecutePosition {
            x: ExecuteCoordinate::Absolute(710.0),
            y: ExecuteCoordinate::Absolute(64.0),
            z: ExecuteCoordinate::Absolute(710.0),
        };
        let count = execute_items_condition(&source, &ExecuteItemsTarget::Block(pos), "container.*", "*")
            .expect("container.* succeeds");
        assert_eq!(count, Some(7));
        unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }

    #[test]
    fn execute_store_entity_writes_extended_mob_and_other_nbt_and_snapshot_exposes_it() {
        let eid = 98_765;
        let path_noai = ExecuteNbtPath::parse("NoAI").expect("NoAI path");
        let path_silent = ExecuteNbtPath::parse("Silent").expect("Silent path");
        let path_age = ExecuteNbtPath::parse("Age").expect("Age path");
        execute_write_other_entity_data(eid, "minecraft:armor_stand", &path_noai, &ExecTag::Byte(1))
            .expect("write NoAI");
        execute_write_other_entity_data(eid, "minecraft:armor_stand", &path_silent, &ExecTag::Byte(1))
            .expect("write Silent");
        execute_write_other_entity_data(eid, "minecraft:armor_stand", &path_age, &ExecTag::Int(120))
            .expect("write Age");
        // Protected keys still fail closed.
        let path_id = ExecuteNbtPath::parse("id").expect("id path");
        assert!(execute_write_other_entity_data(
            eid,
            "minecraft:armor_stand",
            &path_id,
            &ExecTag::Byte(1),
        )
        .is_err());

        let entity = ExecuteEntity::Other {
            id: eid,
            kind: "minecraft:armor_stand",
            pos: [1.0, 64.0, 2.0],
            owner: None,
            dimension: DimId::Overworld,
        };
        tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(entity.tag_key())
            .or_default()
            .insert("w26_tag".to_owned());

        let snap = execute_entity_data(&entity);
        let (_, pat_noai) = execute_nbt_matcher(r#"{NoAI:1b,Silent:1b,Age:120,OnGround:1b,Tags:["w26_tag"]}"#)
            .expect("snbt parses");
        assert!(
            execute_nbt_matches(&pat_noai, &snap),
            "entity snapshot must expose stored NoAI/Silent/Age, OnGround, and Tags"
        );

        // Cleanup test state.
        execute_entity_extra_nbt()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&entity.tag_key());
    }

    #[test]
    fn execute_predicate_integrates_chest_loot_conditions_with_weather_and_time() {
        let prev_time = WORLD_TIME.swap(6000, Ordering::Relaxed);
        let prev_rain = RAINING.swap(1, Ordering::Relaxed);
        let ctx = CmdCtx {
            me: None,
            x: 0.0,
            y: 64.0,
            z: 0.0,
        };
        let source = ExecuteSource::new(&ctx);
        let body = r#"{
            "condition": "minecraft:all_of",
            "terms": [
                {"condition": "minecraft:weather_check", "raining": true},
                {"condition": "minecraft:time_check", "value": {"min": 1000, "max": 12000}},
                {"condition": "minecraft:inverted", "term": {"condition": "minecraft:random_chance", "chance": 0.0}}
            ]
        }"#;
        assert!(pred_eval(body, &source));
        RAINING.store(0, Ordering::Relaxed);
        assert!(!pred_eval(body, &source));
        WORLD_TIME.store(prev_time, Ordering::Relaxed);
        RAINING.store(prev_rain, Ordering::Relaxed);
    }
}
