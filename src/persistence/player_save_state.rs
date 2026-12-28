// Persistent world metadata, player save state, and shared serialization helpers
// used by the Vanilla 1.21.1 Anvil codec (`src/anvil_io.rs`) and live runtime.
use super::*;
/// A saved player position with its look direction *and* the dimension they logged out in.
pub(crate) type DimPosRot = (DimId, f64, f64, f64, f32, f32);

pub(crate) static WORLD_SEED: AtomicU64 = AtomicU64::new(0);

/// `level.dat` `hardcore`: vanilla fixes a hardcore world's difficulty at hard,
/// refuses changes to it, and marks the world hardcore wherever it is listed.
pub(crate) static HARDCORE: AtomicBool = AtomicBool::new(false);

/// `level.dat` `allowCommands`: whether the world was created with cheats on.
pub(crate) static ALLOW_COMMANDS: AtomicBool = AtomicBool::new(true);

pub(crate) fn inv_store() -> &'static Mutex<HashMap<String, SlotMap>> {
    &server_stores_root().inv_store
}

// name -> (dim, x, y, z, yaw, pitch): vanilla respawns a player where they left
static POS_STORE: Registry<String, DimPosRot> = OnceLock::new();

/// The position record a client leaves behind: its live dimension plus coordinates/look.
pub(crate) fn client_dim_pos(c: &Client) -> DimPosRot {
    let t = *c.transform.lock_unpoison();
    (t.dim, t.pos.0, t.pos.1, t.pos.2, t.pos.3, t.pos.4)
}

pub(crate) fn pos_store() -> &'static LockedMap<String, DimPosRot> {
    POS_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Respawn block role for bed or respawn anchor records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnBlockRole {
    Bed,
    Anchor,
}

/// What a saved respawn point points at, and how much of vanilla's record it
/// remembers.
#[derive(Clone, Copy, Debug)]
pub(crate) enum SpawnTargetKind {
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
    pub(crate) fn role(self) -> Option<SpawnBlockRole> {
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
pub(crate) struct SpawnTarget {
    pub(crate) kind: SpawnTargetKind,
    pub(crate) dim: DimId,
    pub(crate) position: (f64, f64, f64),
    pub(crate) angle: f32,
    pub(crate) forced: bool,
}

impl SpawnTarget {
    /// A vanilla `Spawn*` record: the block position it stores, and the stand
    /// position the live server teleports to.
    pub(crate) fn from_block(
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
    pub(crate) fn block_pos(&self) -> BlockPos {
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
pub(crate) struct PlayerSave {
    pub(crate) position: DimPosRot,
    pub(crate) inventory: SlotMap,
    pub(crate) ender_chest: SlotMap,
    pub(crate) held: i16,
    pub(crate) health: f32,
    pub(crate) absorption: f32,
    pub(crate) food: i32,
    pub(crate) saturation: f32,
    pub(crate) exhaustion: f64,
    pub(crate) xp_level: i32,
    pub(crate) xp_progress: f32,
    pub(crate) xp_total: i64,
    pub(crate) gamemode: u8,
    pub(crate) effects: Vec<(i32, i32, i32)>,
    pub(crate) respawn: Option<SpawnTarget>,
}

/// Player fields whose live owners are outside the save module.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlayerExtraSave {
    seen_credits: bool,
    enchantment_seed: Option<i32>,
}

const MAX_SAVED_PLAYER_EXTRAS: usize = 1024;

pub(crate) fn player_extra_saves() -> &'static LockedMap<[u8; 16], PlayerExtraSave> {
    static EXTRAS: Registry<[u8; 16], PlayerExtraSave> = OnceLock::new();
    EXTRAS.get_or_init(Mutex::default)
}

fn mutate_player_extra_save(uuid: [u8; 16], mutate: impl FnOnce(&mut PlayerExtraSave)) {
    let mut extras = player_extra_saves().lock_unpoison();
    if !extras.contains_key(&uuid) && extras.len() >= MAX_SAVED_PLAYER_EXTRAS {
        if let Some(stale) = extras.keys().min().copied() {
            extras.remove(&stale);
        }
    }
    mutate(extras.entry(uuid).or_default());
}

pub(crate) fn saved_player_seen_credits(uuid: &[u8; 16]) -> bool {
    player_extra_saves()
        .lock_unpoison()
        .get(uuid)
        .is_some_and(|extra| extra.seen_credits)
}

pub(crate) fn set_saved_player_seen_credits(uuid: [u8; 16], seen: bool) {
    mutate_player_extra_save(uuid, |extra| extra.seen_credits = seen);
}

pub(crate) fn saved_player_enchantment_seed(uuid: &[u8; 16]) -> Option<i32> {
    player_extra_saves()
        .lock_unpoison()
        .get(uuid)
        .and_then(|extra| extra.enchantment_seed)
}

pub(crate) fn set_saved_player_enchantment_seed(uuid: [u8; 16], seed: Option<i32>) {
    mutate_player_extra_save(uuid, |extra| extra.enchantment_seed = seed);
}

/// Durable End-dragon fight state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EndDragonFightSave {
    pub(crate) dragon_killed: bool,
    pub(crate) previously_killed: bool,
    pub(crate) dragon_uuid: Option<[u8; 16]>,
    pub(crate) exit_portal_origin: Option<BlockPos>,
    pub(crate) crystals_alive: u8,
}

pub(crate) fn end_dragon_fight_slot() -> &'static Mutex<Option<EndDragonFightSave>> {
    &server_stores_root().end_dragon_fight_slot
}

pub(crate) fn end_dragon_fight_save() -> Option<EndDragonFightSave> {
    end_dragon_fight_slot()
        .lock_unpoison()
        .clone()
}

pub(crate) fn set_end_dragon_fight_save(save: Option<EndDragonFightSave>) {
    *end_dragon_fight_slot()
        .lock_unpoison() = save;
}

pub(crate) fn saved_players() -> &'static LockedMap<[u8; 16], PlayerSave> {
    static PLAYERS: Registry<[u8; 16], PlayerSave> = OnceLock::new();
    PLAYERS.get_or_init(Mutex::default)
}

