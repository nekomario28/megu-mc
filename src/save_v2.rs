/// A saved player position with its look direction *and* the dimension they logged out in. On disk
/// the dimension lives in the footer; the legacy six fields stay in their original wire layout.
type DimPosRot = (DimId, f64, f64, f64, f32, f32);

/// MET4 stores durations in server ticks. MET2 and MET3 stored the same counters as
/// 4TPS server ticks, which span five times the wall time, so a legacy value read
/// directly at 20TPS expires five times early. Dividing by TICK_MS converts the
/// legacy millisecond-equivalent budget, and TICK_MS went 250 to 50, so the factor
/// is exactly the cadence ratio.
fn legacy_ticks(raw: u64, legacy: bool) -> u64 {
    if legacy {
        raw / TICK_MS
    } else {
        raw
    }
}
/// The tick period MET2 and MET3 files were written at. It is a property of the
/// file format, not of the running server, so it is a fixed historical value and
/// must not be derived from TICK_MS.
const LEGACY_TICK_MS: u64 = 250;
/// Counters the legacy format stored as a number of 4TPS server ticks, not as
/// milliseconds: arrow and pearl ttl, primed TNT left, furnace burn_left and
/// progress, and the weather counters. A legacy tick spans 250ms, so it is five
/// 20TPS ticks; dividing would shorten the budget fivefold, which is the very
/// bug the legacy conversion exists to prevent.
fn legacy_tick_count(raw: u64, legacy: bool) -> u64 {
    if legacy {
        raw * (LEGACY_TICK_MS / TICK_MS)
    } else {
        raw
    }
}

static WORLD_SEED: AtomicU64 = AtomicU64::new(0);

/// `level.dat` `hardcore`: vanilla fixes a hardcore world's difficulty at hard,
/// refuses changes to it, and marks the world hardcore wherever it is listed.
/// The flag is world state, so a save that forgets it demotes a vanilla
/// hardcore world the next time its `level.dat` is exported. Nothing reads it
/// for gameplay yet — the Join Game hardcore bit is a separate lane.
static HARDCORE: AtomicBool = AtomicBool::new(false);
/// `level.dat` `allowCommands`: whether the world was created with cheats on.
/// A new Megu world has always exported "cheats on"; this codec only carries
/// the flag through a save, and nothing gates commands on it yet.
static ALLOW_COMMANDS: AtomicBool = AtomicBool::new(true);

static INV_STORE: OnceLock<Mutex<HashMap<String, HashMap<i16, Stack>>>> = OnceLock::new();
fn inv_store() -> &'static Mutex<HashMap<String, HashMap<i16, Stack>>> {
    INV_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}
// name -> (x,y,z,yaw,pitch): vanilla respawns a player where they left
static POS_STORE: Registry<String, DimPosRot> = OnceLock::new();
/// The position record a client leaves behind: its live dimension plus the six legacy
/// fields. Both the logout write and the periodic world save call this, so a test can prove
/// the persisted dimension comes from `Client::dim` rather than a hard-coded Overworld.
fn client_dim_pos(c: &Client) -> DimPosRot {
    let dim = c.dim.lock().unwrap_or_else(|e| e.into_inner());
    let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    (*dim, p.0, p.1, p.2, p.3, p.4)
}
fn pos_store() -> &'static LockedMap<String, DimPosRot> {
    POS_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

// Fixed-width signed values and IEEE floats are always big endian.
macro_rules! save_numbers {
    ($out:expr, $($value:expr),+ $(,)?) => {
        $($out.extend_from_slice(&$value.to_be_bytes());)+
    };
}

/// Which vanilla respawn block a saved target names. The block position lives
/// beside the role, so the role alone is all this carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnBlockRole {
    Bed,
    Anchor,
}

/// What a saved respawn point points at, and how much of vanilla's record it
/// remembers.
///
/// `SpawnTarget::position` is always the *stand* position — the block centre
/// plus one block of headroom — because that is what the live `Client::spawn_pt`
/// tracks and where a respawn teleports to. Vanilla's own playerdata stores the
/// *block* position of the bed head or respawn anchor in `SpawnX`/`SpawnY`/
/// `SpawnZ` instead and resolves the stand position when the player respawns, so
/// `Block` keeps that block position next to the stand position and the Anvil
/// codec writes it verbatim. `Legacy`/`Bed`/`Anchor` are the role-only forms the
/// live `/spawnpoint`, bed and anchor handlers emit: the block position is
/// derived from the stand position when the record is written.
#[derive(Clone, Copy, Debug)]
enum SpawnTargetKind {
    /// A destination with no vanilla block role behind it.
    Legacy,
    /// A bed's stand position, tracked before the block position was.
    Bed,
    /// A respawn anchor's stand position, tracked before the block position was.
    Anchor,
    /// Vanilla's own record: the block position of the bed head or anchor, plus
    /// the role when this codec wrote the file (`None` for a file vanilla or a
    /// mod wrote, which record no role at all).
    Block {
        role: Option<SpawnBlockRole>,
        pos: BlockPos,
    },
}

impl SpawnTargetKind {
    /// The bed/anchor role this kind names, `None` for a plain destination.
    fn role(self) -> Option<SpawnBlockRole> {
        match self {
            Self::Legacy => None,
            Self::Bed => Some(SpawnBlockRole::Bed),
            Self::Anchor => Some(SpawnBlockRole::Anchor),
            Self::Block { role, .. } => role,
        }
    }
}

/// Two kinds are equal when they name the same respawn role, whichever form
/// carries it: `Bed` and `Block { role: Some(Bed), .. }` are the same bed record,
/// one holding the stand position and the other the block position. Readers
/// outside this module ask role questions (`kind == SpawnTargetKind::Bed`) and
/// must not have to know which form a load produced.
impl PartialEq for SpawnTargetKind {
    fn eq(&self, other: &Self) -> bool {
        self.role() == other.role()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SpawnTarget {
    kind: SpawnTargetKind,
    dim: DimId,
    position: (f64, f64, f64),
    angle: f32,
    forced: bool,
}

impl SpawnTarget {
    /// A vanilla `Spawn*` record: the block position it stores, and the stand
    /// position the live server teleports to.
    fn from_block(
        role: Option<SpawnBlockRole>,
        pos: BlockPos,
        dim: DimId,
        angle: f32,
        forced: bool,
    ) -> Self {
        Self {
            kind: SpawnTargetKind::Block { role, pos },
            dim,
            position: (
                f64::from(pos.0) + 0.5,
                f64::from(pos.1) + 1.0,
                f64::from(pos.2) + 0.5,
            ),
            angle,
            forced,
        }
    }

    /// The block position vanilla's `SpawnX`/`SpawnY`/`SpawnZ` hold: the bed head
    /// or anchor block itself, never the stand position the live point tracks. A
    /// vanilla server resolves the stand position from the block on respawn, so
    /// writing the stand position instead lands the player one block off.
    fn block_pos(&self) -> BlockPos {
        match self.kind {
            SpawnTargetKind::Block { pos, .. } => pos,
            // The live bed and anchor handlers record the stand position one
            // block above the block, the same derivation the death-respawn path
            // applies (`floor(x), floor(y) - 1, floor(z)`).
            SpawnTargetKind::Bed | SpawnTargetKind::Anchor => (
                self.position.0.floor() as i32,
                (self.position.1.floor() as i32).saturating_sub(1),
                self.position.2.floor() as i32,
            ),
            // `/spawnpoint` stores the coordinates it was given verbatim; those
            // name the destination block itself, so there is no headroom block
            // to step over.
            SpawnTargetKind::Legacy => (
                self.position.0.floor() as i32,
                self.position.1.floor() as i32,
                self.position.2.floor() as i32,
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PlayerSave {
    position: DimPosRot,
    inventory: HashMap<i16, Stack>,
    ender_chest: HashMap<i16, Stack>,
    held: i16,
    health: f32,
    absorption: f32,
    food: i32,
    saturation: f32,
    exhaustion: f64,
    xp_level: i32,
    xp_progress: f32,
    xp_total: i64,
    gamemode: u8,
    effects: Vec<(i32, i32, i32)>,
    respawn: Option<SpawnTarget>,
}

/// Player fields whose live owners are outside the save module. `PlayerSave`
/// itself is constructed literally by the protocol and Anvil lanes, so these
/// two vanilla records persist through this per-UUID side table instead of a
/// breaking struct-field addition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PlayerExtraSave {
    seen_credits: bool,
    enchantment_seed: Option<i32>,
}

const MAX_SAVED_PLAYER_EXTRAS: usize = 1024;

fn player_extra_saves() -> &'static LockedMap<[u8; 16], PlayerExtraSave> {
    static EXTRAS: Registry<[u8; 16], PlayerExtraSave> = OnceLock::new();
    EXTRAS.get_or_init(Mutex::default)
}

fn mutate_player_extra_save(uuid: [u8; 16], mutate: impl FnOnce(&mut PlayerExtraSave)) {
    let mut extras = player_extra_saves().lock().unwrap_or_else(|e| e.into_inner());
    if !extras.contains_key(&uuid) && extras.len() >= MAX_SAVED_PLAYER_EXTRAS {
        if let Some(stale) = extras.keys().min().copied() {
            extras.remove(&stale);
        }
    }
    mutate(extras.entry(uuid).or_default());
}

fn saved_player_seen_credits(uuid: &[u8; 16]) -> bool {
    player_extra_saves()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(uuid)
        .is_some_and(|extra| extra.seen_credits)
}

fn set_saved_player_seen_credits(uuid: [u8; 16], seen: bool) {
    mutate_player_extra_save(uuid, |extra| extra.seen_credits = seen);
}

fn saved_player_enchantment_seed(uuid: &[u8; 16]) -> Option<i32> {
    player_extra_saves()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(uuid)
        .and_then(|extra| extra.enchantment_seed)
}

fn set_saved_player_enchantment_seed(uuid: [u8; 16], seed: Option<i32>) {
    mutate_player_extra_save(uuid, |extra| extra.enchantment_seed = seed);
}

/// Durable End-dragon fight state. Entity ids are runtime-local, so the dragon
/// identity is its stable UUID and the crystals are persisted as their count;
/// crystal entities themselves still come back from the entity records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct EndDragonFightSave {
    dragon_killed: bool,
    previously_killed: bool,
    dragon_uuid: Option<[u8; 16]>,
    exit_portal_origin: Option<BlockPos>,
    crystals_alive: u8,
}

fn end_dragon_fight_slot() -> &'static Mutex<Option<EndDragonFightSave>> {
    static FIGHT: OnceLock<Mutex<Option<EndDragonFightSave>>> = OnceLock::new();
    FIGHT.get_or_init(Mutex::default)
}

fn end_dragon_fight_save() -> Option<EndDragonFightSave> {
    end_dragon_fight_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn set_end_dragon_fight_save(save: Option<EndDragonFightSave>) {
    *end_dragon_fight_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = save;
}

// WORLD_SPAWN and the default spawn packet carry yaw. Keep pitch with the save.
static WORLD_SPAWN_PITCH: Mutex<f32> = Mutex::new(0.0);

fn saved_players() -> &'static LockedMap<[u8; 16], PlayerSave> {
    static PLAYERS: Registry<[u8; 16], PlayerSave> = OnceLock::new();
    PLAYERS.get_or_init(Mutex::default)
}

fn saved_value<T: Copy>(value: &Mutex<T>) -> T {
    *value.lock().unwrap_or_else(|e| e.into_inner())
}

impl PlayerSave {
    fn capture(client: &Client, position: DimPosRot, inventory: &HashMap<i16, Stack>) -> Self {
        let (xp_total, (xp_level, xp_progress)) = {
            let total = client.xp.lock().unwrap_or_else(|e| e.into_inner());
            let sessions = player_mechanism_sessions().lock().unwrap_or_else(|e| e.into_inner());
            (
                *total,
                sessions.get(&client.eid).map_or((0, 0.0), |s| s.xp_bar),
            )
        };
        let respawn = {
            let dim = client.spawn_dim.lock().unwrap_or_else(|e| e.into_inner());
            saved_value(&client.spawn_pt).map(|(x, y, z, angle)| {
                let live = SpawnTarget {
                    kind: SpawnTargetKind::Legacy,
                    dim: *dim,
                    position: (x, y, z),
                    angle,
                    forced: false,
                };
                // The live client only tracks the destination. When a bed or
                // respawn anchor record was already saved for this exact point,
                // the autosave's recapture keeps that record instead of
                // flattening the kind back to Legacy. A respawn resolves the
                // bed/anchor to an adjacent standing coordinate and writes THAT
                // back over the live point, so the typed record must also
                // survive while the live point stays inside the bed/anchor's
                // stand-resolution neighborhood — otherwise one death loses
                // the anchor the next respawn would have resolved from.
                saved_players()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&client.uuid)
                    .and_then(|save| save.respawn)
                    .filter(|saved| {
                        if saved.dim != live.dim || saved.angle != live.angle {
                            return false;
                        }
                        if saved.position == live.position {
                            return true;
                        }
                        if saved.kind.role().is_none() && !saved.forced {
                            return false;
                        }
                        // Vanilla's bed/anchor stand scan reaches at most two
                        // blocks horizontally from the anchor block; three
                        // covers the scan with room for the center offsets.
                        let dx = (saved.position.0 - live.position.0).abs();
                        let dy = (saved.position.1 - live.position.1).abs();
                        let dz = (saved.position.2 - live.position.2).abs();
                        dx <= 3.0 && dy <= 2.0 && dz <= 3.0
                    })
                    .unwrap_or(live)
            })
        };
        let ender_chest = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ender_container_key(&client.uuid))
            .map(|slots| saved_slots(slots, 0..27))
            .unwrap_or_default();
        let effects = client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|effect| (effect.id, effect.amp, effect.left))
            .collect();
        Self {
            position,
            // Window 0 slots 5–8 are armor, 9–44 inventory, and 45 offhand.
            inventory: saved_slots(inventory, 5..46),
            ender_chest,
            held: saved_value(&client.held),
            health: saved_value(&client.hp),
            absorption: saved_value(&client.absorb),
            food: saved_value(&client.food),
            saturation: saved_value(&client.sat),
            exhaustion: saved_value(&client.walk_acc),
            xp_level,
            xp_progress,
            xp_total,
            gamemode: saved_value(&client.gm),
            effects,
            respawn,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let (dim, x, y, z, yaw, pitch) = self.position;
        out.push(legacy_dim_byte(dim));
        save_numbers!(out, x, y, z, yaw, pitch);
        write_saved_slots(out, &self.inventory);
        write_saved_slots(out, &self.ender_chest);
        save_numbers!(
            out,
            self.held,
            self.health,
            self.absorption,
            self.food,
            self.saturation,
            self.exhaustion,
            self.xp_level,
            self.xp_progress,
            self.xp_total
        );
        out.push(self.gamemode);
        megu_core::varint::write_varlong_i64(self.effects.len() as i64, out);
        for &(id, amp, left) in &self.effects {
            save_numbers!(out, id, amp, left);
        }
        if let Some(point) = self.respawn {
            // The v2 footer keeps its own encoding: the stand position under a
            // role tag. A `Block` target is a vanilla record, so its role maps
            // onto the same tags and its stand position is what the footer has
            // always stored — no format bump, and an older build still reads it.
            out.push(match point.kind {
                SpawnTargetKind::Legacy => 1,
                SpawnTargetKind::Bed => 2,
                SpawnTargetKind::Anchor => 3,
                SpawnTargetKind::Block { role, .. } => match role {
                    Some(SpawnBlockRole::Bed) => 2,
                    Some(SpawnBlockRole::Anchor) => 3,
                    None => 1,
                },
            });
            out.push(legacy_dim_byte(point.dim));
            let (x, y, z) = point.position;
            save_numbers!(out, x, y, z, point.angle);
            out.push(u8::from(point.forced));
        } else {
            out.push(0);
        }
    }

    fn read(input: &mut SaveInput<'_>) -> Result<Self, &'static str> {
        let dim = input.dim()?;
        let (x, y, z) = input.position()?;
        let yaw = input.f32()?;
        let pitch = input.f32()?;
        let inventory = input.slots(5..46)?;
        let ender_chest = input.slots(0..27)?;
        let held = i16::from_be_bytes(input.take()?);
        let health = input.f32()?;
        let absorption = input.f32()?;
        let food = i32::from_be_bytes(input.take()?);
        let saturation = input.f32()?;
        let exhaustion = input.f64()?;
        let xp_level = i32::from_be_bytes(input.take()?);
        let xp_progress = input.f32()?;
        let xp_total = i64::from_be_bytes(input.take()?);
        let gamemode = input.byte()?;
        if !(0..=8).contains(&held) || gamemode > 3 {
            return Err("invalid saved player slot or game mode");
        }
        let count = input.var_count(12)?;
        let mut effects = Vec::new();
        for _ in 0..count {
            effects.push((
                i32::from_be_bytes(input.take()?),
                i32::from_be_bytes(input.take()?),
                i32::from_be_bytes(input.take()?),
            ));
        }
        let respawn = match input.byte()? {
            0 => None,
            tag @ 1..=3 => Some(SpawnTarget {
                kind: [
                    SpawnTargetKind::Legacy,
                    SpawnTargetKind::Bed,
                    SpawnTargetKind::Anchor,
                ][usize::from(tag - 1)],
                dim: input.dim()?,
                position: input.position()?,
                angle: input.f32()?,
                forced: input.flag()?,
            }),
            _ => return Err("invalid saved respawn target"),
        };
        Ok(Self {
            position: (dim, x, y, z, yaw, pitch),
            inventory,
            ender_chest,
            held,
            health,
            absorption,
            food,
            saturation,
            exhaustion,
            xp_level,
            xp_progress,
            xp_total,
            gamemode,
            effects,
            respawn,
        })
    }
}

fn saved_slots(slots: &HashMap<i16, Stack>, range: std::ops::Range<i16>) -> HashMap<i16, Stack> {
    range
        .filter_map(|slot| {
            slots
                .get(&slot)
                .filter(|stack| stack.1 != 0)
                .map(|s| (slot, s.clone()))
        })
        .collect()
}

fn write_saved_slots(out: &mut Vec<u8>, slots: &HashMap<i16, Stack>) {
    let mut entries: Vec<_> = slots.iter().collect();
    entries.sort_unstable_by_key(|(&slot, _)| slot);
    megu_core::varint::write_varlong_i64(entries.len() as i64, out);
    for (&slot, stack) in entries {
        save_numbers!(out, slot);
        write_saved_stack(out, stack);
    }
}

fn write_saved_stack(out: &mut Vec<u8>, (item, count, comps): &Stack) {
    megu_core::varint::write_varlong_i64(*item, out);
    out.push(*count);
    write_saved_components(out, comps);
}

fn write_saved_components(out: &mut Vec<u8>, comps: &Comps) {
    megu_core::varint::write_varlong_i64(comps.len() as i64, out);
    for (ty, data) in comps {
        megu_core::varint::write_varlong_i64(*ty, out);
        megu_core::varint::write_varlong_i64(data.len() as i64, out);
        out.extend_from_slice(data);
    }
}

// Mob records follow the MET4 ordinals. IDs visible to clients are re-issued
// on load, so none of the serialized state may refer to an old runtime ID.
struct MobSave {
    uuid: [u8; 16],
    etype: i64,
    yaw: f32,
    pitch: f32,
    vel: [f64; 3],
    fuse: i32,
    fire_ticks: i32,
    love: i32,
    air: i32,
    state: LiveMobState,
    villager: Option<Villager>,
    sitting_cat: bool,
}

const SAVED_WITCH_POTIONS: [WitchPotion; 8] = [
    WitchPotion::WaterBreathing,
    WitchPotion::FireResistance,
    WitchPotion::Healing,
    WitchPotion::Swiftness,
    WitchPotion::Slowness,
    WitchPotion::Poison,
    WitchPotion::Weakness,
    WitchPotion::Harming,
];

fn write_saved_potion(out: &mut Vec<u8>, potion: WitchPotion) {
    let index = SAVED_WITCH_POTIONS
        .iter()
        .position(|&p| p == potion)
        .unwrap_or(SAVED_WITCH_POTIONS.len());
    out.push(index as u8);
}

fn read_saved_potion(input: &mut SaveInput<'_>) -> Result<WitchPotion, &'static str> {
    SAVED_WITCH_POTIONS
        .get(usize::from(input.byte()?))
        .copied()
        .ok_or("invalid saved mob potion")
}

impl MobSave {
    fn write(out: &mut Vec<u8>, mob: &Mob, yaw: f32, pitch: f32, now: u64) {
        out.extend_from_slice(&mob.uuid);
        megu_core::varint::write_varlong_i64(mob.etype, out);
        let [dx, dy, dz] = saved_value(&mob.vel);
        save_numbers!(
            out,
            yaw,
            pitch,
            dx,
            dy,
            dz,
            saved_value(&mob.fuse),
            saved_value(&mob.fire_ticks),
            saved_value(&mob.love),
            saved_value(&mob.air)
        );
        out.push(u8::from(sitting_cats().lock().unwrap_or_else(|e| e.into_inner()).contains(&mob.eid)));
        Self::write_behavior(out, live_mob_states().lock().unwrap_or_else(|e| e.into_inner()).get(&mob.eid), now);
        let villagers = live_villagers().lock().unwrap_or_else(|e| e.into_inner());
        let villager = villagers.get(&mob.eid);
        out.push(u8::from(villager.is_some()));
        if let Some(villager) = villager {
            write_saved_villager(out, villager);
        }
    }

    fn write_behavior(out: &mut Vec<u8>, state: Option<&LiveMobState>, now: u64) {
        if let Some(state) = state {
            out.push(1);
            out.push(u8::from(state.blaze_charged));
            let effects: Vec<_> = state
                .potions
                .iter()
                .filter(|(_, until)| *until > now)
                .collect();
            megu_core::varint::write_varlong_i64(effects.len() as i64, out);
            for &(potion, until) in effects {
                write_saved_potion(out, potion);
                save_numbers!(out, until - now);
            }
            match &state.behavior {
                Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) => {
                    write_optional_uuid(out, pet.owner);
                    save_numbers!(out, pet.hp);
                    out.extend([u8::from(pet.sitting), pet.collar_color]);
                }
                Some(MobBehaviorState::Slime {
                    behavior,
                    split_roll,
                }) => {
                    out.extend([behavior.size as u8, *split_roll]);
                }
                Some(MobBehaviorState::Piglin(piglin)) => {
                    save_numbers!(out, piglin.conversion.unsafe_ticks);
                }
                Some(MobBehaviorState::Hoglin(hoglin)) => {
                    save_numbers!(out, hoglin.conversion.unsafe_ticks);
                }
                Some(MobBehaviorState::Blaze(blaze)) => {
                    let (phase, ticks, shots) = match blaze.phase {
                        BlazePhase::Idle(ticks) => (0, ticks, 0),
                        BlazePhase::Charging(ticks) => (1, ticks, 0),
                        BlazePhase::Burst { ticks, shots } => (2, ticks, shots),
                        BlazePhase::Cooldown(ticks) => (3, ticks, 0),
                    };
                    out.extend([phase, ticks, shots, blaze.melee_cooldown]);
                }
                Some(MobBehaviorState::Ghast(ghast)) => {
                    save_numbers!(out, ghast.altitude, ghast.attack_tick);
                }
                Some(MobBehaviorState::Shulker(shulker)) => {
                    out.extend([shulker.open_ticks, shulker.shot_ticks]);
                }
                Some(MobBehaviorState::Witch(witch)) => {
                    out.push(u8::from(witch.drinking.is_some()));
                    if let Some((ticks, potion)) = witch.drinking {
                        out.push(ticks);
                        write_saved_potion(out, potion);
                    }
                }
                Some(MobBehaviorState::Wither(wither)) => {
                    save_numbers!(out, wither.hp, wither.spawn_ticks);
                }
                Some(MobBehaviorState::Warden(warden)) => {
                    save_numbers!(out, warden.hp);
                    out.push(warden.sonic_cooldown);
                }
                _ => {}
            }
        } else {
            out.push(0);
        }
    }

    fn read(input: &mut SaveInput<'_>) -> Result<Self, &'static str> {
        let uuid = input.take()?;
        let etype = input.varint()?;
        let yaw = input.f32()?;
        let pitch = input.f32()?;
        let vel = [input.f64()?, input.f64()?, input.f64()?];
        let fuse = i32::from_be_bytes(input.take()?);
        let fire_ticks = i32::from_be_bytes(input.take()?);
        let love = i32::from_be_bytes(input.take()?);
        let air = i32::from_be_bytes(input.take()?);
        let sitting_cat = input.flag()?;
        let mut state = LiveMobState::new(etype);
        if input.flag()? {
            state.blaze_charged = input.flag()?;
            let effects = input.var_count(9)?;
            for _ in 0..effects {
                let potion = read_saved_potion(input)?;
                let remaining = u64::from_be_bytes(input.take()?);
                if !(1..=i32::MAX as u64).contains(&remaining) {
                    return Err("invalid saved mob effect duration");
                }
                state.potions.push((potion, remaining));
            }
            match &mut state.behavior {
                Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) => {
                    pet.owner = input.optional_uuid()?;
                    pet.hp = input.f32()?;
                    pet.sitting = input.flag()?;
                    pet.collar_color = input.byte()?;
                    if pet.collar_color > 15 {
                        return Err("invalid saved pet collar");
                    }
                }
                Some(MobBehaviorState::Slime {
                    behavior,
                    split_roll,
                }) => {
                    behavior.size = match input.byte()? {
                        1 => SlimeSize::Small,
                        2 => SlimeSize::Medium,
                        4 => SlimeSize::Large,
                        _ => return Err("invalid saved slime size"),
                    };
                    *split_roll = input.byte()?;
                }
                Some(MobBehaviorState::Piglin(piglin)) => {
                    piglin.conversion.unsafe_ticks = u16::from_be_bytes(input.take()?);
                }
                Some(MobBehaviorState::Hoglin(hoglin)) => {
                    hoglin.conversion.unsafe_ticks = u16::from_be_bytes(input.take()?);
                }
                Some(MobBehaviorState::Blaze(blaze)) => {
                    let [phase, ticks, shots, cooldown] = input.take()?;
                    blaze.phase = match phase {
                        0 if ticks > 0 => BlazePhase::Idle(ticks),
                        1 if ticks > 0 => BlazePhase::Charging(ticks),
                        2 if ticks > 0 && (1..=3).contains(&shots) => {
                            BlazePhase::Burst { ticks, shots }
                        }
                        3 if ticks > 0 => BlazePhase::Cooldown(ticks),
                        _ => return Err("invalid saved blaze phase"),
                    };
                    blaze.melee_cooldown = cooldown;
                }
                Some(MobBehaviorState::Ghast(ghast)) => {
                    ghast.altitude = input.f64()?;
                    ghast.attack_tick = i8::from_be_bytes(input.take()?);
                    if !(-40..20).contains(&ghast.attack_tick) {
                        return Err("invalid saved ghast attack tick");
                    }
                }
                Some(MobBehaviorState::Shulker(shulker)) => {
                    let [open, shot] = input.take()?;
                    shulker.open_ticks = open;
                    shulker.shot_ticks = shot;
                }
                Some(MobBehaviorState::Witch(witch)) => {
                    if input.flag()? {
                        let ticks = input.byte()?;
                        if !(1..=32).contains(&ticks) {
                            return Err("invalid saved witch drinking time");
                        }
                        witch.drinking = Some((ticks, read_saved_potion(input)?));
                    }
                }
                Some(MobBehaviorState::Wither(wither)) => {
                    wither.hp = input.f32()?;
                    wither.spawn_ticks = u16::from_be_bytes(input.take()?);
                }
                Some(MobBehaviorState::Warden(warden)) => {
                    warden.hp = input.f32()?;
                    warden.sonic_cooldown = input.byte()?;
                }
                _ => {}
            }
        }
        let villager = if input.flag()? {
            Some(read_saved_villager(input)?)
        } else {
            None
        };
        Ok(Self {
            uuid,
            etype,
            yaw,
            pitch,
            vel,
            fuse,
            fire_ticks,
            love,
            air,
            state,
            villager,
            sitting_cat,
        })
    }
}

fn write_optional_uuid(out: &mut Vec<u8>, uuid: Option<[u8; 16]>) {
    out.push(u8::from(uuid.is_some()));
    if let Some(uuid) = uuid {
        out.extend_from_slice(&uuid);
    }
}

const SAVED_PROFESSIONS: [VillagerProfession; 15] = {
    use VillagerProfession::*;
    [
        None,
        Armorer,
        Butcher,
        Cartographer,
        Cleric,
        Farmer,
        Fisherman,
        Fletcher,
        Leatherworker,
        Librarian,
        Mason,
        Nitwit,
        Shepherd,
        Toolsmith,
        Weaponsmith,
    ]
};

fn write_saved_block_pos(out: &mut Vec<u8>, (x, y, z): BlockPos) {
    save_numbers!(out, x, y, z);
}

fn write_saved_villager(out: &mut Vec<u8>, villager: &Villager) {
    out.extend_from_slice(&villager.id);
    let profession = SAVED_PROFESSIONS
        .iter()
        .position(|&p| p == villager.profession)
        .unwrap_or(SAVED_PROFESSIONS.len());
    out.push(profession as u8);
    // The level is derived from XP in the live merchant.
    save_numbers!(out, villager.villager_xp);
    for pos in [villager.home, villager.job_site, villager.meeting_point] {
        out.push(u8::from(pos.is_some()));
        if let Some(pos) = pos {
            write_saved_block_pos(out, pos);
        }
    }
    out.extend([u8::from(villager.sleeping), villager.restocks_today]);
    for tick in [villager.day, villager.last_restock, villager.last_gossip] {
        out.push(u8::from(tick.is_some()));
        if let Some(tick) = tick {
            save_numbers!(out, tick);
        }
    }
    let write_cost = |out: &mut Vec<u8>, cost: &ItemCost| {
        megu_core::varint::write_varlong_i64(cost.item, out);
        save_numbers!(out, cost.count);
        write_saved_components(out, &cost.components);
    };
    megu_core::varint::write_varlong_i64(villager.offers.len() as i64, out);
    for offer in &villager.offers {
        write_cost(out, &offer.cost_a);
        out.push(u8::from(offer.cost_b.is_some()));
        if let Some(cost) = &offer.cost_b {
            write_cost(out, cost);
        }
        write_saved_stack(out, &offer.result);
        save_numbers!(
            out,
            offer.uses,
            offer.max_uses,
            offer.xp_reward,
            offer.price_multiplier,
            offer.demand,
            offer.special_price_diff
        );
    }
    let mut gossip: Vec<_> = villager.gossip.by_player.iter().collect();
    gossip.sort_unstable_by_key(|&(&uuid, _)| uuid);
    megu_core::varint::write_varlong_i64(gossip.len() as i64, out);
    for (uuid, values) in gossip {
        out.extend_from_slice(uuid);
        for value in values {
            save_numbers!(out, value);
        }
    }
}

fn read_saved_villager(input: &mut SaveInput<'_>) -> Result<Villager, &'static str> {
    let id = input.take()?;
    let profession = *SAVED_PROFESSIONS
        .get(usize::from(input.byte()?))
        .ok_or("invalid saved villager profession")?;
    let villager_xp = i32::from_be_bytes(input.take()?);
    let home = input.optional_block_pos()?;
    let job_site = input.optional_block_pos()?;
    let meeting_point = input.optional_block_pos()?;
    let sleeping = input.flag()?;
    let restocks_today = input.byte()?;
    let day = input.optional_tick()?;
    let last_restock = input.optional_tick()?;
    let last_gossip = input.optional_tick()?;
    let read_cost = |input: &mut SaveInput<'_>| {
        let item = input.varint()?;
        let count = i32::from_be_bytes(input.take()?);
        if item <= 0 || count <= 0 {
            return Err("invalid saved villager trade cost");
        }
        Ok(ItemCost {
            item,
            count,
            components: input.components()?,
        })
    };
    let count = input.var_count(34)?;
    let mut offers = Vec::new();
    for _ in 0..count {
        let cost_a = read_cost(input)?;
        let cost_b = if input.flag()? {
            Some(read_cost(input)?)
        } else {
            None
        };
        offers.push(MerchantOffer {
            cost_a,
            cost_b,
            result: input.stack()?,
            uses: i32::from_be_bytes(input.take()?),
            max_uses: i32::from_be_bytes(input.take()?),
            xp_reward: i32::from_be_bytes(input.take()?),
            price_multiplier: input.f32()?,
            demand: i32::from_be_bytes(input.take()?),
            special_price_diff: i32::from_be_bytes(input.take()?),
        });
    }
    let count = input.var_count(16 + 4 * GossipType::ALL.len())?;
    let mut gossip = VillagerGossip::default();
    for _ in 0..count {
        let uuid = input.take()?;
        let mut values = [0; GossipType::ALL.len()];
        for (value, kind) in values.iter_mut().zip(GossipType::ALL) {
            *value = i32::from_be_bytes(input.take()?);
            if !(0..=kind.rules().1).contains(value) {
                return Err("invalid saved gossip value");
            }
        }
        if gossip.by_player.insert(uuid, values).is_some() {
            return Err("duplicate saved gossip player");
        }
    }
    Ok(Villager {
        id,
        profession,
        villager_xp,
        home,
        job_site,
        meeting_point,
        sleeping,
        offers,
        trading_player: None,
        gossip,
        day,
        restocks_today,
        last_restock,
        // `lastRestockCheckDayTime` is not in `Villager.addAdditionalSaveData`
        // (only `LastRestock` and `RestocksToday` are), so it reloads at 0.
        last_restock_check_day: 0,
        last_gossip,
        last_slept: None,
        golem_detected_until: None,
    })
}

fn saved_raids() -> &'static Mutex<Vec<(DimId, Raid)>> {
    static RAIDS: OnceLock<Mutex<Vec<(DimId, Raid)>>> = OnceLock::new();
    RAIDS.get_or_init(Mutex::default)
}

const SAVED_RAID_STATES: [RaidState; 5] = [
    RaidState::Celebrating,
    RaidState::InProgress,
    RaidState::Victory,
    RaidState::Loss,
    RaidState::Stopped,
];

fn write_saved_raid(out: &mut Vec<u8>, dim: DimId, raid: &Raid) {
    out.push(legacy_dim_byte(dim));
    write_saved_block_pos(out, raid.center);
    write_saved_block_pos(out, raid.origin);
    let state = SAVED_RAID_STATES
        .iter()
        .position(|&s| s == raid.state)
        .unwrap_or(SAVED_RAID_STATES.len());
    out.extend([
        state as u8,
        raid.regular_waves,
        raid.total_waves,
        raid.waves_spawned,
        raid.omen_level,
    ]);
    save_numbers!(out, raid.countdown, raid.ticks_elapsed);
    let mut remaining: Vec<_> = raid.remaining.iter().collect();
    remaining.sort_unstable_by_key(|r| (r.wave, r.slot));
    megu_core::varint::write_varlong_i64(remaining.len() as i64, out);
    for raider in remaining {
        out.push(raider.wave);
        megu_core::varint::write_varlong_i64(raider.slot as i64, out);
    }
    megu_core::varint::write_varlong_i64(raid.participants.len() as i64, out);
    for uuid in &raid.participants {
        out.extend_from_slice(uuid);
    }
}

fn read_saved_raid(input: &mut SaveInput<'_>) -> Result<(DimId, Raid), &'static str> {
    let dim = input.dim()?;
    let center = input.block_pos()?;
    let origin = input.block_pos()?;
    let [state, regular_waves, total_waves, waves_spawned, omen_level] = input.take()?;
    let state = *SAVED_RAID_STATES
        .get(usize::from(state))
        .ok_or("invalid saved raid state")?;
    let countdown = u16::from_be_bytes(input.take()?);
    let ticks_elapsed = u32::from_be_bytes(input.take()?);
    if !matches!(regular_waves, 3 | 5 | 7)
        || !(1..=5).contains(&omen_level)
        || total_waves != regular_waves + u8::from(omen_level > 1)
        || waves_spawned > total_waves
        || (countdown == 0 && state != RaidState::Stopped)
        || countdown > RAID_CELEBRATION_TICKS
    {
        return Err("invalid saved raid progress");
    }
    let count = input.var_count(2)?;
    let mut remaining = HashSet::new();
    for _ in 0..count {
        let wave = input.byte()?;
        let slot = usize::try_from(input.varint()?).map_err(|_| "invalid saved raider slot")?;
        if wave == 0 || wave != waves_spawned || state != RaidState::InProgress {
            return Err("invalid saved raider wave");
        }
        // Realized waves can contain bonus raiders and ravager riders in
        // addition to the base table. Bound corrupt input without rejecting
        // valid expanded rosters.
        if slot >= 64 || !remaining.insert(RaidRaiderId { wave, slot }) {
            return Err("invalid or duplicate saved raider");
        }
    }
    let count = input.var_count(16)?;
    let mut participants = std::collections::BTreeSet::new();
    for _ in 0..count {
        if !participants.insert(input.take()?) {
            return Err("duplicate saved raid participant");
        }
    }
    Ok((
        dim,
        Raid {
            center,
            origin,
            state,
            regular_waves,
            total_waves,
            waves_spawned,
            countdown,
            ticks_elapsed,
            remaining,
            roster: HashMap::new(),
            participants,
            omen_level,
        },
    ))
}

// The new extension sits between the legacy BRD1/SPA1 region and GEN1.
// Outer readers still peel the same SED1, MDM1, BRS1 and dimension footers.
const SAVE_STATE_MAGIC: &[u8; 4] = b"SVP1";
const SAVE_ENTITY_RULES_MAGIC: &[u8; 4] = b"SVX1";
const SAVE_ENTITY_RULES_V2_MAGIC: &[u8; 4] = b"SVX2";
const SAVE_STATE_V2_MAGIC: &[u8; 4] = b"SVP2";
const SAVE_STATE_EXTRAS_MAGIC: &[u8; 4] = b"SVX3";

// The live rules have dedicated atomics. All other rules live in the
// command registry; capture the atomics as authoritative when saving.
fn gamerule_value(name: &str, rules: &HashMap<&'static str, i32>) -> i32 {
    let value = gamerule_atomic_value(name).unwrap_or(rules[name]);
    // Boolean rules have a two-value domain regardless of which legacy or
    // test path wrote the backing atomic. Normalize at the persistence
    // boundary so one bad legacy byte cannot poison every later save.
    if COMMAND_GAMERULE_DEFAULTS
        .iter()
        .any(|&(n, is_bool, _)| n == name && is_bool)
    {
        i32::from(value != 0)
    } else {
        value
    }
}

/// The eight rules a pre-SVP1 save could carry: their runtime values lived in
/// the atomics the file format never wrote, so a legacy load keeps the
/// atomics authoritative for them. Every other rule has no legacy carrier —
/// it restores to its default.
const LEGACY_ATOMIC_GAMERULES: &[&str] = &[
    "keepInventory",
    "doDaylightCycle",
    "doWeatherCycle",
    "doMobSpawning",
    "mobGriefing",
    "naturalRegeneration",
    "doMobLoot",
    "maxEntityCramming",
];

fn restore_gamerules(saved: Option<&[i32]>) {
    let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
    rules.clear();
    rules.extend(COMMAND_GAMERULE_DEFAULTS.iter().map(|&(name, _, default)| (name, default)));
    for (index, &(name, _, _)) in COMMAND_GAMERULE_DEFAULTS.iter().enumerate() {
        let value = saved.map_or_else(
            || {
                if LEGACY_ATOMIC_GAMERULES.contains(&name) {
                    gamerule_value(name, &rules)
                } else {
                    rules[name]
                }
            },
            |values| values[index],
        );
        let value = if COMMAND_GAMERULE_DEFAULTS[index].1 {
            i32::from(value != 0)
        } else {
            value
        };
        rules.insert(name, value);
        gamerule_atomic_store(name, value);
    }
}

fn split_save_footer<'a>(
    payload: &'a [u8],
    magic: &[u8; 4],
) -> Result<(&'a [u8], Option<&'a [u8]>), &'static str> {
    if !payload.ends_with(magic) {
        return Ok((payload, None));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated save footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid save footer size")?;
    let start = end.checked_sub(size).ok_or("invalid save footer size")?;
    Ok((&payload[..start], Some(&payload[start..end])))
}

// Optional [granted players][core criterion progress][datapack criterion progress]
// followed by [u64 body length][ADV1]. Names use u16 byte lengths and UTF-8;
// core criteria carry signed big-endian i64 earned-at milliseconds.
const ADVANCEMENTS_MAGIC: &[u8; 4] = b"ADV1";
const ADV_MAX_PLAYERS: usize = 16_384;
const ADV_MAX_IDS: usize = 4_096;
const ADV_MAX_CRITERIA: usize = 256;
const ADV_MAX_NAME_BYTES: usize = 4_096;

struct SavedAdvancements {
    granted: HashMap<String, HashSet<String>>,
    core: AdvancementTracker,
    datapack: Advancements,
}

fn write_advancement_string(out: &mut Vec<u8>, value: &str) {
    assert!(!value.is_empty() && value.len() <= ADV_MAX_NAME_BYTES, "invalid advancement string length");
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn read_advancement_string(input: &mut SaveInput<'_>) -> Result<String, &'static str> {
    let len = u16::from_be_bytes(input.take()?) as usize;
    if len == 0 || len > ADV_MAX_NAME_BYTES {
        return Err("invalid advancement string length");
    }
    std::str::from_utf8(input.bytes(len)?)
        .map(str::to_owned)
        .map_err(|_| "invalid advancement UTF-8")
}

fn advancement_count(input: &mut SaveInput<'_>, max: usize) -> Result<usize, &'static str> {
    let count = input.var_count(1)?;
    if count > max {
        return Err("invalid advancement count");
    }
    Ok(count)
}

fn append_advancements_footer(out: &mut Vec<u8>) {
    let granted = adv_done().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let core = player_advancements().lock().unwrap_or_else(|e| e.into_inner()).progress.clone();
    let datapack = adv_prog().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if granted.values().all(HashSet::is_empty)
        && core.values().all(HashMap::is_empty)
        && datapack.values().all(HashMap::is_empty)
    {
        return;
    }
    let start = out.len();
    assert!(granted.len() <= ADV_MAX_PLAYERS && core.len() <= ADV_MAX_PLAYERS
        && datapack.len() <= ADV_MAX_PLAYERS, "too many advancement players");
    let mut players: Vec<_> = granted.iter().filter(|(_, ids)| !ids.is_empty()).collect();
    players.sort_unstable_by(|a, b| a.0.cmp(b.0));
    megu_core::varint::write_varlong_i64(players.len() as i64, out);
    for (player, ids) in players {
        write_advancement_string(out, player);
        assert!(ids.len() <= ADV_MAX_IDS, "too many granted advancements");
        let mut ids: Vec<_> = ids.iter().collect();
        ids.sort_unstable();
        megu_core::varint::write_varlong_i64(ids.len() as i64, out);
        for id in ids {
            write_advancement_string(out, id);
        }
    }

    let mut players: Vec<_> = core.iter().filter(|(_, rows)| !rows.is_empty()).collect();
    players.sort_unstable_by(|a, b| a.0.cmp(b.0));
    megu_core::varint::write_varlong_i64(players.len() as i64, out);
    for (player, rows) in players {
        write_advancement_string(out, player);
        assert!(rows.len() <= ADV_MAX_IDS, "too many core advancements");
        let mut ids: Vec<_> = rows.iter().collect();
        ids.sort_unstable_by_key(|&(id, _)| id);
        megu_core::varint::write_varlong_i64(ids.len() as i64, out);
        for (id, criteria) in ids {
            write_advancement_string(out, id);
            assert!(criteria.len() <= ADV_MAX_CRITERIA, "too many advancement criteria");
            megu_core::varint::write_varlong_i64(criteria.len() as i64, out);
            for (criterion, timestamp) in criteria {
                write_advancement_string(out, criterion);
                out.extend_from_slice(&timestamp.to_be_bytes());
            }
        }
    }

    let mut players: Vec<_> = datapack.iter().filter(|(_, rows)| !rows.is_empty()).collect();
    players.sort_unstable_by(|a, b| a.0.cmp(b.0));
    megu_core::varint::write_varlong_i64(players.len() as i64, out);
    for (player, rows) in players {
        write_advancement_string(out, player);
        assert!(rows.len() <= ADV_MAX_IDS, "too many datapack advancements");
        let mut ids: Vec<_> = rows.iter().collect();
        ids.sort_unstable_by(|a, b| a.0.cmp(b.0));
        megu_core::varint::write_varlong_i64(ids.len() as i64, out);
        for (id, criteria) in ids {
            write_advancement_string(out, id);
            assert!(criteria.len() <= ADV_MAX_CRITERIA, "too many datapack criteria");
            let mut criteria: Vec<_> = criteria.iter().collect();
            criteria.sort_unstable();
            megu_core::varint::write_varlong_i64(criteria.len() as i64, out);
            for criterion in criteria {
                write_advancement_string(out, criterion);
            }
        }
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(ADVANCEMENTS_MAGIC);
}

fn read_advancements_body(body: &[u8]) -> Result<SavedAdvancements, &'static str> {
    let mut input = SaveInput(body);
    let mut granted = HashMap::new();
    for _ in 0..advancement_count(&mut input, ADV_MAX_PLAYERS)? {
        let player = read_advancement_string(&mut input)?;
        let mut ids = HashSet::new();
        for _ in 0..advancement_count(&mut input, ADV_MAX_IDS)? {
            if !ids.insert(read_advancement_string(&mut input)?) {
                return Err("duplicate granted advancement");
            }
        }
        if ids.is_empty() || granted.insert(player, ids).is_some() {
            return Err("duplicate or empty advancement player");
        }
    }

    let mut core = AdvancementTracker::default();
    for _ in 0..advancement_count(&mut input, ADV_MAX_PLAYERS)? {
        let player = read_advancement_string(&mut input)?;
        if core.progress.contains_key(&player) {
            return Err("duplicate core advancement player");
        }
        let count = advancement_count(&mut input, ADV_MAX_IDS)?;
        if count == 0 {
            return Err("empty core advancement player");
        }
        for _ in 0..count {
            let id = read_advancement_string(&mut input)?;
            if core.progress.get(&player).is_some_and(|rows| rows.contains_key(id.as_str())) {
                return Err("duplicate core advancement");
            }
            let criteria = advancement_count(&mut input, ADV_MAX_CRITERIA)?;
            if criteria == 0 {
                return Err("empty core advancement");
            }
            for _ in 0..criteria {
                let criterion = read_advancement_string(&mut input)?;
                let timestamp = i64::from_be_bytes(input.take()?);
                if !core.grant_criterion(&player, &id, &criterion, timestamp) {
                    return Err("invalid or duplicate core advancement criterion");
                }
            }
        }
    }

    let mut datapack = HashMap::new();
    for _ in 0..advancement_count(&mut input, ADV_MAX_PLAYERS)? {
        let player = read_advancement_string(&mut input)?;
        let mut rows = HashMap::new();
        let count = advancement_count(&mut input, ADV_MAX_IDS)?;
        if count == 0 {
            return Err("empty datapack advancement player");
        }
        for _ in 0..count {
            let id = read_advancement_string(&mut input)?;
            let mut criteria = HashSet::new();
            let count = advancement_count(&mut input, ADV_MAX_CRITERIA)?;
            if count == 0 {
                return Err("empty datapack advancement");
            }
            for _ in 0..count {
                if !criteria.insert(read_advancement_string(&mut input)?) {
                    return Err("duplicate datapack advancement criterion");
                }
            }
            if rows.insert(id, criteria).is_some() {
                return Err("duplicate datapack advancement");
            }
        }
        if datapack.insert(player, rows).is_some() {
            return Err("duplicate datapack advancement player");
        }
    }
    if !input.0.is_empty() {
        return Err("trailing advancement data");
    }
    Ok(SavedAdvancements { granted, core, datapack })
}

fn append_save_state(
    out: &mut Vec<u8>,
    players: &HashMap<[u8; 16], PlayerSave>,
    spawn_pitch: f32,
    mobs: &[Arc<Mob>],
    mob_data: &[u8],
) {
    let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
    let start = out.len();
    save_numbers!(out, spawn_pitch);
    let mut players: Vec<_> = players.iter().collect();
    players.sort_unstable_by_key(|&(&uuid, _)| uuid);
    megu_core::varint::write_varlong_i64(players.len() as i64, out);
    for (uuid, state) in players {
        out.extend_from_slice(uuid);
        state.write(out);
    }
    megu_core::varint::write_varlong_i64(mobs.len() as i64, out);
    out.extend_from_slice(mob_data);
    megu_core::varint::write_varlong_i64(raids.len() as i64, out);
    for (dim, raid) in raids.iter() {
        write_saved_raid(out, *dim, raid);
    }
    // SVX1 is inside SVP1, after the original records. Old SVP1 readers in
    // this version can still load older SVP1 bodies with no SVX1 suffix.
    out.extend_from_slice(SAVE_ENTITY_RULES_V2_MAGIC);
    let rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
    megu_core::varint::write_varlong_i64(COMMAND_GAMERULE_DEFAULTS.len() as i64, out);
    for &(name, _, _) in COMMAND_GAMERULE_DEFAULTS.iter() {
        megu_core::varint::write_varlong_i64(name.len() as i64, out);
        out.extend_from_slice(name.as_bytes());
        save_numbers!(out, gamerule_value(name, &rules));
    }
    drop(rules);
    // EIDs change across loads, so persist custom mob attributes by MET4
    // ordinal and restore them against the newly assigned IDs.
    let attributes = attrs().lock().unwrap_or_else(|e| e.into_inner());
    let mut mob_attrs = Vec::new();
    for (index, mob) in mobs.iter().enumerate() {
        for (selector_key, key) in [
            (false, format!("e:{}", mob.eid)),
            (true, format!("e:m:{}", mob.eid)),
        ] {
            if let Some(values) = attributes.get(&key).filter(|values| !values.is_empty()) {
                mob_attrs.push((index, selector_key, values));
            }
        }
    }
    megu_core::varint::write_varlong_i64(mob_attrs.len() as i64, out);
    for (index, selector_key, values) in mob_attrs {
        megu_core::varint::write_varlong_i64(index as i64, out);
        out.push(u8::from(selector_key));
        let mut entries: Vec<_> = values.iter().collect();
        entries.sort_unstable_by_key(|(name, _)| *name);
        megu_core::varint::write_varlong_i64(entries.len() as i64, out);
        for (name, value) in entries {
            megu_core::varint::write_varlong_i64(name.len() as i64, out);
            out.extend_from_slice(name.as_bytes());
            save_numbers!(out, value);
        }
    }
    megu_core::varint::write_varlong_i64(raids.len() as i64, out);
    for (_, raid) in raids.iter() {
        let mut roster: Vec<_> = raid.roster.iter().collect();
        roster.sort_unstable_by_key(|(id, _)| (id.wave, id.slot));
        megu_core::varint::write_varlong_i64(roster.len() as i64, out);
        for (id, (uuid, captain)) in roster {
            out.push(id.wave);
            megu_core::varint::write_varlong_i64(id.slot as i64, out);
            out.extend_from_slice(uuid);
            out.push(u8::from(*captain));
        }
    }
    let extras = player_extra_saves().lock().unwrap_or_else(|e| e.into_inner());
    let mut extras: Vec<_> = extras
        .iter()
        .filter(|(_, extra)| **extra != PlayerExtraSave::default())
        .collect();
    extras.sort_unstable_by_key(|&(&uuid, _)| uuid);
    let dragon_fight = end_dragon_fight_save();
    if !extras.is_empty() || dragon_fight.is_some() {
        out.extend_from_slice(SAVE_STATE_EXTRAS_MAGIC);
        megu_core::varint::write_varlong_i64(extras.len() as i64, out);
        for (uuid, extra) in extras {
            out.extend_from_slice(uuid);
            out.push(u8::from(extra.seen_credits));
            out.push(u8::from(extra.enchantment_seed.is_some()));
            if let Some(seed) = extra.enchantment_seed {
                save_numbers!(out, seed);
            }
        }
        out.push(u8::from(dragon_fight.is_some()));
        if let Some(fight) = dragon_fight {
            out.push(u8::from(fight.dragon_killed));
            out.push(u8::from(fight.previously_killed));
            write_optional_uuid(out, fight.dragon_uuid);
            out.push(u8::from(fight.exit_portal_origin.is_some()));
            if let Some(origin) = fight.exit_portal_origin {
                write_saved_block_pos(out, origin);
            }
            out.push(fight.crystals_alive);
        }
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(SAVE_STATE_V2_MAGIC);
}

#[derive(Default)]
struct SaveState {
    spawn_pitch: f32,
    players: HashMap<[u8; 16], PlayerSave>,
    mobs: Vec<MobSave>,
    raids: Vec<(DimId, Raid)>,
    gamerules: Option<Vec<i32>>,
    mob_attributes: Vec<(usize, bool, HashMap<String, f64>)>,
    player_extras: HashMap<[u8; 16], PlayerExtraSave>,
    end_dragon_fight: Option<EndDragonFightSave>,
}

impl SaveState {
    fn read(body: &[u8]) -> Result<Self, &'static str> {
        let mut input = SaveInput(body);
        let spawn_pitch = input.f32()?;
        let mut players = HashMap::new();
        for _ in 0..input.var_count(16)? {
            let uuid = input.take()?;
            if players
                .insert(uuid, PlayerSave::read(&mut input)?)
                .is_some()
            {
                return Err("duplicate saved player UUID");
            }
        }
        let mob_count = input.var_count(60)?;
        if mob_count > MOB_CAP {
            return Err("too many saved mobs");
        }
        let mut mobs = Vec::new();
        for _ in 0..mob_count {
            mobs.push(MobSave::read(&mut input)?);
        }
        let mut raids = Vec::new();
        for _ in 0..input.var_count(38)? {
            raids.push(read_saved_raid(&mut input)?);
        }
        let mut gamerules = None;
        let mut mob_attributes = Vec::new();
        if !input.0.is_empty() {
            let ext_magic = input.take::<4>()?;
            let ext_v2 = ext_magic == *SAVE_ENTITY_RULES_V2_MAGIC;
            if ext_magic != *SAVE_ENTITY_RULES_MAGIC && !ext_v2 {
                return Err("unknown save state extension");
            }
            let count = input.var_count(5)?;
            if count != COMMAND_GAMERULE_DEFAULTS.len() {
                return Err("invalid saved gamerule count");
            }
            let mut values = Vec::with_capacity(count);
            for &(name, is_bool, _) in COMMAND_GAMERULE_DEFAULTS.iter() {
                let len = input.var_count(1)?;
                if input.bytes(len)? != name.as_bytes() {
                    return Err("saved gamerule name mismatch");
                }
                let value = i32::from_be_bytes(input.take()?);
                if is_bool && !(0..=1).contains(&value) {
                    return Err("invalid saved boolean gamerule");
                }
                values.push(value);
            }
            gamerules = Some(values);
            let mut used = std::collections::HashSet::new();
            for _ in 0..input.var_count(3)? {
                let index = usize::try_from(input.varint()?).map_err(|_| "invalid saved mob ordinal")?;
                let selector_key = input.flag()?;
                if index >= mobs.len() || !used.insert((index, selector_key)) {
                    return Err("invalid or duplicate saved mob ordinal");
                }
                let mut entries = HashMap::new();
                for _ in 0..input.var_count(9)? {
                    let len = input.var_count(1)?;
                    let key = std::str::from_utf8(input.bytes(len)?)
                        .map_err(|_| "invalid saved mob attribute name")?.to_string();
                    if key.is_empty() || entries.insert(key, input.f64()?).is_some() {
                        return Err("invalid or duplicate saved mob attribute");
                    }
                }
                mob_attributes.push((index, selector_key, entries));
            }
            if ext_v2 {
                // Each raid's roster section is at minimum 1 byte (varint 0 when empty).
                let roster_raid_count = input.var_count(1)?;
                if roster_raid_count != raids.len() {
                    return Err("saved raid roster count mismatch");
                }
                for (_, raid) in &mut raids {
                    let roster_count = input.var_count(19)?;
                    // SVP1 had no UUID association. Permit its active slots to
                    // migrate with an empty roster; all newly spawned waves
                    // are written with the complete realized UUID mapping.
                    if roster_count > 64 || roster_count > raid.remaining.len() {
                        return Err("saved raid roster size mismatch");
                    }
                    for _ in 0..roster_count {
                        let wave = input.byte()?;
                        let slot = usize::try_from(input.varint()?).map_err(|_| "invalid saved raider slot")?;
                        let uuid = input.take()?;
                        let captain = input.flag()?;
                        let id = RaidRaiderId { wave, slot };
                        if slot >= 64 || !raid.remaining.contains(&id)
                            || raid.roster.insert(id, (uuid, captain)).is_some()
                        {
                            return Err("invalid saved raid UUID association");
                        }
                    }
                }
            }
        }
        let mut player_extras = HashMap::new();
        let mut end_dragon_fight = None;
        if !input.0.is_empty() {
            if input.take::<4>()? != *SAVE_STATE_EXTRAS_MAGIC {
                return Err("unknown save state extras");
            }
            let extra_count = input.var_count(18)?;
            if extra_count > MAX_SAVED_PLAYER_EXTRAS {
                return Err("too many saved player extras");
            }
            for _ in 0..extra_count {
                let uuid = input.take()?;
                let seen_credits = input.flag()?;
                let enchantment_seed = if input.flag()? {
                    Some(i32::from_be_bytes(input.take()?))
                } else {
                    None
                };
                if player_extras
                    .insert(uuid, PlayerExtraSave { seen_credits, enchantment_seed })
                    .is_some()
                {
                    return Err("duplicate saved player extras");
                }
            }
            if input.flag()? {
                let dragon_killed = input.flag()?;
                let previously_killed = input.flag()?;
                let dragon_uuid = input.optional_uuid()?;
                let exit_portal_origin = input.optional_block_pos()?;
                // The wire field is already bounded to one byte. Vanilla
                // players can summon more crystals than the natural tower
                // count, so a larger value is live state, not corruption;
                // rejecting it would make the saver refuse its own output.
                let crystals_alive = input.byte()?;
                end_dragon_fight = Some(EndDragonFightSave {
                    dragon_killed,
                    previously_killed,
                    dragon_uuid,
                    exit_portal_origin,
                    crystals_alive,
                });
            }
        }
        if !input.0.is_empty() {
            return Err("trailing bytes in save state");
        }
        Ok(Self {
            spawn_pitch,
            players,
            mobs,
            raids,
            gamerules,
            mob_attributes,
            player_extras,
            end_dragon_fight,
        })
    }
}

fn rebuild_derived_indexes() {
    // Restart continuity: waters/hoppers/crops/plugin-cells are indexes OF
    // block state — a restart must rebuild them from the overlay exactly
    // as set_block would have registered them, or a reboot silently
    // freezes every machine vanilla would keep running.
    let owned = GENERATED_FLUID_OWNER
        .get()
        .map(|owner| owner.lock().unwrap_or_else(|e| e.into_inner()).owned.clone())
        .unwrap_or_default();
    let lamp_on = !plugins().lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    // Scan phase: the Overworld walk runs with no derived index or queue
    // locked, so the rebuild never nests the five stores it feeds.
    let mut waters_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut water_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut lavas_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut lava_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut hoppers_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut hopper_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut crops_new: Vec<((DimId, i32, i32, i32), u8)> = Vec::new();
    let mut cells_new: Vec<((DimId, i32, i32), PluginCell)> = Vec::new();
    {
        // The indexes below hold positions, not `(dimension, position)`, so they describe the
        // Overworld: `rebuild_derived_indexes` walks the Overworld's edits and leaves another
        // dimension's alone until the indexes name a dimension themselves (S3).
        let w = world().read_all();
        for (&(dim, cx, cz), c) in w.iter() {
            if dim != DimId::Overworld {
                continue;
            }
            for (idx, st) in c.iter() {
                let x = cx * 16 + (*idx & 15) as i32;
                let z = cz * 16 + ((*idx >> 4) & 15) as i32;
                let y = (*idx >> 8) as i32 + MIN_Y;
                if (80..=95).contains(st) {
                    waters_new.push((x, y, z));
                    if !owned.contains(&(x, y, z)) {
                        water_sched.push((x, y, z));
                    }
                }
                if (96..=111).contains(st) {
                    lavas_new.push((x, y, z));
                    if !owned.contains(&(x, y, z)) {
                        lava_sched.push((x, y, z));
                    }
                }
                if (9225..=9234).contains(st) {
                    hoppers_new.push((x, y, z));
                    hopper_sched.push((x, y, z));
                }
                if (4278..=4285).contains(st) {
                    crops_new.push(((DimId::Overworld, x, y, z), (*st - 4278) as u8));
                }
                if lamp_on && *st == ST_GROWTH_LAMP {
                    cells_new.push((
                        (DimId::Overworld, cx, cz),
                        PluginCell {
                            pi: 0,
                            x,
                            y,
                            z,
                            key: 0,
                            warm_ok: true,
                        },
                    ));
                }
            }
        }
    }
    // Apply phase: one store locked at a time.
    let water_len = {
        let mut wtr = waters().lock().unwrap_or_else(|e| e.into_inner());
        for pos in waters_new {
            wtr.insert(pos);
        }
        wtr.len()
    };
    {
        let mut queue = water_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in water_sched {
            queue.schedule(pos, 1);
        }
    }
    {
        let mut lavas = lavas().lock().unwrap_or_else(|e| e.into_inner());
        for pos in lavas_new {
            lavas.insert(pos);
        }
    }
    {
        let mut queue = lava_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in lava_sched {
            queue.schedule(pos, 1);
        }
    }
    let hopper_len = {
        let mut hh = hoppers().lock().unwrap_or_else(|e| e.into_inner());
        for pos in hoppers_new {
            hh.insert(pos);
        }
        hh.len()
    };
    {
        let mut queue = hopper_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in hopper_sched {
            queue.schedule(pos, 1);
        }
    }
    let crop_len = {
        let mut cg = crops().lock().unwrap_or_else(|e| e.into_inner());
        for (key, age) in crops_new {
            cg.insert(key, age);
        }
        cg.len()
    };
    let cell_len = {
        let mut cells = plugin_cells().lock().unwrap_or_else(|e| e.into_inner());
        for (key, cell) in cells_new {
            cells.entry(key).or_default().push(cell);
        }
        cells.len()
    };
    eprintln!(
        "[spine] rebuilt indexes: {} water, {} hoppers, {} crops, {} cells",
        water_len, hopper_len, crop_len, cell_len
    );
}

// ---------- persistence (overlay only, no pregen) ----------
const WORLD_FILE: &str = "world_overlay.bin";
const WORLD_SEED_MAGIC: &[u8; 4] = b"SED1";
/// The companion overlay file of a dimension that is not the Overworld, or `WORLD_FILE` itself.
///
/// The legacy name and the legacy bytes stay the Overworld's: a server that only ever edits the
/// Overworld writes exactly the one file it always did, and none of the companions.
fn dim_overlay_name(dim: DimId) -> Option<&'static str> {
    match dim {
        DimId::Overworld => Some(WORLD_FILE),
        DimId::Nether => Some("world_overlay_nether.bin"),
        DimId::End => Some("world_overlay_end.bin"),
        // Custom dimensions keep their chunks inside `WORLD_FILE`'s DXT1 footer —
        // named by canonical dimension key, so adding or reordering datapack
        // dimensions never moves them — not a fixed companion file name.
        _ => None,
    }
}

/// One dimension's overlay file inside `dir`. `dir` is the resolved base from [`world_save_dir`]
/// (or an explicit fixture directory), so every dimension's file — and its `.bak` siblings — is
/// anchored on the same place.
fn dim_overlay_path(dir: &std::path::Path, dim: DimId) -> std::path::PathBuf {
    dir.join(dim_overlay_name(dim).unwrap_or(WORLD_FILE))
}

/// `MEGU_OVERLAY_DIR`: the directory every overlay file of this run is anchored on.
///
/// The default (unset) keeps the legacy anchoring — `WORLD_FILE` is a bare file name, so the
/// process's working directory holds the save, exactly where older builds read it (see
/// [`default_world_save_dir`]; a `cfg(test)` process redirects this one arm off the checkout).
/// Setting it moves the whole file family (overlays, companions, `.bak` rotations, the snapshot
/// manifest and its generations) to one explicit directory without moving the cwd, which vanilla
/// `assets/` and `datapacks/` reads still resolve against. It always wins, in test builds too.
///
/// Inter-process isolation needs this: two processes sharing a cwd rotate the *same*
/// `world_overlay.bin.bak*` siblings, which no in-process guard can serialize.
const OVERLAY_DIR_ENV: &str = "MEGU_OVERLAY_DIR";

/// `MEGU_OVERLAY_DIR` when it names a directory. Naming and whitespace handling follow
/// `MEGU_ANVIL_WORLD_DIR` (`src/anvil_io.rs`), with one difference on purpose: the value is read
/// as an `OsString`, so a directory name that is not valid UTF-8 is still a directory instead of
/// silently reading as unset and sending the save back to the cwd.
///
/// Whitespace-only counts as unset: a shell placeholder must not silently relocate a world.
fn overlay_dir_from_env() -> Option<std::path::PathBuf> {
    let raw = std::env::var_os(OVERLAY_DIR_ENV)?;
    // `to_str` fails only for a non-UTF-8 name, which cannot be trimmed — and must not be
    // mistaken for an unset variable.
    let trimmed = raw.to_str().map(|text| text.trim().to_owned());
    match trimmed.as_deref() {
        Some("") => None,
        Some(text) => Some(std::path::PathBuf::from(text)),
        None => Some(std::path::PathBuf::from(raw)),
    }
}

/// The one place the overlay base directory is decided, given an already-read override.
///
/// Pure on purpose: the anchoring has to be auditable and testable without mutating the process
/// environment, which is global. `None` means "no override configured", not "no directory"; what
/// an unconfigured base is belongs to [`default_world_save_dir`].
fn resolve_world_save_dir(override_dir: Option<std::path::PathBuf>) -> std::path::PathBuf {
    match override_dir {
        Some(dir) => dir,
        None => std::path::Path::new(WORLD_FILE)
            .parent()
            .map_or_else(std::path::PathBuf::new, std::path::Path::to_path_buf),
    }
}

/// The directory the world save lives in: `MEGU_OVERLAY_DIR` when set, otherwise
/// [`default_world_save_dir`].
///
/// Every overlay path in this build resolves through here, so "which directory does this process
/// write its world into" has exactly one answer. An explicit override wins in every build, which
/// is how a fixture (`with_overlay_dir_env`) and an isolated child (`run_isolated_child`) pin one
/// directory without changing the resolved default of anything else.
fn world_save_dir() -> std::path::PathBuf {
    overlay_dir_from_env().unwrap_or_else(default_world_save_dir)
}

/// The unconfigured base: `WORLD_FILE`'s own parent — for the default bare file name that is the
/// process's working directory, the same place the legacy save has always been read from.
///
/// A running server keeps that anchoring on purpose: vanilla `assets/` and `datapacks/` are read
/// cwd-relative, so its world belongs in the same directory. A `cfg(test)` build must not, because
/// a test process runs with the *checkout* as its working directory (its arm is
/// `test_overlay_dir_fallback`).
#[cfg(not(test))]
fn default_world_save_dir() -> std::path::PathBuf {
    resolve_world_save_dir(None)
}

/// The default base of a `cfg(test)` process: one scratch directory per process under
/// `std::env::temp_dir()`, created on first use and shared by every test of the process.
///
/// The production default is the checkout the suite was started from, which is wrong here twice
/// over: `cargo test` would leave `world_overlay.bin`, its `.bak` rotations and the snapshot
/// manifest in the repository (invisible to `git status` only because they are gitignored), and two
/// test binaries racing in one checkout rotate each other's save chain — the inter-process
/// collision `MEGU_OVERLAY_DIR` exists to prevent. One directory per process keeps exactly the
/// sharing every in-process fixture already assumed (one world, one save chain, serialized by the
/// world guard) while moving it off the checkout.
///
/// `OnceLock` and not a fresh directory per call: a `save_world` and the later `load_world` that
/// reads it back must agree on the base, and a per-call directory would silently split them.
#[cfg(test)]
fn test_overlay_dir_fallback() -> &'static std::path::Path {
    static FALLBACK: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(|| {
        // A reused pid can inherit a finished run's overlay family; start from an empty base so
        // `pre_existing` in a fixture means "this run wrote it", not "an earlier run did".
        let dir = std::env::temp_dir().join(format!("megu-test-overlay-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clear the stale per-process test overlay dir");
        }
        std::fs::create_dir_all(&dir).expect("create the per-process test overlay dir");
        dir
    })
}

#[cfg(test)]
fn default_world_save_dir() -> std::path::PathBuf {
    test_overlay_dir_fallback().to_path_buf()
}

/// Serialized chunk tables for a set of dimensions, captured from one whole-map
/// read. `bytes` is the complete overlay payload (`count` plus every record);
/// `count` is kept beside it so callers can keep the "empty dimension writes no
/// file" rule without reparsing the varint.
struct WorldChunkTables {
    tables: HashMap<DimId, (usize, Vec<u8>)>,
}

impl WorldChunkTables {
    /// Partition every requested dimension out of one `world().read_all()` pass.
    /// The shard guards are held only while the overlay bytes are encoded; every
    /// other save registry is read after they are released.
    fn capture(dims: &[DimId]) -> Self {
        let w = world().read_all();
        let mut tables: HashMap<DimId, (usize, Vec<u8>)> = HashMap::with_capacity(dims.len());
        for &dim in dims {
            tables.entry(dim).or_insert((0, Vec::new()));
        }
        for (key, c) in w.iter() {
            let Some((count, body)) = tables.get_mut(&key.0) else {
                continue;
            };
            *count += 1;
            let (_, cx, cz) = *key;
            body.extend_from_slice(&cx.to_be_bytes());
            body.extend_from_slice(&cz.to_be_bytes());
            megu_core::varint::write_varlong_i64(c.len() as i64, &mut *body);
            for (&idx, &st) in c.iter() {
                body.extend_from_slice(&idx.to_be_bytes());
                megu_core::varint::write_varlong_i64(st as i64, &mut *body);
            }
        }
        drop(w);
        for (count, body) in tables.values_mut() {
            let mut framed = Vec::with_capacity(body.len() + 8);
            megu_core::varint::write_varlong_i64(*count as i64, &mut framed);
            framed.extend_from_slice(body);
            *body = framed;
        }
        Self { tables }
    }

    /// The serialized table, or the one-byte zero count an empty dimension has
    /// always written. The slice is only borrowed for the immediate append.
    fn bytes(&self, dim: DimId) -> &[u8] {
        self.tables
            .get(&dim)
            .map_or(&[0u8][..], |(_, bytes)| bytes.as_slice())
    }

    fn take(&mut self, dim: DimId) -> Option<megu_core::bounded::DimBound<(usize, Vec<u8>)>> {
        self.tables
            .remove(&dim)
            .map(|value| megu_core::bounded::DimBound::new(megu_core::coords::DimIndex(dim.raw()), value))
    }
}

fn dim_bound_overlay_value(
    bound: Option<megu_core::bounded::DimBound<(usize, Vec<u8>)>>,
    dim: DimId,
) -> (usize, Vec<u8>) {
    match bound {
        None => (0, vec![0u8]),
        Some(bound) => bound
            .into_inner_checked(megu_core::coords::DimIndex(dim.raw()))
            .expect("dimension-bound overlay crossed dimensions"),
    }
}

/// One dimension's overlay, as a save payload: `count`, then per chunk `cx, cz, count` and its
/// `idx, state` pairs. Returns how many chunks the table holds (0 = this dimension has no edits).
///
/// There is deliberately one writer for both the legacy file's leading table and a companion
/// file, and one reader for both, so "the Overworld's table" and "the same format for another
/// dimension" cannot drift into two formats.
#[cfg(all(test, megu_vanilla_data))]
fn save_dim_overlay_into(dim: DimId, f: &mut Vec<u8>) -> usize {
    let mut tables = WorldChunkTables::capture(&[dim]);
    let (count, bytes) = dim_bound_overlay_value(tables.take(dim), dim);
    f.extend_from_slice(&bytes);
    count
}

/// Parse the chunk table into owned edits before applying any of it.
fn read_dim_overlay(
    dim: DimId,
    input: &mut SaveInput<'_>,
) -> Result<HashMap<DimChunkKey, HashMap<u32, u32>>, &'static str> {
    let count = input.var_count(9)?;
    let mut chunks = HashMap::new();
    for _ in 0..count {
        let cx = i32::from_be_bytes(input.take()?);
        let cz = i32::from_be_bytes(input.take()?);
        let count = input.var_count(5)?;
        let mut edits = HashMap::new();
        for _ in 0..count {
            let index = u32::from_be_bytes(input.take()?);
            let state = u32::try_from(input.varint()?).map_err(|_| "invalid overlay state")?;
            edits.insert(index, state);
        }
        chunks.insert((dim, cx, cz), edits);
    }
    Ok(chunks)
}

fn apply_dim_overlay(chunks: HashMap<DimChunkKey, HashMap<u32, u32>>) {
    let mut touched: Vec<DimChunkKey> = Vec::with_capacity(chunks.len());
    {
        let mut world = world().write_all();
        for (key, edits) in chunks {
            world.entry(key).or_default().extend(edits);
            touched.push(key);
        }
    }
    // Drop stale published columns and bump chunk/opacity/LOD versions across
    // every dimension (Overworld, Nether, End, and custom dimensions) after
    // dropping the world write guard.
    for (dim, cx, cz) in touched {
        bump_world_epoch(dim, cx << 4, cz << 4);
    }
}

fn load_dim_overlay_from(dim: DimId, payload: &[u8]) -> Result<(), &'static str> {
    let mut input = SaveInput(payload);
    let chunks = read_dim_overlay(dim, &mut input)?;
    if !input.0.is_empty() {
        return Err("trailing bytes after a dimension's overlay table");
    }
    apply_dim_overlay(chunks);
    Ok(())
}

fn write_comps(f: &mut Vec<u8>, c: &Comps) {
    megu_core::varint::write_varlong_i64(c.len() as i64, f);
    for (ty, d) in c {
        megu_core::varint::write_varlong_i64(*ty, f);
        f.extend_from_slice(&(d.len() as u16).to_be_bytes());
        f.extend_from_slice(d);
    }
}
fn read_comps(b: &[u8], p: &mut usize) -> Comps {
    let n = rv_varint(b, p);
    let mut c = Vec::new();
    for _ in 0..n {
        // The type is a variable-width VarInt, so the 2-byte length field can only
        // be checked after it has been consumed. Checking first and then indexing
        // panicked on a truncated record.
        if *p >= b.len() {
            break;
        }
        let ty = rv_varint(b, p);
        // The VarInt itself may consume all remaining bytes.
        if b.len().saturating_sub(*p) < 2 {
            break;
        }
        let l = u16::from_be_bytes(b[*p..*p + 2].try_into().unwrap_or_default()) as usize;
        *p += 2;
        if b.len().saturating_sub(*p) < l {
            break;
        }
        c.push((ty, b[*p..*p + l].to_vec()));
        *p += l;
    }
    c
}
/// The one wire encoder for a container's slot table. The legacy chest section and the DIM2
/// footer both call this, so a future change to item components cannot make one format drift.
fn write_stack_table(out: &mut Vec<u8>, slots: &HashMap<i16, Stack>) {
    megu_core::varint::write_varlong_i64(slots.len() as i64, out);
    for (&slot, (item, cnt, comps)) in slots.iter() {
        out.extend_from_slice(&slot.to_be_bytes());
        megu_core::varint::write_varlong_i64(*item, out);
        out.push(*cnt);
        write_comps(out, comps);
    }
}
/// The matching decoder. `has_comps` is false for MET2 (the pre-component wire form); the lenient
/// `break` on truncation is the legacy loader's behaviour, and DIM2 adds strictness by requiring
/// that the footer's length-delimited body be consumed exactly.
fn read_stack_table(payload: &[u8], p: &mut usize, has_comps: bool) -> HashMap<i16, Stack> {
    let n = rv_varint(payload, p);
    let mut slots = HashMap::new();
    for _ in 0..n {
        if p.saturating_add(3) > payload.len() {
            break;
        }
        let slot = i16::from_be_bytes(payload[*p..*p + 2].try_into().unwrap_or_default());
        *p += 2;
        let item = rv_varint(payload, p);
        if *p >= payload.len() {
            break;
        }
        let cnt = payload[*p];
        *p += 1;
        let comps = if has_comps {
            read_comps(payload, p)
        } else {
            Vec::new()
        };
        slots.insert(slot, (item, cnt, comps));
    }
    slots
}
/// A byte-for-byte copy of the fields the footer serialises. The caches are deliberately fresh:
/// they are derived state and are rebuilt on load, never persisted.
fn clone_furnace_for_footer(fr: &Furnace) -> Furnace {
    Furnace {
        input: fr.input.clone(),
        fuel: fr.fuel.clone(),
        output: fr.output.clone(),
        burn_left: fr.burn_left,
        lit_duration: fr.lit_duration,
        cook_total: fr.cook_total,
        progress: fr.progress,
        dirty: false,
        // The binary furnace record has no xp field, but the anvil NBT path
        // does (`Xp`); the clone carries it so that writer sees the real total.
        xp: fr.xp,
        recipe_cache: CachedLookup::default(),
        fuel_cache: CachedLookup::default(),
    }
}
/// One Furnace's three stacks and two counters, in the legacy furnace-section layout.
fn write_furnace_state(out: &mut Vec<u8>, fr: &Furnace) {
    megu_core::varint::write_varlong_i64(fr.input.0, out);
    out.push(fr.input.1);
    write_comps(out, &fr.input.2);
    megu_core::varint::write_varlong_i64(fr.fuel.0, out);
    out.push(fr.fuel.1);
    write_comps(out, &fr.fuel.2);
    megu_core::varint::write_varlong_i64(fr.output.0, out);
    out.push(fr.output.1);
    write_comps(out, &fr.output.2);
    out.extend_from_slice(&fr.burn_left.to_be_bytes());
    out.extend_from_slice(&fr.progress.to_be_bytes());
}
fn read_furnace_state(
    payload: &[u8],
    p: &mut usize,
    has_comps: bool,
    legacy_ms_ages: bool,
) -> Option<Furnace> {
    let rd = |p: &mut usize| -> Stack {
        let it = rv_varint(payload, p);
        let c = if *p < payload.len() { payload[*p] } else { 0 };
        *p += 1;
        let comps = if has_comps {
            read_comps(payload, p)
        } else {
            Vec::new()
        };
        (it, c, comps)
    };
    let input = rd(p);
    let fuel = rd(p);
    let output = rd(p);
    if p.saturating_add(8) > payload.len() {
        return None;
    }
    let burn_left = legacy_tick_count(
        i32::from_be_bytes(payload[*p..*p + 4].try_into().unwrap_or_default()) as u64,
        legacy_ms_ages,
    ) as i32;
    *p += 4;
    let progress = legacy_tick_count(
        i32::from_be_bytes(payload[*p..*p + 4].try_into().unwrap_or_default()) as u64,
        legacy_ms_ages,
    ) as i32;
    *p += 4;
    // Vanilla `b(ub,jo$a)` re-derives litDuration from the fuel
    // stack on load instead of persisting it.
    let lit_duration = fuel_ticks(fuel.0);
    Some(Furnace {
        input,
        fuel,
        output,
        burn_left,
        lit_duration,
        cook_total: 0,
        progress,
        dirty: false,
        xp: 0.0,
        recipe_cache: CachedLookup::default(),
        fuel_cache: CachedLookup::default(),
    })
}
fn rv_varint(b: &[u8], p: &mut usize) -> i64 {
    // Canonical varints take the strict core path; anything it rejects falls
    // through to the lenient legacy scan so truncated or non-canonical MET
    // bodies keep their historical truncate-and-continue behavior.
    if *p < b.len() {
        if let Ok((value, len)) = megu_core::varint::read_varlong_i64(&b[*p..]) {
            *p += len;
            return value;
        }
    }
    let mut v = 0i64;
    let mut sh = 0;
    loop {
        if *p >= b.len() {
            break;
        }
        let x = b[*p];
        *p += 1;
        v |= ((x & 0x7f) as i64) << sh;
        if x & 0x80 == 0 {
            break;
        }
        sh += 7;
        if sh > 63 {
            break;
        }
    }
    v
}
struct SaveInput<'a>(&'a [u8]);

impl<'a> SaveInput<'a> {
    fn bytes(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let (value, rest) = self.0.split_at_checked(len).ok_or("truncated save data")?;
        self.0 = rest;
        Ok(value)
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], &'static str> {
        self.bytes(N)?.try_into().map_err(|_| "truncated save data")
    }

    fn byte(&mut self) -> Result<u8, &'static str> {
        Ok(self.take::<1>()?[0])
    }

    fn varint(&mut self) -> Result<i64, &'static str> {
        let (value, len) = megu_core::varint::read_varlong_i64(self.0)
            .map_err(|_| "invalid save VarInt")?;
        self.0 = &self.0[len..];
        Ok(value)
    }

    fn var_count(&mut self, min_entry_size: usize) -> Result<usize, &'static str> {
        let count = usize::try_from(self.varint()?).map_err(|_| "invalid save count")?;
        if count > self.0.len() / min_entry_size {
            return Err("invalid save count");
        }
        Ok(count)
    }
    fn flag(&mut self) -> Result<bool, &'static str> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid save flag"),
        }
    }

    fn dim(&mut self) -> Result<DimId, &'static str> {
        DimId::from_index(usize::from(self.byte()?)).ok_or("invalid save dimension")
    }

    fn f32(&mut self) -> Result<f32, &'static str> {
        let value = f32::from_be_bytes(self.take()?);
        value
            .is_finite()
            .then_some(value)
            .ok_or("non-finite save float")
    }

    fn f64(&mut self) -> Result<f64, &'static str> {
        let value = f64::from_be_bytes(self.take()?);
        value
            .is_finite()
            .then_some(value)
            .ok_or("non-finite save double")
    }

    fn position(&mut self) -> Result<(f64, f64, f64), &'static str> {
        Ok((self.f64()?, self.f64()?, self.f64()?))
    }

    fn slots(&mut self, range: std::ops::Range<i16>) -> Result<HashMap<i16, Stack>, &'static str> {
        let count = self.var_count(5)?;
        if count > range.len() {
            return Err("too many saved slots");
        }
        let mut slots = HashMap::new();
        for _ in 0..count {
            let slot = i16::from_be_bytes(self.take()?);
            if !range.contains(&slot) || slots.insert(slot, self.stack()?).is_some() {
                return Err("invalid or duplicate saved slot");
            }
        }
        Ok(slots)
    }

    fn stack(&mut self) -> Result<Stack, &'static str> {
        let item = self.varint()?;
        let count = self.byte()?;
        if item <= 0 || count == 0 {
            return Err("invalid saved item stack");
        }
        Ok((item, count, self.components()?))
    }

    fn components(&mut self) -> Result<Comps, &'static str> {
        let count = self.var_count(2)?;
        let mut components = Vec::new();
        for _ in 0..count {
            let ty = self.varint()?;
            let length = usize::try_from(self.varint()?).map_err(|_| "invalid component length")?;
            components.push((ty, self.bytes(length)?.to_vec()));
        }
        Ok(components)
    }

    fn optional_uuid(&mut self) -> Result<Option<[u8; 16]>, &'static str> {
        self.flag()?.then(|| self.take()).transpose()
    }

    fn block_pos(&mut self) -> Result<BlockPos, &'static str> {
        Ok((
            i32::from_be_bytes(self.take()?),
            i32::from_be_bytes(self.take()?),
            i32::from_be_bytes(self.take()?),
        ))
    }

    fn optional_block_pos(&mut self) -> Result<Option<BlockPos>, &'static str> {
        self.flag()?.then(|| self.block_pos()).transpose()
    }

    fn optional_tick(&mut self) -> Result<Option<u64>, &'static str> {
        self.flag()?
            .then(|| self.take().map(u64::from_be_bytes))
            .transpose()
    }
}

// Envelope protects new saves from silent partial-load and overwrite after a
// truncated or torn write. Legacy MET2/MET3 files remain readable for migration.
// SHA-1 detects accidental damage; it does not authenticate untrusted files.
const SAVE_MAGIC: &[u8; 4] = b"SPN4";
fn wrap_world_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 32);
    out.extend_from_slice(SAVE_MAGIC);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(&sha1(payload));
    out.extend_from_slice(payload);
    out
}
fn unwrap_world_payload(raw: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    if raw.starts_with(SAVE_MAGIC) {
        if raw.len() < 32 {
            return Err("truncated save header");
        }
        let len = u64::from_be_bytes(raw[4..12].try_into().unwrap_or_default());
        if len != (raw.len() - 32) as u64 {
            return Err("save length mismatch");
        }
        if sha1(&raw[32..]) != raw[12..32] {
            return Err("save checksum mismatch");
        }
        return Ok(raw[32..].to_vec());
    }
    if raw.starts_with(b"SPN") {
        return Err("unsupported or corrupted save format");
    }
    Ok(raw) // existing unwrapped v2.37 format
}
// Separate ownership transitions from file writers. Writers serialize before
// taking their snapshots so an older snapshot cannot overtake a newer one.
static SAVE_LOCK: Mutex<()> = Mutex::new(());
static SAVE_WRITER: Mutex<()> = Mutex::new(());
thread_local! { static SAVE_GUARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) } }
/// Run a world/entity ownership transition under `SAVE_LOCK`, so the signal-thread save cannot
/// observe the block removed but the entity not yet added, or a landing placed but its entity
/// still queued. Re-entrant per thread: `spawn_fall` is reached from `falling_tick`'s placement
/// and from another `spawn_fall`, and only the outermost call locks.
fn save_lock_prof() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MEGU_LOCK_PROF").is_some())
}
#[track_caller]
fn with_save_guard<R>(f: impl FnOnce() -> R) -> R {
    if SAVE_GUARD.with(|g| g.get()) {
        return f();
    }
    let prof = save_lock_prof();
    let __wt = std::time::Instant::now();
    let _save = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if prof {
        let __w = __wt.elapsed();
        if __w > std::time::Duration::from_millis(20) {
            eprintln!("[save-lock] wait {:?} at {}", __w, std::panic::Location::caller());
        }
    }
    let __ht = std::time::Instant::now();
    struct HoldLog(std::time::Instant, &'static std::panic::Location<'static>, bool);
    impl std::ops::Drop for HoldLog {
        fn drop(&mut self) {
            if !self.2 {
                return;
            }
            let h = self.0.elapsed();
            if h > std::time::Duration::from_millis(20) {
                eprintln!("[save-lock] held {:?} at {}", h, self.1);
            }
        }
    }
    let _hl = HoldLog(__ht, std::panic::Location::caller(), prof);
    SAVE_GUARD.with(|g| g.set(true));
    struct Reset;
    impl std::ops::Drop for Reset {
        fn drop(&mut self) {
            SAVE_GUARD.with(|g| g.set(false));
        }
    }
    let _reset = Reset;
    f()
}
fn persistence_boundary<T>(
    message: &'static str,
    run: impl FnOnce() -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).map_err(|_| message)?
}

fn save_world() {
    save_world_guarded_in(&world_save_dir());
}

fn save_world_guarded_in(dir: &std::path::Path) {
    if let Err(error) = save_world_guarded(|snapshot| snapshot.write(dir)) {
        eprintln!("[spine] WORLD SAVE FAILED: {error}");
    }
}

/// Only capture needs the world transition guard. The writer flushes owned
/// bytes without blocking other threads that need the world guard.
fn save_world_guarded(
    write: impl FnOnce(WorldSaveSnapshot) -> Result<(), String>,
) -> Result<(), String> {
    if SAVE_GUARD.with(|guard| guard.get()) {
        return Err("world save called inside an ownership transition".into());
    }
    let trace = std::env::var_os("MEGU_TRACE_SAVE").is_some();
    let started = std::time::Instant::now();
    let _writer = SAVE_WRITER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if trace {
        eprintln!("[save-trace] writer lock {:?}", started.elapsed());
    }
    let snapshot = with_save_guard(|| {
        persistence_boundary("world snapshot panicked", || {
            Ok(WorldSaveSnapshot::capture())
        })
    })?;
    if trace {
        eprintln!("[save-trace] capture {:?}", started.elapsed());
    }
    // The writer runs outside the world guard but inside the same panic
    // boundary: a panic while flushing must fail closed like a capture panic,
    // never escape into the tick loop or shutdown path.
    let result = match persistence_boundary("world save write panicked", || Ok(write(snapshot))) {
        Ok(result) => result,
        Err(message) => Err(message.into()),
    };
    if trace {
        eprintln!("[save-trace] write total {:?}", started.elapsed());
    }
    result
}

// ---------- durable multi-file snapshot generations ----------
//
// The canonical filenames (`world_overlay.bin` and its companions) remain the
// compatibility surface for older tools. A successful save additionally links
// those durable bytes into one immutable generation directory and only then
// publishes the root manifest. A crash can therefore tear the canonical files,
// but never the generation the manifest names: generation files are never
// rewritten in place.
const WORLD_SNAPSHOT_MANIFEST_FILE: &str = "world_snapshot_manifest.bin";
const WORLD_SNAPSHOT_GENERATIONS_DIR: &str = "world_snapshot_generations";
const WORLD_SNAPSHOT_MANIFEST_MAGIC: &[u8; 4] = b"MWS1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapshotMemberRole {
    Overworld,
    Nether,
    End,
    CreateFactory,
}

impl SnapshotMemberRole {
    const ALL: [Self; 4] = [
        Self::Overworld,
        Self::Nether,
        Self::End,
        Self::CreateFactory,
    ];

    fn tag(self) -> u8 {
        match self {
            Self::Overworld => 0,
            Self::Nether => 1,
            Self::End => 2,
            Self::CreateFactory => 3,
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Overworld),
            1 => Some(Self::Nether),
            2 => Some(Self::End),
            3 => Some(Self::CreateFactory),
            _ => None,
        }
    }

    fn canonical_file(self) -> &'static str {
        match self {
            Self::Overworld => WORLD_FILE,
            Self::Nether => dim_overlay_name(DimId::Nether).unwrap_or(WORLD_FILE),
            Self::End => dim_overlay_name(DimId::End).unwrap_or(WORLD_FILE),
            Self::CreateFactory => "create_factory.bin",
        }
    }
}

/// The durable facts about one canonical member payload, captured before the
/// bytes are moved into the writer queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SnapshotMemberSpec {
    role: SnapshotMemberRole,
    present: bool,
    size: u64,
    crc32: u32,
}

impl SnapshotMemberSpec {
    fn new(role: SnapshotMemberRole, payload: Option<&[u8]>) -> Self {
        payload.map_or(Self {
            role,
            present: false,
            size: 0,
            crc32: 0,
        }, |bytes| Self {
            role,
            present: true,
            size: bytes.len() as u64,
            crc32: persist_crc32(bytes),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotMemberRecord {
    role: SnapshotMemberRole,
    present: bool,
    file: String,
    size: u64,
    crc32: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotGeneration {
    generation: u64,
    members: Vec<SnapshotMemberRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorldSnapshotManifest {
    current: SnapshotGeneration,
    previous: Option<SnapshotGeneration>,
}

fn world_snapshot_manifest_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(WORLD_SNAPSHOT_MANIFEST_FILE)
}

fn snapshot_generations_root(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(WORLD_SNAPSHOT_GENERATIONS_DIR)
}

fn snapshot_generation_name(generation: u64) -> String {
    format!("gen-{generation:016x}")
}

fn snapshot_generation_dir(dir: &std::path::Path, generation: u64) -> std::path::PathBuf {
    snapshot_generations_root(dir).join(snapshot_generation_name(generation))
}

/// Where a snapshot manifest this build refuses is preserved. The refused bytes
/// are never overwritten, so an operator can still inspect them.
fn corrupt_world_snapshot_manifest_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(format!("{WORLD_SNAPSHOT_MANIFEST_FILE}.corrupt"))
}

fn snapshot_member_relpath(generation: u64, role: SnapshotMemberRole) -> String {
    format!(
        "{}/{}/{}",
        WORLD_SNAPSHOT_GENERATIONS_DIR,
        snapshot_generation_name(generation),
        role.canonical_file()
    )
}

fn sync_directory(path: &std::path::Path) -> Result<(), String> {
    let dir = if path.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        path
    };
    #[cfg(windows)]
    {
        // Windows cannot open a directory via `File::open` (ERROR_ACCESS_DENIED)
        // and has no unprivileged directory fsync; verify the directory exists.
        return std::fs::metadata(dir)
            .and_then(|meta| {
                if meta.is_dir() {
                    Ok(())
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "not a directory",
                    ))
                }
            })
            .map_err(|error| format!("cannot sync save directory {}: {error}", dir.display()));
    }
    #[cfg(not(windows))]
    std::fs::File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("cannot sync save directory {}: {error}", dir.display()))
}

/// Write one file completely, fsync it, atomically rename it, and fsync the
/// parent directory. Unlike `write_world_file` this keeps no rotating backups;
/// generation members and their manifest are immutable records.
fn write_atomic_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = sibling_path(path, ".tmp");
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|error| format!("cannot create {}: {error}", tmp.display()))?;
        if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot write {}: {error}", tmp.display()));
        }
    }
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot rename {} over {}: {error}", tmp.display(), path.display())
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    sync_directory(parent)
}

fn append_snapshot_member_set(out: &mut Vec<u8>, members: &[SnapshotMemberRecord]) {
    save_numbers!(out, members.len() as u32);
    for member in members {
        out.push(member.role.tag());
        out.push(u8::from(member.present));
        save_numbers!(out, member.file.len() as u16);
        out.extend_from_slice(member.file.as_bytes());
        save_numbers!(out, member.size, member.crc32);
    }
}

fn encode_world_snapshot_manifest(manifest: &WorldSnapshotManifest) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(WORLD_SNAPSHOT_MANIFEST_MAGIC);
    save_numbers!(out, manifest.current.generation);
    append_snapshot_member_set(&mut out, &manifest.current.members);
    save_numbers!(out, manifest.previous.as_ref().map_or(0, |previous| previous.generation));
    if let Some(previous) = &manifest.previous {
        append_snapshot_member_set(&mut out, &previous.members);
    }
    let crc = persist_crc32(&out);
    save_numbers!(out, crc);
    out
}

fn read_snapshot_member_set(
    input: &mut SaveInput<'_>,
    generation: u64,
) -> Result<Vec<SnapshotMemberRecord>, &'static str> {
    let count = usize::try_from(u32::from_be_bytes(input.take()?))
        .map_err(|_| "invalid snapshot member count")?;
    if count != SnapshotMemberRole::ALL.len() {
        return Err("invalid snapshot member count");
    }
    let mut seen_roles = [false; 4];
    let mut members = Vec::with_capacity(count);
    for _ in 0..count {
        let role = SnapshotMemberRole::from_tag(input.byte()?)
            .ok_or("invalid snapshot member role")?;
        if seen_roles[role.tag() as usize] {
            return Err("duplicate snapshot member role");
        }
        seen_roles[role.tag() as usize] = true;
        let present = input.flag()?;
        let file_len = usize::from(u16::from_be_bytes(input.take()?));
        if file_len == 0 || file_len > 256 {
            return Err("invalid snapshot member filename");
        }
        let file = std::str::from_utf8(input.bytes(file_len)?)
            .map_err(|_| "invalid snapshot member filename")?
            .to_owned();
        if file != snapshot_member_relpath(generation, role) {
            return Err("snapshot member filename mismatch");
        }
        let size = u64::from_be_bytes(input.take()?);
        let crc32 = u32::from_be_bytes(input.take()?);
        if !present && (size != 0 || crc32 != 0) {
            return Err("invalid absent snapshot member");
        }
        members.push(SnapshotMemberRecord { role, present, file, size, crc32 });
    }
    if seen_roles.iter().any(|seen| !seen) {
        return Err("incomplete snapshot member set");
    }
    Ok(members)
}

fn decode_world_snapshot_manifest(raw: &[u8]) -> Result<WorldSnapshotManifest, &'static str> {
    if raw.len() < 4 + 8 + 4 + 8 + 4 {
        return Err("truncated world snapshot manifest");
    }
    let (body, crc_bytes) = raw.split_at(raw.len() - 4);
    let crc = u32::from_be_bytes(crc_bytes.try_into().map_err(|_| "truncated manifest checksum")?);
    if persist_crc32(body) != crc {
        return Err("world snapshot manifest checksum mismatch");
    }
    let mut input = SaveInput(body);
    if input.take::<4>()? != *WORLD_SNAPSHOT_MANIFEST_MAGIC {
        return Err("invalid world snapshot manifest magic");
    }
    let generation = u64::from_be_bytes(input.take()?);
    if generation == 0 {
        return Err("invalid world snapshot generation");
    }
    let current = SnapshotGeneration {
        generation,
        members: read_snapshot_member_set(&mut input, generation)?,
    };
    let previous_generation = u64::from_be_bytes(input.take()?);
    let previous = if previous_generation == 0 {
        None
    } else {
        if previous_generation >= generation {
            return Err("invalid previous snapshot generation");
        }
        Some(SnapshotGeneration {
            generation: previous_generation,
            members: read_snapshot_member_set(&mut input, previous_generation)?,
        })
    };
    if !input.0.is_empty() {
        return Err("trailing bytes in world snapshot manifest");
    }
    Ok(WorldSnapshotManifest { current, previous })
}

fn read_world_snapshot_manifest(
    dir: &std::path::Path,
) -> Result<Option<WorldSnapshotManifest>, &'static str> {
    match std::fs::read(world_snapshot_manifest_path(dir)) {
        Ok(raw) => decode_world_snapshot_manifest(&raw).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("failed to read world snapshot manifest"),
    }
}

fn scan_snapshot_generations(dir: &std::path::Path) -> Result<Vec<u64>, String> {
    let root = snapshot_generations_root(dir);
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("cannot read {}: {error}", root.display())),
    };
    let mut generations = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", root.display()))?;
        if !entry.file_type().map_err(|error| error.to_string())?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|name| name.strip_prefix("gen-")) else {
            continue;
        };
        if let Ok(generation) = u64::from_str_radix(name, 16) {
            generations.push(generation);
        }
    }
    generations.sort_unstable();
    generations.dedup();
    Ok(generations)
}

/// Install the already durable canonical member as one immutable generation
/// member. The hard-link arm is metadata-only on normal filesystems; the copy
/// fallback still writes and fsyncs the temporary bytes before the rename.
fn install_snapshot_member(
    source: &std::path::Path,
    generation_dir: &std::path::Path,
    role: SnapshotMemberRole,
) -> Result<(), String> {
    let final_path = generation_dir.join(role.canonical_file());
    let tmp = sibling_path(&final_path, ".tmp");
    if !source.is_file() {
        return Err(format!("snapshot member source {} is missing", source.display()));
    }
    if std::fs::hard_link(source, &tmp).is_err() {
        std::fs::copy(source, &tmp)
            .map_err(|error| format!("cannot copy {} to {}: {error}", source.display(), tmp.display()))?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&tmp)
            .map_err(|error| format!("cannot open {}: {error}", tmp.display()))?;
        file.sync_all()
            .map_err(|error| format!("cannot sync {}: {error}", tmp.display()))?;
    }
    std::fs::rename(&tmp, &final_path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot rename {} over {}: {error}", tmp.display(), final_path.display())
    })?;
    sync_directory(generation_dir)
}

fn publish_world_snapshot(
    dir: &std::path::Path,
    specs: &[SnapshotMemberSpec],
) -> Result<(), String> {
    if specs.len() != SnapshotMemberRole::ALL.len()
        || SnapshotMemberRole::ALL.iter().any(|role| !specs.iter().any(|spec| spec.role == *role))
    {
        return Err("incomplete world snapshot member specification".into());
    }
    if !specs.iter().any(|spec| spec.role == SnapshotMemberRole::Overworld && spec.present) {
        return Err("world snapshot is missing its Overworld member".into());
    }
    // A manifest this build cannot decode must not wedge every later save. The
    // canonical member files are the durable payload and each carries its own
    // checksum, so the index is rebuilt from the generation directories on disk:
    // preserve the refused bytes beside the manifest instead of overwriting them
    // in place, then number the new generation past every generation present.
    let existing = match read_world_snapshot_manifest(dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            let path = world_snapshot_manifest_path(dir);
            let quarantine = corrupt_world_snapshot_manifest_path(dir);
            std::fs::rename(&path, &quarantine).map_err(|rename| {
                format!(
                    "cannot preserve the corrupt world snapshot manifest {} as {}: {rename} \
                     (manifest error: {error})",
                    path.display(),
                    quarantine.display()
                )
            })?;
            eprintln!(
                "[spine] world snapshot manifest {} is unusable ({error}); preserved as {}",
                path.display(),
                quarantine.display()
            );
            None
        }
    };
    let scanned = scan_snapshot_generations(dir)?;
    let generation = existing
        .as_ref()
        .map(|manifest| manifest.current.generation)
        .into_iter()
        .chain(scanned.iter().copied())
        .max()
        .unwrap_or(0)
        + 1;
    let generations_root = snapshot_generations_root(dir);
    std::fs::create_dir_all(&generations_root)
        .map_err(|error| format!("cannot create {}: {error}", generations_root.display()))?;
    sync_directory(dir)?;
    let generation_dir = snapshot_generation_dir(dir, generation);
    std::fs::create_dir(&generation_dir)
        .map_err(|error| format!("cannot create {}: {error}", generation_dir.display()))?;
    sync_directory(&generations_root)?;

    for spec in specs.iter().filter(|spec| spec.present) {
        install_snapshot_member(
            &dir.join(spec.role.canonical_file()),
            &generation_dir,
            spec.role,
        )?;
    }
    let members = specs
        .iter()
        .map(|spec| SnapshotMemberRecord {
            role: spec.role,
            present: spec.present,
            file: snapshot_member_relpath(generation, spec.role),
            size: spec.size,
            crc32: spec.crc32,
        })
        .collect();
    let manifest = WorldSnapshotManifest {
        current: SnapshotGeneration { generation, members },
        previous: existing.map(|manifest| manifest.current),
    };
    write_atomic_file(
        &world_snapshot_manifest_path(dir),
        &encode_world_snapshot_manifest(&manifest),
    )?;

    // Only after the new manifest is durable may older complete generations be
    // pruned. The current generation and the manifest's complete fallback stay.
    let mut keep = HashSet::from([generation]);
    if let Some(previous) = &manifest.previous {
        keep.insert(previous.generation);
    }
    let mut pruned = false;
    for old in scan_snapshot_generations(dir)? {
        if !keep.contains(&old) {
            let path = snapshot_generation_dir(dir, old);
            std::fs::remove_dir_all(&path)
                .map_err(|error| format!("cannot prune {}: {error}", path.display()))?;
            pruned = true;
        }
    }
    if pruned {
        sync_directory(&generations_root)?;
    }
    Ok(())
}

type WorldCompanionSlots = [(DimId, Option<Vec<u8>>); 2];

struct WorldSaveSnapshot {
    overworld: Vec<u8>,
    companions: WorldCompanionSlots,
    /// `create_factory.bin` bytes when the live Create runtime is armed
    /// (`mod-suite`); `None` in every other build — no file is touched then.
    create_factory: Option<Vec<u8>>,
}

impl WorldSaveSnapshot {
    fn capture() -> Self {
        let mut overworld = Vec::new();
        let mut companions: WorldCompanionSlots = [(DimId::Nether, None), (DimId::End, None)];
        save_world_into_impl(&mut overworld, Some(&mut companions));
        Self {
            overworld,
            companions,
            create_factory: live_create_serialize(),
        }
    }

    fn write(self, dir: &std::path::Path) -> Result<(), String> {
        // The whole transaction — canonical files, companions, sidecar and
        // the generation publish — holds the directory's session lock, so a
        // peer process can never interleave a staging path, a `.bak`
        // rotation or a generation install with this save.
        let _session_lock = lock_world_save_dir(dir)?;
        let interval = connection_limits::backup_interval();
        let overworld = wrap_world_payload(&self.overworld);
        let mut specs = vec![SnapshotMemberSpec::new(
            SnapshotMemberRole::Overworld,
            Some(&overworld),
        )];
        write_world_file(
            &dim_overlay_path(dir, DimId::Overworld),
            &overworld,
            interval,
        )?;
        // Attempt both companions even if either one fails. Empty dimensions
        // drop their old overlays so a restart cannot resurrect removed edits.
        let results = self.companions.map(|(dim, payload)| {
            let role = match dim {
                DimId::Nether => SnapshotMemberRole::Nether,
                DimId::End => SnapshotMemberRole::End,
                _ => unreachable!("companion slots are Nether and End"),
            };
            let path = dim_overlay_path(dir, dim);
            match payload {
                Some(payload) => {
                    let framed = wrap_world_payload(&payload);
                    specs.push(SnapshotMemberSpec::new(role, Some(&framed)));
                    write_world_file(&path, &framed, interval)
                }
                None => {
                    specs.push(SnapshotMemberSpec::new(role, None));
                    remove_world_save(&path)
                }
            }
        });
        for result in results {
            result?;
        }
        // The Create kinetic sidecar lands after every dimension overlay so a
        // reader always sees a consistent factory for the newest world.
        if let Some(bytes) = self.create_factory {
            specs.push(SnapshotMemberSpec::new(
                SnapshotMemberRole::CreateFactory,
                Some(&bytes),
            ));
            write_world_file(&dir.join("create_factory.bin"), &bytes, interval)?;
        } else {
            specs.push(SnapshotMemberSpec::new(SnapshotMemberRole::CreateFactory, None));
        }
        publish_world_snapshot(dir, &specs)
    }
}

/// Every sibling `write_world_file` may leave beside an overlay file: the live file, its staged
/// `.tmp`, and the three `.bak` rotation generations.
const WORLD_SAVE_SUFFIXES: &[&str] = &["", ".tmp", ".bak", ".bak.1", ".bak.2"];

/// `path` with `suffix` appended to the file name — the single place the `.tmp`/`.bak` sibling
/// names are built, so a rotation or a staged write can never run against a differently-anchored
/// path than the live file it belongs to.
fn sibling_path(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    if suffix.is_empty() {
        return path.to_path_buf();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// Remove a save and every sibling `write_world_file` may have left beside it.
fn remove_world_save(path: &std::path::Path) -> Result<(), String> {
    for suffix in WORLD_SAVE_SUFFIXES {
        let target = sibling_path(path, suffix);
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot remove {}: {error}", target.display())),
        }
    }
    Ok(())
}

// ---------- cross-process save ownership ----------
//
// Every save transaction — the canonical overlay writes, the companion
// writes/removals, the Create sidecar and the snapshot-generation publish —
// runs under an advisory lock on `<dir>/world_session.lock`. Two servers (or
// a crash/relaunch overlap) sharing one world directory used to interleave
// the fixed `<name>.tmp` staging siblings: `File::create` truncated the
// other writer's in-flight bytes and the loser's rename failed ENOENT — the
// `world_overlay.bin.tmp` race the live E2E exposed. Serialized transactions
// can never share a staging path, a `.bak` rotation or a generation install,
// so each published generation stays one writer's consistent member set.
//
// The lock is per-transaction, not per-process: it releases when the save
// ends, and the OS drops it if the holder dies — a relaunched server never
// waits on a dead peer, and crash recovery is unchanged (an orphaned `.tmp`
// is still reclaimed by the next writer's truncate). The lock file itself is
// inert: created on demand, never parsed, and safe to delete between
// transactions — deleting it mid-save would let a peer lock a fresh inode
// and break the exclusion, so it is never unlinked by the save path.

/// The advisory lock file a save transaction in `dir` holds.
const WORLD_SESSION_LOCK_FILE: &str = "world_session.lock";

fn world_session_lock_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(WORLD_SESSION_LOCK_FILE)
}

/// Exclusively lock `dir`'s session file for one save transaction, creating
/// the directory and the (inert, never-parsed) lock file as needed. Blocks
/// until any peer's transaction finishes; the returned file must outlive the
/// transaction — dropping it releases the lock.
fn lock_world_save_dir(dir: &std::path::Path) -> Result<std::fs::File, String> {
    // An unconfigured `world_save_dir()` is the empty base: its files are
    // cwd-relative, so the lock file is too — "." names the same directory.
    let dir = if dir.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        dir
    };
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create save directory {}: {error}", dir.display()))?;
    let path = world_session_lock_path(dir);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // The lock file is inert state; opening it must never truncate a peer's
        // lock token or contents. This explicit false only documents that
        // ownership comes from flocking the inode, not bytes inside it.
        .truncate(false)
        .open(&path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("cannot lock {}: {error}", path.display()))?;
    Ok(file)
}

/// The directories one batch job mutates: each file op's parent for
/// Write/Remove, the snapshot dir itself for publication (its manifest and
/// generation tree live inside it). Sorted and deduplicated so two
/// processes holding overlapping directory sets cannot deadlock.
fn save_batch_lock_dirs(ops: &[SaveBatchOp]) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = ops
        .iter()
        .map(|op| match op {
            SaveBatchOp::Write { path, .. } | SaveBatchOp::Remove(path) => path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map_or_else(
                    || std::path::PathBuf::from("."),
                    std::path::Path::to_path_buf,
                ),
            SaveBatchOp::PublishSnapshot { dir, .. } => {
                if dir.as_os_str().is_empty() {
                    std::path::PathBuf::from(".")
                } else {
                    dir.clone()
                }
            }
        })
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

fn lock_world_save_dirs(dirs: &[std::path::PathBuf]) -> Result<Vec<std::fs::File>, String> {
    dirs.iter().map(|dir| lock_world_save_dir(dir)).collect()
}

/// Write `framed` to `path` via `path.tmp` (fsynced), then rename over it.
///
/// Backups are `path.bak` (the previous save, so at most one autosave old),
/// `path.bak.1` and `path.bak.2`. The older two only advance when `bak.1` is at
/// least `interval` old, so three generations span more than a few autosaves.
/// Every failure is returned with the path involved; the live file is only
/// replaced after the tmp file is complete.
///
/// The base directory is the caller's, never the cwd: `path` comes from
/// [`world_save_dir`] (or an explicit fixture directory), and a missing base is
/// created here so a configured `MEGU_OVERLAY_DIR` needs no separate mkdir.
fn write_world_file(
    path: &std::path::Path,
    framed: &[u8],
    interval: Duration,
) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let (tmp, bak, bak1, bak2) = (
        sibling_path(path, ".tmp"),
        sibling_path(path, ".bak"),
        sibling_path(path, ".bak.1"),
        sibling_path(path, ".bak.2"),
    );
    {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        if let Err(error) = f.write_all(framed).and_then(|_| f.sync_all()) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot write {}: {error}", tmp.display()));
        }
    }
    if path.exists() {
        // Backup trouble is reported but never blocks the save itself.
        let age = |p: &std::path::Path| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
        };
        if bak.exists() && age(&bak1).is_none_or(|a| a >= interval) {
            if bak1.exists() {
                if let Err(e) = std::fs::rename(&bak1, &bak2) {
                    eprintln!("[spine] backup rotate {} failed: {e}", bak1.display());
                }
            }
            if let Err(e) = std::fs::copy(&bak, &bak1) {
                eprintln!("[spine] backup rotate {} failed: {e}", bak.display());
            }
        }
        if let Err(e) = std::fs::copy(path, &bak) {
            eprintln!("[spine] backup {} failed: {e}", bak.display());
        }
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!(
            "cannot rename {} over {}: {e}",
            tmp.display(),
            path.display()
        )
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    sync_directory(parent)
}

// ---------- multi-file save batches ----------
//
// `AsyncSaveWorker` owns one coalescing slot for the protected Overworld file.
// Companion dimensions need the same off-tick durability (`.bak` rotation,
// fsync, atomic rename) without queueing unboundedly behind a slow disk. The
// batch path below therefore keeps a bounded queue of whole `(path, bytes)`
// sets: a newer batch over the *same* file set replaces the queued one, while a
// batch over different files is either queued or refused loudly — never
// silently dropped, which would lose files no later batch reintroduces.
// `submit_batch`/`submit_all` are the OPT-S4 wiring surface; `submit`/`flush`
// keep their existing single-file meaning.

/// Most whole-file-set batches the worker queues before it refuses a new one.
/// Bounds the memory a slow disk can pin (each queued batch holds its member
/// bytes) without ever discarding a queued batch silently.
const MAX_PENDING_SAVE_BATCHES: usize = 8;

enum SaveBatchOp {
    Write { path: std::path::PathBuf, bytes: Vec<u8> },
    Remove(std::path::PathBuf),
    PublishSnapshot {
        dir: std::path::PathBuf,
        members: Vec<SnapshotMemberSpec>,
    },
}

impl SaveBatchOp {
    /// The path this op is keyed on. Two batches with the same path list target
    /// the same files, so only the newest one is worth draining.
    fn path(&self) -> &std::path::Path {
        match self {
            Self::Write { path, .. } | Self::Remove(path) => path,
            Self::PublishSnapshot { dir, .. } => dir,
        }
    }
}

struct SaveBatchJob {
    ops: Vec<SaveBatchOp>,
    /// File set this job writes, in submission order — the identity a newer
    /// batch must match before it may supersede this one.
    paths: Vec<std::path::PathBuf>,
    seq: u64,
}

struct SaveBatchState {
    pending: std::collections::VecDeque<SaveBatchJob>,
    closing: bool,
    paused: bool,
    last_done: u64,
    writes: u64,
    last_error: Option<String>,
}

struct SaveBatchWorker {
    state: std::sync::Arc<(Mutex<SaveBatchState>, std::sync::Condvar)>,
    next_seq: AtomicU64,
}

impl SaveBatchWorker {
    fn spawn() -> Self {
        let state = std::sync::Arc::new((
            Mutex::new(SaveBatchState {
                pending: std::collections::VecDeque::new(),
                closing: false,
                paused: false,
                last_done: 0,
                writes: 0,
                last_error: None,
            }),
            std::sync::Condvar::new(),
        ));
        let worker_state = std::sync::Arc::clone(&state);
        thread::Builder::new()
            .name("megu-save-batch".into())
            .spawn(move || Self::run(&worker_state))
            .expect("spawn save batch worker");
        SaveBatchWorker {
            state,
            next_seq: AtomicU64::new(1),
        }
    }

    fn run(state: &std::sync::Arc<(Mutex<SaveBatchState>, std::sync::Condvar)>) {
        let (lock, cv) = &**state;
        loop {
            let job = {
                let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if !g.paused || g.closing {
                        if let Some(job) = g.pending.pop_front() {
                            break job;
                        }
                    }
                    if g.closing {
                        return;
                    }
                    g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            };
            let interval = connection_limits::backup_interval();
            let mut first_error = None;
            // The whole job is one save transaction per directory it touches:
            // hold every session lock before the first op so a peer process
            // can never interleave a staging path, a `.bak` rotation or a
            // generation install with this batch. A lock that cannot be taken
            // fails the job closed — writing without ownership is how the
            // `world_overlay.bin.tmp` race corrupted saves.
            let session_locks = match lock_world_save_dirs(&save_batch_lock_dirs(&job.ops)) {
                Ok(locks) => Some(locks),
                Err(error) => {
                    eprintln!("async save batch refused: {error}");
                    first_error = Some(error);
                    None
                }
            };
            if session_locks.is_some() {
                for op in &job.ops {
                    let (path, result) = match op {
                        SaveBatchOp::Write { path, bytes } => {
                            (path.clone(), write_world_file(path, bytes, interval))
                        }
                        SaveBatchOp::Remove(path) => (path.clone(), remove_world_save(path)),
                        SaveBatchOp::PublishSnapshot { dir, members } => {
                            let path = world_snapshot_manifest_path(dir);
                            // A torn member must never be ratified. The worker still
                            // attempts every write above so one disk error does not
                            // skip unrelated companions, but publication is gated on
                            // the whole member set having landed cleanly.
                            let result = if first_error.is_some() {
                                Ok(())
                            } else {
                                publish_world_snapshot(dir, members)
                            };
                            (path, result)
                        }
                    };
                    if let Err(error) = result {
                        if first_error.is_none() {
                            first_error = Some(format!("{}: {error}", path.display()));
                        }
                        eprintln!("async save batch to {} failed: {error}", path.display());
                    }
                }
            }
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            g.writes += 1;
            g.last_done = job.seq;
            if let Some(message) = first_error {
                if g.last_error.is_none() {
                    g.last_error = Some(message);
                }
            }
            cv.notify_all();
        }
    }

    /// Queue one batch. A batch over exactly the paths a queued batch already
    /// targets supersedes that batch — the newest bytes for a path are the only
    /// ones worth writing. A batch over *different* paths never displaces a
    /// queued one: silently dropping it would lose files that no later batch
    /// reintroduces, so a full queue is refused loudly instead and `flush`
    /// reports the refusal too.
    fn submit_ops(&self, ops: Vec<SaveBatchOp>) -> u64 {
        let paths: Vec<std::path::PathBuf> = ops.iter().map(|op| op.path().to_path_buf()).collect();
        let (lock, cv) = &*self.state;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let superseded = g.pending.iter().position(|job| job.paths == paths);
        if superseded.is_none() && g.pending.len() >= MAX_PENDING_SAVE_BATCHES {
            let message = format!(
                "save batch queue is full ({MAX_PENDING_SAVE_BATCHES} pending); \
                 refused a {}-file batch instead of dropping a queued one",
                paths.len()
            );
            eprintln!("[spine] {message}");
            if g.last_error.is_none() {
                g.last_error = Some(message);
            }
            return self.submitted_seq();
        }
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let job = SaveBatchJob { ops, paths, seq };
        match superseded {
            Some(index) => g.pending[index] = job,
            None => g.pending.push_back(job),
        }
        drop(g);
        cv.notify_one();
        seq
    }

    fn submitted_seq(&self) -> u64 {
        self.next_seq.load(Ordering::SeqCst) - 1
    }

    fn flush(&self) -> std::io::Result<()> {
        let target = self.submitted_seq();
        let (lock, cv) = &*self.state;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        while g.last_done < target {
            g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        match g.last_error.take() {
            Some(message) => Err(std::io::Error::other(message)),
            None => Ok(()),
        }
    }

}

/// The batch-queue seams the persistence fixtures drive: hold the worker paused
/// and post an explicit batch. Only a test build queues its own batches or parks
/// the worker — production always goes through `submit_all`/`flush_all`.
#[cfg(test)]
mod save_batch_test_support {
    use super::*;

    impl SaveBatchWorker {
        pub(crate) fn set_paused(&self, paused: bool) {
            let (lock, cv) = &*self.state;
            lock.lock().unwrap_or_else(|e| e.into_inner()).paused = paused;
            cv.notify_all();
        }
    }

    impl AsyncSaveWorker {
        /// Queue `(path, bytes)` writes as one coalesced batch.
        pub(crate) fn submit_batch(&self, files: Vec<(std::path::PathBuf, Vec<u8>)>) -> u64 {
            save_batch_worker().submit_ops(
                files
                    .into_iter()
                    .map(|(path, bytes)| SaveBatchOp::Write { path, bytes })
                    .collect(),
            )
        }
    }
}

static SAVE_BATCH_WORKER: OnceLock<SaveBatchWorker> = OnceLock::new();

fn save_batch_worker() -> &'static SaveBatchWorker {
    SAVE_BATCH_WORKER.get_or_init(SaveBatchWorker::spawn)
}

impl AsyncSaveWorker {
    /// Queue a whole `WorldSaveSnapshot` — Overworld, companion overlays (or
    /// their removals) and the Create sidecar — as one batch. Returns the
    /// sequence `flush_all` waits for; a batch the queue refused returns the
    /// last accepted sequence and records the refusal for `flush_all` to
    /// report, so a refused save is never mistaken for a completed one.
    pub(crate) fn submit_all(&self, dir: &std::path::Path, snapshot: WorldSaveSnapshot) -> u64 {
        let mut ops = Vec::with_capacity(5);
        let mut members = Vec::with_capacity(SnapshotMemberRole::ALL.len());
        let overworld = wrap_world_payload(&snapshot.overworld);
        members.push(SnapshotMemberSpec::new(
            SnapshotMemberRole::Overworld,
            Some(&overworld),
        ));
        ops.push(SaveBatchOp::Write {
            path: dim_overlay_path(dir, DimId::Overworld),
            bytes: overworld,
        });
        for (dim, payload) in snapshot.companions {
            let role = match dim {
                DimId::Nether => SnapshotMemberRole::Nether,
                DimId::End => SnapshotMemberRole::End,
                _ => unreachable!("companion slots are Nether and End"),
            };
            let path = dim_overlay_path(dir, dim);
            match payload {
                Some(payload) => {
                    let framed = wrap_world_payload(&payload);
                    members.push(SnapshotMemberSpec::new(role, Some(&framed)));
                    ops.push(SaveBatchOp::Write { path, bytes: framed });
                }
                None => {
                    members.push(SnapshotMemberSpec::new(role, None));
                    ops.push(SaveBatchOp::Remove(path));
                }
            }
        }
        if let Some(bytes) = snapshot.create_factory {
            members.push(SnapshotMemberSpec::new(
                SnapshotMemberRole::CreateFactory,
                Some(&bytes),
            ));
            ops.push(SaveBatchOp::Write {
                path: dir.join("create_factory.bin"),
                bytes,
            });
        } else {
            members.push(SnapshotMemberSpec::new(SnapshotMemberRole::CreateFactory, None));
        }
        ops.push(SaveBatchOp::PublishSnapshot {
            dir: dir.to_path_buf(),
            members,
        });
        save_batch_worker().submit_ops(ops)
    }

    /// Wait for both the single-file queue and the batch queue to drain.
    pub(crate) fn flush_all(&self) -> std::io::Result<()> {
        self.flush()?;
        save_batch_worker().flush()
    }
}

// Caller owns SAVE_LOCK (or is a single-threaded fixture). Some existing
// callers hold the mutex directly, without the re-entrant thread-local guard.
#[cfg(test)]
fn save_world_into(f: &mut Vec<u8>) {
    save_world_into_impl(f, None);
}

fn save_world_into_impl(f: &mut Vec<u8>, companion_sink: Option<&mut WorldCompanionSlots>) {
    let trace = std::env::var_os("MEGU_TRACE_SAVE").is_some();
    let trace_started = std::time::Instant::now();
    if trace {
        eprintln!("[save-trace] capture entered");
    }
    let world_spawn = saved_value(&WORLD_SPAWN);
    if trace {
        eprintln!("[save-trace] capture spawn-read {:?}", trace_started.elapsed());
    }
    let spawn_pitch = saved_value(&WORLD_SPAWN_PITCH);
    let mut sources = HashSet::new();
    let mut spider_flags = HashSet::new();
    for dim in DimId::ALL {
        if trace {
            eprintln!("[save-trace] capture gen {dim:?} before-lock {:?}", trace_started.elapsed());
        }
        if let Some((pending, dim_sources, dim_flags)) = worldgen::take_generation_effects_for_save(dim) {
            if trace {
                eprintln!("[save-trace] capture gen {dim:?} drained {} {:?}", pending.len(), trace_started.elapsed());
            }
            materialize_generation_payloads_for_dim(dim, pending);
            if trace {
                eprintln!("[save-trace] capture gen {dim:?} materialized {:?}", trace_started.elapsed());
            }
            if dim == DimId::Overworld {
                sources = dim_sources;
                spider_flags = dim_flags;
            }
        } else if trace {
            eprintln!("[save-trace] capture gen {dim:?} no-generator {:?}", trace_started.elapsed());
        }
    }
    if trace {
        eprintln!("[save-trace] capture generation-payloads {:?}", trace_started.elapsed());
    }
    let mut content = generated_content().lock().unwrap_or_else(|e| e.into_inner()).clone();
    {
        let ch = chests().lock().unwrap_or_else(|e| e.into_inner());
        for cart in &mut content.carts {
            if !cart.has_loot_table() {
                if let Ok(uuid) = cart.uuid() {
                    let slots = ch.get(&ContainerKey::Cart(uuid)).cloned().unwrap_or_default();
                    if let crate::nbt::Tag::Compound(fields) = &mut cart.data {
                        fields.insert(crate::nbt::NbtString::text("Items"), stacks_to_items_nbt(&slots));
                    }
                }
            }
        }
    }
    let generated = generated_content::Snapshot {
        content, sources, spider_flags,
    };
    let active_players: Vec<_> = client_snapshot()
        .into_iter()
        .map(|client| {
            let position = client_dim_pos(&client);
            let inventory = client.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let state = PlayerSave::capture(&client, position, &inventory);
            (client.uuid, client.name.clone(), inventory, state)
        })
        .collect();
    let mut players = saved_players().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (uuid, _, _, state) in &active_players {
        players.insert(*uuid, state.clone());
    }
    // One whole-map read produces every dimension's overlay table: the Overworld's
    // leading table, the companion files' payloads and the custom dimensions' DXT1
    // tables all come from the same shard snapshot, so the former per-dimension
    // rescans collapse into a single pass while every other registry stays outside
    // the shard guards.
    let custom_specs = worldgen::custom_dimension_specs();
    let mut overlay_dims = Vec::with_capacity(custom_specs.len() + 3);
    overlay_dims.push(DimId::Overworld);
    if companion_sink.is_some() {
        overlay_dims.push(DimId::Nether);
        overlay_dims.push(DimId::End);
    }
    overlay_dims.extend(custom_specs.iter().map(|spec| spec.id));
    if trace {
        eprintln!("[save-trace] capture pre-overlay {:?}", trace_started.elapsed());
    }
    let overlay_started = std::time::Instant::now();
    let mut chunk_tables = WorldChunkTables::capture(&overlay_dims);
    if trace {
        let entries: usize = chunk_tables.tables.values().map(|(count, _)| *count).sum();
        eprintln!("[save-trace] capture overlay {:?} chunks={entries}", overlay_started.elapsed());
    }
    if let Some(sink) = companion_sink {
        for (slot, dim) in [DimId::Nether, DimId::End].into_iter().enumerate() {
            let (count, bytes) = dim_bound_overlay_value(chunk_tables.take(dim), dim);
            sink[slot] = (dim, (count != 0).then_some(bytes));
        }
    }
    // The leading chunk table is the Overworld's, which is what the legacy file has always held:
    // its count, its keys and its bytes are unchanged, and another dimension's edits go to that
    // dimension's own companion file (`save_world_guarded_in`).
    f.extend_from_slice(chunk_tables.bytes(DimId::Overworld));
    // META section: mobs + world time + inventories (offline store + live).
    // MET4 = stacks carry component blobs and entity ages are server ticks.
    // MET2/MET3 stored those ages in milliseconds, which the loader converts.
    let mut drop_owners: Vec<DropOwnerRecord> = Vec::new();
    let mut drop_dimensions: Vec<DimId> = Vec::new();
    // XPO1: the model fields the orb rows cannot carry, written only when an
    // orb holds more than one unit of its value. The XP section below always
    // runs, so it performs the single initializing assignment.
    let xp_orb_models: Vec<XpOrbModelRecord>;
    let xp_dimensions: Vec<DimId>;
    // Non-Overworld signs and player dimensions ride in a footer (see `append_dim_footer`), so the
    // legacy sections below stay byte-for-byte identical for an Overworld-only save.
    let dim_signs: Vec<DimSignRecord>;
    let mut dim_players: Vec<DimPlayerRecord> = Vec::new();
    // Chests, furnaces, crops and pending loot outside the Overworld go to their own footer; the
    // legacy sections below carry the Overworld's entries in the old wire layout. Crops are
    // collected before any container lock: the growth tick holds `crops` while writing a block,
    // which can take `chests`, so taking them in the opposite order here would invert the locks.
    let mut dim2 = Dim2Entries::default();
    let mut dxt = DxtEntries::default();
    for (pos, age) in crops().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if pos.0 == DimId::Overworld {
            continue;
        }
        if pos.0.is_vanilla() {
            dim2.crops.push((*pos, *age));
        } else {
            dxt.crops.push((dim_key(pos.0), pos.1, pos.2, pos.3, *age));
        }
    }
    (*f).extend_from_slice(b"MET4");
    let ms = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mob_dimensions = ms.iter().map(|mob| mob.dim).collect::<Vec<_>>();
    let mut mob_data = Vec::new();
    {
        let now = TICK.load(Ordering::Relaxed);
        megu_core::varint::write_varlong_i64(ms.len() as i64, &mut *f);
        for m in &ms {
            let (x, y, z, yaw, pitch) = saved_value(&m.pos);
            megu_core::varint::write_varlong_i64(m.etype, &mut *f);
            (*f).extend_from_slice(&x.to_be_bytes());
            (*f).extend_from_slice(&y.to_be_bytes());
            (*f).extend_from_slice(&z.to_be_bytes());
            (*f).extend_from_slice(
                &{
                    let h = m.hp.lock().unwrap_or_else(|e| e.into_inner());
                    *h
                }
                .to_be_bytes(),
            );
            MobSave::write(&mut mob_data, m, yaw, pitch, now);
        }
    }
    (*f).extend_from_slice(&WORLD_TIME.load(Ordering::Relaxed).to_be_bytes());
    {
        let mut all: HashMap<String, HashMap<i16, Stack>> = inv_store().lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (_, name, slots, _) in &active_players {
            all.insert(name.clone(), slots.clone());
        }
        megu_core::varint::write_varlong_i64(all.len() as i64, &mut *f);
        for (name, inv) in all.iter() {
            (*f).extend_from_slice(&(name.len() as u16).to_be_bytes());
            (*f).extend_from_slice(name.as_bytes());
            megu_core::varint::write_varlong_i64(inv.len() as i64, &mut *f);
            for (&slot, (item, cnt, ic)) in inv.iter() {
                (*f).extend_from_slice(&slot.to_be_bytes());
                megu_core::varint::write_varlong_i64(*item, &mut *f);
                (*f).push(*cnt);
                megu_core::varint::write_varlong_i64(ic.len() as i64, &mut *f);
                for (ty, d) in ic {
                    megu_core::varint::write_varlong_i64(*ty, &mut *f);
                    (*f).extend_from_slice(&(d.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(d);
                }
            }
        }
        let ch = chests().lock().unwrap_or_else(|e| e.into_inner());
        // The legacy chest table holds the Overworld's block containers only — including the
        // synthetic per-player Ender keys, which always live under the Overworld — in the exact
        // old `(x, y, z)` wire layout. Anything in another dimension goes to DIM2.
        let ow_chests: Vec<_> = ch
            .iter()
            .filter_map(|(key, slots)| match key {
                ContainerKey::Block((DimId::Overworld, x, y, z)) => Some(((*x, *y, *z), slots)),
                ContainerKey::Block(pos) => {
                    if pos.0.is_vanilla() {
                        dim2.chests.push((*pos, slots.clone()));
                    } else {
                        dxt.chests
                            .push((dim_key(pos.0), pos.1, pos.2, pos.3, slots.clone()));
                    }
                    None
                }
                ContainerKey::Cart(_) => None,
            })
            .collect();
        megu_core::varint::write_varlong_i64(ow_chests.len() as i64, &mut *f);
        for ((x, y, z), slots) in ow_chests {
            (*f).extend_from_slice(&x.to_be_bytes());
            (*f).extend_from_slice(&y.to_be_bytes());
            (*f).extend_from_slice(&z.to_be_bytes());
            write_stack_table(&mut *f, slots);
        }
        let sg = signs().lock().unwrap_or_else(|e| e.into_inner());
        // The legacy signs section carries the Overworld's signs only, in the exact old wire
        // layout. Another dimension's sign goes to the footer, so its presence cannot shift a
        // single byte of an Overworld-only save.
        let ow_signs: Vec<_> = sg.iter().filter(|(k, _)| k.0 == DimId::Overworld).collect();
        megu_core::varint::write_varlong_i64(ow_signs.len() as i64, &mut *f);
        for (k, lines) in &ow_signs {
            let &(_dim, x, y, z, front) = *k;
            (*f).extend_from_slice(&x.to_be_bytes());
            (*f).extend_from_slice(&y.to_be_bytes());
            (*f).extend_from_slice(&z.to_be_bytes());
            (*f).push(front);
            for l in lines.iter() {
                (*f).extend_from_slice(&(l.len() as u16).to_be_bytes());
                (*f).extend_from_slice(l.as_bytes());
            }
        }
        dim_signs = sg
            .iter()
            .filter(|(k, _)| k.0 != DimId::Overworld && k.0.is_vanilla())
            .map(|(k, v)| (k.0, k.1, k.2, k.3, k.4, v.clone()))
            .collect();
        for (k, v) in sg.iter().filter(|(k, _)| !k.0.is_vanilla()) {
            dxt.signs
                .push((dim_key(k.0), k.1, k.2, k.3, k.4, v.clone()));
        }
        // forceload tail — vanilla keeps forced chunks across restarts;
        // losing them would silently freeze fixture+machine regions.
        {
            let fl = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
            megu_core::varint::write_varlong_i64(fl.len() as i64, &mut *f);
            for &(cx, cz) in fl.iter() {
                (*f).extend_from_slice(&cx.to_be_bytes());
                (*f).extend_from_slice(&cz.to_be_bytes());
            }
        }
        // Players log back in where they left. The legacy six fields are
        // written for every player (so an Overworld-only save is byte-identical); the dimension of
        // a player who logged out elsewhere is corrected from the footer on load.
        let mut allp: HashMap<String, DimPosRot> = pos_store().lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (_, name, _, state) in &active_players {
            allp.insert(name.clone(), state.position);
        }
        megu_core::varint::write_varlong_i64(allp.len() as i64, &mut *f);
        for (name, &(dim, x, y, z, yaw, pitch)) in allp.iter() {
            (*f).extend_from_slice(&(name.len() as u16).to_be_bytes());
            (*f).extend_from_slice(name.as_bytes());
            (*f).extend_from_slice(&x.to_be_bytes());
            (*f).extend_from_slice(&y.to_be_bytes());
            (*f).extend_from_slice(&z.to_be_bytes());
            (*f).extend_from_slice(&yaw.to_be_bytes());
            (*f).extend_from_slice(&pitch.to_be_bytes());
            if dim != DimId::Overworld {
                if dim.is_vanilla() {
                    dim_players.push((name.clone(), dim));
                } else {
                    dxt.players.push((name.clone(), dim_key(dim)));
                }
            }
        }
        // dropped items are world entities in vanilla — they survive
        // restart inside their despawn budget
        // A trident that came to rest is persisted as a ground drop. Saving must be
        // observational: the conversion is written into the payload instead of
        // being applied to the live world, where it also lost the new drop because
        // the drop list had already been serialized.
        let tridents: Vec<(f64, f64, f64, i64, Comps, DimId)> = arrows()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|a| a.kind == 1 && a.ret_item > 0)
            .map(|a| (a.x, a.y, a.z, a.ret_item, a.ret_comps.clone(), entity_dim_of(a.eid)))
            .collect();
        let drop_dim_index = drop_dims().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut drop_ages: Vec<u32> = Vec::new();
        {
            let ds = drops().lock().unwrap_or_else(|e| e.into_inner());
            megu_core::varint::write_varlong_i64((ds.len() + tridents.len()) as i64, &mut *f);
            for (idx, d) in ds.iter().enumerate() {
                (*f).extend_from_slice(&d.eid.to_be_bytes());
                (*f).extend_from_slice(&d.x.to_be_bytes());
                (*f).extend_from_slice(&d.y.to_be_bytes());
                (*f).extend_from_slice(&d.z.to_be_bytes());
                megu_core::varint::write_varlong_i64(d.item, &mut *f);
                (*f).push(d.cnt);
                write_comps(&mut *f, &d.comps);
                // `as u32` is already a bit-preserving two's complement cast, so a
                // negative pickup-delay marker round-trips; only the load-side
                // clamp used to destroy it.
                drop_ages.push(d.age as u32); // server ticks, signed
                drop_dimensions.push(drop_dim_in(&drop_dim_index, d.eid));
                if d.target.is_some() || d.thrower.is_some() {
                    drop_owners.push((idx as u32, d.target, d.thrower));
                }
            }
            for (x, y, z, item, comps, dim) in tridents.iter() {
                // eid 0 is remapped on load and age 0 grants a full pickup delay.
                (*f).extend_from_slice(&0i32.to_be_bytes());
                (*f).extend_from_slice(&x.to_be_bytes());
                (*f).extend_from_slice(&y.to_be_bytes());
                (*f).extend_from_slice(&z.to_be_bytes());
                megu_core::varint::write_varlong_i64(*item, &mut *f);
                (*f).push(1);
                write_comps(&mut *f, comps);
                drop_ages.push(0);
                drop_dimensions.push(*dim);
            }
        }
        // Furnaces are block entities — contents and smelting state are durable in vanilla. The
        // legacy furnace table holds the Overworld's entries in the old wire layout; another
        // dimension's furnace goes to DIM2.
        let fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let ow_furnaces: Vec<_> = fs
            .iter()
            .filter_map(|(pos, fr)| match pos.0 {
                DimId::Overworld => Some((pos, fr)),
                dim if dim.is_vanilla() => {
                    dim2.furnaces.push((*pos, clone_furnace_for_footer(fr)));
                    None
                }
                dim => {
                    dxt.furnaces.push((
                        dim_key(dim),
                        pos.1,
                        pos.2,
                        pos.3,
                        clone_furnace_for_footer(fr),
                    ));
                    None
                }
            })
            .collect();
        megu_core::varint::write_varlong_i64(ow_furnaces.len() as i64, &mut *f);
        for ((_, x, y, z), fr) in ow_furnaces {
            (*f).extend_from_slice(&x.to_be_bytes());
            (*f).extend_from_slice(&y.to_be_bytes());
            (*f).extend_from_slice(&z.to_be_bytes());
            write_furnace_state(&mut *f, fr);
        }
        // sheared-mob indices (eids are re-issued on load — persist by
        // mob order, not eid)
        {
            let sh = sheared().lock().unwrap_or_else(|e| e.into_inner());
            let idx: Vec<i64> = ms
                .iter()
                .enumerate()
                .filter(|(_, m)| sh.contains(&m.eid))
                .map(|(i, _)| i as i64)
                .collect();
            megu_core::varint::write_varlong_i64(idx.len() as i64, &mut *f);
            for i in idx {
                megu_core::varint::write_varlong_i64(i, &mut *f);
            }
        }
        // Keep the legacy scoreboard layout. Both pieces describe one snapshot.
        let (scoreboard_objectives, scoreboard_sidebar) = {
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            megu_core::varint::write_varlong_i64(board.objectives.len() as i64, &mut *f);
            for obj in board.objectives.keys() {
                (*f).extend_from_slice(&(obj.len() as u16).to_be_bytes());
                (*f).extend_from_slice(obj.as_bytes());
                let entries = board.scores.get(obj);
                megu_core::varint::write_varlong_i64(entries.map_or(0, HashMap::len) as i64, &mut *f);
                for (entry, score) in entries.into_iter().flatten() {
                    (*f).extend_from_slice(&(entry.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(entry.as_bytes());
                    (*f).extend_from_slice(&i64::from(score.value).to_be_bytes());
                }
            }
            (
                board
                    .objectives
                    .values()
                    .map(|obj| (obj.name.clone(), obj.criteria.clone()))
                    .collect::<Vec<_>>(),
                board.display(ScoreboardDisplaySlot::Sidebar).unwrap_or_default().to_string(),
            )
        };
        // XP orbs are world entities too — same persistence class as drops
        {
            let xs = xps().lock().unwrap_or_else(|e| e.into_inner());
            megu_core::varint::write_varlong_i64(xs.len() as i64, &mut *f);
            for x in xs.iter() {
                (*f).extend_from_slice(&x.eid.to_be_bytes());
                (*f).extend_from_slice(&x.x.to_be_bytes());
                (*f).extend_from_slice(&x.y.to_be_bytes());
                (*f).extend_from_slice(&x.z.to_be_bytes());
                (*f).extend_from_slice(&x.val.to_be_bytes());
                (*f).extend_from_slice(&x.age.to_be_bytes());
            }
            // `Value`, `Count` and `Health` ride in the XPO1 footer: the row's
            // `val` is the point total, which cannot tell 3 units of 17 from
            // one unit of 51.
            xp_orb_models = xp_orb_model_records(xs.as_slice());
            xp_dimensions = xs.iter().map(|x| entity_dim_of(x.eid)).collect();
        }
        // drop despawn-budget residue: elapsed ms per drop, by order
        for a in drop_ages {
            (*f).extend_from_slice(&a.to_be_bytes());
        }
        // projectiles + primed tnt are world entities in vanilla —
        // they survive restart mid-flight
        {
            {
                let ar = arrows().lock().unwrap_or_else(|e| e.into_inner());
                // ARW2: stuck flag persists so saved arrows resume embedded
                (*f).extend_from_slice(b"ARW2");
                // Tridents travel in the drop list above, so they are excluded here
                // rather than removed from the live arrow list.
                let persisted: Vec<&Arrow> = ar
                    .iter()
                    .filter(|a| !(a.kind == 1 && a.ret_item > 0))
                    .collect();
                megu_core::varint::write_varlong_i64(persisted.len() as i64, &mut *f);
                for a in persisted {
                    (*f).extend_from_slice(&a.eid.to_be_bytes());
                    (*f).extend_from_slice(&a.owner.to_be_bytes());
                    (*f).extend_from_slice(&a.x.to_be_bytes());
                    (*f).extend_from_slice(&a.y.to_be_bytes());
                    (*f).extend_from_slice(&a.z.to_be_bytes());
                    (*f).extend_from_slice(&a.dx.to_be_bytes());
                    (*f).extend_from_slice(&a.dy.to_be_bytes());
                    (*f).extend_from_slice(&a.dz.to_be_bytes());
                    (*f).extend_from_slice(&a.ttl.to_be_bytes());
                    (*f).push(a.stuck as u8);
                }
            }
            {
                let bo = bobbers().lock().unwrap_or_else(|e| e.into_inner());
                megu_core::varint::write_varlong_i64(bo.len() as i64, &mut *f);
                for a in bo.iter() {
                    (*f).extend_from_slice(&a.eid.to_be_bytes());
                    (*f).extend_from_slice(&a.owner.to_be_bytes());
                    (*f).extend_from_slice(&a.x.to_be_bytes());
                    (*f).extend_from_slice(&a.y.to_be_bytes());
                    (*f).extend_from_slice(&a.z.to_be_bytes());
                    (*f).extend_from_slice(&a.dx.to_be_bytes());
                    (*f).extend_from_slice(&a.dy.to_be_bytes());
                    (*f).extend_from_slice(&a.dz.to_be_bytes());
                    (*f).extend_from_slice(&a.age.to_be_bytes());
                    (*f).push(a.bit as u8);
                }
            }
            {
                let pe = pearls().lock().unwrap_or_else(|e| e.into_inner());
                megu_core::varint::write_varlong_i64(pe.len() as i64, &mut *f);
                for a in pe.iter() {
                    (*f).extend_from_slice(&a.eid.to_be_bytes());
                    (*f).extend_from_slice(&a.owner.to_be_bytes());
                    (*f).extend_from_slice(&a.x.to_be_bytes());
                    (*f).extend_from_slice(&a.y.to_be_bytes());
                    (*f).extend_from_slice(&a.z.to_be_bytes());
                    (*f).extend_from_slice(&a.dx.to_be_bytes());
                    (*f).extend_from_slice(&a.dy.to_be_bytes());
                    (*f).extend_from_slice(&a.dz.to_be_bytes());
                    (*f).extend_from_slice(&a.ttl.to_be_bytes());
                }
            }
            {
                let pr = primed().lock().unwrap_or_else(|e| e.into_inner());
                megu_core::varint::write_varlong_i64(pr.len() as i64, &mut *f);
                for a in pr.iter() {
                    (*f).extend_from_slice(&a.eid.to_be_bytes());
                    (*f).extend_from_slice(&a.x.to_be_bytes());
                    (*f).extend_from_slice(&a.y.to_be_bytes());
                    (*f).extend_from_slice(&a.z.to_be_bytes());
                    (*f).extend_from_slice(&a.left.to_be_bytes());
                }
            }
        }
        // weather is world state in vanilla — rain budget survives restart
        (*f).extend_from_slice(&RAINING.load(Ordering::Relaxed).to_be_bytes());
        (*f).extend_from_slice(&THUNDERING.load(Ordering::Relaxed).to_be_bytes());
        // gamerules are world state too (level.dat GameRules)
        for r in [
            &GR_KEEP_INVENTORY,
            &GR_DAYLIGHT_CYCLE,
            &GR_WEATHER_CYCLE,
            &GR_MOB_SPAWNING,
            &GR_MOB_GRIEFING,
            &GR_NATURAL_REGEN,
            &GR_MOB_LOOT,
        ] {
            (*f).push(r.load(Ordering::Relaxed));
        }
        (*f).extend_from_slice(&world_spawn.0.to_be_bytes());
        (*f).extend_from_slice(&world_spawn.1.to_be_bytes());
        (*f).extend_from_slice(&world_spawn.2.to_be_bytes());
        (*f).push(DIFFICULTY.load(Ordering::Relaxed));
        // entity tags: players by name, mobs by ordinal (eids re-issue)
        {
            let tm = tags().lock().unwrap_or_else(|e| e.into_inner());
            let players: Vec<(&String, &HashSet<String>)> =
                tm.iter().filter(|(k, _)| k.starts_with("p:")).collect();
            megu_core::varint::write_varlong_i64(players.len() as i64, &mut *f);
            for (k, st) in players {
                let nm = &k[2..];
                (*f).extend_from_slice(&(nm.len() as u16).to_be_bytes());
                (*f).extend_from_slice(nm.as_bytes());
                megu_core::varint::write_varlong_i64(st.len() as i64, &mut *f);
                for t in st.iter() {
                    (*f).extend_from_slice(&(t.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(t.as_bytes());
                }
            }
            let mobe: Vec<(i64, &HashSet<String>)> = ms
                .iter()
                .enumerate()
                .filter_map(|(i, m)| tm.get(&format!("e:{}", m.eid)).map(|st| (i as i64, st)))
                .collect();
            megu_core::varint::write_varlong_i64(mobe.len() as i64, &mut *f);
            for (i, st) in mobe {
                megu_core::varint::write_varlong_i64(i, &mut *f);
                megu_core::varint::write_varlong_i64(st.len() as i64, &mut *f);
                for t in st.iter() {
                    (*f).extend_from_slice(&(t.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(t.as_bytes());
                }
            }
        }
        // scheduled functions: stored as REMAINING ticks (TICK is not
        // persisted — re-anchor on load)
        {
            let t_now = TICK.load(Ordering::Relaxed);
            {
                let sf = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
                let n_sched = sf.len();
                megu_core::varint::write_varlong_i64(n_sched as i64, &mut *f);
                for (f2, due) in sf.iter() {
                    (*f).extend_from_slice(&(f2.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(f2.as_bytes());
                    (*f).extend_from_slice(&(due.saturating_sub(t_now)).to_be_bytes());
                }
            }
            {
                let ag = adv_done().lock().unwrap_or_else(|e| e.into_inner());
                megu_core::varint::write_varlong_i64(ag.len() as i64, &mut *f);
                let mut players: Vec<_> = ag.iter().collect();
                // Keep the original legacy layout when no IDs were earned, including
                // worlds with empty per-player entries; ADV1 is absent there too.
                if ag.values().any(|ids| !ids.is_empty()) {
                    players.sort_unstable_by(|a, b| a.0.cmp(b.0));
                }
                for (pn, ids) in players {
                    (*f).extend_from_slice(&(pn.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(pn.as_bytes());
                    megu_core::varint::write_varlong_i64(ids.len() as i64, &mut *f);
                    let mut ids: Vec<_> = ids.iter().collect();
                    ids.sort_unstable();
                    for id in ids {
                        (*f).extend_from_slice(&(id.len() as u16).to_be_bytes());
                        (*f).extend_from_slice(id.as_bytes());
                    }
                }
            }
            // player attributes (p: keys) — e: keys are transient by design
            {
                let at = attrs().lock().unwrap_or_else(|e| e.into_inner());
                let pa: Vec<(&String, &HashMap<String, f64>)> =
                    at.iter().filter(|(k, _)| k.starts_with("p:")).collect();
                megu_core::varint::write_varlong_i64(pa.len() as i64, &mut *f);
                for (k, m) in pa {
                    let nm = &k[2..];
                    (*f).extend_from_slice(&(nm.len() as u16).to_be_bytes());
                    (*f).extend_from_slice(nm.as_bytes());
                    megu_core::varint::write_varlong_i64(m.len() as i64, &mut *f);
                    for (an, v) in m.iter() {
                        (*f).extend_from_slice(&(an.len() as u16).to_be_bytes());
                        (*f).extend_from_slice(an.as_bytes());
                        (*f).extend_from_slice(&v.to_be_bytes());
                    }
                }
            }
            // Legacy objective criteria and sidebar selection.
            megu_core::varint::write_varlong_i64(scoreboard_objectives.len() as i64, &mut *f);
            for (obj, criterion) in scoreboard_objectives {
                let name = scoreboard_criterion_name(&criterion);
                (*f).extend_from_slice(&(obj.len() as u16).to_be_bytes());
                (*f).extend_from_slice(obj.as_bytes());
                (*f).extend_from_slice(&(name.len() as u16).to_be_bytes());
                (*f).extend_from_slice(name.as_bytes());
            }
            (*f).extend_from_slice(&(scoreboard_sidebar.len() as u16).to_be_bytes());
            (*f).extend_from_slice(scoreboard_sidebar.as_bytes());
        }
    }

    // FAL2: falling-block entities (id, position, velocity, block state, age). FAL1 stored a
    // cell the old cell-moving model held; a save carrying it is converted on load.
    let mut in_flight = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
    in_flight.sort_by(|a, b| {
        (a.x.to_bits(), a.y.to_bits(), a.z.to_bits(), a.eid).cmp(&(
            b.x.to_bits(),
            b.y.to_bits(),
            b.z.to_bits(),
            b.eid,
        ))
    });
    (*f).extend_from_slice(b"FAL2");
    megu_core::varint::write_varlong_i64(in_flight.len() as i64, &mut *f);
    for fa in in_flight {
        (*f).extend_from_slice(&fa.eid.to_be_bytes());
        (*f).extend_from_slice(&fa.x.to_be_bytes());
        (*f).extend_from_slice(&fa.y.to_be_bytes());
        (*f).extend_from_slice(&fa.z.to_be_bytes());
        (*f).extend_from_slice(&fa.dy.to_be_bytes());
        (*f).extend_from_slice(&fa.state.to_be_bytes());
        (*f).extend_from_slice(&fa.time.to_be_bytes());
    }

    // RNG1: the world random stream's state. Without it a reload restarts the stream
    // from the seed, so two runs of the same seed diverge after a restart.
    (*f).extend_from_slice(b"RNG1");
    (*f).extend_from_slice(&world_rng::saved_state().to_be_bytes());
    let max_cramming = GR_MAX_ENTITY_CRAMMING.load(Ordering::Relaxed);
    if max_cramming != ENTITY_CRAMMING_DEFAULT {
        (*f).extend_from_slice(b"GCR1");
        (*f).extend_from_slice(&max_cramming.to_be_bytes());
    }
    // BRD1 stores the current interpolated extent and remaining transition time, so the
    // monotonic clock's origin is never persisted across process restarts.
    {
        let now_ms = border_now_ms();
        let border = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        (*f).extend_from_slice(b"BRD1");
        (*f).extend_from_slice(&border.center_x.to_be_bytes());
        (*f).extend_from_slice(&border.center_z.to_be_bytes());
        (*f).extend_from_slice(&border.current_size(now_ms).to_be_bytes());
        (*f).extend_from_slice(&border.new_size.to_be_bytes());
        (*f).extend_from_slice(&border.lerp_remaining_ms(now_ms).max(0).to_be_bytes());
        (*f).extend_from_slice(&border.damage_per_block.to_be_bytes());
        (*f).extend_from_slice(&border.damage_safe_zone.to_be_bytes());
        (*f).extend_from_slice(&border.warning_blocks.to_be_bytes());
        (*f).extend_from_slice(&border.warning_time_secs.to_be_bytes());
        (*f).extend_from_slice(&border.absolute_max_size.to_be_bytes());
    }
    // Legacy world records have no orientation and default to zero.
    if world_spawn.3 != 0.0 {
        f.extend_from_slice(b"SPA1");
        f.extend_from_slice(&world_spawn.3.to_be_bytes());
    }
    append_block_entities_footer(f, &mut dxt);
    append_advancements_footer(f);
    append_save_state(f, &players, spawn_pitch, &ms, &mob_data);
    generated.append(f);
    let (sources, generated_blocks, generated_fluids) =
        worldgen::generation_tick_snapshot_for_save(DimId::Overworld).unwrap_or_default();
    let blocks = block_ticks().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (fluid_order, fluids, owned) = GENERATED_FLUID_OWNER
        .get()
        .map(|owner| {
            let owner = owner.lock().unwrap_or_else(|e| e.into_inner());
            (owner.next_order, owner.queue.clone(), owner.owned.clone())
        })
        .unwrap_or_else(|| (0, scheduled_ticks::ScheduledTicks::new(), HashSet::new()));
    tick_persistence::TickState {
        now: TICK_IDX.load(Ordering::Relaxed),
        block_order: BLOCK_TICK_ORDER.load(Ordering::Relaxed),
        blocks,
        fluid_order,
        fluids,
        owned,
        sources,
        generated_blocks,
        generated_fluids,
    }
    .append(f);
    append_dim_fluid_footer(f);
    append_raid_totals_footer(f);
    if !drop_owners.is_empty() {
        append_drop_owners_footer(f, &drop_owners);
    }
    if !xp_orb_models.is_empty() {
        append_xp_orb_model_footer(f, &xp_orb_models);
    }
    append_furnace_extras_footer(f);
    append_command_block_footer(f);
    let mut block_loot: Vec<(BlockPos, PendingBlockLoot)> = Vec::new();
    for (&(dim, x, y, z), entry) in pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if dim == DimId::Overworld {
            block_loot.push(((x, y, z), entry.clone()));
        } else if dim.is_vanilla() {
            dim2.loot.push(((dim, x, y, z), entry.clone()));
        } else {
            dxt.loot
                .push((dim_key(dim), x, y, z, entry.clone()));
        }
    }
    block_loot.sort_by_key(|(pos, _)| *pos);
    if !block_loot.is_empty() {
        append_block_loot_footer(f, &block_loot);
    }
    // Written last so it is read first: an Overworld-only save emits nothing here, leaving every
    // legacy byte (and every other footer's position) exactly where it was.
    if !dim_signs.is_empty() || !dim_players.is_empty() {
        append_dim_footer(f, &dim_signs, &dim_players);
    }
    // DIM2 is written after DIM1 and is therefore stripped before it on load. Emitted only when
    // something outside the Overworld actually exists.
    if !dim2.is_empty() {
        append_dim2_footer(f, &dim2);
    }
    append_brewing_footer(f);
    collect_dxt_brewing(&mut dxt);
    append_mob_dimensions_footer(f, &mob_dimensions);
    append_drop_dimensions_footer(f, &drop_dimensions);
    append_xp_dimensions_footer(f, &xp_dimensions);
    // Everything a custom dimension owns, named by its canonical key so a
    // datapack added, removed or reordered between restarts cannot move it.
    for spec in &custom_specs {
        if let Some(bound) = chunk_tables.take(spec.id) {
            let (count, table) = dim_bound_overlay_value(Some(bound), spec.id);
            if count != 0 {
                dxt.overlays.push((spec.key.to_string(), table));
            }
        }
    }
    for (uuid, state) in players.iter() {
        let position = (!state.position.0.is_vanilla()).then(|| dim_key(state.position.0));
        let respawn = state
            .respawn
            .filter(|point| !point.dim.is_vanilla())
            .map(|point| dim_key(point.dim));
        if position.is_some() || respawn.is_some() {
            dxt.saved_players.push((*uuid, position, respawn));
        }
    }
    for (ordinal, dim) in mob_dimensions.iter().enumerate() {
        if !dim.is_vanilla() {
            dxt.mob_dims.push((ordinal as u32, dim_key(*dim)));
        }
    }
    for (ordinal, (dim, _)) in saved_raids().lock().unwrap_or_else(|e| e.into_inner()).iter().enumerate() {
        if !dim.is_vanilla() {
            dxt.raid_dims.push((ordinal as u32, dim_key(*dim)));
        }
    }
    append_dxt_footer(f, &dxt);
    // SGN1 tucks between DXT1 and WBE1: a world whose signs carry no dye,
    // glow or wax emits nothing here, keeping the exact pre-record tail.
    append_sign_meta_footer(f);
    // WBE1 tucks beneath WBD1: a registry with nothing in it emits not one
    // byte, so an untouched world keeps the exact pre-record tail.
    append_wbe_footer(f);
    // BAR1/TEM1 tuck between WBE1 and MOF1: the operator registries emit
    // nothing while empty, same default-only convention as WBE1.
    append_bossbar_footer(f);
    append_team_footer(f);
    // SBC1/RCP1/STA1 tuck between TEM1 and MOF1: per-player recipe books and
    // stat counters emit nothing while their registries are empty.
    append_scoreboard_footer(f);
    append_recipe_book_footer(f);
    append_player_stats_footer(f);
    // MOF1/AER1 tuck between WBE1 and WBD1: each is emitted only while its
    // mod bridge holds state, so an untouched vanilla save keeps the exact
    // pre-record tail byte-for-byte.
    append_mod_bridge_trailers(f);
    // WGS1 tucks beneath WBD1: the overworld world preset (flat layers, fixed
    // biome source, debug generator, non-default noise settings) persists like
    // vanilla's level.dat WorldGenSettings, and only a non-default preset emits
    // a byte. The decoded record is the fallback for a process that saves
    // without worldgen initialized.
    let worldgen_record = worldgen::overworld_save_record().or_else(|| {
        SAVED_WORLDGEN_RECORD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    });
    if let Some(record) = worldgen_record {
        append_worldgen_footer(f, &record);
    }
    // WBD1 rides alongside VER1 beneath the seed trailer and, like every other
    // additive footer, is emitted only when it would say something a default
    // save does not already imply.
    if let Some(border) = save_world_border_record() {
        append_world_border_footer(f, &border);
    }
    // WCF1 rides above WBD1. Unlike the other footers it is never elided:
    // vanilla's level.dat always writes `Difficulty`, and dropping the record
    // for a default-looking world would re-resolve difficulty from the host's
    // `difficulty=` on the next boot instead of the world's own value.
    if let Some(config) = save_world_config_record() {
        append_world_config_footer(f, &config);
    }
    // VER1 rides just beneath the seed trailer: `read_world_seed_footer` peels
    // both, so a reader that predates the record still sees its whole frame.
    // A native 1.21.1 save emits nothing, like the other default-only footers.
    if let Some(header) = save_version_header() {
        append_save_version_footer(f, &header);
    }
    append_world_seed_footer(f, WORLD_SEED.load(Ordering::Relaxed));
    if trace {
        // Entity-pool sizes ride the existing save trace so a future doubling
        // regression names the pool that grew instead of only showing a
        // multiply-retained payload. Locks are taken one at a time.
        let xp_rows = xps().lock().unwrap_or_else(|e| e.into_inner()).len();
        let drop_rows = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        let arrow_rows = arrows().lock().unwrap_or_else(|e| e.into_inner()).len();
        let bobber_rows = bobbers().lock().unwrap_or_else(|e| e.into_inner()).len();
        let pearl_rows = pearls().lock().unwrap_or_else(|e| e.into_inner()).len();
        let primed_rows = primed().lock().unwrap_or_else(|e| e.into_inner()).len();
        let falling_rows = falling().lock().unwrap_or_else(|e| e.into_inner()).len();
        let mob_rows = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        eprintln!(
            "[save-trace] payload bytes={} entities xp={} drops={} arrows={} bobbers={} pearls={} primed={} falling={} mobs={}",
            f.len(), xp_rows, drop_rows, arrow_rows, bobber_rows, pearl_rows, primed_rows,
            falling_rows, mob_rows
        );
    }
    // Keep full UUID records for players who go offline before the next save.
    *saved_players().lock().unwrap_or_else(|e| e.into_inner()) = players;
}

// ---------- save version header ----------
//
// Which Minecraft release a snapshot describes: its release name, the vanilla
// `DataVersion` integer and the network protocol version. Written as a VER1
// footer tucked just beneath the SED1 seed trailer — `read_world_seed_footer`
// peels both, so callers stripping the tail by hand (and every snapshot a
// pre-header build wrote) see the exact same bytes as before. Like the other
// additive footers, nothing is emitted for a native 1.21.1 save: the loader
// infers the same header from the record's absence.

const SAVE_VERSION_MAGIC: &[u8; 4] = b"VER1";

/// `(release name, vanilla DataVersion, network protocol)` for each milestone
/// the version table knows. The DataVersion column mirrors
/// `AnvilSchemaVersion`; the protocol column is the release's handshake number.
const SAVE_VERSION_TABLE: &[(&str, i32, i32)] = &[
    ("1.20.4", 3700, 765),
    ("1.20.6", 3839, 766),
    ("1.21", 3953, 767),
    ("1.21.1", 3955, 767),
    ("1.21.3", 4082, 768),
    ("1.21.4", 4189, 769),
    ("1.21.5", 4325, 770),
    ("26.3", 5023, 777),
];

/// The releases this build runs as: the two first-class targets of
/// `specs/multi-version-architecture.md` (`1.21.1` and `26.3`). The table
/// above can *describe* more milestones for diagnostics, but a running target
/// is only ever one of these — anything else fails closed to the 1.21.1
/// default.
const SAVE_TARGET_VERSIONS: &[&str] = &["1.21.1", "26.3"];

/// The save schema this build writes natively. The version header records it so
/// a future build can tell a save's vintage before parsing a byte of content.
/// Both numbers come from the canonical `megu_core::version` registry, so this
/// pair follows the 1.21.1 target instead of pinning a second copy of it.
const SAVE_DATA_VERSION_RUNNING: i32 = megu_core::version::TargetVersion::V1_21_1.data_version();
const SAVE_PROTOCOL_VERSION_RUNNING: i32 = megu_core::version::TargetVersion::V1_21_1.protocol();

#[derive(Clone, Debug, PartialEq, Eq)]
struct SaveVersionHeader {
    mc_version: String,
    data_version: i32,
    protocol_version: i32,
    /// The file carried no VER1 record and the defaults were inferred rather
    /// than read. Diagnostic only — never on the wire.
    inferred_legacy_header: bool,
}

impl SaveVersionHeader {
    /// The header a snapshot written before VER1 existed gets: the only save
    /// schema this codebase had at the time.
    fn v1_21_1() -> Self {
        SaveVersionHeader {
            mc_version: "1.21.1".to_owned(),
            data_version: SAVE_DATA_VERSION_RUNNING,
            protocol_version: SAVE_PROTOCOL_VERSION_RUNNING,
            inferred_legacy_header: false,
        }
    }

    /// `v1_21_1()` marked as inferred, for a file with no VER1 record.
    fn legacy() -> Self {
        SaveVersionHeader {
            inferred_legacy_header: true,
            ..Self::v1_21_1()
        }
    }

    /// The header for a named release, or `None` when the version table does
    /// not know the name: nobody may guess a DataVersion pair for a release
    /// the table cannot describe.
    fn for_mc_version(mc_version: &str) -> Option<Self> {
        let name = mc_version.trim();
        SAVE_VERSION_TABLE
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|&(_, data_version, protocol_version)| SaveVersionHeader {
                mc_version: name.to_owned(),
                data_version,
                protocol_version,
                inferred_legacy_header: false,
            })
    }
}

/// The MC release this process writes and loads natively:
/// `MEGU_TARGET_VERSION`, then the legacy `MEGU_MC_VERSION`, each
/// expected to name one of the two first-class targets
/// (`SAVE_TARGET_VERSIONS`). An unset, empty or unrecognized variable is
/// skipped with a warning — the 1.21.1 default is the only silent choice.
fn running_save_version() -> SaveVersionHeader {
    for var in ["MEGU_TARGET_VERSION", "MEGU_MC_VERSION"] {
        let Ok(name) = std::env::var(var) else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        match SaveVersionHeader::for_mc_version(name) {
            Some(header) if SAVE_TARGET_VERSIONS.contains(&name) => return header,
            _ => eprintln!(
                "[save] {var}=`{name}` is not a supported target (1.21.1 or 26.3); ignoring"
            ),
        }
    }
    SaveVersionHeader::v1_21_1()
}

/// The record new snapshots carry: `Some` when the running target is not the
/// native 1.21.1 schema, else `None`. Like every other additive footer here, a
/// record that would only restate the native defaults is never emitted — a
/// 1.21.1 save keeps the exact pre-header byte layout and its loader infers
/// the same values instead.
fn save_version_header() -> Option<SaveVersionHeader> {
    let running = running_save_version();
    (running != SaveVersionHeader::v1_21_1()).then_some(running)
}

/// How a snapshot's DataVersion relates to this build's save schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveVersionCompat {
    /// Same DataVersion as the running build.
    Exact,
    /// The file predates the running schema; the migration lanes own the
    /// upgrade. `delta` is how many DataVersions behind the file is.
    OlderUpgradeable { delta: i32 },
    /// The file names a DataVersion newer than this build knows — reported so
    /// a downgrade can never pass for a native save and silently drop content.
    NewerUnknown { file_dv: i32, running_dv: i32 },
}

fn classify_save_v2_version(
    header: &SaveVersionHeader,
    running_data_version: i32,
) -> SaveVersionCompat {
    let file_dv = header.data_version;
    match file_dv.cmp(&running_data_version) {
        std::cmp::Ordering::Equal => SaveVersionCompat::Exact,
        std::cmp::Ordering::Less => SaveVersionCompat::OlderUpgradeable {
            delta: running_data_version - file_dv,
        },
        std::cmp::Ordering::Greater => SaveVersionCompat::NewerUnknown {
            file_dv,
            running_dv: running_data_version,
        },
    }
}

/// The version record of the most recently decoded snapshot, for diagnostics.
static LOADED_SAVE_VERSION: Mutex<Option<SaveVersionHeader>> = Mutex::new(None);

/// `[schema u8][varint name len][name utf8][data_version i32][protocol i32]`,
/// framed `[body][body size u64][VER1]` like the other save-state footers.
fn append_save_version_footer(out: &mut Vec<u8>, header: &SaveVersionHeader) {
    let start = out.len();
    out.push(1); // VER1 schema version
    megu_core::varint::write_varlong_i64(header.mc_version.len() as i64, out);
    out.extend_from_slice(header.mc_version.as_bytes());
    save_numbers!(out, header.data_version, header.protocol_version);
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(SAVE_VERSION_MAGIC);
}

/// Peel just the seed trailer, leaving any VER1 record in place for a caller
/// that reads it. `read_world_seed_footer` is the full strip every existing
/// caller expects.
fn strip_world_seed_footer(payload: &[u8]) -> Result<(&[u8], Option<u64>), &'static str> {
    if !payload.ends_with(WORLD_SEED_MAGIC) {
        return Ok((payload, None));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated world seed footer")?;
    let seed = u64::from_be_bytes(
        payload[end..end + 8]
            .try_into()
            .map_err(|_| "truncated world seed footer")?,
    );
    Ok((&payload[..end], Some(seed)))
}

/// The VER1 record in `payload`, if present. The record sits just beneath the
/// seed trailer, so the trailer is lifted to reach it — this only reads, it
/// does not shorten `payload` for the caller: `read_world_seed_footer` is the
/// strip that hides VER1 exactly like a pre-header save does.
fn read_save_version_header(payload: &[u8]) -> Result<Option<SaveVersionHeader>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (_, body) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = SaveInput(body);
    if input.byte()? != 1 {
        return Err("unsupported save version header");
    }
    let name_len =
        usize::try_from(input.varint()?).map_err(|_| "invalid save version name")?;
    let mc_version = std::str::from_utf8(input.bytes(name_len)?)
        .map_err(|_| "invalid save version name")?
        .to_owned();
    let data_version = i32::from_be_bytes(input.take()?);
    let protocol_version = i32::from_be_bytes(input.take()?);
    if !input.0.is_empty() {
        return Err("trailing bytes in save version header");
    }
    Ok(Some(SaveVersionHeader {
        mc_version,
        data_version,
        protocol_version,
        inferred_legacy_header: false,
    }))
}

// ---------- world border record ----------
//
// The static world-border settings a snapshot carries alongside VER1: the
// vanilla `level.dat` `Border*` fields minus the in-flight lerp, which BRD1
// keeps owning. Written as a WBD1 footer beneath SED1 — `read_world_seed_footer`
// peels all three records — and emitted only when the live border differs from
// the vanilla defaults, so a default save keeps the exact pre-record layout.

const WORLD_BORDER_MAGIC: &[u8; 4] = b"WBD1";

#[derive(Clone, Copy, Debug, PartialEq)]
struct WorldBorderSave {
    center_x: f64,
    center_z: f64,
    diameter: f64,
    damage_per_block: f64,
    damage_safe_zone: f64,
    warning_blocks: i32,
    warning_time: i32,
}

/// The vanilla `level.dat` defaults: a border at the origin reaching the
/// world edge, 0.2 damage per block past a 5-block safe zone, warning 5
/// blocks out and 15 seconds ahead.
const WORLD_BORDER_SAVE_DEFAULT: WorldBorderSave = WorldBorderSave {
    center_x: 0.0,
    center_z: 0.0,
    diameter: WORLD_BORDER_MAX_SIZE,
    damage_per_block: 0.2,
    damage_safe_zone: 5.0,
    warning_blocks: 5,
    warning_time: 15,
};

/// The record new snapshots carry, or `None` when the live border is already
/// the vanilla default: the `new_size` target is the diameter that survives a
/// load, while BRD1 keeps the live interpolation.
fn save_world_border_record() -> Option<WorldBorderSave> {
    let border = *world_border().lock().unwrap_or_else(|e| e.into_inner());
    let record = WorldBorderSave {
        center_x: border.center_x,
        center_z: border.center_z,
        diameter: border.new_size,
        damage_per_block: border.damage_per_block,
        damage_safe_zone: border.damage_safe_zone,
        warning_blocks: border.warning_blocks,
        warning_time: border.warning_time_secs,
    };
    (record != WORLD_BORDER_SAVE_DEFAULT).then_some(record)
}

/// `[schema u8][center_x f64][center_z f64][diameter f64][damage f64]
/// [safe zone f64][warning blocks i32][warning time i32]`, framed
/// `[body][body size u64][WBD1]` like the other save-state footers.
fn append_world_border_footer(out: &mut Vec<u8>, border: &WorldBorderSave) {
    let start = out.len();
    out.push(1); // WBD1 schema version
    save_numbers!(
        out,
        border.center_x,
        border.center_z,
        border.diameter,
        border.damage_per_block,
        border.damage_safe_zone,
        border.warning_blocks,
        border.warning_time
    );
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLD_BORDER_MAGIC);
}

/// The WBD1 record in `payload`, if present. The record sits just beneath the
/// WCF1 record, which sits beneath VER1, which itself sits beneath the seed
/// trailer; this only reads — `read_world_seed_footer` is the strip that hides
/// WBD1 exactly like a pre-record save does.
fn read_world_border_footer(payload: &[u8]) -> Result<Option<WorldBorderSave>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = SaveInput(body);
    if input.byte()? != 1 {
        return Err("unsupported world border footer");
    }
    let border = WorldBorderSave {
        center_x: input.f64()?,
        center_z: input.f64()?,
        diameter: input.f64()?,
        damage_per_block: input.f64()?,
        damage_safe_zone: input.f64()?,
        warning_blocks: i32::from_be_bytes(input.take()?),
        warning_time: i32::from_be_bytes(input.take()?),
    };
    if !input.0.is_empty() {
        return Err("trailing bytes in world border footer");
    }
    Ok(Some(border))
}

/// Install a WBD1 record as the live border: the diameter is the settled
/// target, so a saved lerp completes on load while BRD1 keeps any still-live
/// transition in saves that carry both records.
fn apply_saved_world_border(border: &WorldBorderSave) {
    *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState {
        center_x: border.center_x,
        center_z: border.center_z,
        old_size: border.diameter,
        new_size: border.diameter,
        lerp_start_ms: border_now_ms(),
        lerp_duration_ms: 0,
        damage_per_block: border.damage_per_block,
        damage_safe_zone: border.damage_safe_zone,
        warning_blocks: border.warning_blocks,
        warning_time_secs: border.warning_time,
        absolute_max_size: WORLD_BORDER_MAX_CENTER,
    };
}

// ---------- world config record ----------
//
// The `level.dat` world settings that are neither a live gameplay counter nor a
// gamerule: `hardcore`, `DifficultyLocked`, `allowCommands` and `Difficulty`.
// Vanilla keeps them in level.dat, so a server hosting a vanilla world must
// write the same values back — exporting a fresh world's constants instead
// silently demotes a hardcore world to a normal one with cheats on, and
// dropping `Difficulty` silently re-resolves it from the host's
// `difficulty=` on the next boot. Written as a schema-2 WCF1 footer above
// WBD1 on every save; schema-1 records (no difficulty byte) still read.

const WORLD_CONFIG_MAGIC: &[u8; 4] = b"WCF1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WorldConfigSave {
    hardcore: bool,
    difficulty_locked: bool,
    allow_commands: bool,
    /// Vanilla `level.dat` `Difficulty`: travels with the world, so a
    /// `/difficulty` change survives restarts and the value follows the world
    /// to whatever host opens it. `None` only for schema-1 records written
    /// before difficulty was persisted — those fall back to the boot-time
    /// `difficulty=` resolution, the best a legacy save can do.
    difficulty: Option<u8>,
}

/// The values a world that never imported a `level.dat` carried before the
/// record existed: normal flags and no persisted difficulty.
const WORLD_CONFIG_SAVE_DEFAULT: WorldConfigSave = WorldConfigSave {
    hardcore: false,
    difficulty_locked: false,
    allow_commands: true,
    difficulty: None,
};

fn live_world_config() -> WorldConfigSave {
    WorldConfigSave {
        hardcore: HARDCORE.load(Ordering::Relaxed),
        difficulty_locked: DIFFICULTY_LOCKED.load(Ordering::Relaxed) != 0,
        allow_commands: ALLOW_COMMANDS.load(Ordering::Relaxed),
        difficulty: Some(DIFFICULTY.load(Ordering::Relaxed).min(3)),
    }
}

/// The record new snapshots carry. Vanilla's `level.dat` always writes
/// `Difficulty`, so schema 2 always carries it: eliding the record for a
/// default-looking world would silently re-resolve difficulty from the
/// host's `difficulty=` on the next boot, losing the world's own value
/// whenever the world moves or the host configuration changes.
fn save_world_config_record() -> Option<WorldConfigSave> {
    Some(live_world_config())
}

/// Schema 2: `[schema u8][hardcore u8][difficulty locked u8][allow commands u8][difficulty u8]`,
/// framed `[body][body size u64][WCF1]` like the other save-state footers.
/// Schema 1 lacked the difficulty byte.
fn append_world_config_footer(out: &mut Vec<u8>, config: &WorldConfigSave) {
    let start = out.len();
    out.push(2); // WCF1 schema version
    out.push(u8::from(config.hardcore));
    out.push(u8::from(config.difficulty_locked));
    out.push(u8::from(config.allow_commands));
    out.push(config.difficulty.unwrap_or(1).min(3));
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLD_CONFIG_MAGIC);
}

/// The WCF1 record in `payload`, if present. The record sits just beneath the
/// VER1 record, which itself sits beneath the seed trailer; this only reads —
/// `read_world_seed_footer` is the strip that hides WCF1 exactly like a
/// pre-record save does.
fn read_world_config_footer(payload: &[u8]) -> Result<Option<WorldConfigSave>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = SaveInput(body);
    let schema = input.byte()?;
    if schema != 1 && schema != 2 {
        return Err("unsupported world config footer");
    }
    // Vanilla writes each field as a 0/1 byte; anything else is a corrupt
    // record rather than a truthy flag.
    let flag = |raw: u8| -> Result<bool, &'static str> {
        match raw {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid world config footer flag"),
        }
    };
    let hardcore = flag(input.byte()?)?;
    let difficulty_locked = flag(input.byte()?)?;
    let allow_commands = flag(input.byte()?)?;
    let difficulty = if schema == 2 {
        let raw = input.byte()?;
        if raw > 3 {
            return Err("invalid world config footer difficulty");
        }
        Some(raw)
    } else {
        None
    };
    if !input.0.is_empty() {
        return Err("trailing bytes in world config footer");
    }
    Ok(Some(WorldConfigSave {
        hardcore,
        difficulty_locked,
        allow_commands,
        difficulty,
    }))
}

/// Install a WCF1 record as the live world settings. A save without the record
/// was written by a build that only knew the constants, so it means exactly
/// those defaults.
fn apply_saved_world_config(config: Option<WorldConfigSave>) {
    let config = config.unwrap_or(WORLD_CONFIG_SAVE_DEFAULT);
    HARDCORE.store(config.hardcore, Ordering::Relaxed);
    DIFFICULTY_LOCKED.store(u8::from(config.difficulty_locked), Ordering::Relaxed);
    ALLOW_COMMANDS.store(config.allow_commands, Ordering::Relaxed);
    // A persisted difficulty overrides the boot-time `difficulty=`
    // resolution, exactly like vanilla's `level.dat` beating the
    // server.properties value once the world exists. Legacy records carry
    // no difficulty, so the boot resolution stands for them.
    if let Some(difficulty) = config.difficulty {
        DIFFICULTY.store(difficulty, Ordering::Relaxed);
    }
}

// ---------- world generator record ----------
//
// The overworld world preset — vanilla level.dat's `WorldGenSettings` generator
// choice (`level-type`/`generator-settings`, or an imported world's persisted
// settings): flat layers, the fixed biome source, the debug generator and
// non-default noise settings all persist here so a restart regenerates the
// same world. The body is produced by `worldgen::overworld_save_record`;
// worldgen owns the semantics and this footer only frames them. WGS1 tucks
// beneath WBD1 — appended before it, so it sits deeper in the tail — and is
// emitted only for a non-default preset, keeping a normal save's tail
// byte-for-byte the pre-record layout.

const WORLDGEN_MAGIC: &[u8; 4] = b"WGS1";

/// The WGS1 body the last decoded save carried. `decode_world_payload` records
/// it so a process that rewrites a save without ever running
/// `worldgen::init_overworld` (snapshot restore, `megu-world-migrate`) still
/// emits the generator choice instead of silently dropping it.
static SAVED_WORLDGEN_RECORD: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);

/// `[schema u8][worldgen record]`, framed `[body][body size u64][WGS1]` like
/// the other save-state footers.
fn append_worldgen_footer(out: &mut Vec<u8>, record: &[u8]) {
    let start = out.len();
    out.push(1); // WGS1 schema version
    out.extend_from_slice(record);
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLDGEN_MAGIC);
}

/// The WGS1 record body in `payload`, if present — the worldgen-owned bytes
/// after the schema byte. Sits beneath WBD1/WCF1/VER1 and the seed trailer.
fn read_worldgen_footer(payload: &[u8]) -> Result<Option<&[u8]>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLDGEN_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = SaveInput(body);
    if input.byte()? != 1 {
        return Err("unsupported world generator footer");
    }
    // Everything after the schema byte is the worldgen-owned record; its own
    // decoder validates the shape.
    Ok(Some(input.0))
}

/// The overworld worldgen record an existing save carries, read before
/// `worldgen::init_overworld` — the boot-time counterpart of
/// [`load_world_seed_in`]. `Ok(None)` for a missing save or a pre-record
/// (normal-preset) world.
pub(crate) fn load_worldgen_save_in(
    dir: &std::path::Path,
) -> Result<Option<Vec<u8>>, &'static str> {
    let path = dim_overlay_path(dir, DimId::Overworld);
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("failed to read world save"),
    };
    let payload = unwrap_world_payload(raw)?;
    Ok(read_worldgen_footer(&payload)?.map(<[u8]>::to_vec))
}

fn append_world_seed_footer(out: &mut Vec<u8>, seed: u64) {
    out.extend_from_slice(&seed.to_be_bytes());
    out.extend_from_slice(WORLD_SEED_MAGIC);
}

fn read_world_seed_footer(payload: &[u8]) -> Result<(&[u8], Option<u64>), &'static str> {
    let (payload, seed) = strip_world_seed_footer(payload)?;
    // The VER1 record rides just beneath the seed trailer, WCF1 beneath VER1,
    // WBD1 beneath WCF1 and WGS1 beneath WBD1: peel all four too, so callers
    // that strip the tail by hand see the same boundary a pre-record save had.
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLDGEN_MAGIC)?;
    Ok((payload, seed))
}

fn load_world_seed_in(dir: &std::path::Path) -> Result<Option<u64>, &'static str> {
    let path = dim_overlay_path(dir, DimId::Overworld);
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("failed to read world save"),
    };
    let payload = unwrap_world_payload(raw)?;
    let (_, seed) = read_world_seed_footer(&payload)?;
    Ok(seed)
}

fn resolve_world_seed(requested: Option<u64>, saved: Option<u64>) -> Result<u64, &'static str> {
    match (requested, saved) {
        (Some(requested), Some(saved)) if requested != saved => {
            Err("MEGU_SEED does not match the saved world seed")
        }
        (Some(requested), _) => Ok(requested),
        (None, Some(saved)) => Ok(saved),
        (None, None) => Ok(0),
    }
}

// One dimension byte per legacy entity record in the same ordinal order.
const MOB_DIM_MAGIC: &[u8; 4] = b"MDM1";
const DROP_DIM_MAGIC: &[u8; 4] = b"DDM1";
const XP_DIM_MAGIC: &[u8; 4] = b"XDM1";

fn append_entity_dimensions_footer(out: &mut Vec<u8>, dimensions: &[DimId], magic: &[u8; 4]) {
    if dimensions.iter().all(|dim| *dim == DimId::Overworld) {
        return;
    }
    out.extend(dimensions.iter().map(|dim| legacy_dim_byte(*dim)));
    out.extend_from_slice(&(dimensions.len() as u64).to_be_bytes());
    out.extend_from_slice(magic);
}

fn read_entity_dimensions_footer<'a>(
    payload: &'a [u8],
    magic: &[u8; 4],
    max_count: usize,
    truncated_err: &'static str,
    size_err: &'static str,
    dim_err: &'static str,
) -> Result<(&'a [u8], Vec<DimId>), &'static str> {
    if !payload.ends_with(magic) {
        return Ok((payload, Vec::new()));
    }
    let end = payload.len().checked_sub(12).ok_or(truncated_err)?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| size_err)?;
    if !(1..=max_count).contains(&size) {
        return Err(size_err);
    }
    let start = end.checked_sub(size).ok_or(size_err)?;
    let dimensions = payload[start..end]
        .iter()
        .map(|byte| DimId::from_index(usize::from(*byte)).ok_or(dim_err))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((&payload[..start], dimensions))
}

fn append_mob_dimensions_footer(out: &mut Vec<u8>, dimensions: &[DimId]) {
    append_entity_dimensions_footer(out, dimensions, MOB_DIM_MAGIC);
}

fn read_mob_dimensions_footer(payload: &[u8]) -> Result<(&[u8], Vec<DimId>), &'static str> {
    read_entity_dimensions_footer(
        payload,
        MOB_DIM_MAGIC,
        MOB_CAP,
        "truncated mob dimension footer",
        "invalid mob dimension footer size",
        "invalid mob dimension",
    )
}

fn append_drop_dimensions_footer(out: &mut Vec<u8>, dimensions: &[DimId]) {
    append_entity_dimensions_footer(out, dimensions, DROP_DIM_MAGIC);
}

fn read_drop_dimensions_footer(payload: &[u8]) -> Result<(&[u8], Vec<DimId>), &'static str> {
    read_entity_dimensions_footer(
        payload,
        DROP_DIM_MAGIC,
        SERIALIZED_DROP_CEILING,
        "truncated drop dimension footer",
        "invalid drop dimension footer size",
        "invalid drop dimension",
    )
}

fn append_xp_dimensions_footer(out: &mut Vec<u8>, dimensions: &[DimId]) {
    append_entity_dimensions_footer(out, dimensions, XP_DIM_MAGIC);
}

fn read_xp_dimensions_footer(payload: &[u8]) -> Result<(&[u8], Vec<DimId>), &'static str> {
    read_entity_dimensions_footer(
        payload,
        XP_DIM_MAGIC,
        SERIALIZED_XP_ORB_CEILING,
        "truncated xp dimension footer",
        "invalid xp dimension footer size",
        "invalid xp dimension",
    )
}

// Non-Overworld signs and player dimensions. The body is `[sign count][signs][player count][players]`,
// framed by `[body size u64][DIM1]` exactly like the drop-owners footer. A `DimId` byte is validated on
// read with `DimId::from_index`, so an unknown dimension fails closed instead of being silently
// mapped to the Overworld.
const DIM_FOOTER_LEN: usize = 12;
const DIM_MAGIC: &[u8; 4] = b"DIM1";
/// `(dim, x, y, z, facing, lines)` — one sign parked in a non-Overworld
/// dimension.
type DimSignRecord = (DimId, i32, i32, i32, u8, [String; 4]);
/// `(name, dim)` — the dimension a player logged out in.
type DimPlayerRecord = (String, DimId);
/// What `read_dim_footer` peels off: the remaining payload plus the two
/// record tables.
type DimFooterRecords<'a> = (&'a [u8], Vec<DimSignRecord>, Vec<DimPlayerRecord>);
fn append_dim_footer(
    out: &mut Vec<u8>,
    signs: &[DimSignRecord],
    players: &[DimPlayerRecord],
) {
    let start = out.len();
    out.extend_from_slice(&(signs.len() as u32).to_be_bytes());
    for &(dim, x, y, z, front, ref lines) in signs {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        out.push(front);
        for l in lines.iter() {
            out.extend_from_slice(&(l.len() as u16).to_be_bytes());
            out.extend_from_slice(l.as_bytes());
        }
    }
    out.extend_from_slice(&(players.len() as u32).to_be_bytes());
    for (name, dim) in players {
        out.push(dim.index() as u8);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(DIM_MAGIC);
}
fn read_dim_footer(payload: &[u8]) -> Result<DimFooterRecords<'_>, &'static str> {
    if !payload.ends_with(DIM_MAGIC) {
        return Ok((payload, Vec::new(), Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(DIM_FOOTER_LEN)
        .ok_or("truncated dimension footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid dimension footer size")?;
    // Two u32 counts are the smallest possible body.
    if size < 8 {
        return Err("invalid dimension footer size");
    }
    let start = end.checked_sub(size).ok_or("invalid dimension footer size")?;
    let mut input = &payload[start..end];
    let read_dim = |input: &mut &[u8]| -> Result<DimId, &'static str> {
        let b = *input.first().ok_or("truncated dimension tag")?;
        *input = &input[1..];
        DimId::from_index(b as usize).ok_or("invalid dimension tag")
    };
    let n = u32::from_be_bytes(
        input
            .get(..4)
            .ok_or("truncated dimension sign count")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    input = &input[4..];
    // Each sign has at least 1 dim + 13 position/front + 4 * 2 empty line lengths = 22 bytes.
    if n > input.len() / 22 {
        return Err("invalid dimension sign count");
    }
    let mut signs = Vec::with_capacity(n);
    for _ in 0..n {
        let dim = read_dim(&mut input)?;
        let pos = input.get(..13).ok_or("truncated dimension sign position")?;
        let x = i32::from_be_bytes(pos[..4].try_into().unwrap_or_default());
        let y = i32::from_be_bytes(pos[4..8].try_into().unwrap_or_default());
        let z = i32::from_be_bytes(pos[8..12].try_into().unwrap_or_default());
        let front = pos[12];
        input = &input[13..];
        let mut lines: [String; 4] = Default::default();
        for l in lines.iter_mut() {
            let nl = u16::from_be_bytes(
                input
                    .get(..2)
                    .ok_or("truncated dimension sign line length")?
                    .try_into()
                    .unwrap_or_default(),
            ) as usize;
            input = &input[2..];
            if input.len() < nl {
                return Err("truncated dimension sign line");
            }
            *l = String::from_utf8_lossy(&input[..nl]).to_string();
            input = &input[nl..];
        }
        signs.push((dim, x, y, z, front, lines));
    }
    let pn = u32::from_be_bytes(
        input
            .get(..4)
            .ok_or("truncated dimension player count")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    input = &input[4..];
    // Each player has at least 1 dim + 2 name length + 0 name bytes = 3 bytes.
    if pn > input.len() / 3 {
        return Err("invalid dimension player count");
    }
    let mut players = Vec::with_capacity(pn);
    for _ in 0..pn {
        let dim = read_dim(&mut input)?;
        let nl = u16::from_be_bytes(
            input
                .get(..2)
                .ok_or("truncated dimension player name length")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        input = &input[2..];
        if input.len() < nl {
            return Err("truncated dimension player name");
        }
        let name = String::from_utf8_lossy(&input[..nl]).to_string();
        input = &input[nl..];
        players.push((name, dim));
    }
    if !input.is_empty() {
        return Err("invalid dimension footer tail");
    }
    Ok((&payload[..start], signs, players))
}

/// Non-Overworld block containers, furnaces, crops (and their pending loot) ride in this footer.
/// The legacy sections keep their exact wire layout and hold the Overworld's entries only, so an
/// Overworld-only save emits nothing here and stays byte-for-byte identical to the old file.
const DIM2_FOOTER_LEN: usize = 12;
const DIM2_MAGIC: &[u8; 4] = b"DIM2";
#[derive(Default)]
struct Dim2Entries {
    chests: Vec<(DimBlockPos, HashMap<i16, Stack>)>,
    furnaces: Vec<(DimBlockPos, Furnace)>,
    crops: Vec<(DimBlockPos, u8)>,
    loot: Vec<(DimBlockPos, PendingBlockLoot)>,
}
impl Dim2Entries {
    fn is_empty(&self) -> bool {
        self.chests.is_empty()
            && self.furnaces.is_empty()
            && self.crops.is_empty()
            && self.loot.is_empty()
    }
}
fn append_dim2_footer(out: &mut Vec<u8>, entries: &Dim2Entries) {
    use crate::generation_payload::ContainerKind;
    let start = out.len();
    out.extend_from_slice(&(entries.chests.len() as u32).to_be_bytes());
    for ((dim, x, y, z), slots) in &entries.chests {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        write_stack_table(out, slots);
    }
    out.extend_from_slice(&(entries.furnaces.len() as u32).to_be_bytes());
    for ((dim, x, y, z), fr) in &entries.furnaces {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        write_furnace_state(out, fr);
    }
    out.extend_from_slice(&(entries.crops.len() as u32).to_be_bytes());
    for ((dim, x, y, z), age) in &entries.crops {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        out.push(*age);
    }
    out.extend_from_slice(&(entries.loot.len() as u32).to_be_bytes());
    for ((dim, x, y, z), entry) in &entries.loot {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        match entry.kind {
            ContainerKind::Chest => out.push(0),
            ContainerKind::Furnace => out.push(1),
            ContainerKind::BlockContainer(size) => {
                out.push(2);
                out.push(size);
            }
        }
        let table = entry.loot_table.as_bytes();
        let tlen = table.len().min(u16::MAX as usize);
        out.extend_from_slice(&(tlen as u16).to_be_bytes());
        out.extend_from_slice(&table[..tlen]);
        if let Some(seed) = entry.loot_seed {
            out.push(1);
            out.extend_from_slice(&seed.to_be_bytes());
        } else {
            out.push(0);
        }
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(DIM2_MAGIC);
}
/// `DimId::from_index` is the fail-closed gate: an unknown tag, or an Overworld tag in a footer
/// that is only supposed to carry the other dimensions, is an error rather than a silent
/// relocation into the Overworld.
fn read_dim2_dim(body: &[u8], p: &mut usize) -> Result<DimId, &'static str> {
    let b = *body.get(*p).ok_or("truncated DIM2 dimension tag")?;
    *p += 1;
    let dim = DimId::from_index(b as usize).ok_or("invalid DIM2 dimension tag")?;
    if dim == DimId::Overworld {
        return Err("Overworld entry in DIM2 footer");
    }
    Ok(dim)
}
fn read_dim2_pos(body: &[u8], p: &mut usize) -> Result<DimBlockPos, &'static str> {
    let dim = read_dim2_dim(body, p)?;
    let raw = body
        .get(*p..*p + 12)
        .ok_or("truncated DIM2 position")?;
    *p += 12;
    Ok((
        dim,
        i32::from_be_bytes(raw[0..4].try_into().unwrap_or_default()),
        i32::from_be_bytes(raw[4..8].try_into().unwrap_or_default()),
        i32::from_be_bytes(raw[8..12].try_into().unwrap_or_default()),
    ))
}
fn read_dim2_count(body: &[u8], p: &mut usize, min_entry: usize) -> Result<usize, &'static str> {
    let n = u32::from_be_bytes(
        body.get(*p..*p + 4)
            .ok_or("truncated DIM2 count")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    *p += 4;
    if n > body.len().saturating_sub(*p) / min_entry {
        return Err("invalid DIM2 count");
    }
    Ok(n)
}
fn read_dim2_footer(payload: &[u8]) -> Result<(&[u8], Dim2Entries), &'static str> {
    if !payload.ends_with(DIM2_MAGIC) {
        return Ok((payload, Dim2Entries::default()));
    }
    // Four u32 counts make the smallest possible body.
    let end = payload
        .len()
        .checked_sub(DIM2_FOOTER_LEN)
        .ok_or("truncated DIM2 footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid DIM2 footer size")?;
    if size < 16 {
        return Err("invalid DIM2 footer size");
    }
    let start = end.checked_sub(size).ok_or("invalid DIM2 footer size")?;
    let body = &payload[start..end];
    let mut p = 0usize;
    let mut out = Dim2Entries::default();
    let n = read_dim2_count(body, &mut p, 14)?;
    for _ in 0..n {
        let pos = read_dim2_pos(body, &mut p)?;
        let slots = read_stack_table(body, &mut p, true);
        out.chests.push((pos, slots));
    }
    let n = read_dim2_count(body, &mut p, 14)?;
    for _ in 0..n {
        let pos = read_dim2_pos(body, &mut p)?;
        let fr = read_furnace_state(body, &mut p, true, false)
            .ok_or("truncated DIM2 furnace")?;
        out.furnaces.push((pos, fr));
    }
    let n = read_dim2_count(body, &mut p, 14)?;
    for _ in 0..n {
        let pos = read_dim2_pos(body, &mut p)?;
        let age = *body.get(p).ok_or("truncated DIM2 crop age")?;
        p += 1;
        out.crops.push((pos, age));
    }
    {
        use crate::generation_payload::ContainerKind;
        let n = read_dim2_count(body, &mut p, 17)?;
        for _ in 0..n {
            let pos = read_dim2_pos(body, &mut p)?;
            let tag = *body.get(p).ok_or("truncated DIM2 loot kind")?;
            p += 1;
            let kind = match tag {
                0 => ContainerKind::Chest,
                1 => ContainerKind::Furnace,
                2 => {
                    let sz = *body.get(p).ok_or("truncated DIM2 loot size")?;
                    p += 1;
                    ContainerKind::BlockContainer(sz)
                }
                _ => return Err("invalid DIM2 loot kind"),
            };
            let tlen = u16::from_be_bytes(
                body.get(p..p + 2)
                    .ok_or("truncated DIM2 loot table length")?
                    .try_into()
                    .unwrap_or_default(),
            ) as usize;
            p += 2;
            let table = body.get(p..p + tlen).ok_or("truncated DIM2 loot table")?;
            p += tlen;
            let loot_table = String::from_utf8_lossy(table).to_string();
            let has_seed = *body.get(p).ok_or("truncated DIM2 loot seed flag")?;
            p += 1;
            let loot_seed = match has_seed {
                0 => None,
                1 => {
                    let s = i64::from_be_bytes(
                        body.get(p..p + 8)
                            .ok_or("truncated DIM2 loot seed")?
                            .try_into()
                            .unwrap_or_default(),
                    );
                    p += 8;
                    Some(s)
                }
                _ => return Err("invalid DIM2 loot seed flag"),
            };
            out.loot.push((
                pos,
                PendingBlockLoot {
                    kind,
                    loot_table,
                    loot_seed,
                },
            ));
        }
    }
    if p != body.len() {
        return Err("invalid DIM2 footer tail");
    }
    Ok((&payload[..start], out))
}

// ---------- custom-dimension extension (DXT1) ----------
//
// Custom dimensions have no stable slot: a datapack added, removed or reordered
// between restarts moves every index at or above the first custom slot, so the
// one-byte `DimId` encoding the other footers use cannot name one. Every record a
// custom dimension owns rides here instead, keyed by its canonical
// `"namespace:path"` string. The footer is written last, so a save without a
// custom dimension keeps every byte of the legacy layout — and every earlier
// footer's position — exactly where it was.
//
// Version 1 body layout:
//   u8 version(=1)
//   varint overlay count, then per dimension `u16 key`, `u32 table_len`, the
//     overlay table `save_dim_overlay_into` writes verbatim
//   varint pos_store count, then `u16 name` + `u16 key` player-dimension fixes
//   varint saved-player count, then `uuid` + `u8 flags` (bit0 position,
//     bit1 respawn) + `u16 key` per set flag
//   varint mob count, then `varint ordinal` + `u16 key`
//   varint raid count, then `varint ordinal` + `u16 key`
//   u32 sign count, then `u16 key` + xyz + front + four `u16` lines
//   u32 chest count, then `u16 key` + xyz + stack table
//   u32 furnace count, then `u16 key` + xyz + furnace state
//   u32 crop count, then `u16 key` + xyz + `u8` age
//   u32 loot count, then `u16 key` + xyz + loot record
//   u32 brewing count, then `u16 key` + xyz + stack table + fuel + `i32` timer
//   u32 block-entity count, then `u16 key` + xyz + `u32` state + `u32`-framed NBT
//   u64 body size, "DXT1"
const DXT_MAGIC: &[u8; 4] = b"DXT1";

/// `(key, x, y, z, slots)` — a parked chest-like container outside the
/// Overworld.
type DxtChestRecord = (String, i32, i32, i32, HashMap<i16, Stack>);
/// `(key, x, y, z, slots, fuel, brew time)` — a parked brewing stand.
type DxtBrewingRecord = (String, i32, i32, i32, HashMap<i16, Stack>, u8, u16);

#[derive(Default)]
struct DxtEntries {
    overlays: Vec<(String, Vec<u8>)>,
    players: Vec<(String, String)>,
    saved_players: Vec<([u8; 16], Option<String>, Option<String>)>,
    mob_dims: Vec<(u32, String)>,
    raid_dims: Vec<(u32, String)>,
    signs: Vec<(String, i32, i32, i32, u8, [String; 4])>,
    chests: Vec<DxtChestRecord>,
    furnaces: Vec<(String, i32, i32, i32, Furnace)>,
    crops: Vec<(String, i32, i32, i32, u8)>,
    loot: Vec<(String, i32, i32, i32, PendingBlockLoot)>,
    brewing: Vec<DxtBrewingRecord>,
    block_entities: Vec<(String, i32, i32, i32, u32, nbt::Tag)>,
}

impl DxtEntries {
    fn is_empty(&self) -> bool {
        self.overlays.is_empty()
            && self.players.is_empty()
            && self.saved_players.is_empty()
            && self.mob_dims.is_empty()
            && self.raid_dims.is_empty()
            && self.signs.is_empty()
            && self.chests.is_empty()
            && self.furnaces.is_empty()
            && self.crops.is_empty()
            && self.loot.is_empty()
            && self.brewing.is_empty()
            && self.block_entities.is_empty()
    }
}

/// The one-byte save encoding for a dimension whose records live in a legacy
/// footer. A custom dimension's records never reach those footers — they ride
/// DXT1 by name — so the byte is a placeholder the reader never sees; `0` keeps
/// it deterministic.
fn legacy_dim_byte(dim: DimId) -> u8 {
    if dim.is_vanilla() {
        dim.index() as u8
    } else {
        0
    }
}

/// A dimension's canonical `"namespace:path"` — the identity DXT1 records carry.
fn dim_key(dim: DimId) -> String {
    dim.dimension_id().to_string()
}

/// Resolve a DXT1 dimension name. A datapack dropped between restarts leaves the
/// key unresolvable; the record is skipped with a diagnostic rather than silently
/// relocated into the Overworld.
fn dxt_dim(key: &str) -> Option<DimId> {
    let dim = DimId::parse_dimension_id(key);
    if dim.is_none() {
        eprintln!("[spine] save references unregistered dimension {key}: skipping its records");
    }
    dim
}

fn write_dxt_key(out: &mut Vec<u8>, key: &str) {
    out.extend_from_slice(&(key.len() as u16).to_be_bytes());
    out.extend_from_slice(key.as_bytes());
}

fn read_dxt_key<'a>(body: &'a [u8], p: &mut usize) -> Result<&'a str, &'static str> {
    let len = u16::from_be_bytes(
        body.get(*p..*p + 2)
            .ok_or("truncated DXT key length")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    *p += 2;
    let key = body.get(*p..*p + len).ok_or("truncated DXT key")?;
    *p += len;
    std::str::from_utf8(key).map_err(|_| "invalid DXT key")
}

fn write_dxt_pos(out: &mut Vec<u8>, key: &str, x: i32, y: i32, z: i32) {
    write_dxt_key(out, key);
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out.extend_from_slice(&z.to_be_bytes());
}

fn read_dxt_pos<'a>(
    body: &'a [u8],
    p: &mut usize,
) -> Result<(&'a str, i32, i32, i32), &'static str> {
    let key = read_dxt_key(body, p)?;
    let raw = body.get(*p..*p + 12).ok_or("truncated DXT position")?;
    *p += 12;
    Ok((
        key,
        i32::from_be_bytes(raw[0..4].try_into().unwrap_or_default()),
        i32::from_be_bytes(raw[4..8].try_into().unwrap_or_default()),
        i32::from_be_bytes(raw[8..12].try_into().unwrap_or_default()),
    ))
}

fn append_dxt_footer(out: &mut Vec<u8>, entries: &DxtEntries) {
    use crate::generation_payload::ContainerKind;
    // A save with no custom-dimension state emits no footer at all — vanilla
    // worlds keep the exact legacy byte layout.
    if entries.is_empty() {
        return;
    }
    let start = out.len();
    out.push(1); // version
    megu_core::varint::write_varlong_i64(entries.overlays.len() as i64, out);
    for (key, table) in &entries.overlays {
        write_dxt_key(out, key);
        out.extend_from_slice(&(table.len() as u32).to_be_bytes());
        out.extend_from_slice(table);
    }
    megu_core::varint::write_varlong_i64(entries.players.len() as i64, out);
    for (name, key) in &entries.players {
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        write_dxt_key(out, key);
    }
    megu_core::varint::write_varlong_i64(entries.saved_players.len() as i64, out);
    for (uuid, position, respawn) in &entries.saved_players {
        out.extend_from_slice(uuid);
        out.push(
            u8::from(position.is_some()) | (u8::from(respawn.is_some()) << 1),
        );
        for key in [position, respawn].into_iter().flatten() {
            write_dxt_key(out, key);
        }
    }
    megu_core::varint::write_varlong_i64(entries.mob_dims.len() as i64, out);
    for (ordinal, key) in &entries.mob_dims {
        megu_core::varint::write_varlong_i64(i64::from(*ordinal), out);
        write_dxt_key(out, key);
    }
    megu_core::varint::write_varlong_i64(entries.raid_dims.len() as i64, out);
    for (ordinal, key) in &entries.raid_dims {
        megu_core::varint::write_varlong_i64(i64::from(*ordinal), out);
        write_dxt_key(out, key);
    }
    out.extend_from_slice(&(entries.signs.len() as u32).to_be_bytes());
    for (key, x, y, z, front, lines) in &entries.signs {
        write_dxt_pos(out, key, *x, *y, *z);
        out.push(*front);
        for line in lines {
            out.extend_from_slice(&(line.len() as u16).to_be_bytes());
            out.extend_from_slice(line.as_bytes());
        }
    }
    out.extend_from_slice(&(entries.chests.len() as u32).to_be_bytes());
    for (key, x, y, z, slots) in &entries.chests {
        write_dxt_pos(out, key, *x, *y, *z);
        write_stack_table(out, slots);
    }
    out.extend_from_slice(&(entries.furnaces.len() as u32).to_be_bytes());
    for (key, x, y, z, fr) in &entries.furnaces {
        write_dxt_pos(out, key, *x, *y, *z);
        write_furnace_state(out, fr);
    }
    out.extend_from_slice(&(entries.crops.len() as u32).to_be_bytes());
    for (key, x, y, z, age) in &entries.crops {
        write_dxt_pos(out, key, *x, *y, *z);
        out.push(*age);
    }
    out.extend_from_slice(&(entries.loot.len() as u32).to_be_bytes());
    for (key, x, y, z, entry) in &entries.loot {
        write_dxt_pos(out, key, *x, *y, *z);
        match entry.kind {
            ContainerKind::Chest => out.push(0),
            ContainerKind::Furnace => out.push(1),
            ContainerKind::BlockContainer(size) => {
                out.push(2);
                out.push(size);
            }
        }
        let table = entry.loot_table.as_bytes();
        let tlen = table.len().min(u16::MAX as usize);
        out.extend_from_slice(&(tlen as u16).to_be_bytes());
        out.extend_from_slice(&table[..tlen]);
        if let Some(seed) = entry.loot_seed {
            out.push(1);
            out.extend_from_slice(&seed.to_be_bytes());
        } else {
            out.push(0);
        }
    }
    out.extend_from_slice(&(entries.brewing.len() as u32).to_be_bytes());
    for (key, x, y, z, slots, fuel, remaining) in &entries.brewing {
        write_dxt_pos(out, key, *x, *y, *z);
        write_stack_table(out, slots);
        out.push(*fuel);
        out.extend_from_slice(&remaining.to_be_bytes());
    }
    out.extend_from_slice(&(entries.block_entities.len() as u32).to_be_bytes());
    for (key, x, y, z, state, tag) in &entries.block_entities {
        write_dxt_pos(out, key, *x, *y, *z);
        out.extend_from_slice(&state.to_be_bytes());
        let encoded =
            nbt::write_named(&nbt::NbtString::text(""), tag).expect("block entity NBT must encode");
        out.extend_from_slice(&(encoded.len() as u32).to_be_bytes());
        out.extend_from_slice(&encoded);
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(DXT_MAGIC);
}

fn read_dxt_footer(payload: &[u8]) -> Result<(&[u8], DxtEntries), &'static str> {
    if !payload.ends_with(DXT_MAGIC) {
        return Ok((payload, DxtEntries::default()));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated DXT footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid DXT footer size")?;
    let start = end.checked_sub(size).ok_or("invalid DXT footer size")?;
    let body = &payload[start..end];
    let mut p = 0usize;
    let mut out = DxtEntries::default();
    let version = *body.get(p).ok_or("truncated DXT footer")?;
    p += 1;
    if version != 1 {
        return Err("unsupported DXT version");
    }
    let mut input = SaveInput(&body[p..]);
    let overlay_count = input.var_count(10)?;
    p = body.len() - input.0.len();
    for _ in 0..overlay_count {
        let key = read_dxt_key(body, &mut p)?.to_string();
        let tlen = u32::from_be_bytes(
            body.get(p..p + 4)
                .ok_or("truncated DXT overlay table length")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        p += 4;
        let table = body
            .get(p..p + tlen)
            .ok_or("truncated DXT overlay table")?
            .to_vec();
        p += tlen;
        out.overlays.push((key, table));
    }
    let mut input = SaveInput(&body[p..]);
    let player_count = input.var_count(10)?;
    p = body.len() - input.0.len();
    for _ in 0..player_count {
        let nlen = u16::from_be_bytes(
            body.get(p..p + 2)
                .ok_or("truncated DXT player name")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        p += 2;
        let name = body
            .get(p..p + nlen)
            .ok_or("truncated DXT player name")?;
        p += nlen;
        let name = std::str::from_utf8(name)
            .map_err(|_| "invalid DXT player name")?
            .to_string();
        let key = read_dxt_key(body, &mut p)?.to_string();
        out.players.push((name, key));
    }
    let mut input = SaveInput(&body[p..]);
    let saved_count = input.var_count(10)?;
    p = body.len() - input.0.len();
    for _ in 0..saved_count {
        let uuid: [u8; 16] = body
            .get(p..p + 16)
            .ok_or("truncated DXT saved player")?
            .try_into()
            .unwrap_or_default();
        p += 16;
        let flags = *body.get(p).ok_or("truncated DXT saved player")?;
        p += 1;
        let mut fields = [None, None];
        for (bit, field) in fields.iter_mut().enumerate() {
            if flags & (1 << bit) != 0 {
                *field = Some(read_dxt_key(body, &mut p)?.to_string());
            }
        }
        let [position, respawn] = fields;
        out.saved_players.push((uuid, position, respawn));
    }
    for dims in [&mut out.mob_dims, &mut out.raid_dims] {
        let mut input = SaveInput(&body[p..]);
        let count = input.var_count(10)?;
        p = body.len() - input.0.len();
        for _ in 0..count {
            let mut input = SaveInput(&body[p..]);
            let ordinal = u32::try_from(input.varint()?).map_err(|_| "invalid DXT ordinal")?;
            p = body.len() - input.0.len();
            let key = read_dxt_key(body, &mut p)?.to_string();
            dims.push((ordinal, key));
        }
    }
    let n = read_dim2_count(body, &mut p, 15)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let front = *body.get(p).ok_or("truncated DXT sign")?;
        p += 1;
        let mut lines: [String; 4] = Default::default();
        for line in lines.iter_mut() {
            let llen = u16::from_be_bytes(
                body.get(p..p + 2)
                    .ok_or("truncated DXT sign line")?
                    .try_into()
                    .unwrap_or_default(),
            ) as usize;
            p += 2;
            let text = body.get(p..p + llen).ok_or("truncated DXT sign line")?;
            p += llen;
            *line = String::from_utf8_lossy(text).to_string();
        }
        out.signs.push((key.to_string(), x, y, z, front, lines));
    }
    let n = read_dim2_count(body, &mut p, 15)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let slots = read_stack_table(body, &mut p, true);
        out.chests.push((key.to_string(), x, y, z, slots));
    }
    let n = read_dim2_count(body, &mut p, 15)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let fr = read_furnace_state(body, &mut p, true, false)
            .ok_or("truncated DXT furnace")?;
        out.furnaces.push((key.to_string(), x, y, z, fr));
    }
    let n = read_dim2_count(body, &mut p, 16)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let age = *body.get(p).ok_or("truncated DXT crop age")?;
        p += 1;
        out.crops.push((key.to_string(), x, y, z, age));
    }
    {
        use crate::generation_payload::ContainerKind;
        let n = read_dim2_count(body, &mut p, 18)?;
        for _ in 0..n {
            let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
            let tag = *body.get(p).ok_or("truncated DXT loot kind")?;
            p += 1;
            let kind = match tag {
                0 => ContainerKind::Chest,
                1 => ContainerKind::Furnace,
                2 => {
                    let sz = *body.get(p).ok_or("truncated DXT loot size")?;
                    p += 1;
                    ContainerKind::BlockContainer(sz)
                }
                _ => return Err("invalid DXT loot kind"),
            };
            let tlen = u16::from_be_bytes(
                body.get(p..p + 2)
                    .ok_or("truncated DXT loot table length")?
                    .try_into()
                    .unwrap_or_default(),
            ) as usize;
            p += 2;
            let table = body.get(p..p + tlen).ok_or("truncated DXT loot table")?;
            p += tlen;
            let loot_table = String::from_utf8_lossy(table).to_string();
            let has_seed = *body.get(p).ok_or("truncated DXT loot seed flag")?;
            p += 1;
            let loot_seed = match has_seed {
                0 => None,
                1 => {
                    let s = i64::from_be_bytes(
                        body.get(p..p + 8)
                            .ok_or("truncated DXT loot seed")?
                            .try_into()
                            .unwrap_or_default(),
                    );
                    p += 8;
                    Some(s)
                }
                _ => return Err("invalid DXT loot seed flag"),
            };
            out.loot.push((
                key.to_string(),
                x,
                y,
                z,
                PendingBlockLoot {
                    kind,
                    loot_table,
                    loot_seed,
                },
            ));
        }
    }
    let n = read_dim2_count(body, &mut p, 15)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let slots = read_stack_table(body, &mut p, true);
        let timers = body.get(p..p + 5).ok_or("truncated DXT brewing stand")?;
        p += timers.len();
        let fuel = timers[0];
        let brew_time = u32::from_be_bytes(timers[1..5].try_into().unwrap_or_default());
        if fuel > BREW_FUEL_PER_POWDER || brew_time > u32::from(BREW_TIME_TICKS) {
            return Err("invalid DXT brewing stand timers");
        }
        out.brewing.push((
            key.to_string(),
            x,
            y,
            z,
            slots,
            fuel,
            brew_time as u16,
        ));
    }
    let n = read_dim2_count(body, &mut p, 23)?;
    for _ in 0..n {
        let (key, x, y, z) = read_dxt_pos(body, &mut p)?;
        let state = u32::from_be_bytes(
            body.get(p..p + 4)
                .ok_or("truncated DXT block entity")?
                .try_into()
                .unwrap_or_default(),
        );
        p += 4;
        let len = u32::from_be_bytes(
            body.get(p..p + 4)
                .ok_or("truncated DXT block entity NBT")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        p += 4;
        let data = body.get(p..p + len).ok_or("truncated DXT block entity NBT")?;
        p += len;
        let (_, tag) = nbt::read_named(data).map_err(|_| "invalid DXT block entity NBT")?;
        out.block_entities
            .push((key.to_string(), x, y, z, state, tag));
    }
    if p != body.len() {
        return Err("invalid DXT footer tail");
    }
    Ok((&payload[..start], out))
}

const BLOCK_LOOT_FOOTER_LEN: usize = 12;
const BLOCK_LOOT_MAGIC: &[u8; 4] = b"BLT1";
fn append_block_loot_footer(out: &mut Vec<u8>, entries: &[(BlockPos, PendingBlockLoot)]) {
    use crate::generation_payload::ContainerKind;
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for &(pos, ref entry) in entries {
        out.extend_from_slice(&pos.0.to_be_bytes());
        out.extend_from_slice(&pos.1.to_be_bytes());
        out.extend_from_slice(&pos.2.to_be_bytes());
        match entry.kind {
            ContainerKind::Chest => out.push(0),
            ContainerKind::Furnace => out.push(1),
            ContainerKind::BlockContainer(size) => {
                out.push(2);
                out.push(size);
            }
        }
        let table = entry.loot_table.as_bytes();
        let tlen = table.len().min(u16::MAX as usize);
        out.extend_from_slice(&(tlen as u16).to_be_bytes());
        out.extend_from_slice(&table[..tlen]);
        if let Some(seed) = entry.loot_seed {
            out.push(1);
            out.extend_from_slice(&seed.to_be_bytes());
        } else {
            out.push(0);
        }
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(BLOCK_LOOT_MAGIC);
}
fn read_block_loot_footer(
    payload: &[u8],
) -> Result<(&[u8], HashMap<BlockPos, PendingBlockLoot>), &'static str> {
    use crate::generation_payload::ContainerKind;
    if !payload.ends_with(BLOCK_LOOT_MAGIC) {
        return Ok((payload, HashMap::new()));
    }
    let end = payload
        .len()
        .checked_sub(BLOCK_LOOT_FOOTER_LEN)
        .ok_or("truncated block loot footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid block loot footer size")?;
    if size == 0 {
        return Err("invalid block loot footer size");
    }
    let start = end
        .checked_sub(size)
        .ok_or("invalid block loot footer size")?;
    let mut input = &payload[start..end];
    if input.len() < 4 {
        return Err("truncated block loot count");
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
    input = &input[4..];
    if count > input.len() / 16 {
        return Err("invalid block loot count");
    }
    let mut out = HashMap::with_capacity(count);
    for _ in 0..count {
        if input.len() < 13 {
            return Err("truncated block loot entry");
        }
        let x = i32::from_be_bytes(input[..4].try_into().unwrap_or_default());
        let y = i32::from_be_bytes(input[4..8].try_into().unwrap_or_default());
        let z = i32::from_be_bytes(input[8..12].try_into().unwrap_or_default());
        let tag = input[12];
        input = &input[13..];
        let kind = match tag {
            0 => ContainerKind::Chest,
            1 => ContainerKind::Furnace,
            2 => {
                if input.is_empty() {
                    return Err("truncated block loot size");
                }
                let sz = input[0];
                input = &input[1..];
                ContainerKind::BlockContainer(sz)
            }
            _ => return Err("invalid block loot kind"),
        };
        if input.len() < 2 {
            return Err("truncated block loot table length");
        }
        let tlen = u16::from_be_bytes(input[..2].try_into().unwrap_or_default()) as usize;
        input = &input[2..];
        if input.len() < tlen + 1 {
            return Err("truncated block loot table");
        }
        let loot_table = String::from_utf8_lossy(&input[..tlen]).to_string();
        input = &input[tlen..];
        let has_seed = input[0];
        input = &input[1..];
        let loot_seed = match has_seed {
            0 => None,
            1 => {
                if input.len() < 8 {
                    return Err("truncated block loot seed");
                }
                let s = i64::from_be_bytes(input[..8].try_into().unwrap_or_default());
                input = &input[8..];
                Some(s)
            }
            _ => return Err("invalid block loot seed flag"),
        };
        out.insert(
            (x, y, z),
            PendingBlockLoot {
                kind,
                loot_table,
                loot_seed,
            },
        );
    }
    if !input.is_empty() {
        return Err("invalid block loot tail");
    }
    Ok((&payload[..start], out))
}
const DROP_OWNERS_FOOTER_LEN: usize = 12;
const DROP_OWNERS_MAGIC: &[u8; 4] = b"DRO1";
/// `(index, target owner, thrower)` as written: the `u32` is the drop's
/// position in the entity record order.
type DropOwnerRecord = (u32, Option<[u8; 16]>, Option<[u8; 16]>);
/// The same record with the index widened to `usize` on the read path.
type DropOwnerIndex = (usize, Option<[u8; 16]>, Option<[u8; 16]>);
fn append_drop_owners_footer(out: &mut Vec<u8>, owners: &[DropOwnerRecord]) {
    let start = out.len();
    out.extend_from_slice(&(owners.len() as u32).to_be_bytes());
    for &(idx, target, thrower) in owners {
        out.extend_from_slice(&idx.to_be_bytes());
        let flags = u8::from(target.is_some()) | (u8::from(thrower.is_some()) << 1);
        out.push(flags);
        if let Some(t) = target {
            out.extend_from_slice(&t);
        }
        if let Some(th) = thrower {
            out.extend_from_slice(&th);
        }
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(DROP_OWNERS_MAGIC);
}
const XP_ORB_MODEL_FOOTER_LEN: usize = 12;
const XP_ORB_MODEL_MAGIC: &[u8; 4] = b"XPO1";
/// `XPO1`: the `ExperienceOrb` fields the 34-byte orb row cannot carry —
/// `Value`, `Count` and `Health` — one record per orb that needs them. A world
/// with no merges writes no footer, so its bytes stay what they always were,
/// and a save without the footer loads every orb as one unit of its value.
fn append_xp_orb_model_footer(out: &mut Vec<u8>, records: &[XpOrbModelRecord]) {
    let start = out.len();
    out.extend_from_slice(&(records.len() as u32).to_be_bytes());
    for &(eid, value, count, health) in records {
        out.extend_from_slice(&eid.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&health.to_be_bytes());
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(XP_ORB_MODEL_MAGIC);
}
fn read_xp_orb_model_footer(
    payload: &[u8],
) -> Result<(&[u8], Vec<XpOrbModelRecord>), &'static str> {
    if !payload.ends_with(XP_ORB_MODEL_MAGIC) {
        return Ok((payload, Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(XP_ORB_MODEL_FOOTER_LEN)
        .ok_or("truncated xp orb model footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid xp orb model size")?;
    if size == 0 {
        return Err("invalid xp orb model size");
    }
    let start = end.checked_sub(size).ok_or("invalid xp orb model size")?;
    let mut input = &payload[start..end];
    if input.len() < 4 {
        return Err("truncated xp orb model count");
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
    input = &input[4..];
    if count > input.len() / 16 {
        return Err("invalid xp orb model count");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if input.len() < 16 {
            return Err("truncated xp orb model entry");
        }
        let eid = i32::from_be_bytes(input[0..4].try_into().unwrap_or_default());
        let value = i32::from_be_bytes(input[4..8].try_into().unwrap_or_default());
        let held = i32::from_be_bytes(input[8..12].try_into().unwrap_or_default());
        let health = i32::from_be_bytes(input[12..16].try_into().unwrap_or_default());
        input = &input[16..];
        if value <= 0 || held <= 0 || health <= 0 {
            return Err("invalid xp orb model row");
        }
        out.push((eid, value, held, health));
    }
    if !input.is_empty() {
        return Err("invalid xp orb model tail");
    }
    Ok((&payload[..start], out))
}

// ---------- furnace extras + command blocks (FEX1 / CBE1) ----------
//
// The binary furnace record carries stacks, burn, and cook progress but not
// `CookTimeTotal`, the smelt-xp float, or the per-recipe ledger — vanilla keeps
// all three on the block entity (`CookTimeTotal`, `Xp`, `RecipesUsed`), so a
// restart that drops them loses in-progress cook timing and banked smelt xp.
// Command-block records live outside every block-entity store, so their
// `CommandBlockEntity` NBT fields (`Command`, `TrackOutput`, `LastOutput`,
// `SuccessCount`, `conditionMet`, `auto`, `UpdateLastExecution`) need a footer
// of their own; mode/facing/conditional stay on the block state.

const FURNACE_EXTRA_MAGIC: &[u8; 4] = b"FEX1";
const COMMAND_BLOCK_MAGIC: &[u8; 4] = b"CBE1";
const MAX_SAVED_FURNACE_EXTRAS: usize = 65_536;
const MAX_SAVED_COMMAND_BLOCKS: usize = 65_536;
const MAX_SAVED_LEDGER: usize = 4_096;

/// `(dim, x, y, z, cook_total, xp, ledger)` rows the `FEX1` footer round-trips.
type SavedFurnaceExtras = Vec<(DimId, i32, i32, i32, i32, f32, Vec<(u64, u32, f32)>)>;

fn append_furnace_extras_footer(out: &mut Vec<u8>) {
    let mut entries = furnace_extras_snapshot();
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|(pos, ..)| (dim_key(pos.0), pos.1, pos.2, pos.3));
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for ((dim, x, y, z), cook_total, xp, ledger) in entries {
        let key = dim_key(dim);
        out.extend_from_slice(&(key.len() as u16).to_be_bytes());
        out.extend_from_slice(key.as_bytes());
        save_numbers!(out, x, y, z);
        out.extend_from_slice(&cook_total.to_be_bytes());
        out.extend_from_slice(&xp.to_be_bytes());
        out.extend_from_slice(&(ledger.len() as u16).to_be_bytes());
        for (recipe, count, recipe_xp) in ledger {
            out.extend_from_slice(&recipe.to_be_bytes());
            out.extend_from_slice(&count.to_be_bytes());
            out.extend_from_slice(&recipe_xp.to_be_bytes());
        }
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(FURNACE_EXTRA_MAGIC);
}

fn read_furnace_extras_footer(payload: &[u8]) -> Result<(&[u8], SavedFurnaceExtras), &'static str> {
    let (payload, body) = split_save_footer(payload, FURNACE_EXTRA_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    let count = u32::from_be_bytes(input.take()?) as usize;
    // One entry is at least 2 + 12 + 4 + 4 + 2 bytes; a larger count is corrupt.
    if count > MAX_SAVED_FURNACE_EXTRAS || count > input.0.len() / 24 {
        return Err("invalid FEX1 entry count");
    }
    let mut entries = Vec::with_capacity(count);
    let mut positions = HashSet::new();
    for _ in 0..count {
        let key_len = usize::from(u16::from_be_bytes(input.take()?));
        let key = std::str::from_utf8(input.bytes(key_len)?)
            .map_err(|_| "invalid FEX1 dimension key")?
            .to_owned();
        let (x, y, z) = (
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
        );
        let cook_total = i32::from_be_bytes(input.take()?);
        let xp = f32::from_be_bytes(input.take()?);
        let ledger_len = usize::from(u16::from_be_bytes(input.take()?));
        if ledger_len > MAX_SAVED_LEDGER || ledger_len > input.0.len() / 16 {
            return Err("invalid FEX1 ledger count");
        }
        let mut ledger = Vec::with_capacity(ledger_len);
        for _ in 0..ledger_len {
            ledger.push((
                u64::from_be_bytes(input.take()?),
                u32::from_be_bytes(input.take()?),
                f32::from_be_bytes(input.take()?),
            ));
        }
        // Same convention as DXT1: a dropped datapack's dimension keeps nothing.
        let Some(dim) = dxt_dim(&key) else {
            continue;
        };
        if !positions.insert((dim, x, y, z)) {
            return Err("duplicate FEX1 furnace position");
        }
        entries.push((dim, x, y, z, cook_total, xp, ledger));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in FEX1 footer");
    }
    Ok((payload, entries))
}

/// `(dim, x, y, z, save fields)` rows the `CBE1` footer round-trips.
type SavedCommandBlocks = Vec<((DimId, i32, i32, i32), CommandBlockSave)>;

const MAX_SAVED_COMMAND_STR: usize = 1 << 20;

/// Command blocks accept vanilla's 32,500-char commands, well past the
/// registry-string 8 KiB cap, so this footer carries its own u32-length codec.
fn write_command_str(out: &mut Vec<u8>, value: &str) {
    assert!(
        value.len() <= MAX_SAVED_COMMAND_STR,
        "command-block string exceeds save bound"
    );
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn read_command_str(input: &mut SaveInput<'_>) -> Result<String, &'static str> {
    let len = u32::from_be_bytes(input.take()?) as usize;
    if len > MAX_SAVED_COMMAND_STR {
        return Err("invalid CBE1 string length");
    }
    std::str::from_utf8(input.bytes(len)?)
        .map(str::to_owned)
        .map_err(|_| "invalid CBE1 string UTF-8")
}

fn append_command_block_footer(out: &mut Vec<u8>) {
    let entries = command_block_save_records();
    if entries.is_empty() {
        return;
    }
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for ((dim, x, y, z), save) in entries {
        let key = dim_key(dim);
        out.extend_from_slice(&(key.len() as u16).to_be_bytes());
        out.extend_from_slice(key.as_bytes());
        save_numbers!(out, x, y, z);
        write_command_str(out, &save.command);
        write_command_str(out, &save.last_output);
        out.push(u8::from(save.track_output));
        out.push(u8::from(save.automatic));
        out.push(u8::from(save.condition_met));
        out.push(u8::from(save.update_last_execution));
        out.extend_from_slice(&save.success_count.to_be_bytes());
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(COMMAND_BLOCK_MAGIC);
}

fn read_command_block_footer(payload: &[u8]) -> Result<(&[u8], SavedCommandBlocks), &'static str> {
    let (payload, body) = split_save_footer(payload, COMMAND_BLOCK_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    let count = u32::from_be_bytes(input.take()?) as usize;
    // One entry is at least 2 + 12 + 4 + 4 bytes; a larger count is corrupt.
    if count > MAX_SAVED_COMMAND_BLOCKS || count > input.0.len() / 22 {
        return Err("invalid CBE1 entry count");
    }
    let mut entries = Vec::with_capacity(count);
    let mut positions = HashSet::new();
    for _ in 0..count {
        let key_len = usize::from(u16::from_be_bytes(input.take()?));
        let key = std::str::from_utf8(input.bytes(key_len)?)
            .map_err(|_| "invalid CBE1 dimension key")?
            .to_owned();
        let (x, y, z) = (
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
        );
        let command = read_command_str(&mut input)?;
        let last_output = read_command_str(&mut input)?;
        let track_output = input.byte()? != 0;
        let automatic = input.byte()? != 0;
        let condition_met = input.byte()? != 0;
        let update_last_execution = input.byte()? != 0;
        let success_count = i32::from_be_bytes(input.take()?);
        let Some(dim) = dxt_dim(&key) else {
            continue;
        };
        if !positions.insert((dim, x, y, z)) {
            return Err("duplicate CBE1 command block position");
        }
        entries.push((
            (dim, x, y, z),
            CommandBlockSave {
                command,
                track_output,
                last_output,
                automatic,
                success_count,
                condition_met,
                update_last_execution,
            },
        ));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in CBE1 footer");
    }
    Ok((payload, entries))
}

fn read_drop_owners_footer(
    payload: &[u8],
) -> Result<(&[u8], Vec<DropOwnerIndex>), &'static str> {
    if !payload.ends_with(DROP_OWNERS_MAGIC) {
        return Ok((payload, Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(DROP_OWNERS_FOOTER_LEN)
        .ok_or("truncated drop owners footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid drop owners size")?;
    if size == 0 {
        return Err("invalid drop owners size");
    }
    let start = end.checked_sub(size).ok_or("invalid drop owners size")?;
    let mut input = &payload[start..end];
    if input.len() < 4 {
        return Err("truncated drop owners count");
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
    input = &input[4..];
    if count > input.len() / 5 {
        return Err("invalid drop owners count");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if input.len() < 5 {
            return Err("truncated drop owner entry");
        }
        let idx = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
        let flags = input[4];
        input = &input[5..];
        if flags == 0 || (flags & !0b11) != 0 {
            return Err("invalid drop owner flags");
        }
        let target = if flags & 1 != 0 {
            if input.len() < 16 {
                return Err("truncated drop target uuid");
            }
            let u: [u8; 16] = input[..16].try_into().unwrap_or_default();
            input = &input[16..];
            Some(u)
        } else {
            None
        };
        let thrower = if flags & 2 != 0 {
            if input.len() < 16 {
                return Err("truncated drop thrower uuid");
            }
            let u: [u8; 16] = input[..16].try_into().unwrap_or_default();
            input = &input[16..];
            Some(u)
        } else {
            None
        };
        out.push((idx, target, thrower));
    }
    if !input.is_empty() {
        return Err("invalid drop owners tail");
    }
    Ok((&payload[..start], out))
}
fn load_world() -> Result<(), &'static str> {
    load_world_in(&world_save_dir())
}

fn load_dim_overlay_payload(dim: DimId, payload: &[u8]) -> Result<(), &'static str> {
    persistence_boundary("dimension load panicked", || {
        load_dim_overlay_from(dim, payload)
    })
}

fn read_snapshot_member_bytes(
    dir: &std::path::Path,
    member: &SnapshotMemberRecord,
) -> Result<Option<Vec<u8>>, String> {
    if !member.present {
        return Ok(None);
    }
    let path = dir.join(&member.file);
    let raw = std::fs::read(&path)
        .map_err(|error| format!("cannot read snapshot member {}: {error}", path.display()))?;
    if raw.len() as u64 != member.size || persist_crc32(&raw) != member.crc32 {
        return Err(format!("snapshot member {} checksum mismatch", path.display()));
    }
    Ok(Some(raw))
}

/// Validate every member's durable checksum and envelope before touching live
/// state, then load exactly one generation's member set. A manifest entry is
/// never mixed with the canonical compatibility files or another generation.
fn load_world_snapshot_generation(
    dir: &std::path::Path,
    generation: &SnapshotGeneration,
) -> Result<(), String> {
    let mut overworld = None;
    let mut nether = None;
    let mut end = None;
    let mut create_factory = None;
    for member in &generation.members {
        let bytes = read_snapshot_member_bytes(dir, member)?;
        match member.role {
            SnapshotMemberRole::Overworld => overworld = bytes,
            SnapshotMemberRole::Nether => nether = bytes,
            SnapshotMemberRole::End => end = bytes,
            SnapshotMemberRole::CreateFactory => create_factory = bytes,
        }
    }
    let overworld = overworld.ok_or_else(|| {
        format!("snapshot generation {} has no Overworld member", generation.generation)
    })?;
    let overworld = unwrap_world_payload(overworld)
        .map_err(|error| format!("snapshot Overworld envelope: {error}"))?;
    let nether = nether
        .map(unwrap_world_payload)
        .transpose()
        .map_err(|error| format!("snapshot Nether envelope: {error}"))?;
    let end = end
        .map(unwrap_world_payload)
        .transpose()
        .map_err(|error| format!("snapshot End envelope: {error}"))?;
    #[cfg(feature = "mod-suite")]
    let create_entries = if live_create_enabled() {
        create_factory
            .as_deref()
            .map(live_create_decode_sidecar)
            .transpose()
            .map_err(|error| format!("snapshot Create sidecar: {error}"))?
    } else {
        None
    };

    load_world_from(&overworld)
        .map_err(|error| format!("snapshot Overworld load: {error}"))?;
    if let Some(payload) = nether {
        load_dim_overlay_payload(DimId::Nether, &payload)
            .map_err(|error| format!("snapshot Nether load: {error}"))?;
    }
    if let Some(payload) = end {
        load_dim_overlay_payload(DimId::End, &payload)
            .map_err(|error| format!("snapshot End load: {error}"))?;
    }
    #[cfg(feature = "mod-suite")]
    if live_create_enabled() {
        if let Some(entries) = create_entries {
            live_create_with(|rt| rt.load_entries(entries));
        }
    }
    #[cfg(not(feature = "mod-suite"))]
    let _ = create_factory;
    Ok(())
}

/// Pre-manifest saves are read exactly as they always were: the canonical
/// Overworld file, any companion files, then the Create sidecar.
fn load_legacy_world_in(dir: &std::path::Path) -> Result<(), &'static str> {
    let path = dim_overlay_path(dir, DimId::Overworld);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("failed to read world save"),
    };
    load_world_from(&unwrap_world_payload(raw)?)?;
    for dim in [DimId::Nether, DimId::End] {
        load_dim_overlay_file(dir, dim)?;
    }
    // Create sidecar last: the overlay writes already landed, so the
    // rebuild's adjacent-water check sees the restored world. A corrupt
    // `create_factory.bin` fails the whole load (fail-closed).
    live_create_load_sidecar(dir)?;
    Ok(())
}

/// [`load_world`] against one directory. Manifested snapshots load one complete
/// generation at a time; when the newest generation is missing or damaged, the
/// manifest's previous complete generation is tried before startup fails.
fn load_world_in(dir: &std::path::Path) -> Result<(), &'static str> {
    let Some(manifest) = read_world_snapshot_manifest(dir)? else {
        return load_legacy_world_in(dir);
    };
    let mut generations = vec![&manifest.current];
    if let Some(previous) = &manifest.previous {
        generations.push(previous);
    }
    for generation in generations {
        match load_world_snapshot_generation(dir, generation) {
            Ok(()) => return Ok(()),
            Err(error) => eprintln!(
                "[spine] world snapshot generation {} unusable: {error}",
                generation.generation
            ),
        }
    }
    Err("no complete world snapshot generation")
}

/// Load `dim`'s companion overlay when the file exists; a dimension with no file has no edits.
fn load_dim_overlay_file(dir: &std::path::Path, dim: DimId) -> Result<(), &'static str> {
    if dim == DimId::Overworld {
        // The Overworld's edits are the legacy file's leading table, read by `load_world_from`.
        return Ok(());
    }
    let path = dim_overlay_path(dir, dim);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("failed to read world save"),
    };
    persistence_boundary("dimension load panicked", || {
        let bound = megu_core::bounded::DimBound::new(
            megu_core::coords::DimIndex(dim.raw()),
            unwrap_world_payload(raw)?,
        );
        let payload = bound
            .into_inner_checked(megu_core::coords::DimIndex(dim.raw()))
            .ok_or("cross-dimension overlay payload")?;
        load_dim_overlay_from(dim, &payload)
    })
}

fn load_world_from(payload: &[u8]) -> Result<(), &'static str> {
    persistence_boundary("world load panicked", || decode_world_payload(payload))
}

fn read_legacy_string(payload: &[u8], p: &mut usize) -> Option<String> {
    if *p + 2 > payload.len() {
        return None;
    }
    let len = u16::from_be_bytes(payload[*p..*p + 2].try_into().unwrap_or_default()) as usize;
    *p += 2;
    if *p + len > payload.len() {
        return None;
    }
    let value = String::from_utf8_lossy(&payload[*p..*p + len]).to_string();
    *p += len;
    Some(value)
}

struct LegacyMetaSections {
    offset: usize,
    mobs: Vec<(i64, f64, f64, f64, f32)>,
    sheared: Vec<usize>,
    mob_tags: Vec<(usize, HashSet<String>)>,
}

/// Decode the legacy META/ADV3 tail into [`LegacyMetaSections`].
///
/// Each parameter is one fact the tail needs on its own — the header's shape, the
/// restore context the tail writes into, and the caller's drop/XP model tables —
/// so a bundling struct would rename them without removing an input.
#[allow(clippy::too_many_arguments)]
fn decode_legacy_meta(
    payload: &[u8],
    mut p: usize,
    has_mob_dimensions: bool,
    has_meta: bool,
    mob_dimension_count: usize,
    state: Option<&SaveState>,
    drop_owners: &[DropOwnerIndex],
    drop_dimensions: &[DimId],
    xp_orb_models: &[XpOrbModelRecord],
    xp_dimensions: &[DimId],
) -> Result<LegacyMetaSections, &'static str> {
    let b = payload;
    let rv = rv_varint;
    // A legacy MET4 section can restore completed IDs. Clear previous-world
    // grants before reading it, then replace them with authoritative ADV1 data.
    adv_done().lock().unwrap_or_else(|e| e.into_inner()).clear();
    // optional META tail
    let mut restored_mobs = Vec::new();
    let mut restored_sheared = Vec::new();
    let mut restored_mob_tags = Vec::new();
    if has_meta {
        let magic = &payload[p..p + 4];
        let has_comps = magic != b"MET2";
        // MET4 stores entity ages as server ticks. MET2 and MET3 stored them as
        // milliseconds, and one millisecond is not one tick, so a legacy file
        // read as ticks would despawn its drops immediately.
        let legacy_ms_ages = magic != b"MET4";
        let mut mob_input = SaveInput(&b[p + 4..]);
        let mn = mob_input.var_count(29)?;
        if mn > MOB_CAP {
            return Err("invalid mob count");
        }
        if has_mob_dimensions && mn != mob_dimension_count {
            return Err("mob dimension count does not match mob records");
        }
        for _ in 0..mn {
            let etype = mob_input.varint()?;
            let (x, y, z) = mob_input.position()?;
            let hp = mob_input.f32()?;
            restored_mobs.push((etype, x, y, z, hp));
        }
        p = b.len() - mob_input.0.len();
        if state.as_ref().is_some_and(|state| {
            magic != b"MET4"
                || state.mobs.len() != mn
                || state
                    .mobs
                    .iter()
                    .zip(&restored_mobs)
                    .any(|(extra, legacy)| extra.etype != legacy.0)
        }) {
            return Err("saved mob state does not match mob records");
        }
        if p + 8 <= payload.len() {
            WORLD_TIME.store(
                u64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default()),
                Ordering::Relaxed,
            );
            p += 8;
        }
        if p < payload.len() {
            let pn = rv(payload, &mut p);
            let mut store = inv_store().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..pn {
                let Some(name) = read_legacy_string(payload, &mut p) else {
                    break;
                };
                let en = rv(payload, &mut p);
                let mut inv = HashMap::new();
                for _ in 0..en {
                    if p + 3 > payload.len() {
                        break;
                    }
                    let slot = i16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default());
                    p += 2;
                    let item = rv(payload, &mut p);
                    if p >= payload.len() {
                        break;
                    }
                    let cnt = b[p];
                    p += 1;
                    let comps = if has_comps {
                        read_comps(payload, &mut p)
                    } else {
                        Vec::new()
                    };
                    inv.insert(slot, (item, cnt, comps));
                }
                store.insert(name, inv);
            }
        }
        if p < payload.len() {
            let cn = rv(payload, &mut p);
            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..cn {
                if p + 12 > payload.len() {
                    break;
                }
                let x = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let y = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let z = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let slots = read_stack_table(payload, &mut p, has_comps);
                // The legacy chest section has no dimension byte: every entry in it is Overworld.
                ch.insert(ContainerKey::Block((DimId::Overworld, x, y, z)), slots);
            }
        }
        if p < payload.len() {
            let sn = rv(payload, &mut p);
            let mut sg = signs().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..sn {
                if p + 13 > payload.len() {
                    break;
                }
                let x = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let y = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let z = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let front = b[p];
                p += 1;
                let mut lines: [String; 4] = Default::default();
                for l in lines.iter_mut() {
                    if p + 2 > payload.len() {
                        break;
                    }
                    let nl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                    p += 2;
                    if p + nl > payload.len() {
                        break;
                    }
                    *l = String::from_utf8_lossy(&payload[p..p + nl]).to_string();
                    p += nl;
                }
                // The legacy sign section has no dimension byte: every sign in it is Overworld.
                sg.insert((DimId::Overworld, x, y, z, front), lines);
            }
        }
        if p < payload.len() {
            let fn_ = rv(payload, &mut p);
            let mut fl = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..fn_ {
                if p + 8 > payload.len() {
                    break;
                }
                let cx = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let cz = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                fl.insert((cx, cz));
            }
        }
        if p < payload.len() {
            let pn = rv(payload, &mut p);
            let mut ps = pos_store().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..pn {
                if p + 2 > payload.len() {
                    break;
                }
                let nl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                p += 2;
                if p + nl + 28 > payload.len() {
                    break;
                }
                let name = String::from_utf8_lossy(&payload[p..p + nl]).to_string();
                p += nl;
                let x = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let y = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let z = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let yaw = f32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let pitch = f32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                // The legacy position section has no dimension byte: every player defaulted to
                // the Overworld; a footer entry below corrects the few who logged out elsewhere.
                ps.insert(name, (DimId::Overworld, x, y, z, yaw, pitch));
            }
        }
        if p < payload.len() {
            let dn = decode_entity_count(
                rv(payload, &mut p),
                30,
                payload.len().saturating_sub(p),
                Some(SERIALIZED_DROP_CEILING),
                "invalid drop count",
            )?;
            let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..dn {
                if p + 30 > payload.len() {
                    break;
                }
                let eid = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let x = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let y = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let z = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let item = rv(payload, &mut p);
                if p >= payload.len() {
                    break;
                }
                let cnt = b[p];
                p += 1;
                let comps = if has_comps {
                    read_comps(payload, &mut p)
                } else {
                    Vec::new()
                };
                if eid >= NEXT_EID.load(Ordering::Relaxed) {
                    NEXT_EID.store(eid + 1, Ordering::SeqCst);
                }
                ds.push(Drop {
                    eid,
                    x,
                    y,
                    z,
                    item,
                    cnt,
                    comps,
                    age: 0,
                    target: None,
                    thrower: None,
                });
            }
            for &(idx, target, thrower) in drop_owners {
                if let Some(d) = ds.get_mut(idx) {
                    d.target = target;
                    d.thrower = thrower;
                }
            }
            let restored_drop_dims: Vec<(i32, DimId)> = ds
                .iter()
                .enumerate()
                .filter_map(|(idx, d)| {
                    drop_dimensions
                        .get(idx)
                        .copied()
                        .filter(|&dim| dim != DimId::Overworld)
                        .map(|dim| (d.eid, dim))
                })
                .collect();
            drop(ds);
            for (eid, dim) in restored_drop_dims {
                note_drop_dim(eid, dim);
            }
        }
        if p < payload.len() {
            let fn_ = rv(payload, &mut p);
            let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..fn_ {
                if p + 12 > payload.len() {
                    break;
                }
                let x = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let y = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let z = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let Some(fr) = read_furnace_state(payload, &mut p, has_comps, legacy_ms_ages)
                else {
                    break;
                };
                // The legacy furnace section has no dimension byte: every entry is Overworld.
                fs.insert((DimId::Overworld, x, y, z), fr);
                wake_furnace_at(DimId::Overworld, x, y, z);
            }
            eprintln!("[spine] loaded {} furnaces", fs.len());
        }
        if p < payload.len() {
            // sheared mob indices -> mark by load order (fresh eids)
            let sn = decode_entity_count(
                rv(payload, &mut p),
                1,
                payload.len().saturating_sub(p),
                Some(MOB_CAP),
                "invalid sheared mob count",
            )?;
            for _ in 0..sn {
                restored_sheared.push(rv(payload, &mut p) as usize);
            }
        }
        if p < payload.len() {
            let on = rv(payload, &mut p);
            let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..on {
                let Some(obj) = read_legacy_string(payload, &mut p) else {
                    break;
                };
                let en = rv(payload, &mut p);
                let mut entries = HashMap::new();
                for _ in 0..en {
                    if p + 2 > payload.len() {
                        break;
                    }
                    let el = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                    p += 2;
                    if p + el + 8 > payload.len() {
                        break;
                    }
                    let entry = String::from_utf8_lossy(&payload[p..p + el]).to_string();
                    p += el;
                    let val = i64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                    p += 8;
                    entries.insert(entry, ScoreboardScore {
                        value: val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                        trigger_enabled: false,
                    });
                }
                board.scores.insert(obj.clone(), entries);
                board.objectives.insert(obj.clone(), ScoreboardObjective {
                    display_name: obj.clone(),
                    name: obj,
                    criteria: ScoreboardCriteria::Dummy,
                    render_type: ScoreboardRenderType::Integer,
                });
            }
        }
        if p + 1 < payload.len() {
            // XP orbs (eid,x,y,z,val,age_ms)
            let xn = decode_entity_count(
                rv(payload, &mut p),
                34,
                payload.len().saturating_sub(p),
                Some(SERIALIZED_XP_ORB_CEILING),
                "invalid xp orb count",
            )?;
            let mut xs = xps().lock().unwrap_or_else(|e| e.into_inner());
            let mut mx: i32 = 0;
            for _ in 0..xn {
                if p + 34 > payload.len() {
                    break;
                }
                let eid = i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let x = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let y = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let z = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                p += 8;
                let val = i16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default());
                p += 2;
                let ams = u32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let age = legacy_ticks(u64::from(ams), legacy_ms_ages);
                xs.push(Xp {
                    eid,
                    x,
                    y,
                    z,
                    val,
                    age: age.min(server_ticks(XP_LIFE_GT)) as i32,
                });
                if eid > mx {
                    mx = eid;
                }
            }
            // `Value`, `Count` and `Health` come back through
            // `readAdditionalSaveData`; a save written before XPO1 leaves every
            // orb one unit of its value, which is the same total.
            xp_orb_model_restore(xp_orb_models, xs.as_slice());
            let restored_xp_dims: Vec<(i32, DimId)> = xs
                .iter()
                .enumerate()
                .filter_map(|(idx, x)| {
                    xp_dimensions
                        .get(idx)
                        .copied()
                        .filter(|&dim| dim != DimId::Overworld)
                        .map(|dim| (x.eid, dim))
                })
                .collect();
            if mx > 0 {
                NEXT_EID.fetch_max(mx + 1, Ordering::SeqCst);
            }
            if !xs.is_empty() {
                eprintln!("[spine] loaded {} xp orbs", xs.len());
            }
            drop(xs);
            for (eid, dim) in restored_xp_dims {
                set_entity_dim(eid, dim);
            }
        }
        if p < payload.len() {
            // drop ages by order — restore remaining despawn budget
            let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
            for d in ds.iter_mut() {
                if p + 4 > payload.len() {
                    break;
                }
                let raw = u32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default());
                p += 4;
                let aticks = legacy_ticks(u64::from(raw), legacy_ms_ages);
                // Reinterpret as signed so a negative pickup-delay marker survives
                // instead of wrapping to a value that clamps to a full lifespan.
                d.age = aticks as i32;
            }
        }
        if p < payload.len() {
            let rf3 = |b: &[u8], p: &mut usize| -> f64 {
                let v = f64::from_be_bytes(b[*p..*p + 8].try_into().unwrap_or_default());
                *p += 8;
                v
            };
            let ri4 = |b: &[u8], p: &mut usize| -> i32 {
                let v = i32::from_be_bytes(b[*p..*p + 4].try_into().unwrap_or_default());
                *p += 4;
                v
            };
            let mut mx = 0i32;
            let bump = |eid: i32, mx: &mut i32| {
                if eid > *mx {
                    *mx = eid;
                }
            };
            let arw2 = b[p..].starts_with(b"ARW2");
            if arw2 {
                p += 4;
            }
            let rec = if arw2 { 61 } else { 60 };
            let n = decode_entity_count(
                rv(payload, &mut p),
                rec,
                payload.len().saturating_sub(p),
                None,
                "invalid arrow count",
            )?;
            {
                let mut ar = arrows().lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..n {
                    if p + rec > payload.len() {
                        break;
                    }
                    let eid = ri4(payload, &mut p);
                    let owner = ri4(payload, &mut p);
                    let (x, y, z) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let (dx, dy, dz) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let ttl = legacy_tick_count(ri4(payload, &mut p) as u64, legacy_ms_ages) as i32;
                    let stuck = if arw2 {
                        let v = b[p] != 0;
                        p += 1;
                        v
                    } else {
                        false
                    };
                    ar.push(Arrow {
                        eid,
                        owner,
                        x,
                        y,
                        z,
                        dx,
                        dy,
                        dz,
                        ttl,
                        dmg: 6.0,
                        fire: 0,
                        punch: 0,
                        kind: 0,
                        loy: 0,
                        ret_item: 0,
                        ret_comps: Vec::new(),
                        pierce: 0,
                        last_hit: -1,
                        stuck,
                        // The ARW row carries no damage fields; 0 keeps the
                        // legacy baked-`dmg` impact path.
                        dmg_base: 0.0,
                        crit: false,
                        shake: 0,
                        pickup: 1,
                    });
                    bump(eid, &mut mx);
                }
            }
            let n = decode_entity_count(
                rv(payload, &mut p),
                61,
                payload.len().saturating_sub(p),
                None,
                "invalid bobber count",
            )?;
            {
                let mut bo = bobbers().lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..n {
                    if p + 61 > payload.len() {
                        break;
                    }
                    let eid = ri4(payload, &mut p);
                    let owner = ri4(payload, &mut p);
                    let (x, y, z) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let (dx, dy, dz) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let age = ri4(payload, &mut p);
                    let bit = b[p] != 0;
                    p += 1;
                    bo.push(Bobber {
                        eid,
                        owner,
                        x,
                        y,
                        z,
                        dx,
                        dy,
                        dz,
                        age,
                        bit,
                        dip: 0,
                        open_water: true,
                        out_of_water_time: 0,
                    });
                    bump(eid, &mut mx);
                }
            }
            let n = decode_entity_count(
                rv(payload, &mut p),
                60,
                payload.len().saturating_sub(p),
                None,
                "invalid pearl count",
            )?;
            {
                let mut pe = pearls().lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..n {
                    if p + 60 > payload.len() {
                        break;
                    }
                    let eid = ri4(payload, &mut p);
                    let owner = ri4(payload, &mut p);
                    let (x, y, z) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let (dx, dy, dz) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let ttl = legacy_tick_count(ri4(payload, &mut p) as u64, legacy_ms_ages) as i32;
                    pe.push(Pearl {
                        eid,
                        owner,
                        x,
                        y,
                        z,
                        dx,
                        dy,
                        dz,
                        ttl,
                    });
                    bump(eid, &mut mx);
                }
            }
            let n = decode_entity_count(
                rv(payload, &mut p),
                32,
                payload.len().saturating_sub(p),
                None,
                "invalid primed tnt count",
            )?;
            {
                let mut pr = primed().lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..n {
                    if p + 32 > payload.len() {
                        break;
                    }
                    let eid = ri4(payload, &mut p);
                    let (x, y, z) = (
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                        rf3(payload, &mut p),
                    );
                    let left = legacy_tick_count(
                        i32::from_be_bytes(b[p..p + 4].try_into().unwrap_or_default()) as u64,
                        legacy_ms_ages,
                    ) as i32;
                    p += 4;
                    pr.push(Primed { eid, x, y, z, left });
                    bump(eid, &mut mx);
                }
            }
            if mx > 0 {
                NEXT_EID.fetch_max(mx + 1, Ordering::SeqCst);
            }
        }
        if p + 8 <= payload.len() {
            RAINING.store(
                legacy_tick_count(
                    u64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default()),
                    legacy_ms_ages,
                ),
                Ordering::Relaxed,
            );
            p += 8;
        }
        if p + 8 <= payload.len() {
            THUNDERING.store(
                legacy_tick_count(
                    u64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default()),
                    legacy_ms_ages,
                ),
                Ordering::Relaxed,
            );
            p += 8;
        }
        if p + 7 <= payload.len() {
            for r in [
                &GR_KEEP_INVENTORY,
                &GR_DAYLIGHT_CYCLE,
                &GR_WEATHER_CYCLE,
                &GR_MOB_SPAWNING,
                &GR_MOB_GRIEFING,
                &GR_NATURAL_REGEN,
                &GR_MOB_LOOT,
            ] {
                // These seven legacy bytes are booleans. Normalizing nonzero
                // values preserves the legacy true/false meaning while
                // keeping the dedicated atomics inside their typed domain.
                r.store(u8::from(b[p] != 0), Ordering::Relaxed);
                p += 1;
            }
        }
        if p + 25 <= payload.len() {
            let (x, y, z) = (
                f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default()),
                f64::from_be_bytes(b[p + 8..p + 16].try_into().unwrap_or_default()),
                f64::from_be_bytes(b[p + 16..p + 24].try_into().unwrap_or_default()),
            );
            *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0);
            p += 24;
            DIFFICULTY.store(b[p].min(3), Ordering::Relaxed);
            p += 1;
        }
        if p < payload.len() {
            {
                let mut tm = tags().lock().unwrap_or_else(|e| e.into_inner());
                let pn = rv(payload, &mut p);
                for _ in 0..pn {
                    let Some(nm) = read_legacy_string(payload, &mut p) else {
                        break;
                    };
                    let tc = rv(payload, &mut p);
                    let mut st = HashSet::new();
                    for _ in 0..tc {
                        if p + 2 > payload.len() {
                            break;
                        }
                        let tl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                        p += 2;
                        if p + tl > payload.len() {
                            break;
                        }
                        st.insert(String::from_utf8_lossy(&payload[p..p + tl]).to_string());
                        p += tl;
                    }
                    if !st.is_empty() {
                        tm.insert(format!("p:{}", nm), st);
                    }
                }
            }
            let mn2 = rv(payload, &mut p);
            let mut mtag: Vec<(usize, HashSet<String>)> = Vec::new();
            for _ in 0..mn2 {
                let i = rv(payload, &mut p) as usize;
                let tc = rv(payload, &mut p);
                let mut st = HashSet::new();
                for _ in 0..tc {
                    if p + 2 > payload.len() {
                        break;
                    }
                    let tl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                    p += 2;
                    if p + tl > payload.len() {
                        break;
                    }
                    st.insert(String::from_utf8_lossy(&payload[p..p + tl]).to_string());
                    p += tl;
                }
                if !st.is_empty() {
                    mtag.push((i, st));
                }
            }
            restored_mob_tags = mtag;
            if p < payload.len() {
                let sn = rv(payload, &mut p);
                let mut sf = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
                let t_now = TICK.load(Ordering::Relaxed);
                for _ in 0..sn {
                    let Some(f2) = read_legacy_string(payload, &mut p) else {
                        break;
                    };
                    if p + 8 > payload.len() {
                        break;
                    }
                    let rem = u64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                    p += 8;
                    sf.push((f2, t_now + rem));
                }
            }
            if p < payload.len() {
                let gn = rv(payload, &mut p);
                let mut ag = adv_done().lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..gn {
                    let Some(pn) = read_legacy_string(payload, &mut p) else {
                        break;
                    };
                    let ic = rv(payload, &mut p);
                    let mut ids = HashSet::new();
                    for _ in 0..ic {
                        if p + 2 > payload.len() {
                            break;
                        }
                        let il = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                        p += 2;
                        if p + il > payload.len() {
                            break;
                        }
                        ids.insert(String::from_utf8_lossy(&payload[p..p + il]).to_string());
                        p += il;
                    }
                    if !ids.is_empty() {
                        ag.insert(pn, ids);
                    }
                }
            }
            // player attributes
            if p < payload.len() {
                let an = rv(payload, &mut p);
                {
                    let mut at = attrs().lock().unwrap_or_else(|e| e.into_inner());
                    for _ in 0..an {
                        let Some(nm) = read_legacy_string(payload, &mut p) else {
                            break;
                        };
                        let cnt = rv(payload, &mut p);
                        let mut m = HashMap::new();
                        for _ in 0..cnt {
                            if p + 2 > payload.len() {
                                break;
                            }
                            let kl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                            p += 2;
                            if p + kl + 8 > payload.len() {
                                break;
                            }
                            let kn = String::from_utf8_lossy(&payload[p..p + kl]).to_string();
                            p += kl;
                            let v = f64::from_be_bytes(b[p..p + 8].try_into().unwrap_or_default());
                            p += 8;
                            m.insert(kn, v);
                        }
                        if !m.is_empty() {
                            at.insert(format!("p:{}", nm), m);
                        }
                    }
                }
                // objective types + sidebar
                if p < payload.len() {
                    let oc = rv(payload, &mut p);
                    let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
                    for _ in 0..oc {
                        if p + 2 > payload.len() {
                            break;
                        }
                        let ol = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                        p += 2;
                        if p + ol + 2 > payload.len() {
                            break;
                        }
                        let on = String::from_utf8_lossy(&payload[p..p + ol]).to_string();
                        p += ol;
                        let tl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                        p += 2;
                        if p + tl > payload.len() {
                            break;
                        }
                        let criterion = String::from_utf8_lossy(&payload[p..p + tl]);
                        if let (Some(objective), Some(criterion)) =
                            (board.objectives.get_mut(&on), ScoreboardCriteria::parse(&criterion))
                        {
                            objective.render_type = criterion.render_type();
                            objective.criteria = criterion;
                        }
                        p += tl;
                    }
                    if p + 2 <= payload.len() {
                        let sl = u16::from_be_bytes(b[p..p + 2].try_into().unwrap_or_default()) as usize;
                        p += 2;
                        if p + sl <= payload.len() && sl > 0 {
                            let obj = String::from_utf8_lossy(&payload[p..p + sl]);
                            let _ = board.set_display(ScoreboardDisplaySlot::Sidebar, Some(&obj));
                            p += sl;
                        }
                    }
                }
            }
        }
        // One store per statement: two guards inside one argument list would
        // hold both stores for the whole `eprintln!`.
        let inv_len = inv_store().lock().unwrap_or_else(|e| e.into_inner()).len();
        let chest_len = chests().lock().unwrap_or_else(|e| e.into_inner()).len();
        eprintln!(
            "[spine] loaded meta: {} mobs, {} invs, {} chests",
            mn, inv_len, chest_len
        );
    }

    Ok(LegacyMetaSections {
        offset: p,
        mobs: restored_mobs,
        sheared: restored_sheared,
        mob_tags: restored_mob_tags,
    })
}

fn restore_legacy_mobs(
    restored_mobs: Vec<(i64, f64, f64, f64, f32)>,
    mob_dimensions: &[DimId],
    restored_sheared: Vec<usize>,
    restored_mob_tags: Vec<(usize, HashSet<String>)>,
    state: &mut Option<SaveState>,
) {
    // Entity-scoped attributes belong to the loaded world, including when it
    // contains no mobs. Old runtime EIDs must not retain stale values.
    attrs().lock().unwrap_or_else(|e| e.into_inner()).retain(|key, _| !key.starts_with("e:"));
    // Persisted drop, projectile, TNT and falling-block IDs must reserve their range
    // before mobs receive fresh IDs. Keep mob ordinals stable for shearing and tags.
    if !restored_mobs.is_empty() {
        let mob_attributes = state.as_mut()
            .map(|s| std::mem::take(&mut s.mob_attributes))
            .unwrap_or_default();
        let extra = state
            .as_mut()
            .map(|s| std::mem::take(&mut s.mobs))
            .unwrap_or_default();
        // Live-created mobs derive their UUID from the entity ID. Keep new
        // spawns from reusing a UUID already present in the loaded world.
        for mob in &extra {
            if let [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, a, b, c, d] = mob.uuid {
                let id = i32::from_be_bytes([a, b, c, d]);
                if let Some(next) = id.checked_add(1) {
                    NEXT_EID.fetch_max(next, Ordering::SeqCst);
                }
            }
        }
        let mut extra = extra.into_iter();
        // The restored rows and their side-table entries are built with no
        // store locked, then applied store by store: the mob store guard is
        // never held while the state, cat, villager, attribute, sheared or tag
        // stores are locked. The load runs under the save guard, so no reader
        // observes the intermediate rows.
        let mut built: Vec<Arc<Mob>> = Vec::with_capacity(restored_mobs.len());
        let mut eids: Vec<i32> = Vec::with_capacity(restored_mobs.len());
        let mut states: Vec<(i32, LiveMobState)> = Vec::new();
        let mut cats: Vec<i32> = Vec::new();
        let mut villagers: Vec<(i32, Villager)> = Vec::new();
        for (index, (etype, x, y, z, hp)) in restored_mobs.into_iter().enumerate() {
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            let mut uuid = [0; 16];
            uuid[12..].copy_from_slice(&eid.to_be_bytes());
            let mut rotation = (0.0, 0.0);
            let mut vel = [0.0; 3];
            let (mut fuse, mut fire_ticks, mut love) = (0, 0, 0);
            let mut air = server_ticks(AIR_SUPPLY_GT) as i32;
            if let Some(mut saved) = extra.next() {
                uuid = saved.uuid;
                rotation = (saved.yaw, saved.pitch);
                vel = saved.vel;
                (fuse, fire_ticks, love, air) = (saved.fuse, saved.fire_ticks, saved.love, saved.air);
                let now = TICK.load(Ordering::Relaxed);
                for (_, until) in &mut saved.state.potions {
                    *until = now.saturating_add(*until);
                }
                if saved.state.behavior.is_some()
                    || saved.state.blaze_charged
                    || !saved.state.potions.is_empty()
                {
                    states.push((eid, saved.state));
                }
                if saved.sitting_cat {
                    cats.push(eid);
                }
                if let Some(villager) = saved.villager {
                    villagers.push((eid, villager));
                }
            }
            let last_action = Instant::now() - Duration::from_secs(10);
            built.push(Arc::new(Mob {
                dim: mob_dimensions.get(index).copied().unwrap_or(DimId::Overworld),
                eid,
                uuid,
                etype,
                pos: Mutex::new((x, y, z, rotation.0, rotation.1)),
                hp: Mutex::new(hp),
                last_hit: Mutex::new(last_action),
                hurt_at: Mutex::new(last_action),
                last_hurt_tick: Mutex::new(None),
                vel: Mutex::new(vel),
                fuse: Mutex::new(fuse),
                fire_ticks: Mutex::new(fire_ticks),
                love: Mutex::new(love),
                air: Mutex::new(air),
            }));
            eids.push(eid);
        }
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(built);
        for (eid, state) in states {
            live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(eid, state);
        }
        for eid in cats {
            sitting_cats()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(eid);
        }
        for (eid, villager) in villagers {
            live_villagers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(eid, villager);
        }
        for (index, selector_key, values) in mob_attributes {
            let Some(eid) = eids.get(index) else { continue };
            let prefix = if selector_key { "e:m:" } else { "e:" };
            attrs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(format!("{}{}", prefix, eid), values);
        }
        for index in restored_sheared {
            let Some(&eid) = eids.get(index) else { continue };
            sheared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(eid);
        }
        for (index, state) in restored_mob_tags {
            let Some(&eid) = eids.get(index) else { continue };
            tags()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(format!("e:{}", eid), state);
        }
    }
}

/// World-owned entity pools and entity-keyed side tables.
///
/// These belong to the world a save describes, not to the process that
/// happens to hold it. Applying a save replaces them wholesale: before this
/// type existed the loader appended to whatever was already live, so each
/// in-process save/load cycle duplicated every pooled entity. The XP orb pool
/// doubled per cycle until it reached tens of millions of entries, and the
/// retained save payloads serialized that backlog into multiple gigabytes.
// Serialized ceilings for the two pools whose live runtime cap can be
// exceeded transiently (the cap pass runs at the head of the tick, so a busy
// tick can spawn past it before the next pass). The ceiling keeps that
// headroom while still rejecting the multi-million-row counts an append-only
// loader could accumulate without bound.
const SERIALIZED_XP_ORB_CEILING: usize = XP_CAP * 16;
const SERIALIZED_DROP_CEILING: usize = DROP_CAP * 16;

#[derive(Default)]
struct WorldOwnedEntityState {
    falling: Vec<Fall>,
    drops: Vec<Drop>,
    xps: Vec<Xp>,
    arrows: Vec<Arrow>,
    bobbers: Vec<Bobber>,
    pearls: Vec<Pearl>,
    primed: Vec<Primed>,
    mobs: Vec<Arc<Mob>>,
    // Side tables keyed by entity id (or player name for player tags and
    // attributes). The loader writes into these instead of replacing them, so
    // stale rows from a previous world would otherwise outlive the load.
    drop_dims: HashMap<i32, DimId>,
    entity_dims: HashMap<i32, DimId>,
    sheared: EntityIntSet,
    tags: HashMap<String, HashSet<String>>,
    attributes: HashMap<String, HashMap<String, f64>>,
    mob_states: EntityIntMap<LiveMobState>,
    sitting_cats: EntityIntSet,
    villagers: HashMap<i32, Villager>,
    saved_raids: Vec<(DimId, Raid)>,
    live_raid_mobs: HashMap<i32, (DimId, BlockPos, RaidRaiderId)>,
    live_raid_captains: HashMap<i32, (DimId, BlockPos)>,
    live_raid_wave_totals: HashMap<(DimId, BlockPos), i32>,
}

impl WorldOwnedEntityState {
    /// Park every world-owned entity pool, leaving the live stores empty.
    ///
    /// One pool per statement: each guard is released before the next pool is
    /// locked, so parking the world never nests the global stores.
    fn take() -> Self {
        let falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
        let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
        let arrows = std::mem::take(&mut *arrows().lock().unwrap_or_else(|e| e.into_inner()));
        let bobbers = std::mem::take(&mut *bobbers().lock().unwrap_or_else(|e| e.into_inner()));
        let pearls = std::mem::take(&mut *pearls().lock().unwrap_or_else(|e| e.into_inner()));
        let primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
        let mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let drop_dims = std::mem::take(&mut *drop_dims().lock().unwrap_or_else(|e| e.into_inner()));
        let entity_dims =
            std::mem::take(&mut *entity_dims().write().unwrap_or_else(|e| e.into_inner()));
        let sheared = std::mem::take(&mut *sheared().lock().unwrap_or_else(|e| e.into_inner()));
        let tags = std::mem::take(&mut *tags().lock().unwrap_or_else(|e| e.into_inner()));
        let attributes = std::mem::take(&mut *attrs().lock().unwrap_or_else(|e| e.into_inner()));
        let mob_states =
            std::mem::take(&mut *live_mob_states().lock().unwrap_or_else(|e| e.into_inner()));
        let sitting_cats =
            std::mem::take(&mut *sitting_cats().lock().unwrap_or_else(|e| e.into_inner()));
        let villagers =
            std::mem::take(&mut *live_villagers().lock().unwrap_or_else(|e| e.into_inner()));
        let saved_raids =
            std::mem::take(&mut *saved_raids().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_mobs =
            std::mem::take(&mut *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_captains =
            std::mem::take(&mut *live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_wave_totals =
            std::mem::take(&mut *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()));
        Self {
            falling,
            drops,
            xps,
            arrows,
            bobbers,
            pearls,
            primed,
            mobs,
            drop_dims,
            entity_dims,
            sheared,
            tags,
            attributes,
            mob_states,
            sitting_cats,
            villagers,
            saved_raids,
            live_raid_mobs,
            live_raid_captains,
            live_raid_wave_totals,
        }
    }

    /// Put a parked state back, replacing whatever the live stores hold now.
    fn restore(self) {
        *falling().lock().unwrap_or_else(|e| e.into_inner()) = self.falling;
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = self.drops;
        *xps().lock().unwrap_or_else(|e| e.into_inner()) = self.xps;
        *arrows().lock().unwrap_or_else(|e| e.into_inner()) = self.arrows;
        *bobbers().lock().unwrap_or_else(|e| e.into_inner()) = self.bobbers;
        *pearls().lock().unwrap_or_else(|e| e.into_inner()) = self.pearls;
        *primed().lock().unwrap_or_else(|e| e.into_inner()) = self.primed;
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = self.mobs;
        *drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = self.drop_dims;
        *entity_dims().write().unwrap_or_else(|e| e.into_inner()) = self.entity_dims;
        *sheared().lock().unwrap_or_else(|e| e.into_inner()) = self.sheared;
        *tags().lock().unwrap_or_else(|e| e.into_inner()) = self.tags;
        *attrs().lock().unwrap_or_else(|e| e.into_inner()) = self.attributes;
        *live_mob_states().lock().unwrap_or_else(|e| e.into_inner()) = self.mob_states;
        *sitting_cats().lock().unwrap_or_else(|e| e.into_inner()) = self.sitting_cats;
        *live_villagers().lock().unwrap_or_else(|e| e.into_inner()) = self.villagers;
        *saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = self.saved_raids;
        *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()) = self.live_raid_mobs;
        *live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()) = self.live_raid_captains;
        *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()) =
            self.live_raid_wave_totals;
    }
}

/// Transaction for one world load.
///
/// `begin` parks the current [`WorldOwnedEntityState`], so the decoder fills
/// empty stores from the payload. `commit` keeps the loaded stores and drops
/// the parked state. If decoding returns an error or unwinds, `Drop` restores
/// the parked state; a failed load never leaves a half-populated world behind.
/// The same guard doubles as the shared test isolation for save/load tests.
struct WorldEntityPoolTransaction {
    parked: Option<WorldOwnedEntityState>,
}

impl WorldEntityPoolTransaction {
    fn begin() -> Self {
        Self {
            parked: Some(WorldOwnedEntityState::take()),
        }
    }

    fn commit(mut self) {
        self.parked = None;
    }
}

impl std::ops::Drop for WorldEntityPoolTransaction {
    fn drop(&mut self) {
        if let Some(parked) = self.parked.take() {
            parked.restore();
        }
    }
}

// Debt: block/container side tables (chests, furnaces, signs, scores, player
// positions, pending block loot, generated content and the per-dimension
// worldgen queues) are still applied inline by `decode_legacy_meta` and
// `decode_world_payload_into`, and this transaction does not roll them back.
// They mostly merge by key, so a failed load can leave payload rows beside
// previous-world rows. Closing that needs the same parse-then-apply split;
// the entity pools above were the measured memory owner and are fixed first.

/// Reject a serialized entity-section count that cannot be honest.
///
/// `min_row` is the smallest on-disk size of one row: a declared count whose
/// rows cannot fit in the bytes that remain is corrupt. `cap` is the runtime
/// bound for pools that have one; the runtime never exceeds it, so a save
/// claiming more rows is rejected rather than materialized. Returning an error
/// here is fail-closed: truncating instead is how an absurd count used to be
/// turned into a giant in-memory pool.
fn decode_entity_count(
    count: i64,
    min_row: usize,
    remaining: usize,
    cap: Option<usize>,
    what: &'static str,
) -> Result<usize, &'static str> {
    let count = usize::try_from(count).map_err(|_| what)?;
    if cap.is_some_and(|cap| count > cap) {
        return Err(what);
    }
    if min_row > 0 && count > remaining / min_row {
        return Err(what);
    }
    Ok(count)
}

fn decode_world_payload(payload: &[u8]) -> Result<(), &'static str> {
    let transaction = WorldEntityPoolTransaction::begin();
    decode_world_payload_into(payload)?;
    transaction.commit();
    Ok(())
}

fn decode_world_payload_into(payload: &[u8]) -> Result<(), &'static str> {
    // The optional VER1 record sits just beneath the seed trailer; read it
    // before peeling so a save written for another release is rejected rather
    // than silently parsed under the wrong schema. A file without the record
    // is a pre-header save and means the 1.21.1 header it always meant — which
    // is an exact match only while the running target is 1.21.1 itself.
    let save_version =
        read_save_version_header(payload)?.unwrap_or_else(SaveVersionHeader::legacy);
    let running = running_save_version();
    match classify_save_v2_version(&save_version, running.data_version) {
        SaveVersionCompat::Exact => {}
        SaveVersionCompat::OlderUpgradeable { delta } => {
            eprintln!(
                "[save] refusing to load a world written for {} (DataVersion {}, {delta} versions behind this build's {} / DataVersion {}); run megu-world-migrate to upgrade it",
                save_version.mc_version,
                save_version.data_version,
                running.mc_version,
                running.data_version
            );
            return Err(
                "world snapshot was written for an older Minecraft version; run megu-world-migrate to upgrade it",
            );
        }
        SaveVersionCompat::NewerUnknown { file_dv, running_dv } => {
            eprintln!(
                "[save] refusing to load a world written for {} (DataVersion {file_dv}), newer than this build's {} / DataVersion {running_dv}; run megu-world-migrate to convert it",
                save_version.mc_version, running.mc_version
            );
            return Err(
                "world snapshot was written for a newer or unknown Minecraft version; run megu-world-migrate to convert it",
            );
        }
    }
    *LOADED_SAVE_VERSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(save_version);
    // WBD1 tucks beneath VER1: read it before the peel hides it, and restore
    // it before the body scan so a BRD1 record in the same save keeps owning
    // the live transition.
    let world_border_save = read_world_border_footer(payload)?;
    // WCF1 rides above WBD1 under the same rule: read it before the peel, then
    // install the world's own settings — a save without the record is a
    // pre-record world and means the defaults.
    let world_config_save = read_world_config_footer(payload)?;
    // WGS1 rides beneath WBD1: the worldgen record is already applied — boot
    // resolved the generator from this same file before `init_overworld` — so
    // the decode only keeps it for rewrites of this payload.
    *SAVED_WORLDGEN_RECORD
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = read_worldgen_footer(payload)?.map(<[u8]>::to_vec);
    // Footers are stripped last-written-first.
    let (payload, _) = read_world_seed_footer(payload)?;
    if let Some(border) = world_border_save {
        apply_saved_world_border(&border);
    }
    apply_saved_world_config(world_config_save);
    // MOF1/AER1 tuck between WBE1 and WBD1; footers strip last-written-first.
    let (payload, aer1) = read_mod_bridge_trailer(payload, AERONAUTICS_TRAILER_MAGIC)?;
    let (payload, mof1) = read_mod_bridge_trailer(payload, MOD_OFFLOAD_TRAILER_MAGIC)?;
    // STA1/RCP1/SBC1 tuck between MOF1 and TEM1: strip them last-written-first.
    let (payload, saved_stats) = read_player_stats_footer(payload)?;
    let (payload, saved_recipe_books) = read_recipe_book_footer(payload)?;
    let (payload, saved_scoreboard) = read_scoreboard_footer(payload)?;
    // TEM1/BAR1 tuck between SBC1 and WBE1: strip them last-written-first.
    let (payload, saved_teams, saved_team_visibilities) = read_team_footer(payload)?;
    let (payload, saved_bossbars) = read_bossbar_footer(payload)?;
    let (payload, wbe_entries) = read_wbe_footer(payload)?;
    let (payload, sign_meta_records) = read_sign_meta_footer(payload)?;
    let (payload, dxt) = read_dxt_footer(payload)?;
    let (payload, xp_dimensions) = read_xp_dimensions_footer(payload)?;
    let (payload, drop_dimensions) = read_drop_dimensions_footer(payload)?;
    let (payload, mut mob_dimensions) = read_mob_dimensions_footer(payload)?;
    let (payload, mut brewing) = read_brewing_footer(payload)?;
    // A payload with no DIM2 footer is the legacy (or DIM1-only) form and parses exactly as before.
    let (payload, dim2) = read_dim2_footer(payload)?;
    let (payload, dim_signs, dim_players) = read_dim_footer(payload)?;
    let (payload, block_loot) = read_block_loot_footer(payload)?;
    // CBE1/FEX1 tuck between block-loot and XPO1: strip them last-written-first.
    let (payload, saved_command_blocks) = read_command_block_footer(payload)?;
    let (payload, furnace_extras) = read_furnace_extras_footer(payload)?;
    let (payload, xp_orb_models) = read_xp_orb_model_footer(payload)?;
    let (payload, drop_owners) = read_drop_owners_footer(payload)?;
    let (payload, raid_totals) = read_raid_totals_footer(payload)?;
    let (payload, dim_fluids) = read_dim_fluid_footer(payload)?;
    let tick_state = tick_persistence::TickState::read(payload)?;
    let before_ticks = tick_persistence::prefix(payload)?;
    let generated = generated_content::Snapshot::read(before_ticks)?;
    let (before_generated, _) = split_save_footer(before_ticks, b"GEN1")?;
    let (payload, body) = if before_generated.ends_with(SAVE_STATE_V2_MAGIC) {
        let (payload, body) = split_save_footer(before_generated, SAVE_STATE_V2_MAGIC)?;
        (payload, body)
    } else {
        let (payload, body) = split_save_footer(before_generated, SAVE_STATE_MAGIC)?;
        (payload, body)
    };
    let mut state = body.map(SaveState::read).transpose()?;
    let (payload, advancements) = split_save_footer(payload, ADVANCEMENTS_MAGIC)?;
    let advancements = advancements.map(read_advancements_body).transpose()?;
    let (payload, block_entities) = split_save_footer(payload, BLOCK_ENTITIES_MAGIC)?;
    let mut block_entities = block_entities
        .map(read_block_entities_body)
        .transpose()?;
    if generated.as_ref().is_some_and(|s| (!s.sources.is_empty() || !s.spider_flags.is_empty())
        && worldgen::with_gen(|_| ()).is_none()) {
        return Err("generated content requires initialized world generator");
    }
    if tick_state.as_ref().is_some_and(|s| {
        (!s.sources.is_empty() || !s.generated_blocks.is_empty() || !s.generated_fluids.is_empty())
            && worldgen::with_gen(|_| ()).is_none()
    }) {
        return Err("tick state requires initialized world generator");
    }
    let mut overlay = SaveInput(payload);
    let chunks = read_dim_overlay(DimId::Overworld, &mut overlay)?;
    let p = payload.len() - overlay.0.len();
    let rv = rv_varint;
    let has_mob_dimensions = !mob_dimensions.is_empty();
    let has_meta = matches!(payload.get(p..p + 4), Some(b"MET2" | b"MET3" | b"MET4"));
    if (has_mob_dimensions || state.is_some()) && !has_meta {
        return Err("mob dimension count does not match mob records");
    }
    let meta = decode_legacy_meta(
        payload,
        p,
        has_mob_dimensions,
        has_meta,
        mob_dimensions.len(),
        state.as_ref(),
        &drop_owners,
        &drop_dimensions,
        &xp_orb_models,
        &xp_dimensions,
    )?;
    let mut p = meta.offset;
    let restored_mobs = meta.mobs;
    let restored_sheared = meta.sheared;
    let restored_mob_tags = meta.mob_tags;

    apply_dim_overlay(chunks);

    // Apply the non-Overworld overrides after the legacy sections have loaded. A sign whose key
    // already exists in the Overworld section stays independent: the footer's key names its own
    // dimension. A player's coordinates came from the legacy section; only the dimension changes.
    if !dim_signs.is_empty() {
        let mut sg = signs().lock().unwrap_or_else(|e| e.into_inner());
        for (dim, x, y, z, front, lines) in dim_signs {
            sg.insert((dim, x, y, z, front), lines);
        }
    }
    if !dim_players.is_empty() {
        let mut ps = pos_store().lock().unwrap_or_else(|e| e.into_inner());
        for (name, dim) in dim_players {
            if let Some(entry) = ps.get_mut(&name) {
                entry.0 = dim;
            }
        }
    }

    // Falling queue, when the save carries one. Absent sections are the normal case for saves
    // written before this existed, so a missing tag leaves the queue empty rather than failing.
    if p + 4 <= payload.len() && &payload[p..p + 4] == b"FAL2" {
        p += 4;
        let n = decode_entity_count(
            rv(payload, &mut p),
            44,
            payload.len().saturating_sub(p),
            None,
            "invalid falling block count",
        )?;
        for _ in 0..n {
            if p + 44 > payload.len() {
                break;
            }
            let eid = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            let x = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default());
            p += 8;
            let y = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default());
            p += 8;
            let z = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default());
            p += 8;
            let dy = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default());
            p += 8;
            let state = u32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            let time = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            NEXT_EID.fetch_max(eid + 1, Ordering::SeqCst);
            falling().lock().unwrap_or_else(|e| e.into_inner()).push(Fall {
                eid,
                x,
                y,
                z,
                dy,
                state,
                time,
            });
        }
    } else if p + 4 <= payload.len() && &payload[p..p + 4] == b"FAL1" {
        // The old cell-moving model kept the block in the world and stored its cell. Convert to
        // an entity and remove the block, so it does not remain after the entity lands.
        p += 4;
        let n = decode_entity_count(
            rv(payload, &mut p),
            12,
            payload.len().saturating_sub(p),
            None,
            "invalid falling block count",
        )?;
        for _ in 0..n {
            if p + 12 > payload.len() {
                break;
            }
            let fx = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            let fy = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            let fz = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            let st = block_at_dim(DimId::Overworld, fx, fy, fz);
            if st == 0 {
                continue;
            }
            // An absent overlay entry falls back to generated terrain, so removing the entry
            // would leave a generated block where the migrating block used to be. Record air
            // explicitly: the block is now the entity, not whatever terrain is underneath it.
            world()
                .write(&(DimId::Overworld, fx >> 4, fz >> 4))
                .entry((DimId::Overworld, fx >> 4, fz >> 4))
                .or_default()
                .insert(local_idx(fx, fy, fz), 0);
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            falling().lock().unwrap_or_else(|e| e.into_inner()).push(Fall {
                eid,
                x: fx as f64 + 0.5,
                y: fy as f64,
                z: fz as f64 + 0.5,
                dy: 0.0,
                state: st,
                time: 0,
            });
        }
    }

    GR_MAX_ENTITY_CRAMMING.store(ENTITY_CRAMMING_DEFAULT, Ordering::Relaxed);
    // World random state, when the save carries one. A save without it (written before
    // this section existed) leaves the stream at the seed-derived start.
    if p + 4 <= payload.len() && &payload[p..p + 4] == b"RNG1" {
        p += 4;
        if p + 8 <= payload.len() {
            world_rng::restore(u64::from_be_bytes(payload[p..p + 8].try_into().unwrap()));
            p += 8;
        }
    }
    if p + 4 <= payload.len() && &payload[p..p + 4] == b"GCR1" {
        p += 4;
        if p + 4 <= payload.len() {
            GR_MAX_ENTITY_CRAMMING.store(
                i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default()),
                Ordering::Relaxed,
            );
            p += 4;
        }
    }
    if p + 4 <= payload.len() && &payload[p..p + 4] == b"BRD1" {
        p += 4;
        const BORDER_SAVE_LEN: usize = 8 * 7 + 4 * 3;
        if p + BORDER_SAVE_LEN <= payload.len() {
            let center_x = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let center_z = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let old_size = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let new_size = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let duration = i64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let damage_per_block = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let damage_safe_zone = f64::from_be_bytes(payload[p..p + 8].try_into().unwrap_or_default()); p += 8;
            let warning_blocks = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default()); p += 4;
            let warning_time_secs = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default()); p += 4;
            let absolute_max_size = i32::from_be_bytes(payload[p..p + 4].try_into().unwrap_or_default());
            p += 4;
            if [center_x, center_z, old_size, new_size, damage_per_block, damage_safe_zone]
                .iter().all(|value| value.is_finite())
            {
                *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState {
                    center_x, center_z, old_size, new_size,
                    lerp_start_ms: border_now_ms(),
                    lerp_duration_ms: duration.max(0),
                    damage_per_block, damage_safe_zone, warning_blocks,
                    warning_time_secs, absolute_max_size,
                };
            }
        }
    }
    if let Some(bytes) = payload.get(p..p + 8).filter(|bytes| &bytes[..4] == b"SPA1") {
        let angle = f32::from_be_bytes(bytes[4..].try_into().unwrap_or_default());
        if angle.is_finite() {
            WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()).3 = angle;
        }
    }
    if let Some(state) = tick_state {
        TICK_IDX.store(state.now, Ordering::Relaxed);
        BLOCK_TICK_ORDER.store(state.block_order, Ordering::Relaxed);
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = state.blocks;
        // The legacy tick footer is the Overworld owner: it keeps the legacy
        // static and the byte-identical save position it always had.
        let mut owner = GeneratedFluidOwner::new();
        owner.queue = state.fluids;
        owner.next_order = state.fluid_order;
        owner.owned = state.owned;
        *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = owner;
        // FLD2's per-dimension owners join the non-Overworld map; a legacy
        // save has no such footer and restores nothing here.
        if !dim_fluids.is_empty() {
            let mut owners = dim_fluid_owners().lock().unwrap_or_else(|e| e.into_inner());
            for (dim, fluid_order, queue, owned) in dim_fluids {
                let mut owner = GeneratedFluidOwner::new_dim(dim);
                owner.next_order = fluid_order;
                owner.queue = queue;
                owner.owned = owned;
                owners.insert(dim, owner);
            }
        }
        worldgen::with_gen(|g| {
            g.restore_tick_sources(state.sources);
            g.restore_generated_ticks(state.generated_blocks, state.generated_fluids);
        });
    }
    if let Some(mut generated) = generated {
        let mut cart_inventories = Vec::new();
        for cart in &mut generated.content.carts {
            cart.eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            if !cart.has_loot_table() {
                let uuid = cart.uuid()?;
                if let crate::nbt::Tag::Compound(fields) = &mut cart.data {
                    if let Some(items) = fields.remove(&crate::nbt::NbtString::text("Items")) {
                        cart_inventories.push((ContainerKey::Cart(uuid), items_nbt_to_stacks(&items)?));
                    }
                }
            }
        }
        for frame in &mut generated.content.frames {
            frame.eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        }
        *generated_content().lock().unwrap_or_else(|e| e.into_inner()) = generated.content;
        if !cart_inventories.is_empty() {
            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
            for (key, slots) in cart_inventories {
                ch.insert(key, slots);
            }
        }
        worldgen::restore_generation_effects_for_dim(
            DimId::Overworld,
            generated.sources,
            generated.spider_flags,
        );
    }
    // The legacy block-loot footer is Overworld-only; its positions load back with that dimension.
    *pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()) = block_loot
        .into_iter()
        .map(|(pos, entry)| (ow_block(pos), entry))
        .collect();
    // DIM2 entries restore into their own dimensions. They are applied after the legacy sections
    // so a mixed save cannot let an old Overworld entry overwrite a new one at the same coordinate.
    if !dim2.is_empty() {
        {
            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
            for (pos, slots) in dim2.chests {
                ch.insert(ContainerKey::Block(pos), slots);
            }
        }
        {
            let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            for (pos, fr) in dim2.furnaces {
                fs.insert(pos, fr);
                wake_furnace_at(pos.0, pos.1, pos.2, pos.3);
            }
        }
        {
            let mut cg = crops().lock().unwrap_or_else(|e| e.into_inner());
            for (pos, age) in dim2.crops {
                cg.insert(pos, age);
            }
        }
        {
            let mut all = pending_block_loot().lock().unwrap_or_else(|e| e.into_inner());
            for (pos, entry) in dim2.loot {
                all.insert(pos, entry);
            }
        }
    }
    restore_legacy_mobs(
        restored_mobs,
        &mob_dimensions,
        restored_sheared,
        restored_mob_tags,
        &mut state,
    );
    let mut state = state.unwrap_or_default();
    if !dxt.is_empty() {
        let dxt = &dxt;
        // Resolve every named record against the registry this process is
        // running — a datapack added, removed, or reordered between restarts
        // changes slots, never names.
        for (key, bytes) in &dxt.overlays {
            if let Some(dim) = dxt_dim(key) {
                if let Err(msg) = load_dim_overlay_from(dim, bytes) {
                    eprintln!("[spine] {key} overlay: {msg}");
                }
            }
        }
        {
            let mut ps = pos_store().lock().unwrap_or_else(|e| e.into_inner());
            for (name, key) in &dxt.players {
                if let (Some(dim), Some(entry)) = (dxt_dim(key), ps.get_mut(name)) {
                    entry.0 = dim;
                }
            }
        }
        for (uuid, position, respawn) in &dxt.saved_players {
            if let Some(player) = state.players.get_mut(uuid) {
                if let Some(key) = position {
                    if let Some(dim) = dxt_dim(key) {
                        player.position.0 = dim;
                    }
                }
                if let Some(key) = respawn {
                    if let Some(dim) = dxt_dim(key) {
                        if let Some(point) = &mut player.respawn {
                            point.dim = dim;
                        }
                    }
                }
            }
        }
        for (ordinal, key) in &dxt.mob_dims {
            if let (Some(dim), Some(slot)) = (dxt_dim(key), mob_dimensions.get_mut(*ordinal as usize)) {
                *slot = dim;
            }
        }
        let raids = &mut state.raids;
        for (ordinal, key) in &dxt.raid_dims {
            if let (Some(dim), Some(raid)) = (dxt_dim(key), raids.get_mut(*ordinal as usize)) {
                raid.0 = dim;
            }
        }
        {
            let mut sg = signs().lock().unwrap_or_else(|e| e.into_inner());
            for (key, x, y, z, front, lines) in &dxt.signs {
                if let Some(dim) = dxt_dim(key) {
                    sg.insert((dim, *x, *y, *z, *front), lines.clone());
                }
            }
        }
        {
            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
            for (key, x, y, z, items) in &dxt.chests {
                if let Some(dim) = dxt_dim(key) {
                    ch.insert(ContainerKey::Block((dim, *x, *y, *z)), items.clone());
                }
            }
        }
        {
            let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            for (key, x, y, z, furnace) in &dxt.furnaces {
                if let Some(dim) = dxt_dim(key) {
                    fs.insert((dim, *x, *y, *z), clone_furnace_for_footer(furnace));
                    wake_furnace_at(dim, *x, *y, *z);
                }
            }
        }
        {
            let mut cg = crops().lock().unwrap_or_else(|e| e.into_inner());
            for (key, x, y, z, age) in &dxt.crops {
                if let Some(dim) = dxt_dim(key) {
                    cg.insert((dim, *x, *y, *z), *age);
                }
            }
        }
        for (key, x, y, z, loot) in &dxt.loot {
            if let Some(dim) = dxt_dim(key) {
                pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()).insert((dim, *x, *y, *z), loot.clone());
            }
        }
        for (key, x, y, z, slots, fuel, remaining) in &dxt.brewing {
            if let Some(dim) = dxt_dim(key) {
                let mut entry = LiveBrewingStand::default();
                for (index, stack) in slots {
                    if let Some(slot) = entry.menu.slots.get_mut(*index as usize) {
                        *slot = stack.clone();
                    }
                }
                entry.stand.fuel = *fuel;
                entry.stand.brew_time = *remaining;
                if *remaining > 0 {
                    entry.stand.active_ingredient =
                        item_to_name(entry.menu.slots[3].0).and_then(BrewingIngredient::from_item);
                }
                brewing.insert((dim, *x, *y, *z), entry);
            }
        }
        let mut custom_entities = Vec::with_capacity(dxt.block_entities.len());
        for (key, x, y, z, state_id, tag) in &dxt.block_entities {
            if let Some(dim) = dxt_dim(key) {
                custom_entities.push(((dim, *x, *y, *z), *state_id, tag.clone()));
            }
        }
        block_entities = Some(
            block_entities
                .take()
                .unwrap_or_default()
                .into_iter()
                .chain(custom_entities)
                .collect(),
        );
    }
    // SGN1 records name their dimension by canonical key like DXT1's, so they
    // resolve against the same registry this process is running.
    if !sign_meta_records.is_empty() {
        let mut meta = sign_meta().lock().unwrap_or_else(|e| e.into_inner());
        for (key, x, y, z, record) in sign_meta_records {
            if let Some(dim) = dxt_dim(&key) {
                meta.insert((dim, x, y, z), record);
            }
        }
    }
    if let Some(saved) = advancements {
        *adv_done().lock().unwrap_or_else(|e| e.into_inner()) = saved.granted;
        *player_advancements().lock().unwrap_or_else(|e| e.into_inner()) = saved.core;
        *adv_prog().lock().unwrap_or_else(|e| e.into_inner()) = saved.datapack;
    } else {
        *player_advancements().lock().unwrap_or_else(|e| e.into_inner()) = AdvancementTracker::default();
        adv_prog().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
    restore_gamerules(state.gamerules.as_deref());
    *WORLD_SPAWN_PITCH.lock().unwrap_or_else(|e| e.into_inner()) = state.spawn_pitch;
    *saved_players().lock().unwrap_or_else(|e| e.into_inner()) = state.players;
    *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut state.player_extras);
    set_end_dragon_fight_save(state.end_dragon_fight.take());
    let raids = std::mem::take(&mut state.raids);
    let mobs_by_uuid: HashMap<[u8; 16], (i32, i64)> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|mob| (mob.uuid, (mob.eid, mob.etype)))
        .collect();
    let mut restored_raiders = HashMap::new();
    let mut restored_captains = HashMap::new();
    for (dim, raid) in &raids {
        for (&id, &(uuid, captain)) in &raid.roster {
            let Some(&(eid, _)) = mobs_by_uuid.get(&uuid) else { continue };
            restored_raiders.insert(eid, (*dim, raid.center, id));
            if captain {
                restored_captains.insert(eid, (*dim, raid.center));
            }
        }
    }
    *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()) = restored_raiders;
    *live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()) = restored_captains;
    // The wave-starting raider totals restore with their raids: without them
    // the boss bar's denominator defaults to the survivors, pinning progress
    // at 100% until the wave is fully defeated. A legacy save has no RDT1
    // footer and keeps that degraded fallback.
    if !raid_totals.is_empty() {
        let mut totals = live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner());
        for ((dim, center), total) in raid_totals {
            if raids.iter().any(|(d, raid)| *d == dim && raid.center == center) {
                totals.insert((dim, center), total);
            }
        }
    }
    *saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = raids;
    *live_brewing_stands().lock().unwrap_or_else(|e| e.into_inner()) = brewing;
    // FEX1/CBE1 apply after every furnace/container restore above so the extras
    // land on the records those paths placed; a command block whose block is
    // gone simply keeps no record.
    for (dim, x, y, z, cook_total, xp, ledger) in furnace_extras {
        restore_furnace_extras((dim, x, y, z), cook_total, xp, ledger);
    }
    for ((dim, x, y, z), save) in &saved_command_blocks {
        command_block_save_apply(*dim, (*x, *y, *z), save);
    }
    restore_wbe_entries(wbe_entries);
    restore_saved_bossbars(saved_bossbars);
    restore_saved_teams(saved_teams, saved_team_visibilities);
    if let Some(saved_scoreboard) = saved_scoreboard {
        restore_saved_scoreboard(saved_scoreboard);
    }
    restore_saved_recipe_books(saved_recipe_books);
    restore_saved_player_stats(saved_stats);
    restore_saved_block_entities(block_entities);
    // The mod-bridge trailers apply last: their codecs validate the whole blob
    // before touching live state, and running them after the core world is
    // fully restored means a corrupt trailer can never observe — or leave —
    // half-loaded core state.
    apply_mod_bridge_trailers(mof1, aer1)?;
    eprintln!(
        "[spine] loaded {} dirty chunks",
        world().len()
    );
    rebuild_derived_indexes();
    Ok(())
}

const BREWING_SAVE_MAGIC: &[u8; 4] = b"BRS1";

/// The live brewing stands a custom dimension owns, for DXT1. The BRS1 footer
/// keeps its vanilla-only set and its byte-identical layout.
fn collect_dxt_brewing(dxt: &mut DxtEntries) {
    let stands = live_brewing_stands().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries: Vec<_> = stands
        .iter()
        .filter(|(pos, _)| !pos.0.is_vanilla())
        .collect();
    entries.sort_by_key(|(&(dim, x, y, z), _)| (dim_key(dim), x, y, z));
    for (&(dim, x, y, z), entry) in entries {
        let slots = entry
            .menu
            .slots
            .iter()
            .enumerate()
            .filter(|(_, stack)| stack.1 > 0)
            .map(|(i, stack)| (i as i16, stack.clone()))
            .collect();
        let current =
            item_to_name(entry.menu.slots[3].0).and_then(BrewingIngredient::from_item);
        let remaining = if current == entry.stand.active_ingredient {
            entry.stand.brew_time
        } else {
            0
        };
        dxt.brewing
            .push((dim_key(dim), x, y, z, slots, entry.stand.fuel, remaining));
    }
}

fn append_brewing_footer(out: &mut Vec<u8>) {
    let stands = live_brewing_stands().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries: Vec<_> = stands
        .iter()
        .filter(|(pos, stand)| {
            pos.0.is_vanilla()
                && (stand.stand.fuel > 0
                    || stand.menu.slots.iter().any(|stack| stack.1 > 0))
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|(&(dim, x, y, z), _)| (dim.index(), x, y, z));
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (&(dim, x, y, z), entry) in entries {
        out.push(dim.index() as u8);
        for coordinate in [x, y, z] {
            out.extend_from_slice(&coordinate.to_be_bytes());
        }
        let slots = entry
            .menu
            .slots
            .iter()
            .enumerate()
            .filter(|(_, stack)| stack.1 > 0)
            .map(|(i, stack)| (i as i16, stack.clone()))
            .collect();
        write_stack_table(out, &slots);
        out.push(entry.stand.fuel);
        // If the ingredient was swapped since the last tick, the outstanding
        // recipe is already invalid. The loaded entity can start a new one.
        let current = item_to_name(entry.menu.slots[3].0).and_then(BrewingIngredient::from_item);
        let remaining = if current == entry.stand.active_ingredient {
            entry.stand.brew_time
        } else {
            0
        };
        out.extend_from_slice(&remaining.to_be_bytes());
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(BREWING_SAVE_MAGIC);
}

fn read_brewing_footer(
    payload: &[u8],
) -> Result<(&[u8], HashMap<DimBlockPos, LiveBrewingStand>), &'static str> {
    let mut stands = HashMap::new();
    if !payload.ends_with(BREWING_SAVE_MAGIC) {
        return Ok((payload, stands));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated brewing footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid brewing footer size")?;
    let start = end.checked_sub(size).ok_or("invalid brewing footer size")?;
    let body = &payload[start..end];
    let mut p = 0;
    let count = read_dim2_count(body, &mut p, 17).map_err(|_| "invalid brewing stand count")?;
    for _ in 0..count {
        let header = body
            .get(p..p + 13)
            .ok_or("truncated brewing stand position")?;
        p += header.len();
        let dim = DimId::from_index(header[0] as usize).ok_or("invalid brewing dimension")?;
        let coordinate = |i| i32::from_be_bytes(header[i..i + 4].try_into().unwrap_or_default());
        let key = (dim, coordinate(1), coordinate(5), coordinate(9));
        let slots = read_stack_table(body, &mut p, true);
        let timers = body.get(p..p + 3).ok_or("truncated brewing stand timers")?;
        p += timers.len();
        let mut entry = LiveBrewingStand::default();
        for (index, stack) in slots {
            *entry
                .menu
                .slots
                .get_mut(index as usize)
                .ok_or("invalid brewing slot")? = stack;
        }
        entry.stand.fuel = timers[0];
        entry.stand.brew_time = u16::from_be_bytes(timers[1..3].try_into().unwrap_or_default());
        if entry.stand.fuel > BREW_FUEL_PER_POWDER || entry.stand.brew_time > BREW_TIME_TICKS {
            return Err("invalid brewing stand timers");
        }
        if entry.stand.brew_time > 0 {
            entry.stand.active_ingredient =
                item_to_name(entry.menu.slots[3].0).and_then(BrewingIngredient::from_item);
            if entry.stand.active_ingredient.is_none() {
                return Err("brewing stand has a timer without an ingredient");
            }
        }
        if stands.insert(key, entry).is_some() {
            return Err("duplicate brewing stand position");
        }
    }
    if p != body.len() {
        return Err("trailing bytes in brewing footer");
    }
    Ok((&payload[..start], stands))
}

// ---------- sign display metadata footer ----------
//
// CREATIVE-P02-SALVAGE-1 gave signs live dye/glow/ink/wax state
// (`sign_meta()`): both sides' text colour and glow flag plus the block-level
// wax bit. The sign sections — legacy, DIM1 and DXT1 — carry only the four
// text lines, so without this footer a restart silently returns every dyed,
// glowing or waxed sign to vanilla defaults. Written as an SGN1 footer only
// for entries that differ from those defaults, so a world whose signs were
// never dressed keeps the exact pre-record byte layout. It sits between DXT1
// and WBE1 in the file, which puts its peel between `read_wbe_footer` and
// `read_dxt_footer`.
//
// Body: `[schema u8][count u32]` then per entry
// `[dim key][x i32][y i32][z i32][front colour][front glow][back colour]
// [back glow][waxed]`, where a colour is `[len u16][utf8]` restricted to the
// sixteen vanilla dye names and each flag is a single 0/1 byte. Framed
// `[body][body size u64][SGN1]` like the other save-state footers.
const SIGN_META_MAGIC: &[u8; 4] = b"SGN1";
const SIGN_META_SCHEMA: u8 = 1;
const SIGN_META_FOOTER_LEN: usize = 12;
/// `(dim key, x, y, z, meta)` — one sign's non-default display state. The
/// dimension rides as its canonical key, like DXT1, so a datapack reorder
/// between restarts cannot move the record.
type SignMetaRecord = (String, i32, i32, i32, SignBlockMeta);

fn sign_side_is_default(side: &SignSideMeta) -> bool {
    side.color == "black" && !side.has_glowing_text
}

fn sign_meta_is_default(meta: &SignBlockMeta) -> bool {
    sign_side_is_default(&meta.front)
        && sign_side_is_default(&meta.back)
        && !meta.is_waxed
}

fn write_sign_side_meta(out: &mut Vec<u8>, side: &SignSideMeta) {
    out.extend_from_slice(&(side.color.len() as u16).to_be_bytes());
    out.extend_from_slice(side.color.as_bytes());
    out.push(u8::from(side.has_glowing_text));
}

fn append_sign_meta_footer(out: &mut Vec<u8>) {
    // Every stored entry is persisted verbatim when it says something the
    // defaults do not: `sign_meta_at`'s lazy sweep is left to runtime reads so
    // a sign whose chunk is not currently loaded cannot lose its dye state to
    // a save-time block probe.
    let mut entries: Vec<SignMetaRecord> = Vec::new();
    for (&(dim, x, y, z), meta) in sign_meta()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        if !sign_meta_is_default(meta) {
            entries.push((dim_key(dim), x, y, z, meta.clone()));
        }
    }
    if entries.is_empty() {
        return;
    }
    entries.sort_by(|a, b| (&a.0, a.1, a.2, a.3).cmp(&(&b.0, b.1, b.2, b.3)));
    let start = out.len();
    out.push(SIGN_META_SCHEMA);
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (key, x, y, z, meta) in &entries {
        write_dxt_key(out, key);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        write_sign_side_meta(out, &meta.front);
        write_sign_side_meta(out, &meta.back);
        out.push(u8::from(meta.is_waxed));
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(SIGN_META_MAGIC);
}

fn read_sign_side_meta(body: &[u8], p: &mut usize) -> Result<SignSideMeta, &'static str> {
    let len = u16::from_be_bytes(
        body.get(*p..*p + 2)
            .ok_or("truncated sign colour length")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    *p += 2;
    let bytes = body.get(*p..*p + len).ok_or("truncated sign colour")?;
    *p += len;
    let color = std::str::from_utf8(bytes)
        .map_err(|_| "invalid sign colour")?
        .to_string();
    if !megu_core::dye_and_items::DyeColor::ALL
        .iter()
        .any(|c| c.name() == color.as_str())
    {
        return Err("invalid sign colour");
    }
    let has_glowing_text = match body.get(*p) {
        Some(0) => {
            *p += 1;
            false
        }
        Some(1) => {
            *p += 1;
            true
        }
        _ => return Err("invalid sign glow flag"),
    };
    Ok(SignSideMeta {
        color,
        has_glowing_text,
    })
}

fn read_sign_meta_footer(payload: &[u8]) -> Result<(&[u8], Vec<SignMetaRecord>), &'static str> {
    if !payload.ends_with(SIGN_META_MAGIC) {
        return Ok((payload, Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(SIGN_META_FOOTER_LEN)
        .ok_or("truncated sign meta footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid sign meta footer size")?;
    let start = end.checked_sub(size).ok_or("invalid sign meta footer size")?;
    let body = &payload[start..end];
    let mut p = 0usize;
    if body.first() != Some(&SIGN_META_SCHEMA) {
        return Err("unsupported sign meta footer");
    }
    p += 1;
    let count = u32::from_be_bytes(
        body.get(p..p + 4)
            .ok_or("truncated sign meta count")?
            .try_into()
            .unwrap_or_default(),
    ) as usize;
    p += 4;
    // The smallest legal entry is an empty dim key (2 length bytes), 12
    // position bytes, two "red" colours at 6 bytes each, and the wax byte:
    // 27 bytes.
    if count > body.len().saturating_sub(p) / 27 {
        return Err("invalid sign meta count");
    }
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        let key = read_dxt_key(body, &mut p)?.to_string();
        let pos = body
            .get(p..p + 12)
            .ok_or("truncated sign meta position")?;
        p += 12;
        let x = i32::from_be_bytes(pos[..4].try_into().unwrap_or_default());
        let y = i32::from_be_bytes(pos[4..8].try_into().unwrap_or_default());
        let z = i32::from_be_bytes(pos[8..12].try_into().unwrap_or_default());
        let front = read_sign_side_meta(body, &mut p)?;
        let back = read_sign_side_meta(body, &mut p)?;
        let is_waxed = match body.get(p) {
            Some(0) => {
                p += 1;
                false
            }
            Some(1) => {
                p += 1;
                true
            }
            _ => return Err("invalid sign wax flag"),
        };
        records.push((
            key,
            x,
            y,
            z,
            SignBlockMeta {
                front,
                back,
                is_waxed,
            },
        ));
    }
    if p != body.len() {
        return Err("trailing bytes in sign meta footer");
    }
    Ok((&payload[..start], records))
}

// ---------- W-BE mechanism registry footer ----------
//
// The world-mechanisms registry (`world_block_entity_registry`) owns the
// eleven live block-entity families — brewing stand, crafter, campfire,
// jukebox, spawner, lectern, chiseled bookshelf, decorated pot, beacon,
// conduit and beehive — keyed by dimension and block. Written as a WBE1 footer only when the registry holds
// something, so a world without mechanism entities keeps the exact pre-record
// byte layout (and `the_tick_preserves_the_saved_world_payload_byte_for_byte`
// sees not one extra byte). Framed `[body][body size u64][WBE1]` like the
// other save-state footers; each entry is `[dim key u16+utf8][x][y][z][kind u8]
// [payload len u32][payload]`, where the payload is named NBT for the ten
// `to_nbt` families and a compact binary record for the component-aware live
// brewing stand.
const WBE_MAGIC: &[u8; 4] = b"WBE1";

/// Kind tags in `VanillaBlockEntity` declaration order.
fn wbe_entity_tag(entity: &VanillaBlockEntity) -> u8 {
    match entity {
        VanillaBlockEntity::BrewingStand(_) => 0,
        VanillaBlockEntity::Crafter(_) => 1,
        VanillaBlockEntity::Campfire(_) => 2,
        VanillaBlockEntity::Jukebox(_) => 3,
        VanillaBlockEntity::MobSpawner(_) => 4,
        VanillaBlockEntity::Lectern(_) => 5,
        VanillaBlockEntity::ChiseledBookshelf(_) => 6,
        VanillaBlockEntity::DecoratedPot(_) => 7,
        VanillaBlockEntity::Beacon(_) => 8,
        VanillaBlockEntity::Conduit(_) => 9,
        VanillaBlockEntity::Beehive(_) => 10,
    }
}

// Declaration-order tables for the brewing stand's fieldless enums: encode is
// the `as u8` discriminant, decode indexes back into the same table.
const WBE_POTION_KINDS: [PotionKind; 46] = [
    PotionKind::Water,
    PotionKind::Mundane,
    PotionKind::Thick,
    PotionKind::Awkward,
    PotionKind::NightVision,
    PotionKind::LongNightVision,
    PotionKind::Invisibility,
    PotionKind::LongInvisibility,
    PotionKind::Leaping,
    PotionKind::LongLeaping,
    PotionKind::StrongLeaping,
    PotionKind::FireResistance,
    PotionKind::LongFireResistance,
    PotionKind::Swiftness,
    PotionKind::LongSwiftness,
    PotionKind::StrongSwiftness,
    PotionKind::Slowness,
    PotionKind::LongSlowness,
    PotionKind::StrongSlowness,
    PotionKind::TurtleMaster,
    PotionKind::LongTurtleMaster,
    PotionKind::StrongTurtleMaster,
    PotionKind::WaterBreathing,
    PotionKind::LongWaterBreathing,
    PotionKind::Healing,
    PotionKind::StrongHealing,
    PotionKind::Harming,
    PotionKind::StrongHarming,
    PotionKind::Poison,
    PotionKind::LongPoison,
    PotionKind::StrongPoison,
    PotionKind::Regeneration,
    PotionKind::LongRegeneration,
    PotionKind::StrongRegeneration,
    PotionKind::Strength,
    PotionKind::LongStrength,
    PotionKind::StrongStrength,
    PotionKind::Weakness,
    PotionKind::LongWeakness,
    PotionKind::Luck,
    PotionKind::SlowFalling,
    PotionKind::LongSlowFalling,
    PotionKind::WindCharged,
    PotionKind::Oozing,
    PotionKind::Infested,
    PotionKind::Weaving,
];
const WBE_POTION_FORMS: [PotionForm; 3] = [
    PotionForm::Drinkable,
    PotionForm::Splash,
    PotionForm::Lingering,
];
const WBE_INGREDIENTS: [BrewingIngredient; 22] = [
    BrewingIngredient::NetherWart,
    BrewingIngredient::FermentedSpiderEye,
    BrewingIngredient::GoldenCarrot,
    BrewingIngredient::RabbitFoot,
    BrewingIngredient::MagmaCream,
    BrewingIngredient::Sugar,
    BrewingIngredient::TurtleHelmet,
    BrewingIngredient::Pufferfish,
    BrewingIngredient::GlisteringMelonSlice,
    BrewingIngredient::SpiderEye,
    BrewingIngredient::GhastTear,
    BrewingIngredient::BlazePowder,
    BrewingIngredient::PhantomMembrane,
    BrewingIngredient::BreezeRod,
    BrewingIngredient::SlimeBlock,
    BrewingIngredient::Stone,
    BrewingIngredient::Cobweb,
    BrewingIngredient::Redstone,
    BrewingIngredient::GlowstoneDust,
    BrewingIngredient::Gunpowder,
    BrewingIngredient::DragonBreath,
    BrewingIngredient::GlassBottle,
];

/// The live brewing stand's binary payload: `[blaze_powder u8][fuel u8]
/// [brew_time u16][ingredient item u8 = 0xFF none][ingredient count u8 when set]
/// [active_ingredient u8 = 0xFF none]` then three bottles, each `[kind u8 =
/// 0xFF none][form u8 when set]`.
fn wbe_write_brewing(stand: &BrewingStand, out: &mut Vec<u8>) {
    out.push(stand.blaze_powder);
    out.push(stand.fuel);
    out.extend_from_slice(&stand.brew_time.to_be_bytes());
    match stand.ingredient {
        Some((item, count)) => {
            out.push(item as u8);
            out.push(count);
        }
        None => out.push(0xFF),
    }
    out.push(stand.active_ingredient.map_or(0xFF, |item| item as u8));
    for bottle in &stand.bottles {
        match bottle {
            Some(potion) => {
                out.push(potion.kind as u8);
                out.push(potion.form as u8);
            }
            None => out.push(0xFF),
        }
    }
}

fn wbe_read_brewing(payload: &[u8]) -> Option<BrewingStand> {
    let mut input = SaveInput(payload);
    let blaze_powder = input.byte().ok()?;
    let fuel = input.byte().ok()?;
    let brew_time = u16::from_be_bytes(input.take().ok()?);
    let ingredient = match input.byte().ok()? {
        0xFF => None,
        item => Some((
            WBE_INGREDIENTS.get(usize::from(item)).copied()?,
            input.byte().ok()?,
        )),
    };
    let active_ingredient = match input.byte().ok()? {
        0xFF => None,
        item => Some(WBE_INGREDIENTS.get(usize::from(item)).copied()?),
    };
    let mut bottles = [None, None, None];
    for bottle in &mut bottles {
        match input.byte().ok()? {
            0xFF => {}
            kind => {
                let kind = WBE_POTION_KINDS.get(usize::from(kind)).copied()?;
                let form = WBE_POTION_FORMS.get(usize::from(input.byte().ok()?)).copied()?;
                *bottle = Some(BrewingPotion { kind, form });
            }
        }
    }
    if !input.0.is_empty() {
        return None;
    }
    Some(BrewingStand {
        bottles,
        ingredient,
        blaze_powder,
        fuel,
        brew_time,
        active_ingredient,
    })
}

/// One registry entry's opaque payload: named NBT for the ten `to_nbt`
/// families, the binary record above for the live brewing stand.
fn wbe_entity_payload(entity: &VanillaBlockEntity) -> Option<Vec<u8>> {
    let tag = match entity {
        VanillaBlockEntity::BrewingStand(stand) => {
            let mut payload = Vec::new();
            wbe_write_brewing(stand, &mut payload);
            return Some(payload);
        }
        VanillaBlockEntity::Crafter(be) => be.to_nbt(),
        VanillaBlockEntity::Campfire(be) => be.to_nbt(),
        VanillaBlockEntity::Jukebox(be) => be.to_nbt(),
        VanillaBlockEntity::MobSpawner(be) => be.to_nbt(),
        VanillaBlockEntity::Lectern(be) => be.to_nbt(),
        VanillaBlockEntity::ChiseledBookshelf(be) => be.to_nbt(),
        VanillaBlockEntity::DecoratedPot(be) => be.to_nbt(),
        VanillaBlockEntity::Beacon(be) => be.to_nbt(),
        VanillaBlockEntity::Conduit(be) => be.to_nbt(),
        VanillaBlockEntity::Beehive(be) => be.to_nbt(),
    };
    crate::nbt::write_named(&crate::nbt::NbtString::text(""), &tag).ok()
}

fn wbe_entity_from_payload(
    kind: u8,
    payload: &[u8],
) -> Result<VanillaBlockEntity, &'static str> {
    if kind == 0 {
        return wbe_read_brewing(payload)
            .map(VanillaBlockEntity::BrewingStand)
            .ok_or("invalid W-BE brewing stand record");
    }
    let (name, tag) = crate::nbt::read_named(payload)?;
    if !name.0.is_empty() || !matches!(tag, crate::nbt::Tag::Compound(_)) {
        return Err("W-BE record must be an unnamed compound");
    }
    match kind {
        1 => CrafterBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::Crafter),
        2 => CampfireBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::Campfire),
        3 => JukeboxBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::Jukebox),
        4 => MobSpawnerBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::MobSpawner),
        5 => LecternBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::Lectern),
        6 => ChiseledBookshelfBlockEntity::from_nbt(&tag)
            .map(VanillaBlockEntity::ChiseledBookshelf),
        7 => DecoratedPotBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::DecoratedPot),
        8 => BeaconBlockEntity::from_nbt(&tag).map(VanillaBlockEntity::Beacon),
        9 => ConduitState::from_nbt(&tag).map(VanillaBlockEntity::Conduit),
        10 => BeehiveState::from_nbt(&tag).map(VanillaBlockEntity::Beehive),
        _ => return Err("unknown W-BE entity kind"),
    }
    .ok_or("invalid W-BE entity payload")
}

/// `(dim block pos, entity kind, NBT blob)` — one saved block entity outside
/// the Overworld.
type WbeFooterEntry = ((DimId, i32, i32, i32), u8, Vec<u8>);

fn append_wbe_footer(out: &mut Vec<u8>) {
    let mut entries: Vec<WbeFooterEntry> = Vec::new();
    {
        let registry = world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (&key, entity) in registry.iter() {
            if key.0.dimension_id().is_empty() {
                continue;
            }
            let Some(payload) = wbe_entity_payload(entity) else {
                continue;
            };
            entries.push((key, wbe_entity_tag(entity), payload));
        }
    }
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|(key, kind, _)| (dim_key(key.0), key.1, key.2, key.3, *kind));
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for ((dim, x, y, z), kind, payload) in entries {
        let key = dim_key(dim);
        out.extend_from_slice(&(key.len() as u16).to_be_bytes());
        out.extend_from_slice(key.as_bytes());
        save_numbers!(out, x, y, z);
        out.push(kind);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(WBE_MAGIC);
}

/// The block entities a WBE1 body carries back: position to the live record.
type SavedBlockEntities = Vec<(DimBlockPos, VanillaBlockEntity)>;

fn read_wbe_footer(
    payload: &[u8],
) -> Result<(&[u8], SavedBlockEntities), &'static str> {
    let (payload, body) = split_save_footer(payload, WBE_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    let count = u32::from_be_bytes(input.take()?) as usize;
    // One entry is at least 2 + 12 + 1 + 4 bytes; a larger count is corrupt.
    if count > input.0.len() / 19 {
        return Err("invalid W-BE entity count");
    }
    let mut entries = Vec::with_capacity(count);
    let mut positions = HashSet::new();
    for _ in 0..count {
        let key_len = usize::from(u16::from_be_bytes(input.take()?));
        let key = std::str::from_utf8(input.bytes(key_len)?)
            .map_err(|_| "invalid W-BE dimension key")?
            .to_owned();
        let (x, y, z) = (
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
            i32::from_be_bytes(input.take()?),
        );
        let kind = input.byte()?;
        let len = u32::from_be_bytes(input.take()?) as usize;
        let entity = wbe_entity_from_payload(kind, input.bytes(len)?)?;
        // A dimension a dropped datapack took with it keeps nothing here, the
        // same convention DXT1 records follow.
        let Some(dim) = dxt_dim(&key) else {
            continue;
        };
        if !positions.insert((dim, x, y, z)) {
            return Err("duplicate W-BE entity position");
        }
        entries.push(((dim, x, y, z), entity));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in W-BE footer");
    }
    Ok((payload, entries))
}

/// Install WBE1 records as the live mechanism registry: the save is
/// authoritative, so whatever was registered is replaced wholesale.
fn restore_wbe_entries(entries: Vec<(DimBlockPos, VanillaBlockEntity)>) {
    let mut registry = world_block_entity_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.clear();
    for (key, entity) in entries {
        registry.insert(key, entity);
    }
}

// ---------- gameplay registries (BAR1 / TEM1) ----------
//
// Custom bossbars and scoreboard teams live entirely in operator-created
// registries; vanilla keeps both in the world's persistent data, so a restart
// that forgets them strips every bar off its viewers and every member off its
// team. Each footer is emitted only while its registry holds entries, keeping
// an untouched world's tail byte-for-byte.

const BOSSBAR_MAGIC: &[u8; 4] = b"BAR1";
const TEAM_MAGIC: &[u8; 4] = b"TEM1";
const SCOREBOARD_MAGIC: &[u8; 4] = b"SBC1";
/// Schema 2 adds the bossbar property flags to BAR1 and the per-team
/// `deathMessageVisibility` block to TEM1; readers accept 1 and 2.
const GAMEPLAY_REGISTRY_SCHEMA: u8 = 2;
const SCOREBOARD_SCHEMA: u8 = 1;
const MAX_SAVED_BARS: usize = 4_096;
const MAX_SAVED_TEAMS: usize = 4_096;
const MAX_SAVED_OBJECTIVES: usize = 4_096;
const MAX_SAVED_SCORES: usize = 262_144;
const MAX_BAR_PLAYERS: usize = 65_536;
const MAX_TEAM_MEMBERS: usize = 65_536;
const MAX_REGISTRY_STR: usize = 8_192;

/// `(bar id, bar)` entries the `BAR1` footer round-trips.
type SavedBossbars = Vec<(String, Bossbar)>;
/// `(uuid, book)` entries the recipe-book footer round-trips.
type SavedRecipeBooks = Vec<([u8; 16], PlayerRecipeBook)>;
/// `(uuid, stats)` entries the player-stats footer round-trips.
type SavedPlayerStats = Vec<([u8; 16], PlayerStats)>;

fn write_registry_str(out: &mut Vec<u8>, value: &str) {
    assert!(
        value.len() <= MAX_REGISTRY_STR,
        "bossbar/team string exceeds save bound"
    );
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn read_registry_str(input: &mut SaveInput<'_>) -> Result<String, &'static str> {
    let len = u16::from_be_bytes(input.take()?) as usize;
    if len > MAX_REGISTRY_STR {
        return Err("invalid registry string length");
    }
    std::str::from_utf8(input.bytes(len)?)
        .map(str::to_owned)
        .map_err(|_| "invalid registry string UTF-8")
}

fn append_bossbar_footer(out: &mut Vec<u8>) {
    let bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
    if bars.is_empty() {
        return;
    }
    let mut ids: Vec<&String> = bars.keys().collect();
    ids.sort();
    let start = out.len();
    out.push(GAMEPLAY_REGISTRY_SCHEMA);
    megu_core::varint::write_varlong_i64(ids.len() as i64, out);
    for id in ids {
        let bar = &bars[id];
        write_registry_str(out, id);
        write_registry_str(out, &bar.name);
        out.push(bar.color);
        out.push(bar.style);
        save_numbers!(out, bar.value, bar.max);
        out.push(u8::from(bar.visible));
        let mut uuids: Vec<&[u8; 16]> = bar.players.iter().collect();
        uuids.sort();
        megu_core::varint::write_varlong_i64(uuids.len() as i64, out);
        for uuid in uuids {
            out.extend_from_slice(uuid);
        }
        // Schema 2: the darken-screen / boss-music / world-fog flag byte.
        out.push(bar.flags());
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(BOSSBAR_MAGIC);
}

fn read_bossbar_footer(
    payload: &[u8],
) -> Result<(&[u8], SavedBossbars), &'static str> {
    let (payload, body) = split_save_footer(payload, BOSSBAR_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    let schema = input.byte()?;
    if !matches!(schema, 1 | GAMEPLAY_REGISTRY_SCHEMA) {
        return Err("unsupported bossbar footer");
    }
    let count = input.var_count(4)?;
    if count > MAX_SAVED_BARS {
        return Err("invalid bossbar count");
    }
    let mut bars = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_registry_str(&mut input)?;
        if id.is_empty() {
            return Err("empty bossbar id");
        }
        let bar = Bossbar {
            name: read_registry_str(&mut input)?,
            color: input.byte()?,
            style: input.byte()?,
            value: i32::from_be_bytes(input.take()?),
            max: i32::from_be_bytes(input.take()?),
            visible: input.flag()?,
            // Schema 1 predates the property flags: vanilla `BossEvent`
            // defaults all three on.
            darken_screen: true,
            play_boss_music: true,
            create_world_fog: true,
            players: HashSet::new(),
        };
        if bar.max <= 0 {
            return Err("invalid bossbar max");
        }
        let pcount = input.var_count(16)?;
        if pcount > MAX_BAR_PLAYERS {
            return Err("invalid bossbar player count");
        }
        let mut players = HashSet::with_capacity(pcount);
        for _ in 0..pcount {
            if !players.insert(input.take::<16>()?) {
                return Err("duplicate bossbar player");
            }
        }
        let mut bar = Bossbar { players, ..bar };
        if schema >= 2 {
            let flags = input.byte()?;
            if flags > 7 {
                return Err("invalid bossbar flags");
            }
            bar.darken_screen = flags & 1 != 0;
            bar.play_boss_music = flags & 2 != 0;
            bar.create_world_fog = flags & 4 != 0;
        }
        bars.push((id, bar));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in bossbar footer");
    }
    Ok((payload, bars))
}

fn append_team_footer(out: &mut Vec<u8>) {
    let reg = teams().lock().unwrap_or_else(|e| e.into_inner());
    if reg.teams.is_empty() {
        return;
    }
    let start = out.len();
    out.push(GAMEPLAY_REGISTRY_SCHEMA);
    megu_core::varint::write_varlong_i64(reg.teams.len() as i64, out);
    // BTreeMap iterates sorted, keeping the save deterministic.
    for (name, team) in &reg.teams {
        write_registry_str(out, name);
        write_registry_str(out, &team.display_name);
        megu_core::varint::write_varlong_i64(team.color as i64, out);
        out.push(team.friendly_flags());
        write_registry_str(out, &team.nametag_visibility);
        write_registry_str(out, &team.collision_rule);
        write_registry_str(out, &team.prefix);
        write_registry_str(out, &team.suffix);
        megu_core::varint::write_varlong_i64(team.members.len() as i64, out);
        for member in &team.members {
            write_registry_str(out, member);
        }
    }
    // Schema 2: `deathMessageVisibility` lives outside `Team` (the wire
    // packet does not carry it), so it round-trips as a trailing
    // (team, visibility) block. Entries for deleted teams are dropped.
    {
        let vis = team_death_message_visibilities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<(&String, &String)> = vis
            .iter()
            .filter(|(team, _)| reg.teams.contains_key(*team))
            .collect();
        entries.sort();
        megu_core::varint::write_varlong_i64(entries.len() as i64, out);
        for (team, visibility) in entries {
            write_registry_str(out, team);
            write_registry_str(out, visibility);
        }
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(TEAM_MAGIC);
}

/// `read_team_footer`'s answer: the payload with the footer split off, the team
/// registry the footer carried, and each team's death-message visibility.
type TeamFooter<'a> = (&'a [u8], TeamRegistry, HashMap<String, String>);

fn read_team_footer(payload: &[u8]) -> Result<TeamFooter<'_>, &'static str> {
    let (payload, body) = split_save_footer(payload, TEAM_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, TeamRegistry::default(), HashMap::new()));
    };
    let mut input = SaveInput(body);
    let schema = input.byte()?;
    if !matches!(schema, 1 | GAMEPLAY_REGISTRY_SCHEMA) {
        return Err("unsupported team footer");
    }
    let count = input.var_count(4)?;
    if count > MAX_SAVED_TEAMS {
        return Err("invalid team count");
    }
    let mut reg = TeamRegistry::default();
    for _ in 0..count {
        let name = read_registry_str(&mut input)?;
        if name.is_empty() {
            return Err("empty team name");
        }
        let display_name = read_registry_str(&mut input)?;
        let color = input.varint()?;
        if !(0..=21).contains(&color) {
            return Err("invalid team color");
        }
        let flags = input.byte()?;
        if flags > 3 {
            return Err("invalid team flags");
        }
        let nametag_visibility = read_registry_str(&mut input)?;
        let collision_rule = read_registry_str(&mut input)?;
        let prefix = read_registry_str(&mut input)?;
        let suffix = read_registry_str(&mut input)?;
        let mcount = input.var_count(3)?;
        if mcount > MAX_TEAM_MEMBERS {
            return Err("invalid team member count");
        }
        let mut members = BTreeSet::new();
        for _ in 0..mcount {
            let member = read_registry_str(&mut input)?;
            if member.is_empty() || !members.insert(member.clone()) {
                return Err("invalid or duplicate team member");
            }
            // Vanilla keeps a member on at most one team; a save claiming
            // otherwise is corrupt rather than a tie to break.
            if reg.member_team.insert(member, name.clone()).is_some() {
                return Err("team member listed on two teams");
            }
        }
        let team = Team {
            name: name.clone(),
            display_name,
            color: color as i32,
            friendly_fire: flags & 1 != 0,
            see_friendly_invisibles: flags & 2 != 0,
            nametag_visibility,
            collision_rule,
            prefix,
            suffix,
            members,
        };
        if reg.teams.insert(name, team).is_some() {
            return Err("duplicate team name");
        }
    }
    let mut visibilities = HashMap::new();
    if schema >= 2 {
        let vcount = input.var_count(3)?;
        if vcount > MAX_SAVED_TEAMS {
            return Err("invalid team visibility count");
        }
        for _ in 0..vcount {
            let team = read_registry_str(&mut input)?;
            let visibility = read_registry_str(&mut input)?;
            if !TEAM_DEATH_MESSAGE_VISIBILITIES.contains(&visibility.as_str()) {
                return Err("invalid team death message visibility");
            }
            // A visibility for a team the save does not carry is corrupt —
            // the writer filters those out, so only hand edits reach here.
            if !reg.teams.contains_key(&team) {
                return Err("team visibility for unknown team");
            }
            if visibilities.insert(team, visibility).is_some() {
                return Err("duplicate team visibility");
            }
        }
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in team footer");
    }
    Ok((payload, reg, visibilities))
}

fn restore_saved_bossbars(entries: SavedBossbars) {
    *bossbars().lock().unwrap_or_else(|e| e.into_inner()) =
        entries.into_iter().collect();
}

fn restore_saved_teams(reg: TeamRegistry, death_visibilities: HashMap<String, String>) {
    *teams().lock().unwrap_or_else(|e| e.into_inner()) = reg;
    *team_death_message_visibilities()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = death_visibilities;
}

// ---------- scoreboard state (SBC1) ----------
//
// The legacy mid-payload scoreboard section only carries objective names,
// score values and the sidebar slot — display names, render types, criteria
// names, trigger locks and the other 18 display slots would die on restart.
// SBC1 tucks between TEM1 and RCP1 and is authoritative for all of it; a
// save without the footer keeps the legacy sidebar-only behaviour.

/// `(name, criteria, display name, render type)` per saved objective.
type SavedObjectives = Vec<(String, ScoreboardCriteria, String, ScoreboardRenderType)>;
/// `(objective, owner, value, trigger enabled)` per saved score row.
type SavedScores = Vec<(String, String, i32, bool)>;

struct SavedScoreboard {
    objectives: SavedObjectives,
    scores: SavedScores,
    /// All 19 protocol display slots in declaration order.
    slots: [Option<String>; 19],
}

fn append_scoreboard_footer(out: &mut Vec<u8>) {
    let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    let has_state = !board.objectives.is_empty()
        || board.scores.values().any(|scores| !scores.is_empty())
        || board.display_slots.iter().any(Option::is_some);
    if !has_state {
        return;
    }
    let start = out.len();
    out.push(SCOREBOARD_SCHEMA);
    let mut objectives: Vec<&ScoreboardObjective> = board.objectives.values().collect();
    objectives.sort_by(|a, b| a.name.cmp(&b.name));
    megu_core::varint::write_varlong_i64(objectives.len() as i64, out);
    for objective in objectives {
        write_registry_str(out, &objective.name);
        write_registry_str(out, objective.criteria.name());
        write_registry_str(out, &objective.display_name);
        out.push(match objective.render_type {
            ScoreboardRenderType::Integer => 0,
            ScoreboardRenderType::Hearts => 1,
        });
    }
    let mut scores: Vec<(&String, &String, &ScoreboardScore)> = board
        .scores
        .iter()
        .flat_map(|(objective, rows)| {
            rows.iter()
                .map(move |(owner, score)| (objective, owner, score))
        })
        .collect();
    scores.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    megu_core::varint::write_varlong_i64(scores.len() as i64, out);
    for (objective, owner, score) in scores {
        write_registry_str(out, objective);
        write_registry_str(out, owner);
        save_numbers!(out, score.value);
        out.push(u8::from(score.trigger_enabled));
    }
    for slot in &board.display_slots {
        match slot {
            Some(name) => {
                out.push(1);
                write_registry_str(out, name);
            }
            None => out.push(0),
        }
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(SCOREBOARD_MAGIC);
}

fn read_scoreboard_footer(
    payload: &[u8],
) -> Result<(&[u8], Option<SavedScoreboard>), &'static str> {
    let (payload, body) = split_save_footer(payload, SCOREBOARD_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, None));
    };
    let mut input = SaveInput(body);
    if input.byte()? != SCOREBOARD_SCHEMA {
        return Err("unsupported scoreboard footer");
    }
    let ocount = input.var_count(4)?;
    if ocount > MAX_SAVED_OBJECTIVES {
        return Err("invalid scoreboard objective count");
    }
    let mut objectives = Vec::with_capacity(ocount);
    for _ in 0..ocount {
        let name = read_registry_str(&mut input)?;
        if name.is_empty() {
            return Err("empty scoreboard objective name");
        }
        let criteria_name = read_registry_str(&mut input)?;
        let criteria = ScoreboardCriteria::parse(&criteria_name)
            .ok_or("invalid scoreboard criteria")?;
        let display_name = read_registry_str(&mut input)?;
        let render_type = match input.byte()? {
            0 => ScoreboardRenderType::Integer,
            1 => ScoreboardRenderType::Hearts,
            _ => return Err("invalid scoreboard render type"),
        };
        objectives.push((name, criteria, display_name, render_type));
    }
    let scount = input.var_count(4)?;
    if scount > MAX_SAVED_SCORES {
        return Err("invalid scoreboard score count");
    }
    let mut scores = Vec::with_capacity(scount);
    for _ in 0..scount {
        let objective = read_registry_str(&mut input)?;
        let owner = read_registry_str(&mut input)?;
        let value = i32::from_be_bytes(input.take()?);
        let trigger_enabled = input.flag()?;
        scores.push((objective, owner, value, trigger_enabled));
    }
    let mut slots: [Option<String>; 19] = std::array::from_fn(|_| None);
    for slot in &mut slots {
        *slot = input.flag()?.then(|| read_registry_str(&mut input)).transpose()?;
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in scoreboard footer");
    }
    Ok((
        payload,
        Some(SavedScoreboard {
            objectives,
            scores,
            slots,
        }),
    ))
}

fn restore_saved_scoreboard(saved: SavedScoreboard) {
    let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
    for (name, criteria, display_name, render_type) in saved.objectives {
        if board.objectives.contains_key(&name) {
            let objective = board.objectives.get_mut(&name).unwrap();
            objective.criteria = criteria;
            objective.display_name = display_name;
            objective.render_type = render_type;
        } else {
            board.objectives.insert(
                name.clone(),
                ScoreboardObjective {
                    name,
                    criteria,
                    display_name,
                    render_type,
                },
            );
        }
    }
    for (objective, owner, value, trigger_enabled) in saved.scores {
        // A score row for an objective the save does not carry is corrupt;
        // the writer emits objectives before scores so this cannot happen
        // on a footer this build wrote.
        if !board.objectives.contains_key(&objective) {
            continue;
        }
        if let Ok(score) = board.score_mut(&owner, &objective) {
            score.value = value;
            score.trigger_enabled = trigger_enabled;
        }
    }
    // The footer is authoritative for every slot: a save that wrote it saw
    // the whole 19-slot array, so absent slots are cleared, not preserved.
    for (index, slot) in saved.slots.iter().enumerate() {
        board.display_slots[index] = match slot {
            Some(name) if board.objectives.contains_key(name) => Some(name.clone()),
            _ => None,
        };
    }
}

// ---------- per-player gameplay state (RCP1 / STA1) ----------
//
// Recipe books and stat counters live in per-uuid registries keyed off the
// protocol lane; vanilla keeps both in each player's own save data, so a
// restart that forgets them strips every unlocked recipe highlight and every
// statistic. Each footer is emitted only while its registry holds entries,
// keeping an untouched world's tail byte-for-byte, and each is validated in
// full before a single live map is touched.

const RECIPE_BOOK_MAGIC: &[u8; 4] = b"RCP1";
const PLAYER_STATS_MAGIC: &[u8; 4] = b"STA1";
const PLAYER_SECTION_SCHEMA: u8 = 1;
const MAX_SAVED_PLAYER_SECTIONS: usize = 65_536;
const MAX_BOOK_RECIPES: usize = 16_384;

fn append_recipe_book_footer(out: &mut Vec<u8>) {
    let books = recipe_books().lock().unwrap_or_else(|e| e.into_inner());
    if books.is_empty() {
        return;
    }
    // HashMap iteration order is not stable; sort the uuids so the same live
    // state always encodes to the same bytes. BTreeSet members already sort.
    let mut ids: Vec<&[u8; 16]> = books.keys().collect();
    ids.sort_unstable();
    let start = out.len();
    out.push(PLAYER_SECTION_SCHEMA);
    megu_core::varint::write_varlong_i64(ids.len() as i64, out);
    for id in ids {
        out.extend_from_slice(id);
        let book = &books[id];
        megu_core::varint::write_varlong_i64(book.unlocked.len() as i64, out);
        for recipe in &book.unlocked {
            write_registry_str(out, recipe);
        }
        megu_core::varint::write_varlong_i64(book.displayed.len() as i64, out);
        for recipe in &book.displayed {
            write_registry_str(out, recipe);
        }
        book.settings.encode(out);
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(RECIPE_BOOK_MAGIC);
}

fn read_book_recipe_set(input: &mut SaveInput<'_>) -> Result<BTreeSet<String>, &'static str> {
    let count = input.var_count(3)?;
    if count > MAX_BOOK_RECIPES {
        return Err("invalid recipe book entry count");
    }
    let mut set = BTreeSet::new();
    for _ in 0..count {
        let id = read_registry_str(input)?;
        if id.is_empty() || !set.insert(id) {
            return Err("invalid or duplicate recipe book entry");
        }
    }
    Ok(set)
}

fn read_recipe_book_footer(
    payload: &[u8],
) -> Result<(&[u8], SavedRecipeBooks), &'static str> {
    let (payload, body) = split_save_footer(payload, RECIPE_BOOK_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    if input.byte()? != PLAYER_SECTION_SCHEMA {
        return Err("unsupported recipe book footer");
    }
    let count = input.var_count(16)?;
    if count > MAX_SAVED_PLAYER_SECTIONS {
        return Err("invalid recipe book player count");
    }
    let mut books = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for _ in 0..count {
        let uuid: [u8; 16] = input.take()?;
        if !seen.insert(uuid) {
            return Err("duplicate recipe book player");
        }
        let unlocked = read_book_recipe_set(&mut input)?;
        let displayed = read_book_recipe_set(&mut input)?;
        // `unlock`/`revoke`/`seen_recipe` keep highlights inside the unlocked
        // set; a save that violates it is corrupt, not merely unusual.
        if !unlocked.is_superset(&displayed) {
            return Err("recipe book highlight outside unlocked set");
        }
        let mut settings = RecipeBookSettings::default();
        for cat in RecipeBookCategory::ALL {
            let gui_open = input.flag()?;
            let filtering = input.flag()?;
            settings.set(cat, gui_open, filtering);
        }
        books.push((
            uuid,
            PlayerRecipeBook {
                unlocked,
                displayed,
                settings,
            },
        ));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in recipe book footer");
    }
    Ok((payload, books))
}

fn append_player_stats_footer(out: &mut Vec<u8>) {
    let stats = player_stats().lock().unwrap_or_else(|e| e.into_inner());
    if stats.is_empty() {
        return;
    }
    let mut ids: Vec<&[u8; 16]> = stats.keys().collect();
    ids.sort_unstable();
    let start = out.len();
    out.push(PLAYER_SECTION_SCHEMA);
    megu_core::varint::write_varlong_i64(ids.len() as i64, out);
    for id in ids {
        out.extend_from_slice(id);
        // Length-prefix the shared 0x04 codec blob so `decode_stats`'s
        // consume-everything check sees exactly one player's counters.
        let blob = encode_stats(&stats[id]);
        megu_core::varint::write_varlong_i64(blob.len() as i64, out);
        out.extend_from_slice(&blob);
    }
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(PLAYER_STATS_MAGIC);
}

fn read_player_stats_footer(
    payload: &[u8],
) -> Result<(&[u8], SavedPlayerStats), &'static str> {
    let (payload, body) = split_save_footer(payload, PLAYER_STATS_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut input = SaveInput(body);
    if input.byte()? != PLAYER_SECTION_SCHEMA {
        return Err("unsupported player stats footer");
    }
    let count = input.var_count(18)?;
    if count > MAX_SAVED_PLAYER_SECTIONS {
        return Err("invalid player stats count");
    }
    let mut entries = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for _ in 0..count {
        let uuid: [u8; 16] = input.take()?;
        if !seen.insert(uuid) {
            return Err("duplicate player stats entry");
        }
        let len = usize::try_from(input.varint()?).map_err(|_| "invalid stats blob length")?;
        let blob = input.bytes(len)?;
        let mut slice = blob;
        let stats = decode_stats(&mut slice).ok_or("invalid saved player stats")?;
        entries.push((uuid, stats));
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in player stats footer");
    }
    Ok((payload, entries))
}

fn restore_saved_recipe_books(entries: SavedRecipeBooks) {
    *recipe_books().lock().unwrap_or_else(|e| e.into_inner()) =
        entries.into_iter().collect();
}

fn restore_saved_player_stats(entries: SavedPlayerStats) {
    *player_stats().lock().unwrap_or_else(|e| e.into_inner()) =
        entries.into_iter().collect();
}

// ---------- mod-bridge trailers (MOF1 / AER1) ----------
//
// Optional trailing records for the mod bridges: `MOF1` carries the
// Create/mod-offload state (placed Create blocks + live contraptions) and
// `AER1` the aeronautics fleet plus discovered dimension environments. Each
// body is `[u8 schema][u32 inner len][u32 crc32(inner)][inner]`, framed
// `[body][u64 body size][magic]` like every other optional trailer — and each
// is emitted only while its bridge holds state, so a vanilla save keeps the
// exact pre-record tail byte-for-byte.

const MOD_OFFLOAD_TRAILER_MAGIC: &[u8; 4] = b"MOF1";
const AERONAUTICS_TRAILER_MAGIC: &[u8; 4] = b"AER1";
/// Sanity bound on a mod trailer body; a real fleet/factory is nowhere near.
const MOD_TRAILER_MAX_BODY: usize = 1 << 26;
const MOD_TRAILER_SCHEMA: u8 = 1;

/// Emit the optional `MOF1`/`AER1` trailers for any bridge holding state.
/// With the `create-offload` feature off — or both bridges empty — this
/// appends zero bytes.
fn append_mod_bridge_trailers(out: &mut Vec<u8>) {
    #[cfg(feature = "create-offload")]
    {
        if mod_offload_has_state() {
            append_mod_bridge_trailer(out, MOD_OFFLOAD_TRAILER_MAGIC, &mod_offload_save_bytes());
        }
        if aeronautics_bridge_has_state() {
            append_mod_bridge_trailer(
                out,
                AERONAUTICS_TRAILER_MAGIC,
                &aeronautics_state_save_bytes(),
            );
        }
    }
    let _ = out;
}

/// Frame `inner` as one mod trailer: schema + declared length + CRC32 of the
/// inner bytes, then the `[body][u64 body size][magic]` wrapper every optional
/// footer uses.
#[cfg(feature = "create-offload")]
fn append_mod_bridge_trailer(out: &mut Vec<u8>, magic: &[u8; 4], inner: &[u8]) {
    let start = out.len();
    out.push(MOD_TRAILER_SCHEMA);
    save_numbers!(out, inner.len() as u32, persist_crc32(inner));
    out.extend_from_slice(inner);
    save_numbers!(out, (out.len() - start) as u64);
    out.extend_from_slice(magic);
}

/// Peel one optional mod trailer: returns the payload minus the trailer plus
/// the CRC-validated inner bytes, `None` when the trailer is absent. Bad
/// framing, a mismatched length, or a checksum failure all fail closed.
fn read_mod_bridge_trailer<'a>(
    payload: &'a [u8],
    magic: &[u8; 4],
) -> Result<(&'a [u8], Option<&'a [u8]>), &'static str> {
    let (payload, body) = split_save_footer(payload, magic)?;
    let Some(body) = body else {
        return Ok((payload, None));
    };
    if body.len() > MOD_TRAILER_MAX_BODY {
        return Err("mod bridge trailer out of range");
    }
    let mut input = SaveInput(body);
    if input.byte()? != MOD_TRAILER_SCHEMA {
        return Err("unsupported mod bridge trailer");
    }
    let inner_len = usize::try_from(u32::from_be_bytes(input.take()?))
        .map_err(|_| "invalid mod bridge trailer")?;
    let crc = u32::from_be_bytes(input.take()?);
    let inner = input.bytes(inner_len)?;
    if persist_crc32(inner) != crc {
        return Err("mod bridge trailer checksum mismatch");
    }
    if !input.0.is_empty() {
        return Err("trailing bytes in mod bridge trailer");
    }
    Ok((payload, Some(inner)))
}

/// Restore the mod-bridge trailers after the core world decoded cleanly.
/// Each bridge codec itself is all-or-nothing; a save carrying mod state on a
/// build that cannot restore it fails closed rather than silently dropping
/// the contraptions and airships it stored.
#[cfg(feature = "create-offload")]
fn apply_mod_bridge_trailers(
    mof1: Option<&[u8]>,
    aer1: Option<&[u8]>,
) -> Result<(), &'static str> {
    if mof1.is_some_and(|inner| !mod_offload_load_bytes(inner)) {
        return Err("corrupt mod offload trailer");
    }
    if aer1.is_some_and(|inner| !aeronautics_state_load_bytes(inner)) {
        return Err("corrupt aeronautics trailer");
    }
    Ok(())
}

/// Default builds carry no mod bridge: a `MOF1`/`AER1` trailer must be an
/// error, not a silent drop of the state it stored.
#[cfg(not(feature = "create-offload"))]
fn apply_mod_bridge_trailers(
    mof1: Option<&[u8]>,
    aer1: Option<&[u8]>,
) -> Result<(), &'static str> {
    if mof1.is_some() || aer1.is_some() {
        return Err("world snapshot carries mod bridge state this build cannot load");
    }
    Ok(())
}

// Live block-entity snapshots (#216): beacon, campfire, lectern, chiseled
// bookshelf, decorated pot, crafter, jukebox, banner, skull, brushable block,
// trial spawner and vault. Each entry carries its position, the block state it
// was snapshotted against and the vanilla named-NBT payload, framed
// `[body][body size u64][BEN1]` like the other save-state footers. It is written
// between the legacy region and SVP1 so a save with no block entities keeps
// every legacy byte — and every other footer's position — exactly where it was.
const BLOCK_ENTITIES_MAGIC: &[u8; 4] = b"BEN1";

/// Per-dimension pending fluid ticks (#32): every non-Overworld fluid owner,
/// framed `[body][body size u64][FLD2]` like the other save-state footers. It
/// is written immediately after the legacy tick state, so a save with no
/// non-Overworld fluids keeps every legacy byte — and every other footer's
/// position — exactly where it was, and a legacy save without the footer
/// loads unchanged. The Overworld owner stays in the legacy tick state.
const DIM_FLUID_MAGIC: &[u8; 4] = b"FLD2";

/// Raid wave-starting raider totals, keyed like the raids themselves
/// `(dim, center)`. Written after FLD2 in the same `[body][size u64][RDT1]`
/// framing, so a save with no active raid — or a legacy save with none of
/// this — round-trips byte-identically and old raids simply keep the
/// degraded boss-bar denominator they always had.
const RAID_TOTALS_MAGIC: &[u8; 4] = b"RDT1";

fn append_raid_totals_footer(out: &mut Vec<u8>) {
    let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
    if raids.is_empty() {
        return;
    }
    let totals = live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries: Vec<(DimId, BlockPos, i32)> = raids
        .iter()
        .filter_map(|(dim, raid)| {
            totals
                .get(&(*dim, raid.center))
                .copied()
                .map(|total| (*dim, raid.center, total))
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|&(dim, center, _)| (dim.index(), center));
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (dim, (x, y, z), total) in entries {
        out.push(dim.index() as u8);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&z.to_be_bytes());
        out.extend_from_slice(&total.to_be_bytes());
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(RAID_TOTALS_MAGIC);
}

type RaidTotalEntry = ((DimId, BlockPos), i32);

fn read_raid_totals_footer(
    payload: &[u8],
) -> Result<(&[u8], Vec<RaidTotalEntry>), &'static str> {
    let (payload, body) = split_save_footer(payload, RAID_TOTALS_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut entries = Vec::new();
    let mut p = 0;
    let count = read_dim2_count(body, &mut p, 17).map_err(|_| "invalid raid totals count")?;
    for _ in 0..count {
        let entry = body.get(p..p + 17).ok_or("truncated raid total")?;
        p += entry.len();
        let dim = DimId::from_index(entry[0] as usize).ok_or("invalid raid total dimension")?;
        let coordinate = |i| i32::from_be_bytes(entry[i..i + 4].try_into().unwrap_or_default());
        let total = i32::from_be_bytes(entry[13..17].try_into().unwrap_or_default());
        if total <= 0 {
            return Err("invalid raid wave total");
        }
        entries.push(((dim, (coordinate(1), coordinate(5), coordinate(9))), total));
    }
    Ok((payload, entries))
}


fn append_dim_fluid_footer(out: &mut Vec<u8>) {
    let Some(owners) = DIM_GENERATED_FLUID_OWNERS.get() else {
        return;
    };
    let owners = owners.lock().unwrap_or_else(|e| e.into_inner());
    let mut entries: Vec<(&DimId, &GeneratedFluidOwner)> = owners
        .iter()
        .filter(|(&dim, _)| dim != DimId::Overworld)
        .collect();
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|(&dim, _)| dim.index());
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (&dim, owner) in entries {
        out.push(dim.index() as u8);
        out.extend_from_slice(&owner.next_order.to_be_bytes());
        owner.queue.encode(out);
        out.extend_from_slice(&(owner.owned.len() as u32).to_be_bytes());
        let mut cells: Vec<BlockPos> = owner.owned.iter().copied().collect();
        cells.sort_unstable();
        for (x, y, z) in cells {
            out.extend_from_slice(&x.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
            out.extend_from_slice(&z.to_be_bytes());
        }
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(DIM_FLUID_MAGIC);
}

#[allow(clippy::type_complexity)]
fn read_dim_fluid_footer(
    payload: &[u8],
) -> Result<
    (
        &[u8],
        Vec<(
            DimId,
            i64,
            scheduled_ticks::ScheduledTicks,
            HashSet<BlockPos>,
        )>,
    ),
    &'static str,
> {
    let (payload, body) = split_save_footer(payload, DIM_FLUID_MAGIC)?;
    let Some(body) = body else {
        return Ok((payload, Vec::new()));
    };
    let mut entries = Vec::new();
    let mut p = 0;
    let count = read_dim2_count(body, &mut p, 4).map_err(|_| "invalid dim fluid count")?;
    for _ in 0..count {
        let header = body.get(p..p + 9).ok_or("truncated dim fluid owner")?;
        p += header.len();
        let dim =
            DimId::from_index(header[0] as usize).ok_or("invalid dim fluid dimension")?;
        if dim == DimId::Overworld {
            return Err("dim fluid owner must not be the Overworld");
        }
        let fluid_order = i64::from_be_bytes(header[1..9].try_into().unwrap_or_default());
        let mut input = body.get(p..).ok_or("truncated dim fluid queue")?;
        let queue = scheduled_ticks::ScheduledTicks::decode(&mut input)?;
        let consumed = body.len() - p - input.len();
        p += consumed;
        let owned_count = u32::from_be_bytes(
            body.get(p..p + 4)
                .ok_or("truncated dim fluid owned count")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        p += 4;
        let mut owned = HashSet::new();
        for _ in 0..owned_count {
            let cell = body.get(p..p + 12).ok_or("truncated dim fluid owned cell")?;
            p += cell.len();
            let coordinate =
                |i| i32::from_be_bytes(cell[i..i + 4].try_into().unwrap_or_default());
            owned.insert((coordinate(0), coordinate(4), coordinate(8)));
        }
        entries.push((dim, fluid_order, queue, owned));
    }
    Ok((payload, entries))
}


fn append_block_entities_footer(out: &mut Vec<u8>, dxt: &mut DxtEntries) {
    let Some(reg) = breg() else { return };
    // Pick up blocks placed since the last tick's scan so entities nobody has
    // interacted with persist too.
    live_block_entities().lock().unwrap_or_else(|e| e.into_inner()).discover(reg);
    let keys: Vec<DimBlockPos> = live_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .keys()
        .copied()
        .collect();
    let mut entries = Vec::new();
    for key in keys {
        if let Some((state, tag)) = live_block_entity_snapshot(key) {
            if key.0.is_vanilla() {
                entries.push((key, state, tag));
            } else {
                dxt.block_entities
                    .push((dim_key(key.0), key.1, key.2, key.3, state, tag));
            }
        }
    }
    if entries.is_empty() {
        return;
    }
    entries.sort_by_key(|&((dim, x, y, z), _, _)| (dim.index(), x, y, z));
    let start = out.len();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for ((dim, x, y, z), state, tag) in entries {
        out.push(dim.index() as u8);
        save_numbers!(out, x, y, z, state);
        let nbt = nbt::write_named(&nbt::NbtString::text(""), &tag)
            .expect("block entity NBT must encode");
        out.extend_from_slice(&(nbt.len() as u32).to_be_bytes());
        out.extend_from_slice(&nbt);
    }
    out.extend_from_slice(&((out.len() - start) as u64).to_be_bytes());
    out.extend_from_slice(BLOCK_ENTITIES_MAGIC);
}

fn read_block_entities_body(
    body: &[u8],
) -> Result<Vec<(DimBlockPos, u32, nbt::Tag)>, &'static str> {
    let mut entries = Vec::new();
    let mut positions = HashSet::new();
    let mut p = 0;
    let count = read_dim2_count(body, &mut p, 21).map_err(|_| "invalid block entity count")?;
    for _ in 0..count {
        let header = body.get(p..p + 17).ok_or("truncated block entity")?;
        p += header.len();
        let dim =
            DimId::from_index(header[0] as usize).ok_or("invalid block entity dimension")?;
        let coordinate =
            |i| i32::from_be_bytes(header[i..i + 4].try_into().unwrap_or_default());
        let key @ (_, x, y, z) = (dim, coordinate(1), coordinate(5), coordinate(9));
        let state = u32::from_be_bytes(header[13..17].try_into().unwrap_or_default());
        let len = u32::from_be_bytes(
            body.get(p..p + 4)
                .ok_or("truncated block entity NBT length")?
                .try_into()
                .unwrap_or_default(),
        ) as usize;
        p += 4;
        let data = body.get(p..p + len).ok_or("truncated block entity NBT")?;
        p += len;
        let (name, tag) = nbt::read_named(data)?;
        if !name.0.is_empty() || !matches!(tag, nbt::Tag::Compound(_)) {
            return Err("block entity root must be an unnamed compound");
        }
        if block_entity_str_field(&tag, "id").is_none() {
            return Err("block entity is missing its type id");
        }
        if block_entity_int(&tag, "x") != x
            || block_entity_int(&tag, "y") != y
            || block_entity_int(&tag, "z") != z
        {
            return Err("block entity position mismatch");
        }
        if !positions.insert(key) {
            return Err("duplicate block entity position");
        }
        entries.push((key, state, tag));
    }
    if p != body.len() {
        return Err("trailing bytes in block entity footer");
    }
    Ok(entries)
}

// The saved block state is authoritative: the snapshot was taken atomically with
// the world edits, and a non-Overworld dimension's overlay file lands after the
// main payload has already run. The store's discovery keeps reconciling entries
// against the live world, so a block that does not come back drops the record on
// the next scan of its chunk.
fn restore_saved_block_entities(entries: Option<Vec<(DimBlockPos, u32, nbt::Tag)>>) {
    let mut store = live_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    store.entries.clear();
    store.chunk_index.clear();
    let (Some(reg), Some(entries)) = (breg(), entries) else {
        return;
    };
    for (key, state, tag) in entries {
        let Some(id) = live_block_entity_id(reg.name_of(state)) else {
            continue;
        };
        if block_entity_str_field(&tag, "id").as_deref() != Some(id) {
            continue;
        }
        let Some(block) = reg.block_id_of(state) else {
            continue;
        };
        store.insert_entry(key, (block, LiveBlockEntity::load(reg, state, id, &tag)));
    }
}

#[cfg(test)]
mod world_seed_persistence_tests {
    use super::*;

    #[test]
    fn world_seed_footer_round_trips_and_preserves_legacy_payloads() {
        let legacy = b"legacy save";
        assert_eq!(read_world_seed_footer(legacy), Ok((legacy.as_slice(), None)));

        let mut payload = legacy.to_vec();
        append_world_seed_footer(&mut payload, u64::MAX);
        assert_eq!(
            read_world_seed_footer(&payload),
            Ok((legacy.as_slice(), Some(u64::MAX)))
        );
    }

    #[test]
    fn saved_seed_is_default_and_mismatched_override_is_rejected() {
        assert_eq!(resolve_world_seed(None, Some(123)), Ok(123));
        assert_eq!(resolve_world_seed(Some(123), Some(123)), Ok(123));
        assert_eq!(resolve_world_seed(None, None), Ok(0));
        assert_eq!(
            resolve_world_seed(Some(456), Some(123)),
            Err("MEGU_SEED does not match the saved world seed")
        );
    }
}

#[cfg(test)]
mod save_integrity_tests {
    use super::*;
    #[test]
    fn wrapped_world_roundtrip_and_legacy_acceptance() {
        let legacy = vec![0u8, b'M', b'E', b'T', b'3', 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(unwrap_world_payload(legacy.clone()), Ok(legacy.clone()));
        assert_eq!(
            unwrap_world_payload(wrap_world_payload(&legacy)),
            Ok(legacy)
        );
    }
    #[test]
    fn truncated_and_damaged_new_saves_are_rejected() {
        let original = wrap_world_payload(b"world-data");
        for n in 0..original.len() {
            let short = original[..n].to_vec();
            if n >= 3 {
                assert!(unwrap_world_payload(short).is_err(), "truncated to {n}");
            }
        }
        let mut corrupt = original;
        *corrupt.last_mut().unwrap() ^= 1;
        assert_eq!(unwrap_world_payload(corrupt), Err("save checksum mismatch"));
    }

    /// The transaction is the load's owner contract: an aborted load must put
    /// the previous world back, and a committed load keeps the decoded world.
    /// A failed load that left a half-applied entity pool would grow on the
    /// next retry exactly like the append-only bug did.
    #[test]
    fn world_entity_pool_transaction_restores_on_abort_and_commits_on_success() {
        let _guard = world_guard();
        // Outer transaction doubles as the test's isolation guard.
        let _isolation = WorldEntityPoolTransaction::begin();
        xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
            eid: 1,
            x: 0.5,
            y: 70.0,
            z: 0.5,
            val: 1,
            age: 0,
        });

        let aborted = WorldEntityPoolTransaction::begin();
        assert!(
            xps().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "begin parks the live pool for the decoder to fill"
        );
        xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
            eid: 2,
            x: 1.5,
            y: 70.0,
            z: 1.5,
            val: 1,
            age: 0,
        });
        drop(aborted);
        {
            let restored = xps().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(restored.len(), 1, "an aborted load restores the pool");
            assert_eq!(restored[0].eid, 1);
        }

        let committed = WorldEntityPoolTransaction::begin();
        xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
            eid: 3,
            x: 1.5,
            y: 70.0,
            z: 1.5,
            val: 1,
            age: 0,
        });
        committed.commit();
        {
            let loaded = xps().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(loaded.len(), 1, "a committed load keeps only the decoded pool");
            assert_eq!(loaded[0].eid, 3);
        }
    }
}

#[cfg(test)]
mod save_backup_tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spine-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_keep_three_backup_generations_and_no_tmp_left() {
        let dir = scratch("gens");
        let world = dir.join("world.bin");
        // interval 0: every save rotates, so the generations are easy to read
        for n in 1..=5u8 {
            write_world_file(&world, &[n], Duration::ZERO).unwrap();
        }
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        assert_eq!(read("world.bin"), [5]);
        assert_eq!(read("world.bin.bak"), [4]);
        assert_eq!(read("world.bin.bak.1"), [3]);
        assert_eq!(read("world.bin.bak.2"), [2]);
        assert!(!dir.join("world.bin.bak.3").exists());
        assert!(!dir.join("world.bin.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_generations_do_not_advance_within_the_interval() {
        let dir = scratch("interval");
        let world = dir.join("world.bin");
        for n in 1..=5u8 {
            write_world_file(&world, &[n], Duration::from_secs(3600)).unwrap();
        }
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        assert_eq!(read("world.bin"), [5]);
        assert_eq!(
            read("world.bin.bak"),
            [4],
            ".bak is always the previous save"
        );
        // bak.1 was created on the second save and is far younger than an hour
        assert_eq!(read("world.bin.bak.1"), [1]);
        assert!(!dir.join("world.bin.bak.2").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_save_is_reported_with_its_path_and_keeps_the_old_world() {
        let dir = scratch("fail");
        let world = dir.join("world.bin");
        write_world_file(&world, b"good", Duration::ZERO).unwrap();
        // a directory squatting on the tmp path makes the tmp write fail
        std::fs::create_dir(dir.join("world.bin.tmp")).unwrap();
        let err = write_world_file(&world, b"new", Duration::ZERO).unwrap_err();
        assert!(err.contains("world.bin.tmp"), "{err}");
        assert_eq!(std::fs::read(&world).unwrap(), b"good");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn async_save_batch_writes_snapshot_paths_and_rotates_backups() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = scratch("batch");
        let overworld = dim_overlay_path(&dir, DimId::Overworld);
        let nether = dim_overlay_path(&dir, DimId::Nether);
        let end = dim_overlay_path(&dir, DimId::End);
        std::fs::write(&overworld, b"old-overworld").unwrap();
        std::fs::write(&nether, b"old-nether").unwrap();
        std::fs::write(&end, b"old-end").unwrap();
        std::fs::write(dir.join("world_overlay_end.bin.bak"), b"stale-end-bak").unwrap();
        std::fs::write(dir.join("create_factory.bin"), b"old-factory").unwrap();

        let snapshot = WorldSaveSnapshot {
            overworld: b"overworld-payload".to_vec(),
            companions: [
                (DimId::Nether, Some(b"nether-payload".to_vec())),
                (DimId::End, None),
            ],
            create_factory: Some(b"factory-payload".to_vec()),
        };
        let worker = AsyncSaveWorker::spawn();
        worker.submit_all(&dir, snapshot);
        worker.flush_all().unwrap();

        assert_eq!(
            unwrap_world_payload(std::fs::read(&overworld).unwrap()).unwrap(),
            b"overworld-payload".to_vec()
        );
        assert_eq!(
            unwrap_world_payload(std::fs::read(&nether).unwrap()).unwrap(),
            b"nether-payload".to_vec()
        );
        assert!(!end.exists(), "empty companion overlay is removed");
        assert!(!dir.join("world_overlay_end.bin.bak").exists());
        assert!(!dir.join("world_overlay_end.bin.tmp").exists());
        assert_eq!(
            std::fs::read(dir.join("world_overlay.bin.bak")).unwrap(),
            b"old-overworld".to_vec()
        );
        assert_eq!(
            std::fs::read(dir.join("world_overlay_nether.bin.bak")).unwrap(),
            b"old-nether".to_vec()
        );
        assert_eq!(
            std::fs::read(dir.join("create_factory.bin")).unwrap(),
            b"factory-payload".to_vec()
        );
        assert_eq!(
            std::fs::read(dir.join("create_factory.bin.bak")).unwrap(),
            b"old-factory".to_vec()
        );
        assert!(!dir.join("world_overlay.bin.tmp").exists());
        assert!(!dir.join("world_overlay_nether.bin.tmp").exists());
        let generation = snapshot_generation_dir(&dir, 1);
        assert!(generation.join(WORLD_FILE).is_file());
        assert!(generation.join("world_overlay_nether.bin").is_file());
        assert!(!generation.join("world_overlay_end.bin").exists());
        assert!(generation.join("create_factory.bin").is_file());
        let manifest = read_world_snapshot_manifest(&dir).unwrap().unwrap();
        assert_eq!(manifest.current.generation, 1);
        assert!(manifest.previous.is_none());

        worker.submit_batch(vec![
            (dir.join("batch-a.bin"), b"batch-a".to_vec()),
            (dir.join("batch-b.bin"), b"batch-b".to_vec()),
        ]);
        worker.flush_all().unwrap();
        assert_eq!(std::fs::read(dir.join("batch-a.bin")).unwrap(), b"batch-a".to_vec());
        assert_eq!(std::fs::read(dir.join("batch-b.bin")).unwrap(), b"batch-b".to_vec());
        assert!(!dir.join("batch-a.bin.tmp").exists());
        assert!(!dir.join("batch-b.bin.tmp").exists());

        // The queueing rules are exercised on a private worker: pausing the
        // shared one would let a parallel test unpause it mid-assertion.
        let queue = SaveBatchWorker::spawn();
        let write = |name: &str, bytes: &[u8]| SaveBatchOp::Write {
            path: dir.join(name),
            bytes: bytes.to_vec(),
        };
        queue.set_paused(true);
        // A newer batch over the *same* file set supersedes the queued one: only
        // the newest bytes for a path are worth writing.
        queue.submit_ops(vec![write("supersede.bin", b"older")]);
        queue.submit_ops(vec![write("supersede.bin", b"newer")]);
        // A batch over different files is a different save: it must be queued,
        // never silently displaced by the batch above.
        queue.submit_ops(vec![write("distinct-a.bin", b"distinct-a")]);
        queue.submit_ops(vec![write("distinct-b.bin", b"distinct-b")]);
        queue.set_paused(false);
        queue.flush().unwrap();
        assert_eq!(
            std::fs::read(dir.join("supersede.bin")).unwrap(),
            b"newer".to_vec()
        );
        assert_eq!(
            std::fs::read(dir.join("distinct-a.bin")).unwrap(),
            b"distinct-a".to_vec()
        );
        assert_eq!(
            std::fs::read(dir.join("distinct-b.bin")).unwrap(),
            b"distinct-b".to_vec()
        );

        // A full queue refuses a new distinct batch loudly instead of dropping a
        // queued one, and `flush` reports the refusal rather than success.
        queue.set_paused(true);
        for index in 0..MAX_PENDING_SAVE_BATCHES {
            queue.submit_ops(vec![write(
                &format!("queued-{index}.bin"),
                format!("queued-{index}").as_bytes(),
            )]);
        }
        queue.submit_ops(vec![write("refused.bin", b"refused")]);
        queue.set_paused(false);
        let error = queue.flush().unwrap_err();
        assert!(error.to_string().contains("queue is full"), "{error}");
        for index in 0..MAX_PENDING_SAVE_BATCHES {
            assert_eq!(
                std::fs::read(dir.join(format!("queued-{index}.bin"))).unwrap(),
                format!("queued-{index}").into_bytes(),
                "queued batch {index} must land"
            );
        }
        assert!(
            !dir.join("refused.bin").exists(),
            "a refused batch writes nothing"
        );
        drop(queue);
        drop(worker);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_snapshot_manifest_is_preserved_and_a_later_save_succeeds() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = scratch("manifest-corrupt");
        let worker = AsyncSaveWorker::spawn();
        let snapshot = || WorldSaveSnapshot {
            overworld: b"overworld-payload".to_vec(),
            companions: [(DimId::Nether, None), (DimId::End, None)],
            create_factory: None,
        };
        worker.submit_all(&dir, snapshot());
        worker.flush_all().unwrap();
        let manifest = world_snapshot_manifest_path(&dir);
        assert_eq!(
            read_world_snapshot_manifest(&dir)
                .unwrap()
                .unwrap()
                .current
                .generation,
            1
        );

        // A manifest bit flip used to wedge every later save: publication failed
        // on the unreadable index, so the world never advanced again.
        let mut corrupt = std::fs::read(&manifest).unwrap();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0x01;
        std::fs::write(&manifest, &corrupt).unwrap();
        assert_eq!(
            read_world_snapshot_manifest(&dir),
            Err("world snapshot manifest checksum mismatch")
        );

        worker.submit_all(&dir, snapshot());
        worker.flush_all().unwrap();
        // The refused bytes are preserved, never overwritten in place...
        assert_eq!(
            std::fs::read(corrupt_world_snapshot_manifest_path(&dir)).unwrap(),
            corrupt
        );
        // ...and the index is rebuilt past every generation directory on disk.
        let rebuilt = read_world_snapshot_manifest(&dir).unwrap().unwrap();
        assert_eq!(rebuilt.current.generation, 2);
        assert!(rebuilt.previous.is_none());
        assert!(
            std::fs::metadata(dim_overlay_path(&dir, DimId::Overworld))
                .unwrap()
                .len()
                > 0
        );
        drop(worker);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Cross-process ownership of the save directory. `world_session.lock` is an
/// advisory `flock` held for one save transaction, so two writers sharing a
/// world directory can never interleave a staging path, a `.bak` rotation or
/// a generation install — the `world_overlay.bin.tmp` ENOENT race the live
/// E2E exposed.
#[cfg(test)]
mod world_save_lock_tests {
    use super::*;
    use std::fs::TryLockError;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spine-lock-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The lock excludes a second open of the same session file — the same
    /// exclusion a peer process gets — and releases on drop, which is also
    /// what process death does for a crashed writer.
    #[test]
    fn session_lock_excludes_peers_and_releases_on_drop() {
        let dir = scratch("primitive");
        let held = lock_world_save_dir(&dir).unwrap();
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(world_session_lock_path(&dir))
            .unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        drop(held);
        other.try_lock().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two writers racing one directory used to share `<name>.tmp` staging
    /// paths: truncation tore bytes and the loser's rename failed ENOENT.
    /// Serialized transactions make every published generation one writer's
    /// consistent member set — proven here for the companion overlay files
    /// (`world_overlay_nether.bin`/`world_overlay_end.bin`), not only the
    /// Overworld's `world_overlay.bin`.
    #[test]
    fn concurrent_save_transactions_publish_complete_generations() {
        let dir = scratch("concurrent");
        const WRITES: usize = 20;
        fn tagged(tag: u8) -> WorldSaveSnapshot {
            WorldSaveSnapshot {
                overworld: vec![tag; 2048],
                companions: [
                    (DimId::Nether, Some(vec![tag ^ 0x5A; 512])),
                    (DimId::End, Some(vec![tag ^ 0xA5; 256])),
                ],
                create_factory: None,
            }
        }
        std::thread::scope(|scope| {
            for tag in [0xAAu8, 0xBBu8] {
                let dir = &dir;
                scope.spawn(move || {
                    for _ in 0..WRITES {
                        tagged(tag).write(dir).unwrap();
                    }
                });
            }
        });
        // Every transaction published exactly one generation.
        let manifest = read_world_snapshot_manifest(&dir).unwrap().unwrap();
        assert_eq!(manifest.current.generation, (2 * WRITES) as u64);
        // Every canonical file — companions included — holds one writer's
        // complete payload, never a byte-level mix of two saves.
        for (name, tags) in [
            (WORLD_FILE, [0xAAu8, 0xBB]),
            ("world_overlay_nether.bin", [0xAA ^ 0x5A, 0xBB ^ 0x5A]),
            ("world_overlay_end.bin", [0xAA ^ 0xA5, 0xBB ^ 0xA5]),
        ] {
            let payload = unwrap_world_payload(std::fs::read(dir.join(name)).unwrap()).unwrap();
            assert!(
                payload.iter().all(|&b| b == payload[0]),
                "{name} must be one writer's complete payload"
            );
            assert!(tags.contains(&payload[0]), "{name} carries a writer tag");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The deterministic half: while one process holds the session lock a
    /// peer's save transaction cannot even start — it blocks inside
    /// `lock_world_save_dir` until the holder's transaction ends. Releasing
    /// the lock (or the holder dying — the OS drops `flock` either way) lets
    /// the peer complete.
    #[test]
    fn a_second_process_waits_for_the_session_lock() {
        let dir = scratch("xproc");
        let held = lock_world_save_dir(&dir).unwrap();
        let exe = std::env::current_exe().expect("test binary path");
        let log = std::fs::File::create(dir.join("child.log")).expect("child log");
        let mut child = std::process::Command::new(exe)
            .args([
                "--exact",
                "world_save_lock_tests::session_lock_child_writer",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("MEGU_SESSION_LOCK_CHILD_DIR", &dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::from(log))
            .spawn()
            .expect("spawn the peer writer");
        // The child announces it is about to save, then blocks on the lock
        // the parent still holds.
        let ready = dir.join("child-ready");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if ready.exists() {
                break;
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "peer writer exited before reaching the save"
            );
            assert!(
                std::time::Instant::now() < deadline,
                "peer writer never reached the save"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // A peer that finishes inside this window means the lock does not
        // exclude a second process.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            assert!(
                child.try_wait().unwrap().is_none(),
                "peer writer finished while the session lock was held"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(held);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "peer writer failed: {status}");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "peer writer did not finish after the lock was released"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let manifest = read_world_snapshot_manifest(&dir).unwrap().unwrap();
        assert_eq!(manifest.current.generation, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Child half of [`a_second_process_waits_for_the_session_lock`]: writes
    /// a ready marker, then runs one real save transaction against the
    /// directory the parent names. In the suite itself the env var is unset
    /// and this is a no-op.
    #[test]
    fn session_lock_child_writer() {
        let Some(dir) = std::env::var_os("MEGU_SESSION_LOCK_CHILD_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::write(dir.join("child-ready"), b"ready").unwrap();
        WorldSaveSnapshot {
            overworld: b"peer-writer".to_vec(),
            companions: [(DimId::Nether, None), (DimId::End, None)],
            create_factory: None,
        }
        .write(&dir)
        .unwrap();
    }
}

/// Where a run's overlay files live is one decision — [`resolve_world_save_dir`], reached from the
/// environment by [`overlay_dir_from_env`]. These tests pin every half of it: the resolver keeps the
/// legacy cwd base for an unconfigured production run, a `cfg(test)` process redirects that base
/// off the checkout (see [`test_overlay_dir_fallback`]), the override moves the whole file family
/// (companions, `.bak` generations, snapshot manifest), and two writers configured with different
/// bases never touch each other's files.
///
/// The last one is the inter-process collision class reduced to its two-writer core: two overlay
/// owners rotating `world_overlay.bin.bak*` in one directory corrupt each other's save chain, no
/// matter which process or thread they run in.
#[cfg(test)]
mod overlay_dir_tests {
    // `with_overlay_dir_env` restores the previous value — including "unset" — even when an
    // assertion panics: a leaked override would redirect every later save in this process into a
    // scratch directory.
    use crate::test_support::with_overlay_dir_env;

    use super::*;

    /// A scratch base directory unique to this test and process.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spine-overlay-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The resolver is the production decision and stays pure: no override configured means
    /// `WORLD_FILE`'s own parent — the empty base for the default bare file name, i.e. the
    /// cwd-relative path every earlier build wrote. A test process is the one caller that must not
    /// take that base literally ([`super::test_overlay_dir_fallback`] owns that arm, and
    /// `test_builds_never_anchor_the_save_in_the_checkout` pins it).
    #[test]
    fn resolve_world_save_dir_keeps_the_legacy_cwd_base_when_unconfigured() {
        // Mutates the process-global override; serialized on the world guard.
        let _guard = world_guard();
        with_overlay_dir_env(None, || {
            assert_eq!(overlay_dir_from_env(), None);
            assert_eq!(resolve_world_save_dir(None), std::path::PathBuf::new());
            assert_eq!(
                resolve_world_save_dir(None).join(WORLD_FILE),
                std::path::PathBuf::from(WORLD_FILE)
            );
        });
        // Whitespace is a shell placeholder, not a directory: it must not relocate the world.
        with_overlay_dir_env(Some("   "), || {
            assert_eq!(overlay_dir_from_env(), None);
            assert_eq!(resolve_world_save_dir(None), std::path::PathBuf::new());
        });
    }

    /// A test process's working directory is the checkout, so the production default would put the
    /// world save, its `.bak` rotations and the snapshot manifest in the repository — and let two
    /// test binaries rotate each other's save chain. The test default is instead one directory for
    /// this process, outside both the working directory and the checkout, that the production writer
    /// reaches; an explicit `MEGU_OVERLAY_DIR` still overrides it, which is how a fixture
    /// (`with_overlay_dir_env`) and an isolated child (`run_isolated_child`) pin their own.
    ///
    /// The write probe is a sibling of the overlay under the same base, with a suffix no save,
    /// rotation or load path reads: this fixture must not hand a later one an overlay it did not
    /// write, nor delete one it did.
    #[test]
    fn test_builds_never_anchor_the_save_in_the_checkout() {
        // Mutates the process-global override; serialized on the world guard.
        let _guard = world_guard();
        let cwd = std::env::current_dir().expect("read the working directory");
        let test_overlay = dim_overlay_path(test_overlay_dir_fallback(), DimId::Overworld);
        let probe = sibling_path(&test_overlay, ".probe");
        // The name the legacy cwd anchoring would have produced for the same probe. Sampled rather
        // than assumed absent: a stale file from an older run is not this run's.
        let checkout_probe = sibling_path(std::path::Path::new(WORLD_FILE), ".probe");
        let checkout_existed = checkout_probe.exists();
        with_overlay_dir_env(None, || {
            let base = world_save_dir();
            assert_eq!(base.as_path(), test_overlay_dir_fallback());
            assert!(
                base.is_absolute(),
                "the test base {} is an absolute path",
                base.display()
            );
            assert!(
                !base.starts_with(&cwd),
                "the test base {} is outside the working directory {}",
                base.display(),
                cwd.display()
            );
            assert!(
                !base.starts_with(env!("CARGO_MANIFEST_DIR")),
                "the test base {} is outside the checkout",
                base.display()
            );
            assert_eq!(dim_overlay_path(&base, DimId::Overworld), test_overlay);
            // ...and the production writer reaches that base, not the cwd.
            write_world_file(&probe, b"test-overlay-redirect-probe", Duration::ZERO).unwrap();
            assert!(
                probe.is_file(),
                "the test save base accepts a write at {}",
                probe.display()
            );
            remove_world_save(&probe).unwrap();
        });
        // Whitespace alone is still "no override configured": the redirect, not the checkout.
        with_overlay_dir_env(Some("   "), || {
            assert_eq!(world_save_dir().join(WORLD_FILE), test_overlay);
        });
        assert_eq!(
            checkout_probe.exists(),
            checkout_existed,
            "a test build must not write {} into the checkout",
            checkout_probe.display()
        );
    }

    #[test]
    fn overlay_dir_override_relocates_every_overlay_file() {
        // Mutates the process-global override; serialized on the world guard.
        let _guard = world_guard();
        let dir = scratch("override");
        let dir_text = dir.to_string_lossy().into_owned();
        with_overlay_dir_env(Some(&dir_text), || {
            assert_eq!(overlay_dir_from_env(), Some(dir.clone()));
            assert_eq!(world_save_dir(), dir);
            // Every member of the overlay file family follows the same base: the live overlays,
            // their `.bak` rotation, and the snapshot index the save publishes beside them.
            let base = world_save_dir();
            assert_eq!(
                dim_overlay_path(&base, DimId::Overworld),
                dir.join(WORLD_FILE)
            );
            assert_eq!(
                dim_overlay_path(&base, DimId::Nether),
                dir.join("world_overlay_nether.bin")
            );
            assert_eq!(
                sibling_path(&dim_overlay_path(&base, DimId::Overworld), ".bak"),
                dir.join("world_overlay.bin.bak")
            );
            assert!(world_snapshot_manifest_path(&base).starts_with(&dir));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_concurrent_writers_with_different_base_dirs_keep_their_own_rotation() {
        // No globals: each writer owns a resolved base and its own files.
        let root = scratch("concurrent");
        // Both bases come from the runtime resolver, not a hand-built path, so this fails if the
        // anchoring ever stops keying off the configured directory.
        let first = resolve_world_save_dir(Some(root.join("first")));
        let second = resolve_world_save_dir(Some(root.join("second")));
        std::thread::scope(|scope| {
            for (dir, base) in [(&first, 1u8), (&second, 101u8)] {
                scope.spawn(move || {
                    let path = dim_overlay_path(dir, DimId::Overworld);
                    for n in 0..6u8 {
                        write_world_file(&path, &[base + n], Duration::ZERO).unwrap();
                    }
                });
            }
        });
        for (dir, base) in [(&first, 1u8), (&second, 101u8)] {
            let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
            assert_eq!(read(WORLD_FILE), [base + 5], "{}: live save", dir.display());
            assert_eq!(
                read("world_overlay.bin.bak"),
                [base + 4],
                "{}: `.bak` is the previous save",
                dir.display()
            );
            assert_eq!(
                read("world_overlay.bin.bak.1"),
                [base + 3],
                "{}: `.bak.1` is two saves back",
                dir.display()
            );
            assert_eq!(
                read("world_overlay.bin.bak.2"),
                [base + 2],
                "{}: `.bak.2` is three saves back",
                dir.display()
            );
            assert!(
                !dir.join("world_overlay.bin.tmp").exists(),
                "{}: a completed save leaves no staging file",
                dir.display()
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod save_v2_version_tests {
    use super::*;

    /// Run `run` with `MEGU_TARGET_VERSION` / `MEGU_MC_VERSION` set to
    /// the given values, then put back whatever was there before — even on a
    /// panic, so a failed assertion cannot leak a target into the next test.
    fn with_target_env<R>(
        target: Option<&str>,
        legacy: Option<&str>,
        run: impl FnOnce() -> R,
    ) -> R {
        struct Restore(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl std::ops::Drop for Restore {
            fn drop(&mut self) {
                for (name, value) in &self.0 {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
        let vars = ["MEGU_TARGET_VERSION", "MEGU_MC_VERSION"];
        let _restore = Restore(
            vars.iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect(),
        );
        for (name, value) in [
            ("MEGU_TARGET_VERSION", target),
            ("MEGU_MC_VERSION", legacy),
        ] {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        run()
    }

    #[test]
    fn save_v2_version_header_round_trips_for_known_releases() {
        for header in [
            SaveVersionHeader::v1_21_1(),
            SaveVersionHeader::for_mc_version("1.21.4").unwrap(),
            SaveVersionHeader::for_mc_version("26.3").unwrap(),
        ] {
            let mut payload = b"save-body".to_vec();
            append_save_version_footer(&mut payload, &header);
            append_world_seed_footer(&mut payload, 42);
            let got = read_save_version_header(&payload).unwrap().unwrap();
            assert_eq!(got.mc_version, header.mc_version);
            assert_eq!(got.data_version, header.data_version);
            assert_eq!(got.protocol_version, header.protocol_version);
            assert!(!got.inferred_legacy_header);
            // The seed strip hides VER1 completely: the caller sees the frame
            // a pre-header save would have ended with.
            let (rest, seed) = read_world_seed_footer(&payload).unwrap();
            assert_eq!(seed, Some(42));
            assert_eq!(rest, b"save-body");
        }
        // Known milestones map to vanilla's version pair.
        let h = SaveVersionHeader::for_mc_version("1.21.4").unwrap();
        assert_eq!((h.data_version, h.protocol_version), (4189, 769));
        // Both first-class targets are table entries.
        let h = SaveVersionHeader::for_mc_version("1.21.1").unwrap();
        assert_eq!((h.data_version, h.protocol_version), (3955, 767));
        let h = SaveVersionHeader::for_mc_version("26.3").unwrap();
        assert_eq!((h.data_version, h.protocol_version), (5023, 777));
        for target in SAVE_TARGET_VERSIONS {
            assert!(
                SaveVersionHeader::for_mc_version(target).is_some(),
                "{target} must have a version-table entry"
            );
        }
        // A name the table does not know fails closed instead of guessing a
        // DataVersion pair it did not write.
        assert_eq!(SaveVersionHeader::for_mc_version("1.21.5-custom"), None);
        assert_eq!(SaveVersionHeader::for_mc_version("26.4"), None);
        assert_eq!(SaveVersionHeader::for_mc_version(""), None);
    }

    #[test]
    fn save_v2_missing_version_header_infers_legacy_1211() {
        let mut payload = b"save-body".to_vec();
        append_world_seed_footer(&mut payload, 7);
        assert_eq!(read_save_version_header(&payload).unwrap(), None);
        let header = SaveVersionHeader::legacy();
        assert!(header.inferred_legacy_header);
        assert_eq!(header.mc_version, "1.21.1");
        assert_eq!((header.data_version, header.protocol_version), (3955, 767));
    }

    #[test]
    fn save_v2_version_header_survives_seed_only_strip() {
        // A payload that already lost its seed trailer still yields the record.
        let mut payload = b"save-body".to_vec();
        append_save_version_footer(&mut payload, &SaveVersionHeader::v1_21_1());
        let got = read_save_version_header(&payload).unwrap().unwrap();
        assert_eq!(got.mc_version, "1.21.1");
        assert!(!got.inferred_legacy_header);
    }

    #[test]
    fn save_v2_version_header_fails_closed_on_corruption() {
        // An honest non-VER1 tail is simply "no header", never a misparse.
        let mut payload = b"save-body".to_vec();
        payload.extend_from_slice(b"XXXX");
        assert_eq!(read_save_version_header(&payload).unwrap(), None);
        // A VER1 trailer whose declared body cannot exist is an error.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&999u64.to_be_bytes());
        bad.extend_from_slice(SAVE_VERSION_MAGIC);
        assert!(read_save_version_header(&bad).is_err());
        // An unknown footer schema version is an error, not a silent skip.
        let mut bad = b"body".to_vec();
        bad.push(9);
        let size = 1u64;
        bad.extend_from_slice(&size.to_be_bytes());
        bad.extend_from_slice(SAVE_VERSION_MAGIC);
        assert!(read_save_version_header(&bad).is_err());
        // Trailing junk inside the body is an error too.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&[1, 0, 0]);
        let size = 3u64;
        bad.extend_from_slice(&size.to_be_bytes());
        bad.extend_from_slice(SAVE_VERSION_MAGIC);
        assert!(read_save_version_header(&bad).is_err());
    }

    #[test]
    fn save_v2_classify_version_marks_exact_older_and_newer() {
        assert_eq!(
            classify_save_v2_version(&SaveVersionHeader::v1_21_1(), SAVE_DATA_VERSION_RUNNING),
            SaveVersionCompat::Exact
        );
        let older = SaveVersionHeader::for_mc_version("1.20.6").unwrap();
        assert_eq!(
            classify_save_v2_version(&older, SAVE_DATA_VERSION_RUNNING),
            SaveVersionCompat::OlderUpgradeable {
                delta: SAVE_DATA_VERSION_RUNNING - 3839
            }
        );
        let newer = SaveVersionHeader {
            mc_version: "9.9.9".to_owned(),
            data_version: 9999,
            protocol_version: 9999,
            inferred_legacy_header: false,
        };
        assert_eq!(
            classify_save_v2_version(&newer, SAVE_DATA_VERSION_RUNNING),
            SaveVersionCompat::NewerUnknown {
                file_dv: 9999,
                running_dv: SAVE_DATA_VERSION_RUNNING
            }
        );
    }

    #[test]
    fn save_v2_target_env_selects_the_written_header() {
        // `with_target_env` mutates the same process-global vars the guarded
        // save fixtures read through `save_world_into` — serialize them all.
        let _guard = world_guard();
        // `MEGU_TARGET_VERSION` is the canonical selector.
        with_target_env(Some("26.3"), None, || {
            let header = save_version_header().unwrap();
            assert_eq!(
                (
                    header.mc_version.as_str(),
                    header.data_version,
                    header.protocol_version
                ),
                ("26.3", 5023, 777)
            );
        });
        // The legacy `MEGU_MC_VERSION` still selects a target when the
        // canonical variable is unset, and loses to it otherwise.
        with_target_env(None, Some("26.3"), || {
            assert_eq!(save_version_header().unwrap().mc_version, "26.3");
        });
        with_target_env(Some("26.3"), Some("1.21.1"), || {
            assert_eq!(save_version_header().unwrap().mc_version, "26.3");
        });
        // Native or unset: nothing is emitted, the loader infers instead.
        with_target_env(None, None, || assert_eq!(save_version_header(), None));
        with_target_env(Some("1.21.1"), None, || {
            assert_eq!(save_version_header(), None);
        });
    }

    #[test]
    fn save_v2_unknown_target_env_fails_closed() {
        // Same env mutation as `save_v2_target_env_selects_the_written_header`.
        let _guard = world_guard();
        // An unrecognized name can never steer the written schema: the save
        // keeps the native 1.21.1 layout and emits no VER1 claim.
        for bogus in ["bogus", "1.21.4", "26.4"] {
            with_target_env(Some(bogus), None, || {
                assert_eq!(running_save_version(), SaveVersionHeader::v1_21_1());
                assert_eq!(save_version_header(), None);
            });
        }
        // An invalid canonical variable falls through to a valid legacy one.
        with_target_env(Some("bogus"), Some("26.3"), || {
            assert_eq!(running_save_version().mc_version, "26.3");
        });
        // An empty variable counts as unset.
        with_target_env(Some("  "), None, || {
            assert_eq!(running_save_version(), SaveVersionHeader::v1_21_1());
        });
    }

    #[test]
    fn save_v2_native_save_has_no_header_and_infers_legacy_1211() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = world_guard();

        with_target_env(None, None, || {
            let mut payload = Vec::new();
            save_world_into(&mut payload);
            assert!(payload.ends_with(WORLD_SEED_MAGIC));
            // The native write emits no VER1 record, so the frame is
            // byte-for-byte the pre-header layout and the loader infers the
            // 1.21.1 defaults.
            assert_eq!(read_save_version_header(&payload).unwrap(), None);
            load_world_from(&payload).unwrap();
            let loaded = save_v2_test_support::loaded_save_version_header().unwrap();
            assert!(loaded.inferred_legacy_header);
            assert_eq!(loaded.mc_version, "1.21.1");
            assert_eq!(loaded.data_version, SAVE_DATA_VERSION_RUNNING);
        });
    }

    #[test]
    fn save_v2_263_save_round_trips_under_263_target() {
        let _guard = world_guard();
        with_target_env(Some("26.3"), None, || {
            let mut payload = Vec::new();
            save_world_into(&mut payload);
            assert!(payload.ends_with(WORLD_SEED_MAGIC));
            // A 26.3 save must carry VER1 — a tagless frame would be read back
            // as the 1.21.1 legacy form.
            let header = read_save_version_header(&payload).unwrap().unwrap();
            assert_eq!(
                (
                    header.mc_version.as_str(),
                    header.data_version,
                    header.protocol_version
                ),
                ("26.3", 5023, 777)
            );
            load_world_from(&payload).unwrap();
            let loaded = save_v2_test_support::loaded_save_version_header().unwrap();
            assert!(!loaded.inferred_legacy_header);
            assert_eq!(loaded.mc_version, "26.3");
            assert_eq!(loaded.data_version, 5023);
        });
    }

    #[test]
    fn save_v2_foreign_version_header_is_rejected_with_migrate_hint() {
        let _guard = world_guard();
        // A snapshot whose DataVersion does not match the running target is
        // never parsed under the wrong schema; the error names the tool that
        // converts it. Covered: newer (26.3 on a 1.21.1 build), an intermediate
        // milestone, and an older release.
        let mut native = Vec::new();
        with_target_env(None, None, || save_world_into(&mut native));
        let (stripped, seed) = strip_world_seed_footer(&native).unwrap();
        for header in [
            SaveVersionHeader::for_mc_version("26.3").unwrap(),
            SaveVersionHeader::for_mc_version("1.21.4").unwrap(),
            SaveVersionHeader::for_mc_version("1.20.6").unwrap(),
        ] {
            let mut foreign = stripped.to_vec();
            append_save_version_footer(&mut foreign, &header);
            append_world_seed_footer(&mut foreign, seed.unwrap());
            with_target_env(None, None, || {
                let err = load_world_from(&foreign).unwrap_err();
                assert!(
                    err.contains("megu-world-migrate"),
                    "{err} should direct to the migration tool"
                );
            });
        }
    }

    #[test]
    fn save_v2_cross_version_mismatch_is_rejected_both_ways() {
        let _guard = world_guard();
        // A native (untagged) 1.21.1 save loads under the default target but
        // is a cross-version mismatch under a 26.3 target.
        let native = with_target_env(None, None, || {
            let mut payload = Vec::new();
            save_world_into(&mut payload);
            load_world_from(&payload).unwrap();
            payload
        });
        with_target_env(Some("26.3"), None, || {
            let err = load_world_from(&native).unwrap_err();
            assert!(
                err.contains("megu-world-migrate"),
                "{err} should direct to the migration tool"
            );
        });
        // And a VER1-tagged 1.21.1 save is equally foreign to a 26.3 target:
        // the legacy inference and an explicit tag land on the same answer.
        let (stripped, seed) = strip_world_seed_footer(&native).unwrap();
        let mut tagged = stripped.to_vec();
        append_save_version_footer(&mut tagged, &SaveVersionHeader::v1_21_1());
        append_world_seed_footer(&mut tagged, seed.unwrap());
        with_target_env(Some("26.3"), None, || {
            let err = load_world_from(&tagged).unwrap_err();
            assert!(
                err.contains("megu-world-migrate"),
                "{err} should direct to the migration tool"
            );
        });
    }

    #[test]
    fn save_v2_future_data_version_is_rejected() {
        let _guard = world_guard();
        // A DataVersion past anything the table knows can never pass for a
        // native save, even when a future 26.3 target runs the check.
        let mut payload = Vec::new();
        with_target_env(None, None, || save_world_into(&mut payload));
        let (stripped, seed) = strip_world_seed_footer(&payload).unwrap();
        let mut future = stripped.to_vec();
        append_save_version_footer(
            &mut future,
            &SaveVersionHeader {
                mc_version: "9.9.9".to_owned(),
                data_version: 9999,
                protocol_version: 9999,
                inferred_legacy_header: false,
            },
        );
        append_world_seed_footer(&mut future, seed.unwrap());
        for target in [None, Some("1.21.1"), Some("26.3")] {
            with_target_env(target, None, || {
                let err = load_world_from(&future).unwrap_err();
                assert!(
                    err.contains("megu-world-migrate"),
                    "{err} should direct to the migration tool"
                );
            });
        }
    }
}

#[cfg(test)]
mod p5b_parity_world_border_tests {
    use super::*;

    fn custom_border_state() -> WorldBorderState {
        WorldBorderState {
            center_x: 120.5,
            center_z: -40.25,
            old_size: 300.0,
            new_size: 300.0,
            lerp_start_ms: 0,
            lerp_duration_ms: 0,
            damage_per_block: 0.5,
            damage_safe_zone: 10.0,
            warning_blocks: 20,
            warning_time_secs: 30,
            absolute_max_size: WORLD_BORDER_MAX_CENTER,
        }
    }

    fn custom_record() -> WorldBorderSave {
        WorldBorderSave {
            center_x: 120.5,
            center_z: -40.25,
            diameter: 300.0,
            damage_per_block: 0.5,
            damage_safe_zone: 10.0,
            warning_blocks: 20,
            warning_time: 30,
        }
    }

    #[test]
    fn p5b_parity_world_border_footer_round_trips_fields() {
        let mut payload = b"save-body".to_vec();
        append_world_border_footer(&mut payload, &custom_record());
        append_world_seed_footer(&mut payload, 42);
        assert_eq!(
            read_world_border_footer(&payload).unwrap(),
            Some(custom_record())
        );
        // The seed strip hides WBD1 completely: the caller sees the frame a
        // pre-record save would have ended with.
        let (rest, seed) = read_world_seed_footer(&payload).unwrap();
        assert_eq!(seed, Some(42));
        assert_eq!(rest, b"save-body");
    }

    #[test]
    fn p5b_parity_world_border_default_save_emits_no_footer() {
        let _guard = world_guard();
        let old = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState::default();
        // WCF1 rides above WBD1 under the same default-only rule: pin the world
        // settings at the new-world defaults so this is the default-layout save
        // the assertion below describes.
        let old_config = (
            HARDCORE.load(Ordering::Relaxed),
            DIFFICULTY_LOCKED.load(Ordering::Relaxed),
            ALLOW_COMMANDS.load(Ordering::Relaxed),
        );
        HARDCORE.store(false, Ordering::Relaxed);
        DIFFICULTY_LOCKED.store(0, Ordering::Relaxed);
        ALLOW_COMMANDS.store(true, Ordering::Relaxed);
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = old;
        HARDCORE.store(old_config.0, Ordering::Relaxed);
        DIFFICULTY_LOCKED.store(old_config.1, Ordering::Relaxed);
        ALLOW_COMMANDS.store(old_config.2, Ordering::Relaxed);
        assert!(payload.ends_with(WORLD_SEED_MAGIC));
        assert_eq!(read_world_border_footer(&payload).unwrap(), None);
        // A default save carries no WBD1/WGS1/VER1 record. Schema-2 WCF1 is
        // the one always-present record (17 framed bytes) beneath the 12-byte
        // seed trailer because it owns the difficulty byte.
        let (rest, seed) = read_world_seed_footer(&payload).unwrap();
        assert!(seed.is_some());
        assert_eq!(rest.len() + 17 + 12, payload.len());
    }

    #[test]
    fn p5b_parity_world_border_custom_state_round_trips() {
        let _guard = world_guard();
        let old = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = custom_border_state();
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        assert_eq!(
            read_world_border_footer(&payload).unwrap(),
            Some(custom_record())
        );
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState::default();
        load_world_from(&payload).unwrap();
        let loaded = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = old;
        assert_eq!(
            (
                loaded.center_x,
                loaded.center_z,
                loaded.new_size,
                loaded.damage_per_block,
                loaded.damage_safe_zone,
                loaded.warning_blocks,
                loaded.warning_time_secs
            ),
            (120.5, -40.25, 300.0, 0.5, 10.0, 20, 30)
        );
    }

    #[test]
    fn p5b_parity_world_border_record_restores_without_brd1() {
        let _guard = world_guard();
        let old = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = custom_border_state();
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState::default();
        // Remove the BRD1 body record (magic + 8*7 + 4*3 body bytes) so only
        // WBD1 can restore the border.
        const BRD1_LEN: usize = 4 + 8 * 7 + 4 * 3;
        let at = payload
            .windows(4)
            .position(|w| w == b"BRD1")
            .expect("BRD1 record present");
        payload.drain(at..at + BRD1_LEN);
        load_world_from(&payload).unwrap();
        let loaded = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = old;
        assert_eq!(
            (
                loaded.center_x,
                loaded.center_z,
                loaded.new_size,
                loaded.warning_blocks,
                loaded.warning_time_secs
            ),
            (120.5, -40.25, 300.0, 20, 30)
        );
    }

    #[test]
    fn p5b_parity_world_border_corrupt_footer_fails_closed() {
        // An honest non-WBD1 tail is simply "no record", never a misparse.
        let mut payload = b"save-body".to_vec();
        payload.extend_from_slice(b"XXXX");
        assert_eq!(read_world_border_footer(&payload).unwrap(), None);
        // A WBD1 trailer whose declared body cannot exist is an error.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&999u64.to_be_bytes());
        bad.extend_from_slice(WORLD_BORDER_MAGIC);
        assert!(read_world_border_footer(&bad).is_err());
        // An unknown footer schema version is an error, not a silent skip.
        let mut bad = b"body".to_vec();
        bad.push(9);
        bad.extend_from_slice(&1u64.to_be_bytes());
        bad.extend_from_slice(WORLD_BORDER_MAGIC);
        assert!(read_world_border_footer(&bad).is_err());
        // A corrupt record inside a real save fails the whole load closed.
        let _guard = world_guard();
        let old = *world_border().lock().unwrap_or_else(|e| e.into_inner());
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = custom_border_state();
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = old;
        let at = payload
            .windows(4)
            .position(|w| w == b"WBD1")
            .expect("WBD1 record present");
        // A non-finite center is rejected by the finite-double read.
        payload[at - 48..at - 40].copy_from_slice(&f64::NAN.to_be_bytes());
        assert!(load_world_from(&payload).is_err());
    }
}

// ---------- live region-scoped chunk unloader (issue #105) ----------

/// One sweep's eviction bounds: the most unticketed chunks it may unload and
/// how many ticks a chunk keeps its residency after it was last covered by a
/// player view window, the spawn ring, or a `/forceload` ticket.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LiveChunkUnloadPolicy {
    max_unticketed_chunks: usize,
    grace_ticks: u64,
}

/// What one unload or sweep did. `blocks_flushed` counts overlay cells
/// preserved — written to `flush_dir` or parked in `evicted_regions`;
/// `block_entities_unloaded` counts reclaimed container/sign/store records;
/// `entities_unloaded` counts the non-player mobs and item drops reclaimed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LiveUnloadSummary {
    chunks_unloaded: usize,
    blocks_flushed: usize,
    block_entities_unloaded: usize,
    entities_unloaded: usize,
}

/// The last sweep tick a resident chunk sat inside a covered window: a
/// connected client's view, the spawn ring, or the forceload set. The sweep
/// stamps the covered chunks it sees; a resident chunk whose stamp is more
/// than `grace_ticks` old has lost its ticket and may be evicted.
fn live_chunk_tickets() -> &'static LockedMap<DimChunkKey, u64> {
    chunk_residency()
        .tickets
        .get_or_init(|| Mutex::new(HashMap::new()))
}

/// One mob drained out of the live stores for a parked chunk: the mob itself
/// plus every eid-keyed side record, so `rehydrate_evicted_chunk` puts a tamed
/// pet's owner, sitting flag, collar color and behavior back exactly as the
/// unload left them.
struct ParkedMob {
    mob: Arc<Mob>,
    live_state: Option<LiveMobState>,
    sitting_cat: bool,
    villager: Option<Villager>,
    sheared: bool,
    tags: Option<HashSet<String>>,
    attrs: Option<HashMap<String, f64>>,
    selector_attrs: Option<HashMap<String, f64>>,
}

/// Everything `park_evicted_chunk` drains out of the live stores for one
/// chunk, kept as the stores' own record types so a re-hydrate puts every
/// block, container, block entity and parked entity back exactly as the unload
/// left it.
#[derive(Default)]
struct EvictedChunkArchive {
    edits: HashMap<u32, u32>,
    chests: Vec<(DimBlockPos, HashMap<i16, Stack>)>,
    furnaces: Vec<(DimBlockPos, Furnace)>,
    brewing: Vec<(DimBlockPos, LiveBrewingStand)>,
    signs: Vec<(SignKey, SignLines)>,
    live_entities: Vec<(DimBlockPos, (i32, LiveBlockEntity))>,
    anvil_records: Vec<(DimBlockPos, AnvilNbt)>,
    crops: Vec<(DimBlockPos, u8)>,
    pending_loot: Vec<(DimBlockPos, PendingBlockLoot)>,
    mobs: Vec<ParkedMob>,
    drops: Vec<Drop>,
}

impl EvictedChunkArchive {
    /// Whether the drain carried anything at all — an archive with no records
    /// is not parked.
    fn has_records(&self) -> bool {
        !(self.edits.is_empty()
            && self.chests.is_empty()
            && self.furnaces.is_empty()
            && self.brewing.is_empty()
            && self.signs.is_empty()
            && self.live_entities.is_empty()
            && self.anvil_records.is_empty()
            && self.crops.is_empty()
            && self.pending_loot.is_empty()
            && self.mobs.is_empty()
            && self.drops.is_empty())
    }

    /// The block-entity-shaped records the drain carried: one entry per store
    /// record, so `block_entities_unloaded` counts the same cells a later
    /// flush would write.
    fn block_entity_records(&self) -> usize {
        self.chests.len()
            + self.furnaces.len()
            + self.brewing.len()
            + self.signs.len()
            + self.live_entities.len()
            + self.anvil_records.len()
            + self.pending_loot.len()
    }
}

/// The parked state of one region: chunk coordinates to its archive.
type EvictedRegionArchive = std::collections::BTreeMap<(i32, i32), EvictedChunkArchive>;

/// Chunk-residency runtime state: the sweep stamps that keep resident chunks
/// ticketed, and the per-region archives an unload parks state in. One static
/// so the two halves of "what may evict / what was evicted" cannot drift into
/// separate lifecycles.
struct ChunkResidency {
    tickets: Registry<DimChunkKey, u64>,
    /// The compact per-region archive an unload parks its state in when no
    /// Anvil directory is asked for: region coordinates key the map so "what
    /// did region `(rx, rz)` lose" answers the way the `.mca` merge answers
    /// it on disk.
    evicted: Registry<(DimId, i32, i32), EvictedRegionArchive>,
}

static CHUNK_RESIDENCY: OnceLock<ChunkResidency> = OnceLock::new();
fn chunk_residency() -> &'static ChunkResidency {
    CHUNK_RESIDENCY.get_or_init(|| ChunkResidency {
        tickets: OnceLock::new(),
        evicted: OnceLock::new(),
    })
}

fn evicted_regions() -> &'static LockedMap<(DimId, i32, i32), EvictedRegionArchive> {
    chunk_residency()
        .evicted
        .get_or_init(|| Mutex::new(HashMap::new()))
}

/// The spawn ring in the Overworld — the `spawnChunkRadius` gamerule's window
/// around the world-spawn chunk, the set vanilla keeps entity-ticking at all
/// times. Only the Overworld carries a world spawn.
fn live_spawn_ticket_chunks() -> HashSet<DimChunkKey> {
    let (sx, _, sz, _) = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let radius = command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("spawnChunkRadius")
        .copied()
        .unwrap_or(2)
        .clamp(0, 32);
    let mut cells = HashSet::new();
    extend_chunk_square(
        &mut cells,
        (
            (sx.floor() as i32).div_euclid(16),
            (sz.floor() as i32).div_euclid(16),
        ),
        radius,
    );
    cells
        .into_iter()
        .map(|(cx, cz)| (DimId::Overworld, cx, cz))
        .collect()
}

/// The union of every connected client's held chunk window, tagged with the
/// dimension that client is in — the live answer to "which chunks is a player
/// looking at right now".
fn live_client_view_chunks() -> HashSet<DimChunkKey> {
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .flat_map(|client| {
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            client
                .chunks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|&(cx, cz)| (dim, cx, cz))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The ticket check applied at the point of no return. A covered chunk — any
/// connected client's held window, the spawn ring, or the forceload set —
/// must never reach eviction, so `unload_unticketed_chunk_overlays` verifies
/// it itself rather than trusting every caller's covered set to be complete.
fn live_chunk_is_ticketed(dim: DimId, cx: i32, cz: i32) -> bool {
    live_spawn_ticket_chunks().contains(&(dim, cx, cz))
        || forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(cx, cz))
        || live_client_view_chunks().contains(&(dim, cx, cz))
}

/// Does the chunk hold any block-entity-shaped record a flush must carry —
/// containers, furnaces, stands, signs, store entries, imported tags or a
/// pending loot roll? An empty answer with an empty overlay means the chunk
/// has nothing worth writing.
fn live_chunk_has_records(dim: DimId, cx: i32, cz: i32) -> bool {
    let in_chunk = |x: i32, z: i32| x >> 4 == cx && z >> 4 == cz;
    let block_in_chunk = |&(d, x, _, z): &DimBlockPos| d == dim && in_chunk(x, z);
    chests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|key| matches!(key, ContainerKey::Block(pos) if block_in_chunk(pos)))
        || furnaces()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&(d, x, _, z, _)| d == dim && in_chunk(x, z))
        || live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .keys()
            .any(block_in_chunk)
        || anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
}

/// Every chunk holding unloadable live state: overlay edits, any block-entity
/// store record, and the entities parked in it.
fn live_resident_chunks() -> HashSet<DimChunkKey> {
    let mut out: HashSet<DimChunkKey> = world().keys().into_iter().collect();
    let block_chunk = |&(d, x, _, z): &DimBlockPos| (d, x >> 4, z >> 4);
    out.extend(
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter_map(|key| match key {
                ContainerKey::Block(pos) => Some(block_chunk(pos)),
                ContainerKey::Cart(_) => None,
            }),
    );
    // One store per statement: an array literal of `keys()` copies would keep
    // every block-entity store locked until the whole `for` finished.
    out.extend(
        furnaces()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .keys()
            .map(block_chunk),
    );
    out.extend(
        crops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(|&(d, x, _, z, _)| (d, x >> 4, z >> 4)),
    );
    for mob in mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        let (x, _, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        out.insert((
            mob.dim,
            (x.floor() as i32).div_euclid(16),
            (z.floor() as i32).div_euclid(16),
        ));
    }
    // Drops carry no dimension in this store; they are parked with the
    // Overworld chunk their position falls in, the same dim the legacy save
    // section writes them under.
    for item_drop in drops().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        out.insert((
            DimId::Overworld,
            (item_drop.x.floor() as i32).div_euclid(16),
            (item_drop.z.floor() as i32).div_euclid(16),
        ));
    }
    out
}

/// Drain `(dim, cx, cz)` out of every live store into an archive. The caller
/// decides whether the archive is parked in `evicted_regions` or dropped after
/// a disk flush — either way the live copies are gone, which is what
/// "unloaded" means. Derived per-chunk caches (`op_bands`, `section_store`,
/// `chunk_versions`) are dropped too: they rebuild on demand and their memory
/// is the exploration memory this unloader exists to reclaim.
fn park_evicted_chunk(dim: DimId, cx: i32, cz: i32) -> EvictedChunkArchive {
    let in_chunk = |x: i32, z: i32| x >> 4 == cx && z >> 4 == cz;
    let mut archive = EvictedChunkArchive {
        edits: world()
            .remove(&(dim, cx, cz))
            .unwrap_or_default(),
        ..EvictedChunkArchive::default()
    };
    {
        let mut store = chests().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<ContainerKey> = store
            .keys()
            .copied()
            .filter(|key| {
                matches!(key, ContainerKey::Block((d, x, _, z)) if *d == dim && in_chunk(*x, *z))
            })
            .collect();
        for key in keys {
            if let (ContainerKey::Block(pos), Some(slots)) = (key, store.remove(&key)) {
                archive.chests.push((pos, slots));
            }
        }
    }
    {
        let mut store = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(furnace) = store.remove(&key) {
                remove_furnace_at(key.0, key.1, key.2, key.3);
                archive.furnaces.push((key, furnace));
            }
        }
    }
    {
        let mut store = live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(stand) = store.remove(&key) {
                archive.brewing.push((key, stand));
            }
        }
    }
    {
        let mut store = signs().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<SignKey> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z, _)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(lines) = store.remove(&key) {
                archive.signs.push((key, lines));
            }
        }
    }
    {
        let mut store = live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .entries
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(entry) = store.remove_entry(key) {
                archive.live_entities.push((key, entry));
            }
        }
        store.chunk_versions.remove(&(dim, cx, cz));
    }
    {
        let mut store = anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(tag) = store.remove(&key) {
                archive.anvil_records.push((key, tag));
            }
        }
    }
    {
        let mut store = crops().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(age) = store.remove(&key) {
                archive.crops.push((key, age));
            }
        }
    }
    {
        let mut store = pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(loot) = store.remove(&key) {
                archive.pending_loot.push((key, loot));
            }
        }
    }
    chunk_versions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(dim, cx, cz));
    op_bands().map.remove(&(dim, cx, cz));
    section_store().map.remove(&(dim, cx, cz));
    archive
}

/// Drain the non-player entities a chunk held: mobs keyed by dimension, plus
/// item drops, which this store keeps dimension-agnostic and which are
/// therefore reclaimed only with the Overworld chunk their position falls in.
/// Connected players are never in either store — `clients()` is a separate
/// list the unloader never touches. The drained records come back to the
/// caller so a park keeps them instead of losing them outright; each mob's
/// eid-keyed side records (behavior state, sitting flag, villager data,
/// shearing, tags, attributes) travel with it.
fn drain_chunk_entities(dim: DimId, cx: i32, cz: i32) -> (usize, Vec<ParkedMob>, Vec<Drop>) {
    let mut parked_mobs = Vec::new();
    {
        let mut ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < ms.len() {
            let in_chunk = ms[i].dim == dim && {
                let (x, _, z, _, _) = *ms[i].pos.lock().unwrap_or_else(|e| e.into_inner());
                (x.floor() as i32).div_euclid(16) == cx
                    && (z.floor() as i32).div_euclid(16) == cz
            };
            if in_chunk {
                parked_mobs.push(ms.remove(i));
            } else {
                i += 1;
            }
        }
    }
    if !parked_mobs.is_empty() {
        bump_mob_death_epoch();
    }
    // One store lock per statement: a `MutexGuard` temporary inside a struct
    // literal lives to the end of the whole expression, which would hold every
    // store at once — and re-locking `attrs()` there deadlocks. The loop is a
    // plain `for` rather than a `map` closure so each side-table guard is
    // released at its own statement instead of at the end of the call.
    let mut parked: Vec<ParkedMob> = Vec::with_capacity(parked_mobs.len());
    for mob in parked_mobs {
        let eid = mob.eid;
        let live_state = live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let sitting_cat = sitting_cats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let villager = live_villagers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let sheared = sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let tags = tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&format!("e:{eid}"));
        let (attrs_map, selector_attrs) = {
            let mut attrs = attrs().lock().unwrap_or_else(|e| e.into_inner());
            (
                attrs.remove(&format!("e:{eid}")),
                attrs.remove(&format!("e:m:{eid}")),
            )
        };
        parked.push(ParkedMob {
            mob,
            live_state,
            sitting_cat,
            villager,
            sheared,
            tags,
            attrs: attrs_map,
            selector_attrs,
        });
    }
    let mut parked_drops = Vec::new();
    let drop_dim_index = drop_dims()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    {
        let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < ds.len() {
            let in_dim = drop_dim_in(&drop_dim_index, ds[i].eid) == dim;
            let in_chunk = in_dim
                && (ds[i].x.floor() as i32).div_euclid(16) == cx
                && (ds[i].z.floor() as i32).div_euclid(16) == cz;
            if in_chunk {
                parked_drops.push(ds.remove(i));
            } else {
                i += 1;
            }
        }
    }
    if dim != DimId::Overworld && !parked_drops.is_empty() {
        let mut dims = drop_dims().lock().unwrap_or_else(|e| e.into_inner());
        for d in &parked_drops {
            dims.remove(&d.eid);
        }
    }
    (parked.len() + parked_drops.len(), parked, parked_drops)
}

/// Evict one unticketed chunk: flush its dirty overlay and block entities to
/// `flush_dir` (or park them in `evicted_regions` when no directory is given),
/// then reclaim the live overlay cells, container stores, block entities and
/// non-player entities the chunk held. The flush runs before anything is
/// removed, so a failed write aborts the unload, the chunk stays resident and
/// no edit is ever lost. A chunk still covered by a player window, the spawn
/// ring or `/forceload` is refused outright.
fn unload_unticketed_chunk_overlays(
    dim: DimId,
    cx: i32,
    cz: i32,
    flush_dir: Option<&std::path::Path>,
) -> Result<LiveUnloadSummary, String> {
    if live_chunk_is_ticketed(dim, cx, cz) {
        return Err(format!("chunk ({dim:?}, {cx}, {cz}) is still ticketed"));
    }
    with_save_guard(|| {
        let mut summary = LiveUnloadSummary::default();
        if let Some(dir) = flush_dir {
            // The flush reads the live stores, so it runs before the drain;
            // a failed write leaves the chunk resident and loses nothing.
            let dirty = world()
                .read(&(dim, cx, cz))
                .get(&(dim, cx, cz))
                .is_some_and(|edits| !edits.is_empty())
                || live_chunk_has_records(dim, cx, cz);
            if dirty {
                summary.blocks_flushed = flush_single_chunk_to_anvil_dir(dir, dim, cx, cz)?;
            }
            let dropped = park_evicted_chunk(dim, cx, cz);
            summary.block_entities_unloaded = dropped.block_entity_records();
            // The flush preserved the edits; the dropped archive is only the
            // drain record, so count the cells the flush wrote.
            debug_assert_eq!(summary.blocks_flushed, dropped.edits.len());
            // A disk flush carries only blocks and block entities, so the
            // drained entities are reclaimed outright.
            summary.entities_unloaded = drain_chunk_entities(dim, cx, cz).0;
        } else {
            let mut archive = park_evicted_chunk(dim, cx, cz);
            let (entities, mobs, item_drops) = drain_chunk_entities(dim, cx, cz);
            archive.mobs = mobs;
            archive.drops = item_drops;
            summary.entities_unloaded = entities;
            summary.block_entities_unloaded = archive.block_entity_records();
            summary.blocks_flushed = archive.edits.len();
            if archive.has_records() {
                evicted_regions()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
                    .or_default()
                    .insert((cx, cz), archive);
            }
        }
        live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(dim, cx, cz));
        if summary.blocks_flushed > 0
            || summary.block_entities_unloaded > 0
            || summary.entities_unloaded > 0
        {
            summary.chunks_unloaded = 1;
        }
        Ok(summary)
    })
}

/// Evict resident chunks that have lost their ticket. A chunk covered by an
/// active player view window (the caller's set plus every live client's held
/// window), the Overworld spawn ring or `/forceload` is stamped and never
/// unloaded; the rest age by `grace_ticks` from their last stamp and are
/// unloaded up to `max_unticketed_chunks` per call. Each unload preserves its
/// blocks to `flush_dir` (or `evicted_regions`) before reclaiming, so a failed
/// write aborts that chunk's eviction rather than losing an edit.
fn sweep_unticketed_regions(
    active_player_chunks: &HashSet<DimChunkKey>,
    forceloaded_chunks: &HashSet<(i32, i32)>,
    policy: LiveChunkUnloadPolicy,
    current_tick: u64,
    flush_dir: Option<&std::path::Path>,
) -> Result<LiveUnloadSummary, String> {
    let mut covered = live_client_view_chunks();
    covered.extend(active_player_chunks.iter().copied());
    // The forceload set is dimension-agnostic server state — a ticket at
    // `(cx, cz)` covers that chunk in every registered dimension.
    {
        let forced = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
        for dim in DimId::all_registered() {
            for &(cx, cz) in forceloaded_chunks.iter().chain(forced.iter()) {
                covered.insert((dim, cx, cz));
            }
        }
    }
    covered.extend(live_spawn_ticket_chunks());
    let mut residents = live_resident_chunks();
    {
        let mut tickets = live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for key in covered.intersection(&residents) {
            tickets.insert(*key, current_tick);
        }
    }
    residents.retain(|key| !covered.contains(key));
    let mut candidates: Vec<DimChunkKey> = residents.into_iter().collect();
    candidates.sort();
    let mut summary = LiveUnloadSummary::default();
    for (dim, cx, cz) in candidates {
        if summary.chunks_unloaded >= policy.max_unticketed_chunks {
            break;
        }
        let last = live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(dim, cx, cz))
            .copied()
            .unwrap_or(0);
        if current_tick.saturating_sub(last) < policy.grace_ticks {
            continue;
        }
        let step = unload_unticketed_chunk_overlays(dim, cx, cz, flush_dir)?;
        summary.chunks_unloaded += step.chunks_unloaded;
        summary.blocks_flushed += step.blocks_flushed;
        summary.block_entities_unloaded += step.block_entities_unloaded;
        summary.entities_unloaded += step.entities_unloaded;
    }
    Ok(summary)
}

/// Re-hydrate a chunk parked in `evicted_regions`: the parked overlay and
/// every drained store record returns to the live world exactly as the unload
/// left it, with the derived caches left to rebuild on demand.
fn rehydrate_evicted_chunk(dim: DimId, cx: i32, cz: i32) -> bool {
    let archive = {
        let mut regions = evicted_regions()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let region_key = (dim, cx.div_euclid(32), cz.div_euclid(32));
        let archive = regions
            .get_mut(&region_key)
            .and_then(|region| region.remove(&(cx, cz)));
        if regions
            .get(&region_key)
            .is_some_and(|region| region.is_empty())
        {
            regions.remove(&region_key);
        }
        archive
    };
    let Some(archive) = archive else {
        return false;
    };
    with_save_guard(|| {
        if !archive.edits.is_empty() {
            world().insert((dim, cx, cz), archive.edits);
        }
        for (pos, slots) in archive.chests {
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ContainerKey::Block(pos), slots);
        }
        for (pos, furnace) in archive.furnaces {
            furnaces()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, furnace);
            wake_furnace_at(pos.0, pos.1, pos.2, pos.3);
        }
        for (pos, stand) in archive.brewing {
            live_brewing_stands()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, stand);
        }
        for (key, lines) in archive.signs {
            signs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, lines);
        }
        {
            let mut store = live_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (pos, entry) in archive.live_entities {
                store.insert_entry(pos, entry);
            }
        }
        for (pos, tag) in archive.anvil_records {
            anvil_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, tag);
        }
        for (pos, age) in archive.crops {
            crops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, age);
        }
        for (pos, loot) in archive.pending_loot {
            pending_block_loot()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, loot);
        }
        for parked in archive.mobs {
            let eid = parked.mob.eid;
            if let Some(state) = parked.live_state {
                live_mob_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid, state);
            }
            if parked.sitting_cat {
                sitting_cats()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid);
            }
            if let Some(villager) = parked.villager {
                live_villagers()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid, villager);
            }
            if parked.sheared {
                sheared()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid);
            }
            if let Some(tag_set) = parked.tags {
                tags()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(format!("e:{eid}"), tag_set);
            }
            {
                let mut attrs = attrs().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(values) = parked.attrs {
                    attrs.insert(format!("e:{eid}"), values);
                }
                if let Some(values) = parked.selector_attrs {
                    attrs.insert(format!("e:m:{eid}"), values);
                }
            }
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(parked.mob);
        }
        for d in &archive.drops {
            note_drop_dim(d.eid, dim);
        }
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(archive.drops);
    });
    true
}

/// The decode-side readings the snapshot fixtures assert on: the last loaded
/// version header, and the reload of a chunk the unloader evicted.
#[cfg(test)]
mod save_v2_test_support {
    use super::*;

    /// The version record of the most recently decoded snapshot.
    pub(super) fn loaded_save_version_header() -> Option<SaveVersionHeader> {
        LOADED_SAVE_VERSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Re-hydrate a chunk the unloader evicted: with a `flush_dir` the merged
    /// `.mca` record answers, without one the parked `evicted_regions` archive
    /// does — either way edited blocks and containers come back byte-for-byte.
    pub(super) fn reload_unticketed_chunk_overlay(
        dim: DimId,
        cx: i32,
        cz: i32,
        flush_dir: Option<&std::path::Path>,
    ) -> Result<bool, String> {
        match flush_dir {
            Some(dir) => anvil_chunk_reload_testsupport::reload_single_chunk_from_anvil_dir(
                dir, dim, cx, cz,
            ),
            None => Ok(rehydrate_evicted_chunk(dim, cx, cz)),
        }
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod p8b4_issue105_tests {
    use super::*;

    fn p8b4_mob(eid: i32, x: f64, y: f64, z: f64) -> Arc<Mob> {
        Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [eid as u8; 16],
            etype: 1,
            pos: Mutex::new((x, y, z, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            last_hit: Mutex::new(Instant::now()),
            hurt_at: Mutex::new(Instant::now()),
            last_hurt_tick: Mutex::new(None),
            vel: Mutex::new([0.0; 3]),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(60),
        })
    }

    fn p8b4_overlay_len(key: DimChunkKey) -> usize {
        world()
            .read(&key)
            .get(&key)
            .map_or(0, HashMap::len)
    }

    fn p8b4_total_overlay_cells() -> usize {
        world()
            .read_all()
            .iter()
            .map(|(_, cells)| cells.len())
            .sum()
    }

    #[test]
    fn p8b4_issue105_sweep_unloads_unticketed_chunk_and_preserves_edits() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        test_support::require_vanilla_data();
        let dir =
            std::env::temp_dir().join(format!("megu-p8b4-flush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let stone = name_to_state("minecraft:stone").expect("stone state");
        let dirt = name_to_state("minecraft:dirt").expect("dirt state");
        let glass = name_to_state("minecraft:glass").expect("glass state");
        let states = [stone, dirt, glass];
        // 200 edits, a stocked chest and a mob in far chunk (50, 50); the
        // spawn chunk (0, 0) keeps an edit of its own under a live ticket.
        let mut edits = Vec::new();
        for i in 0..200i32 {
            let (x, y, z) = (800 + (i % 16), 64 + (i / 16), 800 + (i % 3));
            let st = states[(i as usize) % states.len()];
            set_block_dim(DimId::Overworld, x, y, z, st);
            edits.push(((x, y, z), st));
        }
        let chest_pos: DimBlockPos = (DimId::Overworld, 803, 70, 803);
        let apple = name_to_item("minecraft:apple").expect("apple item");
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                ContainerKey::Block(chest_pos),
                HashMap::from([(4i16, (apple, 3u8, Vec::new()))]),
            );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p8b4_mob(900_001, 808.5, 70.0, 808.5));
        set_block_dim(DimId::Overworld, 2, 64, 3, stone);
        assert_eq!(p8b4_overlay_len((DimId::Overworld, 50, 50)), 200);
        let cells_before = p8b4_total_overlay_cells();

        let active: HashSet<DimChunkKey> = HashSet::from([(DimId::Overworld, 0, 0)]);
        let summary = sweep_unticketed_regions(
            &active,
            &HashSet::new(),
            LiveChunkUnloadPolicy {
                max_unticketed_chunks: 64,
                grace_ticks: 0,
            },
            1,
            Some(&dir),
        )
        .unwrap();
        assert_eq!(summary.chunks_unloaded, 1, "only the unticketed far chunk unloads");
        assert_eq!(summary.blocks_flushed, 200);
        assert!(summary.block_entities_unloaded >= 1, "chest record reclaimed");
        assert!(summary.entities_unloaded >= 1, "mob reclaimed");
        assert_eq!(p8b4_overlay_len((DimId::Overworld, 50, 50)), 0);
        assert_eq!(
            p8b4_total_overlay_cells(),
            cells_before - 200,
            "the overlay dropped exactly the evicted cells"
        );
        assert_eq!(
            p8b4_overlay_len((DimId::Overworld, 0, 0)),
            1,
            "spawn chunk 100% untouched"
        );
        assert!(chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(dir.join("region").join("r.1.1.mca").is_file());

        // Re-hydrate from the flushed Anvil dir: every edited block returns
        // byte-for-byte and the chest gets its slots back.
        assert!(
            anvil_chunk_reload_testsupport::reload_single_chunk_from_anvil_dir(&dir, DimId::Overworld, 50, 50).unwrap()
        );
        for ((x, y, z), st) in &edits {
            assert_eq!(
                block_at_dim(DimId::Overworld, *x, *y, *z),
                *st,
                "edit at ({x}, {y}, {z})"
            );
        }
        let restored = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block(chest_pos))
            .cloned()
            .unwrap_or_default();
        assert_eq!(restored.get(&4), Some(&(apple, 3, Vec::new())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p8b4_issue105_evicted_region_archive_rehydrates_blocks_and_chest() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let stone = name_to_state("minecraft:stone").unwrap_or(7);
        let dirt = name_to_state("minecraft:dirt").unwrap_or(11);
        set_block_dim(DimId::Overworld, 640, 64, 640, stone);
        set_block_dim(DimId::Overworld, 641, 64, 641, dirt);
        let chest_pos: DimBlockPos = (DimId::Overworld, 642, 70, 642);
        let apple = name_to_item("minecraft:apple").unwrap_or(1);
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                ContainerKey::Block(chest_pos),
                HashMap::from([(0i16, (apple, 2u8, Vec::new()))]),
            );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p8b4_mob(900_002, 645.5, 70.0, 645.5));

        // No flush dir: the per-region evicted archive is the preservation path.
        let summary = sweep_unticketed_regions(
            &HashSet::new(),
            &HashSet::new(),
            LiveChunkUnloadPolicy {
                max_unticketed_chunks: 64,
                grace_ticks: 0,
            },
            1,
            None,
        )
        .unwrap();
        assert_eq!(summary.chunks_unloaded, 1);
        assert_eq!(summary.blocks_flushed, 2);
        assert!(summary.block_entities_unloaded >= 1);
        assert!(summary.entities_unloaded >= 1);
        assert_eq!(p8b4_overlay_len((DimId::Overworld, 40, 40)), 0);
        assert!(evicted_regions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(DimId::Overworld, 1, 1))
            .is_some_and(|region| region.contains_key(&(40, 40))));

        assert!(
            save_v2_test_support::reload_unticketed_chunk_overlay(DimId::Overworld, 40, 40, None).unwrap(),
            "archive re-hydrates the chunk"
        );
        assert_eq!(block_at_dim(DimId::Overworld, 640, 64, 640), stone);
        assert_eq!(block_at_dim(DimId::Overworld, 641, 64, 641), dirt);
        let restored = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::Block(chest_pos))
            .cloned()
            .unwrap_or_default();
        assert_eq!(restored.get(&0), Some(&(apple, 2, Vec::new())));
    }

    #[test]
    fn p8b4_issue105_forceloaded_chunk_is_never_unloaded() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let stone = name_to_state("minecraft:stone").unwrap_or(7);
        set_block_dim(DimId::Overworld, 800, 64, 800, stone);
        let forced: HashSet<(i32, i32)> = HashSet::from([(50, 50)]);
        let summary = sweep_unticketed_regions(
            &HashSet::new(),
            &forced,
            LiveChunkUnloadPolicy {
                max_unticketed_chunks: 64,
                grace_ticks: 0,
            },
            1,
            None,
        )
        .unwrap();
        assert_eq!(summary.chunks_unloaded, 0);
        assert_eq!(p8b4_overlay_len((DimId::Overworld, 50, 50)), 1);
        // The primitive itself also refuses the chunk while the ticket lives.
        forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((50, 50));
        assert!(unload_unticketed_chunk_overlays(DimId::Overworld, 50, 50, None).is_err());
        assert_eq!(p8b4_overlay_len((DimId::Overworld, 50, 50)), 1);
    }
}

#[cfg(test)]
mod fix_save_tests {
    use super::*;

    /// Insert a tamed pet into the live stores the way `insert_live_mob` +
    /// `PetBehavior::try_tame` leave them, returning its eid.
    fn fix_save_pet(etype: i64, x: f64, z: f64, owner: [u8; 16], item: &str, collar: u8) -> i32 {
        assert!(insert_live_mob(
            etype,
            DimId::Overworld,
            (x, 70.0, z, 0.0, 0.0),
            8.0,
            None
        ));
        let eid = {
            let mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
            mobs.last().unwrap().eid
        };
        {
            let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            let pet = match &mut states.get_mut(&eid).unwrap().behavior {
                Some(MobBehaviorState::Wolf(p)) | Some(MobBehaviorState::Cat(p)) => p,
                _ => unreachable!("pet behavior for etype {etype}"),
            };
            assert_eq!(pet.try_tame(owner, item, &mut |_| 0), PetTameResult::Tamed);
            assert!(pet.dye_collar(owner, collar));
            assert!(pet.sitting);
        }
        // `try_tame` bumps the behavior record's hp to the tamed max; mirror it
        // into the mob's live hp the way the taming interaction does.
        let max_hp = {
            let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            match &states[&eid].behavior {
                Some(MobBehaviorState::Wolf(p)) | Some(MobBehaviorState::Cat(p)) => p.hp,
                _ => unreachable!(),
            }
        };
        let mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let mob = mobs.iter().find(|m| m.eid == eid).unwrap();
        *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = max_hp;
        eid
    }

    /// The live record of `eid`'s pet behavior: `(owner, sitting, collar, pet
    /// hp, mob hp, is_wolf)`.
    fn fix_save_pet_record(eid: i32) -> (Option<[u8; 16]>, bool, u8, f32, f32, bool) {
        let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
        let (pet, is_wolf) = match &states[&eid].behavior {
            Some(MobBehaviorState::Wolf(p)) => (p, true),
            Some(MobBehaviorState::Cat(p)) => (p, false),
            _ => unreachable!(),
        };
        let mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let mob = mobs.iter().find(|m| m.eid == eid).unwrap();
        let mob_hp = saved_value(&mob.hp);
        (pet.owner, pet.sitting, pet.collar_color, pet.hp, mob_hp, is_wolf)
    }

    #[test]
    fn fix_save_tamed_wolf_and_cat_roundtrip_save_v2() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let owner = [0x5Au8; 16];
        let wolf = fix_save_pet(122, 50.5, 50.5, owner, "bone", 11);
        let cat = fix_save_pet(15, 51.5, 51.5, owner, "cod", 3);
        assert_eq!(fix_save_pet_record(wolf), (Some(owner), true, 11, 40.0, 40.0, true));
        assert_eq!(fix_save_pet_record(cat), (Some(owner), true, 3, 10.0, 10.0, false));

        let mut payload = Vec::new();
        save_world_into(&mut payload);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_mob_states().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(&payload).unwrap();

        // eids are reissued on load: find the restored pets by entity type.
        let restored = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(restored.len(), 2);
        let wolf_eid = restored.iter().find(|m| m.etype == 122).unwrap().eid;
        let cat_eid = restored.iter().find(|m| m.etype == 15).unwrap().eid;
        assert_eq!(
            fix_save_pet_record(wolf_eid),
            (Some(owner), true, 11, 40.0, 40.0, true),
            "tamed wolf survives save/load"
        );
        assert_eq!(
            fix_save_pet_record(cat_eid),
            (Some(owner), true, 3, 10.0, 10.0, false),
            "tamed cat survives save/load"
        );
    }

    #[test]
    fn fix_save_tamed_pets_survive_chunk_eviction_and_rehydrate() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let owner = [0x7Eu8; 16];
        // Chunk (40, 40): block coords 640..655.
        let wolf = fix_save_pet(122, 644.5, 644.5, owner, "bone", 11);
        let cat = fix_save_pet(15, 645.5, 645.5, owner, "cod", 9);

        let summary = sweep_unticketed_regions(
            &HashSet::new(),
            &HashSet::new(),
            LiveChunkUnloadPolicy {
                max_unticketed_chunks: 64,
                grace_ticks: 0,
            },
            1,
            None,
        )
        .unwrap();
        assert_eq!(summary.chunks_unloaded, 1, "the pets' chunk evicts");
        assert_eq!(summary.entities_unloaded, 2);
        assert!(mobs().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert!(live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());

        assert!(
            save_v2_test_support::reload_unticketed_chunk_overlay(DimId::Overworld, 40, 40, None).unwrap(),
            "the parked archive re-hydrates"
        );
        // The same records return under the same eids: an archive parks the
        // mob itself, not a fresh spawn.
        assert_eq!(mobs().lock().unwrap_or_else(|e| e.into_inner()).len(), 2);
        assert_eq!(
            fix_save_pet_record(wolf),
            (Some(owner), true, 11, 40.0, 40.0, true),
            "tamed wolf survives eviction"
        );
        assert_eq!(
            fix_save_pet_record(cat),
            (Some(owner), true, 9, 10.0, 10.0, false),
            "tamed cat survives eviction"
        );
    }

    #[test]
    fn fix_save_wbe_footer_omitted_when_registry_empty() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let mut out = Vec::new();
        append_wbe_footer(&mut out);
        assert!(out.is_empty(), "empty W-BE registry emits zero bytes");
        // The full save payload carries no WBE1 marker either.
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        assert!(
            !payload.windows(4).any(|w| w == WBE_MAGIC),
            "no WBE1 footer in an untouched save"
        );
        // And the footer reader accepts its absence without touching bytes.
        let (rest, entries) = read_wbe_footer(&payload).unwrap();
        assert!(entries.is_empty());
        assert_eq!(rest.len(), payload.len());
    }

    #[test]
    fn fix_save_wbe_footer_codec_roundtrip_and_rejects_corruption() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        {
            let mut registry = world_block_entity_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.insert(
                (DimId::Overworld, 10, 64, 10),
                VanillaBlockEntity::Campfire(CampfireBlockEntity {
                    slots: [
                        Some(("minecraft:beef".to_string(), 40, 600)),
                        Some(("minecraft:cod".to_string(), 120, 600)),
                        None,
                        None,
                    ],
                }),
            );
            registry.insert(
                (DimId::Nether, -8, 70, 33),
                VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
                    record_item: Some("minecraft:music_disc_cat".to_string()),
                    ticks_since_song_started: 1234,
                }),
            );
            registry.insert(
                (DimId::End, 100, 49, -7),
                VanillaBlockEntity::Lectern(LecternBlockEntity {
                    book_item: Some("minecraft:writable_book".to_string()),
                    page: 3,
                    total_pages: 20,
                }),
            );
        }
        let mut out = Vec::new();
        append_wbe_footer(&mut out);
        assert!(out.ends_with(WBE_MAGIC));
        let (rest, entries) = read_wbe_footer(&out).unwrap();
        assert!(rest.is_empty());
        assert_eq!(entries.len(), 3);
        let campfire = entries
            .iter()
            .find(|(pos, _)| *pos == (DimId::Overworld, 10, 64, 10))
            .map(|(_, e)| e);
        let Some(VanillaBlockEntity::Campfire(campfire)) = campfire else {
            panic!("campfire missing");
        };
        assert_eq!(campfire.slots[0], Some(("minecraft:beef".to_string(), 40, 600)));
        assert_eq!(campfire.slots[1], Some(("minecraft:cod".to_string(), 120, 600)));
        assert_eq!(campfire.slots[2], None);
        let Some(VanillaBlockEntity::Jukebox(jukebox)) = entries
            .iter()
            .find(|(pos, _)| *pos == (DimId::Nether, -8, 70, 33))
            .map(|(_, e)| e)
        else {
            panic!("jukebox missing");
        };
        assert_eq!(jukebox.record_item.as_deref(), Some("minecraft:music_disc_cat"));
        assert_eq!(jukebox.ticks_since_song_started, 1234);
        let Some(VanillaBlockEntity::Lectern(lectern)) = entries
            .iter()
            .find(|(pos, _)| *pos == (DimId::End, 100, 49, -7))
            .map(|(_, e)| e)
        else {
            panic!("lectern missing");
        };
        assert_eq!(lectern.book_item.as_deref(), Some("minecraft:writable_book"));
        assert_eq!(lectern.page, 3);
        assert_eq!(lectern.total_pages, 20);

        // Malformed records fail closed, never panic. The footer is
        // trailer-framed, so "truncated" means a body shorter than its
        // declared length or a severed trailer — both reject cleanly.
        let len_pos = out.len() - 12;
        let body_len =
            u64::from_be_bytes(out[len_pos..len_pos + 8].try_into().unwrap()) as usize;
        let body_start = out.len() - 12 - body_len;
        // An inflated declared length overruns the payload.
        let mut corrupt = out.clone();
        corrupt[len_pos..len_pos + 8]
            .copy_from_slice(&(body_len as u64 + 4096).to_be_bytes());
        assert!(read_wbe_footer(&corrupt).is_err(), "overrun body length");
        // An unknown kind tag is rejected. The first entry's kind byte sits
        // after 4B count + 2B key len + key + 12B position.
        let key_len =
            u16::from_be_bytes(out[body_start + 4..body_start + 6].try_into().unwrap())
                as usize;
        let mut corrupt = out.clone();
        corrupt[body_start + 4 + 2 + key_len + 12] = 0xEE;
        assert!(read_wbe_footer(&corrupt).is_err(), "unknown kind tag");
        // A body cut mid-entry, re-framed with an honest length, cannot parse.
        let cut_body = &out[body_start..body_start + body_len - 2];
        let mut reframed = out[..body_start].to_vec();
        reframed.extend_from_slice(cut_body);
        reframed.extend_from_slice(&(cut_body.len() as u64).to_be_bytes());
        reframed.extend_from_slice(WBE_MAGIC);
        assert!(read_wbe_footer(&reframed).is_err(), "mid-entry truncation");
        // A garbage byte left after the last record inside the declared body
        // is rejected as trailing junk.
        let mut padded = out[..body_start + body_len].to_vec();
        padded.push(0xFF);
        padded.extend_from_slice(&((body_len + 1) as u64).to_be_bytes());
        padded.extend_from_slice(WBE_MAGIC);
        assert!(read_wbe_footer(&padded).is_err(), "trailing bytes in body");
    }

    #[test]
    fn save_bossbar_footer_round_trips_and_rejects_corruption() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        bossbars().lock().unwrap_or_else(|e| e.into_inner()).clear();
        {
            let mut bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
            bars.insert(
                "raid:alarm".to_string(),
                Bossbar {
                    name: "{\"text\":\"Raid!\"}".to_string(),
                    color: 4,
                    style: 2,
                    value: 37,
                    max: 100,
                    visible: true,
                    darken_screen: false,
                    play_boss_music: true,
                    create_world_fog: false,
                    players: [[9u8; 16], [7u8; 16]].into_iter().collect(),
                },
            );
            bars.insert(
                "empty:bar".to_string(),
                Bossbar {
                    name: "quiet".to_string(),
                    color: 0,
                    style: 0,
                    value: 0,
                    max: 20,
                    visible: false,
                    darken_screen: true,
                    play_boss_music: true,
                    create_world_fog: true,
                    players: HashSet::new(),
                },
            );
        }
        let mut out = b"payload".to_vec();
        append_bossbar_footer(&mut out);
        assert!(out.ends_with(BOSSBAR_MAGIC));
        let (rest, entries) = read_bossbar_footer(&out).unwrap();
        assert_eq!(rest, b"payload");
        assert_eq!(entries.len(), 2);
        let raid = entries.iter().find(|(id, _)| id == "raid:alarm").map(|(_, b)| b).unwrap();
        assert_eq!(raid.name, "{\"text\":\"Raid!\"}");
        assert_eq!((raid.color, raid.style, raid.value, raid.max), (4, 2, 37, 100));
        assert!(raid.visible);
        assert!(!raid.darken_screen && raid.play_boss_music && !raid.create_world_fog);
        assert_eq!(raid.flags(), 0b010);
        assert_eq!(raid.players.len(), 2);
        assert!(raid.players.contains(&[9u8; 16]) && raid.players.contains(&[7u8; 16]));
        let quiet = entries.iter().find(|(id, _)| id == "empty:bar").map(|(_, b)| b).unwrap();
        assert!(!quiet.visible && quiet.players.is_empty());
        bossbars().lock().unwrap_or_else(|e| e.into_inner()).clear();
        // Corruption: a zero max is rejected (progress() divides by it).
        let mut corrupt = out.clone();
        let max_pos = corrupt.windows(4).position(|w| w == 100i32.to_be_bytes()).unwrap();
        corrupt[max_pos..max_pos + 4].copy_from_slice(&0i32.to_be_bytes());
        assert!(read_bossbar_footer(&corrupt).is_err(), "zero bossbar max");
    }

    #[test]
    fn save_team_footer_round_trips_members_and_index() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        {
            let mut reg = teams().lock().unwrap_or_else(|e| e.into_inner());
            *reg = TeamRegistry::default();
            reg.add("red", Some("Red Team")).unwrap();
            {
                let team = reg.teams.get_mut("red").unwrap();
                team.color = 14;
                team.friendly_fire = false;
                team.see_friendly_invisibles = true;
                team.prefix = "[R]".to_string();
                team.suffix = "!".to_string();
                team.nametag_visibility = "hideForOtherTeams".to_string();
                team.collision_rule = "pushOtherTeams".to_string();
            }
            reg.join("red", "alice").unwrap();
            reg.join("red", "bob").unwrap();
        }
        // `deathMessageVisibility` lives outside `Team`; TEM1 schema 2 must
        // round-trip it or the setting silently resets to `always`.
        team_death_message_visibilities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("red".to_owned(), "hideForOtherTeams".to_owned());
        let mut out = Vec::new();
        append_team_footer(&mut out);
        assert!(out.ends_with(TEAM_MAGIC));
        let (rest, reg, visibilities) = read_team_footer(&out).unwrap();
        assert!(rest.is_empty());
        assert_eq!(
            visibilities.get("red").map(String::as_str),
            Some("hideForOtherTeams")
        );
        let team = reg.get("red").unwrap();
        assert_eq!(team.display_name, "Red Team");
        assert_eq!(team.color, 14);
        assert!(!team.friendly_fire && team.see_friendly_invisibles);
        assert_eq!(team.prefix, "[R]");
        assert_eq!(team.suffix, "!");
        assert_eq!(team.nametag_visibility, "hideForOtherTeams");
        assert_eq!(team.collision_rule, "pushOtherTeams");
        assert_eq!(team.members.iter().cloned().collect::<Vec<_>>(), ["alice", "bob"]);
        // The reverse index is rebuilt, so team_of/leave work post-load.
        assert_eq!(reg.team_of("alice"), Some("red"));
        assert_eq!(reg.team_of("carol"), None);
        // A member appearing twice in one team's list is corruption and
        // fails closed rather than silently deduping.
        let mut one_team_dup = Vec::new();
        one_team_dup.push(GAMEPLAY_REGISTRY_SCHEMA);
        megu_core::varint::write_varlong_i64(1, &mut one_team_dup);
        write_registry_str(&mut one_team_dup, "t");
        write_registry_str(&mut one_team_dup, "t");
        megu_core::varint::write_varlong_i64(21, &mut one_team_dup);
        one_team_dup.push(0);
        write_registry_str(&mut one_team_dup, "always");
        write_registry_str(&mut one_team_dup, "always");
        write_registry_str(&mut one_team_dup, "");
        write_registry_str(&mut one_team_dup, "");
        megu_core::varint::write_varlong_i64(2, &mut one_team_dup);
        write_registry_str(&mut one_team_dup, "m");
        write_registry_str(&mut one_team_dup, "m");
        let mut framed = Vec::new();
        framed.extend_from_slice(&one_team_dup);
        framed.extend_from_slice(&(one_team_dup.len() as u64).to_be_bytes());
        framed.extend_from_slice(TEAM_MAGIC);
        assert!(read_team_footer(&framed).is_err(), "duplicate member in team");
        teams().lock().unwrap_or_else(|e| e.into_inner()).teams.clear();
        teams().lock().unwrap_or_else(|e| e.into_inner()).member_team.clear();
        team_death_message_visibilities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// SBC1 must round-trip everything the legacy mid-payload scoreboard
    /// section cannot: criteria names (not just `dummy`), display names,
    /// render types, trigger locks, score values and all 19 display slots —
    /// a restart used to silently drop every one of them.
    #[test]
    fn save_scoreboard_footer_round_trips_full_board_state() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        {
            let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            *board = ScoreboardEngine::default();
            board
                .add_objective(ScoreboardObjective {
                    name: "jumps".to_owned(),
                    criteria: ScoreboardCriteria::parse("minecraft.custom:minecraft.jump").unwrap(),
                    display_name: "Jump Count".to_owned(),
                    render_type: ScoreboardRenderType::Integer,
                })
                .unwrap();
            board
                .add_objective(ScoreboardObjective {
                    name: "health".to_owned(),
                    criteria: ScoreboardCriteria::Health,
                    display_name: "Health".to_owned(),
                    render_type: ScoreboardRenderType::Hearts,
                })
                .unwrap();
            board
                .set_display(ScoreboardDisplaySlot::Sidebar, Some("jumps"))
                .unwrap();
            board
                .set_display(ScoreboardDisplaySlot::TeamRed, Some("health"))
                .unwrap();
            board.set("alice", "jumps", 42).unwrap();
            board.set("bob", "health", 13).unwrap_err(); // health is read-only
        }
        // Trigger lock state needs a trigger objective; add one and arm it.
        {
            let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            board
                .add_objective(ScoreboardObjective {
                    name: "quest".to_owned(),
                    criteria: ScoreboardCriteria::Trigger,
                    display_name: "Quest".to_owned(),
                    render_type: ScoreboardRenderType::Integer,
                })
                .unwrap();
            board.enable_trigger("carol", "quest").unwrap();
            board.trigger_add("carol", "quest", 1).unwrap();
            // trigger_add consumed the lock; re-arm and leave it set so the
            // footer must carry trigger_enabled = true.
            board.enable_trigger("carol", "quest").unwrap();
        }
        let mut out = b"payload".to_vec();
        append_scoreboard_footer(&mut out);
        assert!(out.ends_with(SCOREBOARD_MAGIC));
        let (rest, saved) = read_scoreboard_footer(&out).unwrap();
        assert_eq!(rest, b"payload");
        let saved = saved.expect("footer present");
        assert_eq!(saved.objectives.len(), 3);
        let jumps = saved
            .objectives
            .iter()
            .find(|(name, ..)| name == "jumps")
            .unwrap();
        assert_eq!(
            jumps.1,
            ScoreboardCriteria::parse("minecraft.custom:minecraft.jump").unwrap()
        );
        assert_eq!(jumps.2, "Jump Count");
        assert_eq!(jumps.3, ScoreboardRenderType::Integer);
        let health = saved
            .objectives
            .iter()
            .find(|(name, ..)| name == "health")
            .unwrap();
        assert_eq!(health.3, ScoreboardRenderType::Hearts);
        assert!(saved
            .scores
            .iter()
            .any(|(o, owner, v, t)| o == "jumps" && owner == "alice" && *v == 42 && !*t));
        assert!(saved
            .scores
            .iter()
            .any(|(o, owner, v, t)| o == "quest" && owner == "carol" && *v == 1 && *t));
        assert_eq!(saved.slots[ScoreboardDisplaySlot::Sidebar as usize].as_deref(), Some("jumps"));
        assert_eq!(
            saved.slots[ScoreboardDisplaySlot::TeamRed as usize].as_deref(),
            Some("health")
        );
        assert!(saved.slots[ScoreboardDisplaySlot::List as usize].is_none());
        // Restore into a cleared board and confirm the state lands.
        {
            let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            *board = ScoreboardEngine::default();
        }
        restore_saved_scoreboard(saved);
        // The read guard is scoped: `scoreboard()` is a plain `Mutex`, so
        // holding it across the reset below would self-deadlock.
        {
            let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
            let jumps = board.objective("jumps").unwrap();
            assert_eq!(jumps.criteria.name(), "minecraft.custom:minecraft.jump");
            assert_eq!(jumps.display_name, "Jump Count");
            assert_eq!(board.get("alice", "jumps"), Some(42));
            assert_eq!(board.display(ScoreboardDisplaySlot::Sidebar), Some("jumps"));
            assert_eq!(board.display(ScoreboardDisplaySlot::TeamRed), Some("health"));
            // The armed trigger lock survived the round trip.
            let quest_score = board.scores["quest"]["carol"].trigger_enabled;
            assert!(quest_score);
        }
        *scoreboard().lock().unwrap_or_else(|e| e.into_inner()) = ScoreboardEngine::default();
    }

    #[test]
    fn fix_save_wbe_registry_survives_save_v2_roundtrip() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        {
            let mut registry = world_block_entity_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.insert(
                (DimId::Overworld, 10, 64, 10),
                VanillaBlockEntity::Campfire(CampfireBlockEntity {
                    slots: [Some(("minecraft:porkchop".to_string(), 5, 600)), None, None, None],
                }),
            );
            registry.insert(
                (DimId::Nether, -8, 70, 33),
                VanillaBlockEntity::Jukebox(JukeboxBlockEntity {
                    record_item: Some("minecraft:music_disc_blocks".to_string()),
                    ticks_since_song_started: 77,
                }),
            );
            registry.insert(
                (DimId::Overworld, 11, 64, 10),
                VanillaBlockEntity::Lectern(LecternBlockEntity {
                    book_item: Some("minecraft:written_book".to_string()),
                    page: 1,
                    total_pages: 9,
                }),
            );
        }
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        assert!(
            payload.windows(4).any(|w| w == WBE_MAGIC),
            "a non-empty W-BE registry writes the footer"
        );
        world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        load_world_from(&payload).unwrap();
        let registry = world_block_entity_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(registry.len(), 3);
        let Some(VanillaBlockEntity::Campfire(campfire)) =
            registry.get(&(DimId::Overworld, 10, 64, 10))
        else {
            panic!("campfire missing after load");
        };
        assert_eq!(campfire.slots[0], Some(("minecraft:porkchop".to_string(), 5, 600)));
        let Some(VanillaBlockEntity::Jukebox(jukebox)) =
            registry.get(&(DimId::Nether, -8, 70, 33))
        else {
            panic!("jukebox missing after load");
        };
        assert_eq!(jukebox.record_item.as_deref(), Some("minecraft:music_disc_blocks"));
        assert_eq!(jukebox.ticks_since_song_started, 77);
        let Some(VanillaBlockEntity::Lectern(lectern)) =
            registry.get(&(DimId::Overworld, 11, 64, 10))
        else {
            panic!("lectern missing after load");
        };
        assert_eq!(lectern.book_item.as_deref(), Some("minecraft:written_book"));
        assert_eq!(lectern.page, 1);
        assert_eq!(lectern.total_pages, 9);
    }
}

#[cfg(test)]
mod snapshot_generation_tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spine-snapshot-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn one_edit_payload(x: i32, y: i32, z: i32, state: u32) -> Vec<u8> {
        let mut out = Vec::new();
        megu_core::varint::write_varlong_i64(1, &mut out);
        out.extend_from_slice(&(x >> 4).to_be_bytes());
        out.extend_from_slice(&(z >> 4).to_be_bytes());
        megu_core::varint::write_varlong_i64(1, &mut out);
        out.extend_from_slice(&local_idx(x, y, z).to_be_bytes());
        megu_core::varint::write_varlong_i64(i64::from(state), &mut out);
        out
    }

    fn snapshot(state: u32) -> WorldSaveSnapshot {
        WorldSaveSnapshot {
            overworld: one_edit_payload(0, -64, 0, state),
            companions: [
                (DimId::Nether, Some(one_edit_payload(0, -64, 0, state + 1000))),
                (DimId::End, Some(one_edit_payload(0, -64, 0, state + 2000))),
            ],
            create_factory: None,
        }
    }

    fn generation_member(
        dir: &std::path::Path,
        generation: u64,
        role: SnapshotMemberRole,
    ) -> std::path::PathBuf {
        snapshot_generation_dir(dir, generation).join(role.canonical_file())
    }

    #[test]
    fn manifest_links_members_checksums_and_prunes_older_generations() {
        let dir = scratch("publish");
        snapshot(11).write(&dir).unwrap();
        snapshot(22).write(&dir).unwrap();
        snapshot(33).write(&dir).unwrap();

        let manifest = read_world_snapshot_manifest(&dir).unwrap().unwrap();
        assert_eq!(manifest.current.generation, 3);
        assert_eq!(manifest.previous.as_ref().map(|g| g.generation), Some(2));
        assert!(!snapshot_generation_dir(&dir, 1).exists());
        assert!(snapshot_generation_dir(&dir, 2).exists());
        assert!(snapshot_generation_dir(&dir, 3).exists());
        assert_eq!(manifest.current.members.len(), 4);
        for member in &manifest.current.members {
            let path = dir.join(&member.file);
            if member.present {
                let bytes = std::fs::read(&path).unwrap();
                assert_eq!(bytes.len() as u64, member.size);
                assert_eq!(persist_crc32(&bytes), member.crc32);
            } else {
                assert!(!path.exists());
            }
        }
        assert!(dim_overlay_path(&dir, DimId::Overworld).is_file());
        assert!(dim_overlay_path(&dir, DimId::Nether).is_file());
        assert!(dim_overlay_path(&dir, DimId::End).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_midwrite_loads_the_last_complete_manifested_generation() {
        let _guard = world_guard();
        let old_world = world().take_all();
        let dir = scratch("crash");
        snapshot(11).write(&dir).unwrap();
        snapshot(22).write(&dir).unwrap();

        // A crash after the canonical Overworld file was replaced for generation
        // 3, but before the other members and manifest landed. The canonical set
        // is torn; generation 2 in the manifest is not.
        write_world_file(
            &dim_overlay_path(&dir, DimId::Overworld),
            &wrap_world_payload(&one_edit_payload(0, -64, 0, 33)),
            Duration::ZERO,
        )
        .unwrap();
        write_world_file(
            &dim_overlay_path(&dir, DimId::Nether),
            b"torn-nether",
            Duration::ZERO,
        )
        .unwrap();
        std::fs::remove_file(dim_overlay_path(&dir, DimId::End)).unwrap();
        let orphaned = snapshot_generation_dir(&dir, 3);
        std::fs::create_dir_all(&orphaned).unwrap();
        std::fs::write(orphaned.join(WORLD_FILE), b"partial-generation-three").unwrap();

        load_world_in(&dir).unwrap();
        assert_eq!(overlay_block_dim(DimId::Overworld, 0, -64, 0), Some(22));
        assert_eq!(overlay_block_dim(DimId::Nether, 0, -64, 0), Some(1022));
        assert_eq!(overlay_block_dim(DimId::End, 0, -64, 0), Some(2022));

        world().restore_all(old_world);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_newest_generation_falls_back_without_mixing_generations() {
        let _guard = world_guard();
        let old_world = world().take_all();
        let dir = scratch("fallback");
        snapshot(11).write(&dir).unwrap();
        snapshot(22).write(&dir).unwrap();
        std::fs::write(
            generation_member(&dir, 2, SnapshotMemberRole::Overworld),
            b"corrupt-overworld",
        )
        .unwrap();

        load_world_in(&dir).unwrap();
        assert_eq!(overlay_block_dim(DimId::Overworld, 0, -64, 0), Some(11));
        assert_eq!(overlay_block_dim(DimId::Nether, 0, -64, 0), Some(1011));
        assert_eq!(overlay_block_dim(DimId::End, 0, -64, 0), Some(2011));

        world().restore_all(old_world);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_unmanifested_files_still_load_for_upgrades() {
        let _guard = world_guard();
        let old_world = world().take_all();
        let dir = scratch("legacy");
        std::fs::write(
            dim_overlay_path(&dir, DimId::Overworld),
            wrap_world_payload(&one_edit_payload(0, -64, 0, 44)),
        )
        .unwrap();
        std::fs::write(
            dim_overlay_path(&dir, DimId::Nether),
            wrap_world_payload(&one_edit_payload(0, -64, 0, 1044)),
        )
        .unwrap();

        load_world_in(&dir).unwrap();
        assert_eq!(overlay_block_dim(DimId::Overworld, 0, -64, 0), Some(44));
        assert_eq!(overlay_block_dim(DimId::Nether, 0, -64, 0), Some(1044));
        assert_eq!(overlay_block_dim(DimId::End, 0, -64, 0), None);

        world().restore_all(old_world);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod raid_save_regression_tests {
    use super::*;

    struct RaidSaveFixture {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        clients: Vec<Arc<Client>>,
        mob_list: Vec<Arc<Mob>>,
        mob_states: EntityIntMap<LiveMobState>,
        raids: Vec<(DimId, Raid)>,
        raiders: HashMap<i32, (DimId, BlockPos, RaidRaiderId)>,
        captains: HashMap<i32, (DimId, BlockPos)>,
        totals: HashMap<(DimId, BlockPos), i32>,
        pois: HashMap<DimId, PoiRegistry>,
        villagers: HashMap<i32, Villager>,
    }

    impl RaidSaveFixture {
        fn new() -> Self {
            Self {
                world: world().take_all(),
                clients: std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner())),
                mob_list: std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner())),
                mob_states: std::mem::take(&mut *live_mob_states().lock().unwrap_or_else(|e| e.into_inner())),
                raids: std::mem::take(&mut *saved_raids().lock().unwrap_or_else(|e| e.into_inner())),
                raiders: std::mem::take(&mut *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner())),
                captains: std::mem::take(&mut *live_raid_captains().lock().unwrap_or_else(|e| e.into_inner())),
                totals: std::mem::take(&mut *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner())),
                pois: std::mem::take(&mut *live_pois().lock().unwrap_or_else(|e| e.into_inner())),
                villagers: std::mem::take(&mut *live_villagers().lock().unwrap_or_else(|e| e.into_inner())),
            }
        }
    }

    impl std::ops::Drop for RaidSaveFixture {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.clients);
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.mob_list);
            *live_mob_states().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.mob_states);
            *saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.raids);
            *live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.raiders);
            *live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.captains);
            *live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.totals);
            *live_pois().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.pois);
            *live_villagers().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.villagers);
        }
    }

    fn spawn_test_mob(name: &str, x: f64) -> Arc<Mob> {
        let spec = entity_spec_by_name(name).unwrap_or_else(|| panic!("entity spec for {name}"));
        let mob = new_live_mob(
            spec.id,
            DimId::Overworld,
            (x, 64.0, 0.5, 0.0, 0.0),
            spec.max_health,
            None,
        );
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&mob));
        mob
    }

    fn raid_with_realized_wave(
        wave_number: u8,
        counts: [u8; RaiderType::ALL.len()],
        regular_waves: u8,
        omen_level: u8,
    ) -> Raid {
        let center = (0, 64, 0);
        let first = RaidWave { number: wave_number, counts, captain: None }
            .raiders()
            .next()
            .map(|(id, _)| id);
        let wave = RaidWave { number: wave_number, counts, captain: first };
        let mut remaining = HashSet::new();
        let mut roster = HashMap::new();
        for (index, (id, kind)) in wave.raiders().enumerate() {
            let mob = spawn_test_mob(raider_entity_name(kind), 8.0 + index as f64);
            remaining.insert(id);
            roster.insert(id, (mob.uuid, wave.captain == Some(id)));
        }
        Raid {
            center,
            origin: center,
            state: RaidState::InProgress,
            regular_waves,
            total_waves: regular_waves + u8::from(omen_level > 1),
            waves_spawned: wave_number,
            countdown: RAID_WAVE_COUNTDOWN,
            ticks_elapsed: 0,
            remaining,
            roster,
            participants: std::collections::BTreeSet::new(),
            omen_level,
        }
    }

    fn save_and_reload_world() {
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_mob_states().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_villagers().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()).clear();
        live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()).clear();
        saved_raids().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(&payload).unwrap();
    }

    fn assert_roster_rebuilt_on_new_eids(raid: &Raid) {
        let tracked = live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(tracked.len(), raid.remaining.len());
        let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
        for (&id, &(uuid, _)) in &raid.roster {
            let mob = mob_list
                .iter()
                .find(|mob| mob.uuid == uuid)
                .unwrap_or_else(|| panic!("restored raider UUID missing for {id:?}"));
            assert_eq!(tracked.get(&mob.eid), Some(&(DimId::Overworld, raid.center, id)));
        }
    }

    #[test]
    fn wave_one_bonus_and_rider_slots_roundtrip_save_reload() {
        let _guard = world_guard();
        let _fixture = RaidSaveFixture::new();
        // Four base pillagers plus realized bonus/rider slots 4 and 5.
        let raid = raid_with_realized_wave(1, [0, 0, 6, 0, 0], 3, 2);
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 1, slot: 4 }));
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 1, slot: 5 }));
        let original_eids: HashSet<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|mob| mob.eid)
            .collect();
        saved_raids().lock().unwrap_or_else(|e| e.into_inner()).push((DimId::Overworld, raid));

        save_and_reload_world();

        let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
        let (_, raid) = raids.first().expect("raid restored");
        assert_eq!(raid.remaining.len(), 6);
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 1, slot: 4 }));
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 1, slot: 5 }));
        assert_eq!(raid.roster.len(), 6);
        assert_roster_rebuilt_on_new_eids(raid);
        let tracked = live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner());
        assert!(tracked.keys().all(|eid| !original_eids.contains(eid)));
    }

    #[test]
    fn wave_five_mandatory_ravager_rider_roundtrips_cleanly() {
        let _guard = world_guard();
        let _fixture = RaidSaveFixture::new();
        // Vanilla wave five is 4 vindicators, 1 evoker, 4 pillagers and 1
        // ravager; the mandatory rider is realized as the fifth pillager.
        let raid = raid_with_realized_wave(5, [4, 1, 5, 0, 1], 5, 1);
        assert_eq!(raid.remaining.len(), 11);
        saved_raids().lock().unwrap_or_else(|e| e.into_inner()).push((DimId::Overworld, raid));

        save_and_reload_world();

        let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
        let (_, raid) = raids.first().expect("raid restored");
        assert_eq!(raid.remaining.len(), 11);
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 5, slot: 9 }));
        assert!(raid.remaining.contains(&RaidRaiderId { wave: 5, slot: 10 }));
        assert_eq!(raid.roster.len(), 11);
        assert_roster_rebuilt_on_new_eids(raid);
        let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let ravager_uuid = raid.roster[&RaidRaiderId { wave: 5, slot: 10 }].0;
        let ravager = mob_list.iter().find(|mob| mob.uuid == ravager_uuid).unwrap();
        assert_eq!(Some(ravager.etype), name_to_etype("ravager"));
        let pillager = name_to_etype("pillager").unwrap();
        assert_eq!(
            mob_list.iter().filter(|mob| mob.etype == pillager).count(),
            5,
            "four base pillagers plus the mandatory ravager rider should round-trip"
        );
    }

    #[test]
    fn killing_raiders_restored_by_uuid_completes_the_raid() {
        let _guard = world_guard();
        let _fixture = RaidSaveFixture::new();
        let raid = raid_with_realized_wave(5, [4, 1, 5, 0, 1], 5, 1);
        let center = raid.center;
        let origin = raid.origin;
        saved_raids().lock().unwrap_or_else(|e| e.into_inner()).push((DimId::Overworld, raid));
        spawn_test_mob("villager", 2.5);

        save_and_reload_world();

        let villager = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|mob| Some(mob.etype) == name_to_etype("villager"))
            .cloned()
            .expect("villager restored");
        {
            let mut registries = live_pois().lock().unwrap_or_else(|e| e.into_inner());
            let pois = registries.entry(DimId::Overworld).or_default();
            pois.register(origin, PoiKind::Bed);
            assert!(pois.claim(origin, villager.uuid));
        }
        let tracked_eids: Vec<i32> = live_raid_mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        assert_eq!(tracked_eids.len(), 11);
        {
            let mob_list = mobs().lock().unwrap_or_else(|e| e.into_inner());
            for eid in &tracked_eids {
                let mob = mob_list.iter().find(|mob| mob.eid == *eid).unwrap();
                *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
            }
        }

        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            center.0 as f64 + 0.5,
            center.1 as f64,
            center.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        let saved_clients = {
            let mut list = clients().lock().unwrap_or_else(|e| e.into_inner());
            let prev = std::mem::take(&mut *list);
            list.push(Arc::new(client));
            prev
        };

        live_raid_step();
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = saved_clients;

        let raids = saved_raids().lock().unwrap_or_else(|e| e.into_inner());
        let (_, raid) = raids
            .iter()
            .find(|(dim, raid)| *dim == DimId::Overworld && raid.center == center)
            .expect("raid still active");
        assert_eq!(raid.state, RaidState::Victory);
        assert!(raid.remaining.is_empty());
        assert!(live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    }

    #[test]
    fn legacy_uuidless_raider_table_loads_to_the_bounded_slot_limit() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut remaining = HashSet::new();
        for slot in 0..64 {
            remaining.insert(RaidRaiderId { wave: 1, slot });
        }
        let raid = Raid {
            center: (0, 64, 0),
            origin: (0, 64, 0),
            state: RaidState::InProgress,
            regular_waves: 3,
            total_waves: 4,
            waves_spawned: 1,
            countdown: RAID_WAVE_COUNTDOWN,
            ticks_elapsed: 0,
            remaining,
            roster: HashMap::new(),
            participants: std::collections::BTreeSet::new(),
            omen_level: 2,
        };
        let mut body = Vec::new();
        write_saved_raid(&mut body, DimId::Overworld, &raid);
        let (_, loaded) = read_saved_raid(&mut SaveInput(&body)).unwrap();
        assert_eq!(loaded.remaining.len(), 64);
        assert!(loaded.roster.is_empty());

        let mut invalid = raid;
        invalid.remaining.insert(RaidRaiderId { wave: 1, slot: 64 });
        let mut body = Vec::new();
        write_saved_raid(&mut body, DimId::Overworld, &invalid);
        assert!(
            read_saved_raid(&mut SaveInput(&body))
                .is_err_and(|error| error == "invalid or duplicate saved raider")
        );
    }
}

#[cfg(test)]
mod player_dragon_persistence_tests {
    use super::*;

    #[test]
    fn player_extras_and_end_dragon_fight_survive_save_reload() {
        let _guard = world_guard();
        let old_world = world().take_all();
        let old_extras = std::mem::take(&mut *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()));
        let old_dragon = end_dragon_fight_save();
        let uuid = [0x42; 16];
        set_saved_player_seen_credits(uuid, true);
        set_saved_player_enchantment_seed(uuid, Some(-123_456));
        let fight = EndDragonFightSave {
            dragon_killed: true,
            previously_killed: true,
            dragon_uuid: Some([0x99; 16]),
            exit_portal_origin: Some((0, 80, 0)),
            crystals_alive: 200,
        };
        set_end_dragon_fight_save(Some(fight.clone()));

        let mut payload = Vec::new();
        save_world_into(&mut payload);
        player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()).clear();
        set_end_dragon_fight_save(None);
        load_world_from(&payload).unwrap();

        assert!(saved_player_seen_credits(&uuid));
        assert_eq!(saved_player_enchantment_seed(&uuid), Some(-123_456));
        assert_eq!(end_dragon_fight_save(), Some(fight));

        world().restore_all(old_world);
        *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()) = old_extras;
        set_end_dragon_fight_save(old_dragon);
    }

    #[test]
    fn legacy_save_without_extras_restores_defaults() {
        let _guard = world_guard();
        let old_world = world().take_all();
        let old_extras = std::mem::take(&mut *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()));
        let old_dragon = end_dragon_fight_save();
        let uuid = [0x24; 16];
        set_end_dragon_fight_save(None);
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        set_saved_player_seen_credits(uuid, true);
        set_saved_player_enchantment_seed(uuid, Some(99));
        set_end_dragon_fight_save(Some(EndDragonFightSave {
            dragon_killed: true,
            previously_killed: false,
            dragon_uuid: None,
            exit_portal_origin: None,
            crystals_alive: 3,
        }));
        load_world_from(&payload).unwrap();
        assert!(!saved_player_seen_credits(&uuid));
        assert_eq!(saved_player_enchantment_seed(&uuid), None);
        assert_eq!(end_dragon_fight_save(), None);

        world().restore_all(old_world);
        *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()) = old_extras;
        set_end_dragon_fight_save(old_dragon);
    }
}


/// SURV-1B: the FLD2 footer carries per-dimension generated fluid owners —
/// Nether lava springs must still flow after a save/reload cycle, and a legacy
/// save without the footer must read as empty rather than corrupt.
#[cfg(test)]
mod dim_fluid_persistence_tests {
    use super::*;

    #[test]
    fn dim_fluid_footer_roundtrips_nether_and_end_owners() {
        let _guard = crate::test_support::global_world_test_guard();
        let snapshot: Vec<(DimId, i64, HashSet<BlockPos>)> = {
            let owners = dim_fluid_owners().lock().unwrap_or_else(|e| e.into_inner());
            owners
                .iter()
                .map(|(&dim, owner)| (dim, owner.next_order, owner.owned.clone()))
                .collect()
        };
        // Replace the map with a controlled fixture: a Nether owner with two
        // owned cells and an End owner with one.
        {
            let mut owners = dim_fluid_owners().lock().unwrap_or_else(|e| e.into_inner());
            owners.clear();
            let mut nether = GeneratedFluidOwner::new_dim(DimId::Nether);
            nether.next_order = 7;
            nether.owned.insert((100, 40, 100));
            nether.owned.insert((104, 40, 100));
            let mut end = GeneratedFluidOwner::new_dim(DimId::End);
            end.next_order = 3;
            end.owned.insert((-50, 60, -50));
            owners.insert(DimId::Nether, nether);
            owners.insert(DimId::End, end);
        }
        let mut payload = b"base".to_vec();
        append_dim_fluid_footer(&mut payload);
        let read = read_dim_fluid_footer(&payload);
        // Restore the original owners before asserting, so a failure leaves
        // no residue for the next fixture.
        {
            let mut owners = dim_fluid_owners().lock().unwrap_or_else(|e| e.into_inner());
            owners.clear();
            for (dim, order, owned) in snapshot {
                let mut owner = GeneratedFluidOwner::new_dim(dim);
                owner.next_order = order;
                owner.owned = owned;
                owners.insert(dim, owner);
            }
        }
        let (rest, entries) = read.expect("the footer must decode");
        assert_eq!(rest, b"base");
        assert_eq!(entries.len(), 2);
        let nether = entries
            .iter()
            .find(|(dim, _, _, _)| *dim == DimId::Nether)
            .expect("the Nether owner round-trips");
        assert_eq!(nether.1, 7);
        assert!(nether.3.contains(&(100, 40, 100)));
        assert!(nether.3.contains(&(104, 40, 100)));
        let end = entries
            .iter()
            .find(|(dim, _, _, _)| *dim == DimId::End)
            .expect("the End owner round-trips");
        assert_eq!(end.1, 3);
        assert!(end.3.contains(&(-50, 60, -50)));
    }

    #[test]
    fn legacy_save_without_dim_fluid_footer_reads_empty() {
        let legacy = b"legacy payload";
        let (rest, entries) =
            read_dim_fluid_footer(legacy).expect("a legacy payload is not an error");
        assert_eq!(rest, legacy);
        assert!(entries.is_empty());
    }

    #[test]
    fn overworld_only_owner_set_writes_no_footer() {
        let _guard = crate::test_support::global_world_test_guard();
        {
            dim_fluid_owners()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        let base = b"base".to_vec();
        let mut payload = base.clone();
        append_dim_fluid_footer(&mut payload);
        assert_eq!(
            payload, base,
            "an Overworld-only save emits no FLD2 bytes, preserving legacy layout"
        );
    }

    #[test]
    fn sync_directory_maps_empty_path_to_current_directory() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `world_save_dir()` returns an empty `PathBuf` for bare relative file
        // names such as `world.bin`; syncing it must target `.` rather than
        // failing with ENOENT on `""`.
        sync_directory(std::path::Path::new("")).expect("empty relative dir should sync `.`");
    }
}

#[cfg(test)]
mod a1_p0_world_config_tests {
    use super::*;

    fn custom_config() -> WorldConfigSave {
        WorldConfigSave {
            hardcore: true,
            difficulty_locked: true,
            allow_commands: false,
            difficulty: Some(0),
        }
    }

    fn store_config(config: &WorldConfigSave) {
        HARDCORE.store(config.hardcore, Ordering::Relaxed);
        DIFFICULTY_LOCKED.store(u8::from(config.difficulty_locked), Ordering::Relaxed);
        ALLOW_COMMANDS.store(config.allow_commands, Ordering::Relaxed);
        if let Some(difficulty) = config.difficulty {
            DIFFICULTY.store(difficulty, Ordering::Relaxed);
        }
    }

    #[test]
    fn a1_p0_world_config_footer_round_trips_flags() {
        let mut payload = b"save-body".to_vec();
        append_world_config_footer(&mut payload, &custom_config());
        append_world_seed_footer(&mut payload, 42);
        assert_eq!(
            read_world_config_footer(&payload).unwrap(),
            Some(custom_config())
        );
        // The seed strip hides WCF1 completely: the caller sees the frame a
        // pre-record save would have ended with.
        let (rest, seed) = read_world_seed_footer(&payload).unwrap();
        assert_eq!(seed, Some(42));
        assert_eq!(rest, b"save-body");
    }

    #[test]
    fn a1_p0_world_config_default_save_carries_the_schema2_record() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        store_config(&WORLD_CONFIG_SAVE_DEFAULT);
        DIFFICULTY.store(1, Ordering::Relaxed);
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        assert!(payload.ends_with(WORLD_SEED_MAGIC));
        // Vanilla's `level.dat` always writes `Difficulty`, so even a
        // default-looking world carries the record: eliding it would
        // re-resolve difficulty from the host's `difficulty=` on the next
        // boot and lose the world's own value when the world moves.
        assert_eq!(
            read_world_config_footer(&payload).unwrap(),
            Some(WorldConfigSave {
                difficulty: Some(1),
                ..WORLD_CONFIG_SAVE_DEFAULT
            })
        );
        // The seed strip hides the schema-2 WCF1 frame too: five body bytes,
        // its u64 size and the four magic bytes, then the 12-byte seed tail.
        let (rest, seed) = read_world_seed_footer(&payload).unwrap();
        assert!(seed.is_some());
        assert_eq!(rest.len() + 17 + 12, payload.len());
    }

    #[test]
    fn a1_p0_world_config_custom_state_round_trips_through_a_save() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        store_config(&custom_config());
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        assert_eq!(
            read_world_config_footer(&payload).unwrap(),
            Some(custom_config())
        );
        // A restart starts at the new-world defaults; only the record can bring
        // the world's own settings back.
        store_config(&WORLD_CONFIG_SAVE_DEFAULT);
        load_world_from(&payload).unwrap();
        assert_eq!(live_world_config(), custom_config());
    }

    /// A save written before the record existed carries no WCF1, which means the
    /// new-world defaults — never the previous process's leftover flags.
    #[test]
    fn a1_p0_world_config_missing_record_restores_defaults() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        // A pre-record save has nothing but the seed trailer: the reader
        // must report the record as absent rather than misparsing.
        let mut payload = b"save-body".to_vec();
        append_world_seed_footer(&mut payload, 7);
        assert_eq!(read_world_config_footer(&payload).unwrap(), None);
        // Applying the absent record resets the flags to the new-world
        // defaults but leaves difficulty to the boot-time resolution —
        // a legacy save never persisted one.
        store_config(&custom_config());
        DIFFICULTY.store(2, Ordering::Relaxed);
        apply_saved_world_config(None);
        assert!(!live_world_config().hardcore);
        assert!(!live_world_config().difficulty_locked);
        assert!(live_world_config().allow_commands);
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 2);
    }

    /// A schema-1 record (no difficulty byte) still reads: its flags apply
    /// and difficulty stays with the boot-time resolution.
    #[test]
    fn a1_p0_world_config_schema1_record_reads_without_difficulty() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        let mut payload = b"save-body".to_vec();
        let start = payload.len();
        payload.push(1); // schema 1
        payload.push(1); // hardcore
        payload.push(0); // difficulty locked
        payload.push(0); // allow commands
        let size = (payload.len() - start) as u64;
        save_numbers!(payload, size);
        payload.extend_from_slice(WORLD_CONFIG_MAGIC);
        append_world_seed_footer(&mut payload, 7);
        let record = read_world_config_footer(&payload).unwrap().expect("schema 1 record");
        assert_eq!(
            record,
            WorldConfigSave {
                hardcore: true,
                difficulty_locked: false,
                allow_commands: false,
                difficulty: None,
            }
        );
        DIFFICULTY.store(2, Ordering::Relaxed);
        apply_saved_world_config(Some(record));
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 2, "schema 1 carries no difficulty");
    }

    #[test]
    fn a1_p0_world_config_corrupt_footer_fails_closed() {
        // An honest non-WCF1 tail is simply "no record", never a misparse.
        let mut payload = b"save-body".to_vec();
        payload.extend_from_slice(b"XXXX");
        assert_eq!(read_world_config_footer(&payload).unwrap(), None);
        // A WCF1 trailer whose declared body cannot exist is an error.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&999u64.to_be_bytes());
        bad.extend_from_slice(WORLD_CONFIG_MAGIC);
        assert!(read_world_config_footer(&bad).is_err());
        // An unknown footer schema version is an error, not a silent skip.
        let mut bad = b"body".to_vec();
        bad.push(9);
        bad.extend_from_slice(&1u64.to_be_bytes());
        bad.extend_from_slice(WORLD_CONFIG_MAGIC);
        assert!(read_world_config_footer(&bad).is_err());
        // So is a flag byte vanilla never writes.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&[1, 2, 0, 1]);
        bad.extend_from_slice(&4u64.to_be_bytes());
        bad.extend_from_slice(WORLD_CONFIG_MAGIC);
        assert!(read_world_config_footer(&bad).is_err());
        // And so is a body with bytes past the three flags.
        let mut bad = b"body".to_vec();
        bad.extend_from_slice(&[1, 1, 1, 0, 1]);
        bad.extend_from_slice(&5u64.to_be_bytes());
        bad.extend_from_slice(WORLD_CONFIG_MAGIC);
        assert!(read_world_config_footer(&bad).is_err());
    }

    /// The record is what keeps a hosted vanilla hardcore world hardcore: the
    /// three settings the old codec wrote as constants now survive a save.
    #[test]
    fn a1_p0_world_config_hardcore_world_writes_the_record() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        let hardcore_world = WorldConfigSave {
            hardcore: true,
            difficulty_locked: true,
            allow_commands: false,
            difficulty: Some(3),
        };
        store_config(&WORLD_CONFIG_SAVE_DEFAULT);
        DIFFICULTY.store(1, Ordering::Relaxed);
        assert_eq!(
            save_world_config_record(),
            Some(WorldConfigSave {
                difficulty: Some(1),
                ..WORLD_CONFIG_SAVE_DEFAULT
            }),
            "every world emits the record: vanilla's level.dat always carries Difficulty"
        );
        store_config(&hardcore_world);
        let record = save_world_config_record().expect("a hardcore world writes a record");
        assert_eq!(record, hardcore_world);
        let mut payload = b"save-body".to_vec();
        append_world_config_footer(&mut payload, &record);
        append_world_seed_footer(&mut payload, 7);
        assert_eq!(
            read_world_config_footer(&payload).unwrap(),
            Some(hardcore_world)
        );
    }
}


#[cfg(all(test, megu_vanilla_data))]
mod w12_p0_container_persistence_tests {
    use super::*;

    #[test]
    fn cold_restart_round_trip_preserves_container_blocks_and_contents() {
        let _guard = crate::test_support::global_world_test_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");

        let chest_pos = (DimId::Overworld, 1234, 70, -1234);
        let barrel_pos = (DimId::Nether, 1235, 70, -1234);
        let furnace_pos = (DimId::Overworld, 1236, 70, -1234);

        let chest_st = reg.state_of("minecraft:chest", None);
        let barrel_st = reg.state_of("minecraft:barrel", None);
        let furnace_st = reg.state_of("minecraft:furnace", None);

        set_block_dim(chest_pos.0, chest_pos.1, chest_pos.2, chest_pos.3, chest_st);
        set_block_dim(barrel_pos.0, barrel_pos.1, barrel_pos.2, barrel_pos.3, barrel_st);
        set_block_dim(furnace_pos.0, furnace_pos.1, furnace_pos.2, furnace_pos.3, furnace_st);

        let log_item = name_to_item("oak_log").expect("oak_log item");
        let iron_item = name_to_item("iron_ingot").expect("iron_ingot item");

        {
            let mut ch = chests().lock().unwrap_or_else(|e| e.into_inner());
            ch.insert(
                ContainerKey::Block(chest_pos),
                HashMap::from([(0i16, (log_item, 3u8, Vec::new()))]),
            );
            ch.insert(
                ContainerKey::Block(barrel_pos),
                HashMap::from([(1i16, (iron_item, 5u8, Vec::new()))]),
            );
        }
        {
            let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            fs.insert(
                furnace_pos,
                Furnace {
                    input: (0, 0, Vec::new()),
                    fuel: (0, 0, Vec::new()),
                    output: (iron_item, 1, Vec::new()),
                    burn_left: 0,
                    lit_duration: 0,
                    cook_total: 0,
                    progress: 0,
                    dirty: false,
                    xp: 0.0,
                    recipe_cache: CachedLookup::default(),
                    fuel_cache: CachedLookup::default(),
                },
            );
        }

        let mut payload = Vec::new();
        save_world_into(&mut payload);

        // Simulate cold restart by clearing in-memory container stores and reloading.
        chests().lock().unwrap_or_else(|e| e.into_inner()).clear();
        furnaces().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(&payload).expect("cold-restart load_world_from");

        assert_eq!(
            block_at_dim(chest_pos.0, chest_pos.1, chest_pos.2, chest_pos.3),
            chest_st,
            "chest block state survives cold restart"
        );
        assert_eq!(
            container_kind(block_at_dim(chest_pos.0, chest_pos.1, chest_pos.2, chest_pos.3)),
            Some("Chest"),
            "restored chest block remains openable via try_open_storage"
        );
        assert_eq!(
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&ContainerKey::Block(chest_pos))
                .and_then(|slots| slots.get(&0))
                .map(|s| (s.0, s.1)),
            Some((log_item, 3)),
            "Overworld chest contents survive cold restart"
        );
        assert_eq!(
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&ContainerKey::Block(barrel_pos))
                .and_then(|slots| slots.get(&1))
                .map(|s| (s.0, s.1)),
            Some((iron_item, 5)),
            "Nether barrel contents survive cold restart via DIM2"
        );
        assert_eq!(
            furnaces()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&furnace_pos)
                .map(|f| (f.output.0, f.output.1)),
            Some((iron_item, 1)),
            "furnace output survives cold restart"
        );
    }

    #[test]
    fn legacy_svp1_and_svx1_decode_and_upgrade_to_svp2_svx2() {
        let mut body = Vec::new();
        // spawn_pitch = 12.5, 0 players, 0 mobs, 0 raids
        body.extend_from_slice(&12.5_f32.to_be_bytes());
        body.push(0);
        body.push(0);
        body.push(0);
        // Legacy SVX1 extension: all COMMAND_GAMERULE_DEFAULTS + 0 mob attributes (no raid roster).
        body.extend_from_slice(SAVE_ENTITY_RULES_MAGIC);
        megu_core::varint::write_varlong_i64(COMMAND_GAMERULE_DEFAULTS.len() as i64, &mut body);
        for &(name, _, default) in COMMAND_GAMERULE_DEFAULTS.iter() {
            megu_core::varint::write_varlong_i64(name.len() as i64, &mut body);
            body.extend_from_slice(name.as_bytes());
            body.extend_from_slice(&default.to_be_bytes());
        }
        body.push(0); // 0 mob attributes

        // Wrap in legacy SVP1 footer.
        let mut framed = Vec::new();
        framed.extend_from_slice(&body);
        framed.extend_from_slice(&(body.len() as u64).to_be_bytes());
        framed.extend_from_slice(SAVE_STATE_MAGIC);

        let (prefix, extracted) =
            split_save_footer(&framed, SAVE_STATE_MAGIC).expect("split SVP1 footer");
        assert!(prefix.is_empty());
        let state = SaveState::read(extracted.expect("SVP1 body")).expect("decode SVP1+SVX1");
        assert_eq!(state.spawn_pitch, 12.5);
        assert_eq!(
            state.gamerules.as_ref().map(Vec::len),
            Some(COMMAND_GAMERULE_DEFAULTS.len())
        );

        // Fresh save emits SVP2 + SVX2 rather than legacy SVP1/SVX1.
        let _guard = crate::test_support::global_world_test_guard();
        let mut modern = Vec::new();
        save_world_into(&mut modern);
        assert!(
            modern.windows(4).any(|w| w == SAVE_STATE_V2_MAGIC),
            "modern save must emit SVP2"
        );
        assert!(
            modern.windows(4).any(|w| w == SAVE_ENTITY_RULES_V2_MAGIC),
            "modern save must emit SVX2"
        );
    }

    #[test]
    fn legacy_met2_and_met3_decode_and_upgrade_to_met4() {
        let _guard = crate::test_support::global_world_test_guard();
        for (magic, has_comps, expected_time) in [
            (b"MET2", false, 4_200u64),
            (b"MET3", true, 8_400u64),
        ] {
            inv_store().lock().unwrap_or_else(|e| e.into_inner()).clear();
            let mut payload = Vec::new();
            payload.push(0); // 0 Overworld chunks
            payload.extend_from_slice(magic);
            payload.push(0); // 0 mobs
            payload.extend_from_slice(&expected_time.to_be_bytes());
            // 1 offline player inventory ("alex", slot 0 -> item 1, count 7)
            payload.push(1);
            payload.extend_from_slice(&4u16.to_be_bytes());
            payload.extend_from_slice(b"alex");
            payload.push(1);
            payload.extend_from_slice(&0i16.to_be_bytes());
            payload.push(1);
            payload.push(7);
            if has_comps {
                payload.push(0); // 0 components in MET3
            }

            load_world_from(&payload).expect("legacy MET2/MET3 load_world_from");
            assert_eq!(WORLD_TIME.load(Ordering::Relaxed), expected_time);
            assert_eq!(
                inv_store()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get("alex")
                    .and_then(|inv| inv.get(&0))
                    .map(|s| (s.0, s.1)),
                Some((1, 7)),
                "{:?} inventory must survive migration",
                std::str::from_utf8(magic)
            );
        }

        // Re-saving upgrades to MET4.
        let mut modern = Vec::new();
        save_world_into(&mut modern);
        assert!(
            modern.windows(4).any(|w| w == b"MET4"),
            "upgraded save must emit MET4"
        );
    }

    #[test]
    fn legacy_fal1_migrates_cell_to_falling_entity_and_resaves_as_fal2() {
        let _guard = crate::test_support::global_world_test_guard();
        let (fx, fy, fz): (i32, i32, i32) = (1_441, 72, -1_441);
        let sand_state = 42u32;
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();

        // Payload with 1 Overworld chunk edit placing `sand_state` at (fx, fy, fz)
        // and no MET* section so decode_legacy_meta leaves the cursor at FAL1.
        let mut payload = Vec::new();
        payload.push(1); // 1 Overworld chunk
        payload.extend_from_slice(&(fx >> 4).to_be_bytes());
        payload.extend_from_slice(&(fz >> 4).to_be_bytes());
        payload.push(1); // 1 block edit in chunk
        payload.extend_from_slice(&local_idx(fx, fy, fz).to_be_bytes());
        megu_core::varint::write_varlong_i64(i64::from(sand_state), &mut payload);
        payload.extend_from_slice(b"FAL1");
        payload.push(1); // 1 falling cell
        payload.extend_from_slice(&fx.to_be_bytes());
        payload.extend_from_slice(&fy.to_be_bytes());
        payload.extend_from_slice(&fz.to_be_bytes());

        load_world_from(&payload).expect("legacy FAL1 load_world_from");
        assert_eq!(
            block_at(fx, fy, fz),
            0,
            "FAL1 migration clears the source block cell to air"
        );
        {
            let queue = falling().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(queue.len(), 1);
            assert_eq!(queue[0].state, sand_state);
            assert_eq!((queue[0].x, queue[0].y, queue[0].z), (f64::from(fx) + 0.5, f64::from(fy), f64::from(fz) + 0.5));
        }

        let mut modern = Vec::new();
        save_world_into(&mut modern);
        assert!(
            modern.windows(4).any(|w| w == b"FAL2"),
            "upgraded save must emit FAL2"
        );
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
