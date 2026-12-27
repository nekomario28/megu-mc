// Persistent world metadata, player save state, and shared serialization helpers
// used by the Vanilla 1.21.1 Anvil codec (`src/anvil_io.rs`) and live runtime.

/// A saved player position with its look direction *and* the dimension they logged out in.
type DimPosRot = (DimId, f64, f64, f64, f32, f32);

static WORLD_SEED: AtomicU64 = AtomicU64::new(0);

/// `level.dat` `hardcore`: vanilla fixes a hardcore world's difficulty at hard,
/// refuses changes to it, and marks the world hardcore wherever it is listed.
static HARDCORE: AtomicBool = AtomicBool::new(false);

/// `level.dat` `allowCommands`: whether the world was created with cheats on.
static ALLOW_COMMANDS: AtomicBool = AtomicBool::new(true);

static INV_STORE: OnceLock<Mutex<HashMap<String, HashMap<i16, Stack>>>> = OnceLock::new();
fn inv_store() -> &'static Mutex<HashMap<String, HashMap<i16, Stack>>> {
    INV_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

// name -> (dim, x, y, z, yaw, pitch): vanilla respawns a player where they left
static POS_STORE: Registry<String, DimPosRot> = OnceLock::new();

/// The position record a client leaves behind: its live dimension plus coordinates/look.
fn client_dim_pos(c: &Client) -> DimPosRot {
    let dim = c.dim.lock().unwrap_or_else(|e| e.into_inner());
    let p = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    (*dim, p.0, p.1, p.2, p.3, p.4)
}

fn pos_store() -> &'static LockedMap<String, DimPosRot> {
    POS_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Respawn block role for bed or respawn anchor records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnBlockRole {
    Bed,
    Anchor,
}

/// What a saved respawn point points at, and how much of vanilla's record it
/// remembers.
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
    /// or anchor block itself, never the stand position the live point tracks.
    fn block_pos(&self) -> BlockPos {
        match self.kind {
            SpawnTargetKind::Block { pos, .. } => pos,
            SpawnTargetKind::Bed | SpawnTargetKind::Anchor => (
                self.position.0.floor() as i32,
                (self.position.1.floor() as i32).saturating_sub(1),
                self.position.2.floor() as i32,
            ),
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

/// Player fields whose live owners are outside the save module.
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

/// Durable End-dragon fight state.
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

fn saved_players() -> &'static LockedMap<[u8; 16], PlayerSave> {
    static PLAYERS: Registry<[u8; 16], PlayerSave> = OnceLock::new();
    PLAYERS.get_or_init(Mutex::default)
}

fn saved_value<T: Copy>(value: &Mutex<T>) -> T {
    *value.lock().unwrap_or_else(|e| e.into_inner())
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
}

fn saved_raids() -> &'static Mutex<Vec<(DimId, Raid)>> {
    static RAIDS: OnceLock<Mutex<Vec<(DimId, Raid)>>> = OnceLock::new();
    RAIDS.get_or_init(Mutex::default)
}

fn gamerule_value(name: &str, rules: &HashMap<&'static str, i32>) -> i32 {
    let value = gamerule_atomic_value(name).unwrap_or(rules[name]);
    if COMMAND_GAMERULE_DEFAULTS
        .iter()
        .any(|&(n, is_bool, _)| n == name && is_bool)
    {
        i32::from(value != 0)
    } else {
        value
    }
}

/// A dimension's canonical `"namespace:path"`.
fn dim_key(dim: DimId) -> String {
    dim.dimension_id().to_string()
}

#[cfg(feature = "mod-suite")]
fn sign_side_is_default(side: &SignSideMeta) -> bool {
    side.color == "black" && !side.has_glowing_text
}

#[cfg(feature = "mod-suite")]
fn sign_meta_is_default(meta: &SignBlockMeta) -> bool {
    sign_side_is_default(&meta.front)
        && sign_side_is_default(&meta.back)
        && !meta.is_waxed
}

#[cfg(feature = "mod-suite")]
fn write_comps(f: &mut Vec<u8>, c: &Comps) {
    megu_core::varint::write_varlong_i64(c.len() as i64, f);
    for (ty, d) in c {
        megu_core::varint::write_varlong_i64(*ty, f);
        f.extend_from_slice(&(d.len() as u16).to_be_bytes());
        f.extend_from_slice(d);
    }
}

#[cfg(feature = "mod-suite")]
fn read_comps(b: &[u8], p: &mut usize) -> Comps {
    let n = rv_varint(b, p);
    let mut c = Vec::new();
    for _ in 0..n {
        if *p >= b.len() {
            break;
        }
        let ty = rv_varint(b, p);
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

#[cfg(feature = "mod-suite")]
fn rv_varint(b: &[u8], p: &mut usize) -> i64 {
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

/// Clone a furnace's persisted fields with fresh derived caches.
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
        xp: fr.xp,
        recipe_cache: CachedLookup::default(),
        fuel_cache: CachedLookup::default(),
    }
}