fn saved_slots(slots: &SlotMap, range: std::ops::Range<i16>) -> SlotMap {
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
    pub(crate) fn capture(client: &Client, position: DimPosRot, inventory: &SlotMap) -> Self {
        let (xp_total, (xp_level, xp_progress)) = {
            let total = client.xp_guard();
            let sessions = player_mechanism_sessions();
            (
                *total,
                sessions.get(&client.eid).map_or((0, 0.0), |s| s.xp_bar),
            )
        };
        let respawn = {
            let respawn = *client.respawn.lock_unpoison();
            respawn.pt.map(|(x, y, z, angle)| {
                let live = SpawnTarget {
                    kind: SpawnTargetKind::Legacy,
                    dim: respawn.dim,
                    position: (x, y, z),
                    angle,
                    forced: false,
                };
                saved_players()
                    .lock_unpoison()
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
        let ender_chest = entity_containers()
            .lock_unpoison()
            .get(&EntityContainerKey::EnderChest(client.uuid))
            .map(|slots| saved_slots(slots, 0..27))
            .unwrap_or_default();
        let effects = client
            .effs
            .lock_unpoison()
            .iter()
            .map(|effect| (effect.id, effect.amp, effect.left))
            .collect();
        let vitals = *client.vitals.lock_unpoison();
        Self {
            position,
            // Window 0 slots 5–8 are armor, 9–44 inventory, and 45 offhand.
            inventory: saved_slots(inventory, 5..46),
            ender_chest,
            held: client.held.get(),
            health: vitals.hp,
            absorption: vitals.absorb,
            food: vitals.hunger.food,
            saturation: vitals.hunger.sat,
            exhaustion: vitals.hunger.walk_acc,
            xp_level,
            xp_progress,
            xp_total,
            gamemode: client.gm.get(),
            effects,
            respawn,
        }
    }
}

pub(crate) fn saved_raids() -> &'static Mutex<Vec<(DimId, Raid)>> {
    &raid_stores().saved_raids
}

pub(crate) fn gamerule_value(name: &str, rules: &HashMap<&'static str, i32>) -> i32 {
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
pub(crate) fn dim_key(dim: DimId) -> String {
    dim.dimension_id().to_string()
}

fn sign_side_is_default(side: &SignSideMeta) -> bool {
    side.color == "black" && !side.has_glowing_text
}

pub(crate) fn sign_meta_is_default(meta: &SignBlockMeta) -> bool {
    sign_side_is_default(&meta.front)
        && sign_side_is_default(&meta.back)
        && !meta.is_waxed
}

#[cfg(feature = "mod-suite")]
pub(crate) fn write_comps(f: &mut Vec<u8>, c: &Comps) {
    megu_core::varint::write_varlong_i64(c.len() as i64, f);
    for (ty, d) in c {
        megu_core::varint::write_varlong_i64(*ty, f);
        f.extend_from_slice(&(d.len() as u16).to_be_bytes());
        f.extend_from_slice(d);
    }
}

#[cfg(feature = "mod-suite")]
pub(crate) fn read_comps(b: &[u8], p: &mut usize) -> Comps {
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


