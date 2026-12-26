use megu_core::ext_gate::ExtGate;
use megu_core::projectile::{
    step_projectile_kinematics, sweep_projectile_segment, Bounds as ProjectileBounds,
    Contact as ProjectileContact, FlightContacts, Impact as ProjectileImpact, ProjectileKind,
};

struct Eff {
    id: i32,
    amp: i32,
    left: i32,
} // left: server ticks (TICK_MS)

// ---------- arrows ----------
// `Clone` is what lets `arrow_tick` integrate a tick on a snapshot of the
// store and apply it back under one short guard.
#[derive(Clone)]
struct Arrow {
    eid: i32,
    owner: i32,
    x: f64,
    y: f64,
    z: f64,
    dx: f64,
    dy: f64,
    dz: f64,
    ttl: i32,
    dmg: f32,
    fire: i32,
    punch: i32,
    kind: u8,
    loy: i64,
    ret_item: i64,
    ret_comps: Comps,
    pierce: i32,
    last_hit: i32,
    stuck: bool,
    // `AbstractArrow.baseDamage`: the pre-enchant damage scaled by `speed`
    // at impact. 0 means legacy save/test rows that only carry the baked
    // `dmg` value (tridents compute their own damage).
    dmg_base: f32,
    // `AbstractArrow.critArrow`: crit flag set at launch (bow full draw,
    // crossbow). Adds `nextInt(dmg / 2 + 2)` on a successful hit.
    crit: bool,
    // `AbstractArrow.shakeTime`: 7 on block impact; each stuck tick
    // decrements it and discards at <= 0 (client shake counter).
    shake: i32,
    // `AbstractArrow.Pickup`: 0 DISALLOWED, 1 ALLOWED, 2 CREATIVE_ONLY.
    pickup: u8,
}
static ARROWS: OnceLock<Mutex<Vec<Arrow>>> = OnceLock::new();
fn arrows() -> &'static Mutex<Vec<Arrow>> {
    ARROWS.get_or_init(|| Mutex::new(Vec::new()))
}
// left: server ticks of fuse remaining. Vanilla holds the fuse in game ticks
// (80 for ordinary TNT), so a loaded world cannot shift it under tick lag.
#[derive(Clone, Copy)]
struct Primed {
    eid: i32,
    x: f64,
    y: f64,
    z: f64,
    left: i32,
}
static PRIMED: OnceLock<Mutex<Vec<Primed>>> = OnceLock::new();
fn primed() -> &'static Mutex<Vec<Primed>> {
    PRIMED.get_or_init(|| Mutex::new(Vec::new()))
}

pub struct Bobber {
    eid: i32,
    owner: i32,
    x: f64,
    y: f64,
    z: f64,
    dx: f64,
    dy: f64,
    dz: f64,
    age: i32,
    bit: bool,
    /// Remaining ticks the bite dip is shown — vanilla's submerge animation.
    dip: i32,
    /// Vanilla `FishingHook.openWater` (`cnl.n`): cached by the bobbing tick
    /// while a bite is pending; vanilla resets it to `true` outside that
    /// window, so a fresh cast starts `true`.
    pub(crate) open_water: bool,
    /// Vanilla `FishingHook.outOfWaterTime` (`cnl.e`): consecutive ticks the
    /// bobber cell was not water, capped at `MAX_OUT_OF_WATER_TIME`.
    pub(crate) out_of_water_time: u8,
}
static BOBBERS: OnceLock<Mutex<Vec<Bobber>>> = OnceLock::new();
fn bobbers() -> &'static Mutex<Vec<Bobber>> {
    BOBBERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Vanilla `FishingHook`'s `outOfWaterTime` ceiling (`cnl.l()` literals 10):
/// a bobber dry for this many ticks can no longer prove open water.
pub(crate) const MAX_OUT_OF_WATER_TIME: u8 = 10;

/// `FishingHook.OpenWaterType` (`cnl$b`): the per-block class the 5x5 layer
/// scan reduces to — `ABOVE_WATER`, `INSIDE_WATER` or `INVALID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenWaterType {
    AboveWater,
    InsideWater,
    Invalid,
}

/// `FishingHook.calculateOpenWater` (`cnl.b(jd)`): scans the four 5x5 layers
/// at `dy = -1..=2` around the bobber's block position. Each layer goes
/// through `cnl.a(jd,jd)` — 125 `cnl.c(jd)` cell classes reduced pairwise, so
/// a layer only keeps its class when all 25 cells agree and any mix collapses
/// to `Invalid`. The state machine starts at `Invalid`: an `AboveWater` layer
/// fails while the state is still `Invalid` (the bobber cannot sit in air
/// below the waterline), an `InsideWater` layer fails after `AboveWater`, and
/// any `Invalid` layer fails outright. Surviving all four layers means the
/// bobber floats in open water — vanilla's `b(jd)` returns `true` there.
pub fn calculate_open_water_with(
    pos: (i32, i32, i32),
    mut get_block_type: impl FnMut(i32, i32, i32) -> OpenWaterType,
) -> bool {
    let (x, y, z) = pos;
    let mut state = OpenWaterType::Invalid;
    for dy in -1..=2 {
        let mut layer: Option<OpenWaterType> = None;
        for dx in -2..=2 {
            for dz in -2..=2 {
                let cell = get_block_type(x + dx, y + dy, z + dz);
                layer = Some(match layer {
                    None => cell,
                    Some(prev) if prev == cell => prev,
                    Some(_) => OpenWaterType::Invalid,
                });
            }
        }
        match layer.unwrap_or(OpenWaterType::Invalid) {
            OpenWaterType::AboveWater => {
                if state == OpenWaterType::Invalid {
                    return false;
                }
                state = OpenWaterType::AboveWater;
            }
            OpenWaterType::InsideWater => {
                if state == OpenWaterType::AboveWater {
                    return false;
                }
                state = OpenWaterType::InsideWater;
            }
            OpenWaterType::Invalid => return false,
        }
    }
    true
}

/// `FishingHook.tick`'s water bookkeeping (`cnl.l()`): a wet bobber cell burns
/// `outOfWaterTime` down and a dry one climbs it to the cap (vanilla steps by
/// the weather-driven 0..=2 tick speedup; the port's rain/sky proxy already
/// folds that into the bite countdown, so the counter steps by one). While a
/// bite is pending — vanilla `nibble > 0 || timeUntilLured > 0`, which the
/// port's bite window stands in for — the cached `openWater` only survives
/// while the bobber stayed wet (`outOfWaterTime < 10`) and the 5x5x4 scan
/// still passes; outside the bite window vanilla resets `openWater` to `true`
/// every tick. `calculate_open_water` runs only when the cached flag and the
/// water timer still allow it, matching vanilla's `&&` short-circuit.
pub fn tick_bobber_open_water(
    b: &mut Bobber,
    in_water: bool,
    nibble_or_lured: bool,
    calculate_open_water: impl FnOnce() -> bool,
) {
    // Vanilla checks `openWater` against the previous tick's
    // `outOfWaterTime` and only then moves the counter.
    b.open_water = if nibble_or_lured {
        b.open_water
            && b.out_of_water_time < MAX_OUT_OF_WATER_TIME
            && calculate_open_water()
    } else {
        true
    };
    if in_water {
        b.out_of_water_time = b.out_of_water_time.saturating_sub(1);
    } else {
        b.out_of_water_time = (b.out_of_water_time + 1).min(MAX_OUT_OF_WATER_TIME);
    }
}
struct Pearl {
    eid: i32,
    owner: i32,
    x: f64,
    y: f64,
    z: f64,
    dx: f64,
    dy: f64,
    dz: f64,
    ttl: i32,
}
static PEARLS: OnceLock<Mutex<Vec<Pearl>>> = OnceLock::new();
fn pearls() -> &'static Mutex<Vec<Pearl>> {
    PEARLS.get_or_init(|| Mutex::new(Vec::new()))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThrownKind {
    Snowball,
    Egg,
    ExperienceBottle,
}
struct Snowball {
    eid: i32,
    owner: i32,
    x: f64,
    y: f64,
    z: f64,
    dx: f64,
    dy: f64,
    dz: f64,
    ttl: i32,
    kind: ThrownKind,
}
/// A firework rocket in flight (`charged_projectiles` and `firework_rocket`
/// item uses). `explosions` is the count of `firework_explosion` stars, which
/// vanilla turns into `5 + 2 * n` blast damage on detonation.
pub(crate) struct Firework {
    pub(crate) eid: i32,
    pub(crate) owner: i32,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
    pub(crate) dx: f64,
    pub(crate) dy: f64,
    pub(crate) dz: f64,
    pub(crate) ttl: i32,
    pub(crate) explosions: i64,
}
static FIREWORKS: OnceLock<Mutex<Vec<Firework>>> = OnceLock::new();
pub(crate) fn fireworks() -> &'static Mutex<Vec<Firework>> {
    FIREWORKS.get_or_init(|| Mutex::new(Vec::new()))
}
static SNOWBALLS: OnceLock<Mutex<Vec<Snowball>>> = OnceLock::new();
fn snowballs() -> &'static Mutex<Vec<Snowball>> {
    SNOWBALLS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Poison-tolerant guards: a panic while a store is held must never take the
/// tick down. These are the file's only lock spellings.
fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn rd<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}
fn wr<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

// ---------- xp orbs ----------
// age: server ticks since spawn. Vanilla counts entity age in game ticks, so a
// despawn window cannot shift when a loaded world is ticked under lag.
struct Xp {
    eid: i32,
    x: f64,
    y: f64,
    z: f64,
    val: i16,
    age: i32,
}
/// The `SimXp` view lets the `megu_core::zero_change_sim` merge kernel run
/// the live orb pool — same cell table, chain order and merge contract as
/// the hand-rolled scan it replaced.
impl megu_core::zero_change_sim::SimXp for Xp {
    fn eid(&self) -> i32 {
        self.eid
    }
    fn pos(&self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
    fn age(&self) -> i32 {
        self.age
    }
    fn value(&self) -> i16 {
        self.val
    }
    fn set_value(&mut self, val: i16) {
        self.val = val;
    }
}
static XPS: OnceLock<Mutex<Vec<Xp>>> = OnceLock::new();
fn xps() -> &'static Mutex<Vec<Xp>> {
    XPS.get_or_init(|| Mutex::new(Vec::new()))
}

// ---------- entity dimension side table ----------
// `Arrow`, `Primed`, `Bobber`, `Pearl`, `Snowball`, `Firework` and `Xp` are
// built with struct literals in files this lane does not own, so the dimension
// cannot join the struct: it lives here, keyed by entity id. `entity_dim_of`
// answers `DimId::Overworld` for an eid nobody registered — the dimension those
// callers always assumed. `clear_entity_dim` retires the entry when the entity
// despawns so the map cannot grow one row per entity ever spawned.
static ENTITY_DIMS: OnceLock<RwLock<HashMap<i32, DimId>>> = OnceLock::new();
fn entity_dims() -> &'static RwLock<HashMap<i32, DimId>> {
    ENTITY_DIMS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// The dimension `eid` was registered under, `DimId::Overworld` when none was.
pub(crate) fn entity_dim_of(eid: i32) -> DimId {
    rd(entity_dims())
        .get(&eid)
        .copied()
        .unwrap_or(DimId::Overworld)
}

/// Record the dimension an entity lives in. `DimId::Overworld` removes the
/// entry instead — it is already the default answer.
pub(crate) fn set_entity_dim(eid: i32, dim: DimId) {
    let mut dims = wr(entity_dims());
    if dim == DimId::Overworld {
        dims.remove(&eid);
    } else {
        dims.insert(eid, dim);
    }
}

/// Forget an entity's dimension on despawn: eids are never reused, but the
/// entry would otherwise sit in the table until process end.
pub(crate) fn clear_entity_dim(eid: i32) {
    wr(entity_dims())
        .remove(&eid);
}

// ---------- xp orbs: the vanilla model over the row store ----------
// `Xp` is built with struct literals in lanes this one does not own, so the
// `ExperienceOrb` state the model carries beyond the row — Value, Count,
// Health, the entity clock, the followed player and the death-drop owner —
// lives in `XP_ORB_MODEL`, keyed by entity id. `Xp.val` stays the orb's points
// (`Value * Count`): the touch lane, the save record and the wire reader all
// treat it as the award total. The add-entity packet reads the unit Value from
// the model instead, because a merged orb reports its own value once per unit
// and not the total.
static XP_ORB_MODEL: OnceLock<Mutex<HashMap<i32, xp_orbs::XpOrb>>> = OnceLock::new();
fn xp_orb_model() -> &'static Mutex<HashMap<i32, xp_orbs::XpOrb>> {
    XP_ORB_MODEL.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn xp_orb_model_for_tests() -> &'static Mutex<HashMap<i32, xp_orbs::XpOrb>> {
    xp_orb_model()
}

/// The largest point total one row can carry: `Xp.val` is an `i16`.
const XP_ROW_MAX_POINTS: i32 = i16::MAX as i32;

/// The model entity a row projects. A row another lane pushed has no model
/// entry yet and is one unit of its own value, which is exactly what the
/// `ExperienceOrb(Level, x, y, z, value)` constructor makes.
fn xp_orb_of(row: &Xp, model: &HashMap<i32, xp_orbs::XpOrb>) -> xp_orbs::XpOrb {
    let mut orb = model.get(&row.eid).copied().unwrap_or_else(|| {
        xp_orbs::XpOrb::new(row.eid, [row.x, row.y, row.z], i32::from(row.val))
    });
    // The movement lane owns the position and the save owns the age; the model
    // owns everything the row cannot carry.
    orb.x = row.x;
    orb.y = row.y;
    orb.z = row.z;
    orb.age = row.age;
    orb
}

/// Project one model orb back onto the row store and the model table. A count
/// that outgrew the row's `i16` points keeps as many units as fit and the
/// remainder continues as fresh entities at the same position, so a merge never
/// loses experience where clamping the total would.
fn xp_project_orb(
    orb: &xp_orbs::XpOrb,
    dim: DimId,
    rows: &mut Vec<Xp>,
    index: &HashMap<i32, usize>,
    model: &mut HashMap<i32, xp_orbs::XpOrb>,
) {
    let value = orb.value.max(1);
    let fit = (XP_ROW_MAX_POINTS / value).max(1);
    let mut part = *orb;
    let mut left = orb.count.max(1);
    while left > 0 {
        let take = left.min(fit);
        left -= take;
        part.count = take;
        // Points, because that is what every reader of the row has always read
        // `val` as; `value * take <= XP_ROW_MAX_POINTS` holds by `fit`.
        let points = value * take;
        match index.get(&part.id) {
            Some(&at) => {
                let row = &mut rows[at];
                row.x = part.x;
                row.y = part.y;
                row.z = part.z;
                row.val = points as i16;
                row.age = part.age;
            }
            None => {
                rows.push(Xp {
                    eid: part.id,
                    x: part.x,
                    y: part.y,
                    z: part.z,
                    val: points as i16,
                    age: part.age,
                });
                set_entity_dim(part.id, dim);
            }
        }
        model.insert(part.id, part);
        if left > 0 {
            part.id = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The model fields the 34-byte save row cannot carry: `(eid, value, count,
/// health)`. Only an orb that is more than one unit — or that took damage —
/// needs a record, so a world with no merges writes the same bytes it always
/// did.
type XpOrbModelRecord = (i32, i32, i32, i32);

/// The `XPO1` footer's records for the model table, in eid order. Only an orb
/// the row store still holds is written: a merged-away entity's entry can
/// outlive it until the next tick rebuilds the table.
fn xp_orb_model_records(rows: &[Xp]) -> Vec<XpOrbModelRecord> {
    let model = lk(xp_orb_model());
    let mut out: Vec<XpOrbModelRecord> = model
        .values()
        .filter(|orb| orb.count != 1 || orb.health != xp_orbs::SPAWN_HEALTH)
        .filter(|orb| rows.iter().any(|row| row.eid == orb.id))
        .map(|orb| (orb.id, orb.value, orb.count, orb.health))
        .collect();
    out.sort_unstable();
    out
}

/// Install the `XPO1` footer's records through `readAdditionalSaveData`'s own
/// conversion, with the position and age the row record already carried. A save
/// without the footer leaves every orb one unit of its value.
fn xp_orb_model_restore(records: &[XpOrbModelRecord], rows: &[Xp]) {
    if records.is_empty() {
        return;
    }
    let mut model = lk(xp_orb_model());
    for &(eid, value, count, health) in records {
        let Some(row) = rows.iter().find(|row| row.eid == eid) else {
            continue;
        };
        model.insert(
            eid,
            xp_orbs::XpOrb::from_saved(eid, [row.x, row.y, row.z], value, count, row.age, health),
        );
    }
}

/// The two services `ExperienceOrb.award` asks of the level.
struct XpAwardWorld;

impl xp_orbs::OrbWorld for XpAwardWorld {
    fn next_entity_id(&mut self) -> i32 {
        NEXT_EID.fetch_add(1, Ordering::SeqCst)
    }

    fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            0
        } else {
            (world_rng::next_u64() % bound as u64) as i32
        }
    }
}

/// `ExperienceOrb.award` over the row store: split `amount` at the vanilla
/// ladder and let the model join each unit into a same-value orb of the id group
/// it draws. `owner` is the death the drop fell out of, carried for attribution;
/// no merge or pickup rule consults it. Returns the first entity created, or `0`
/// when every unit joined an existing orb.
///
/// Only an orb whose hitbox can meet the award's one-block query box can join,
/// so the candidate pool holds those and keeps row order: the first match is the
/// orb a whole-dimension pool would have taken. Finding them is one linear pass
/// over the store — the pin resolves the same query through a section index, and
/// the store is capped at `XP_CAP` — and an empty store skips it entirely.
/// Vanilla `ServerLevel.addFreshEntity` -> `ChunkMap.addEntity` ->
/// `ServerEntity.addPairing`: immediately announce newly spawned XP orbs with
/// `ClientboundAddExperienceOrbPacket` (`0x02`) to players in the same
/// dimension whose loaded chunks and tracking range cover the orb, and record
/// the eid in `client.seen` so the next `sync_entity_interest` sweep does not
/// duplicate the spawn packet. Without this, an orb spawned within
/// `PICKUP_RADIUS` (e.g. mining ore directly in front of the player) can be
/// collected by `drop_tick` before the next interest sweep ever announces it.
fn broadcast_xp_orb_spawns_to_dim(dim: DimId, orbs: &[(i32, f64, f64, f64, i16)]) {
    let clients = client_snapshot();
    if clients.is_empty() {
        return;
    }
    for client in clients {
        let (cdim, px, _, pz, _, _) = client_dim_pos(&client);
        if cdim != dim {
            continue;
        }
        let view = *client.view.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_send: Vec<(i32, f64, f64, f64, i16)> = Vec::new();
        {
            let chunks = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
            if chunks.is_empty() {
                continue;
            }
            for &orb in orbs {
                let chunk = (spatial_chunk_coord(orb.1), spatial_chunk_coord(orb.3));
                if chunks.contains(&chunk)
                    && entity_in_tracking_range((px, pz), (orb.1, orb.3), 6, view)
                {
                    to_send.push(orb);
                }
            }
        }
        if to_send.is_empty() {
            continue;
        }
        let mut newly_seen: Vec<(i32, f64, f64, f64, i16)> = Vec::new();
        {
            let mut seen = client.seen.lock().unwrap_or_else(|e| e.into_inner());
            for orb in to_send {
                if seen.insert(orb.0) {
                    newly_seen.push(orb);
                }
            }
        }
        if newly_seen.is_empty() {
            continue;
        }
        if let Ok(mut socket) = client.sock.lock() {
            for (eid, x, y, z, value) in newly_seen {
                let (pid, body) = encode_play_add_experience_orb(eid, x, y, z, value);
                let _ = send_packet(&mut socket, pid, body);
            }
        }
    }
}

fn xp_award_dim(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    amount: i32,
    owner: Option<xp_orbs::PlayerId>,
) -> i32 {
    if amount <= 0 {
        return 0;
    }
    let (first_created, spawned) = {
        let mut rows = lk(xps());
        let mut model = lk(xp_orb_model());
        let mut index: HashMap<i32, usize> = HashMap::new();
        let mut candidates: Vec<xp_orbs::XpOrb> = Vec::new();
        if !rows.is_empty() {
            index.extend(rows.iter().enumerate().map(|(at, row)| (row.eid, at)));
            candidates.extend(
                rows.iter()
                    .filter(|row| {
                        entity_dim_of(row.eid) == dim
                            && (row.x - x).abs() <= 1.0
                            && (row.y - y).abs() <= 1.0
                            && (row.z - z).abs() <= 1.0
                    })
                    .map(|row| xp_orb_of(row, &model)),
            );
        }
        let mut pool = xp_orbs::XpOrbPool::from_orbs(candidates);
        let created = pool.award([x, y, z], amount, owner, &mut XpAwardWorld);
        let mut spawned: Vec<(i32, f64, f64, f64, i16)> = Vec::new();
        for orb in pool.orbs() {
            let before_len = rows.len();
            xp_project_orb(orb, dim, &mut rows, &index, &mut model);
            for row in &rows[before_len..] {
                let wire_val = model
                    .get(&row.eid)
                    .and_then(|o| i16::try_from(o.value).ok())
                    .unwrap_or(row.val);
                spawned.push((row.eid, row.x, row.y, row.z, wire_val));
            }
        }
        (created.first().copied().unwrap_or(0), spawned)
    };
    if !spawned.is_empty() {
        broadcast_xp_orb_spawns_to_dim(dim, &spawned);
    }
    first_created
}

/// Spawn experience worth `val` at `pos` in `dim` through the award, so a total
/// is paid out at the vanilla thresholds instead of as one entity. Returns the
/// first entity created.
fn xp_spawn_dim(dim: DimId, x: f64, y: f64, z: f64, val: i16) -> i32 {
    xp_award_dim(dim, x, y, z, i32::from(val), None)
}

/// The death-drop form of [`xp_spawn_dim`]: vanilla `Player#dropExperience`
/// awards the total once, and every orb carries the player whose death produced
/// it.
fn xp_spawn_owned_dim(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    amount: i32,
    owner: xp_orbs::PlayerId,
) -> i32 {
    xp_award_dim(dim, x, y, z, amount, Some(owner))
}

/// `xp_spawn` for callers that predate per-entity dimensions: the orb lands in
/// the Overworld, the dimension they always assumed.
fn xp_spawn(x: f64, y: f64, z: f64, val: i16) -> i32 {
    xp_spawn_dim(DimId::Overworld, x, y, z, val)
}

/// Retired seam. Fresh orbs used to collapse here once the pool outgrew a floor,
/// under a distance-only rule that ignored the value and id-group gates the
/// model applies. The award draws its own group and joins inside
/// `ExperienceOrb.award` now, so there is nothing left to sweep; this stub and
/// its call in `drop_tick` (`menus_and_items.rs`) go together.
fn xp_merge_pending() {}

/// The retired seam's marker set. Nothing inserts into it any more — the award
/// joins in place instead — but the MEGA-SCALE fixture in `menus_and_items.rs`
/// saves and restores it, so it goes with that fixture.
#[cfg(test)]
static XP_PENDING: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
#[cfg(test)]
fn xp_pending() -> &'static Mutex<HashSet<i32>> {
    XP_PENDING.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The live clients as the orb rules see them, tagged with their dimension: a
/// pool holds one dimension's orbs, so a player only follows or refreshes an orb
/// they share a level with.
fn xp_orb_players() -> Vec<(DimId, xp_orbs::OrbPlayer)> {
    client_snapshot()
        .iter()
        .map(|client| {
            let (x, y, z) = {
                let pos = client.pos.lock().unwrap_or_else(|e| e.into_inner());
                (pos.0, pos.1, pos.2)
            };
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            (
                dim,
                xp_orbs::OrbPlayer {
                    id: client.uuid,
                    x,
                    y,
                    z,
                    height: xp_orbs::PLAYER_HEIGHT,
                    spectator: client.is_spectator(),
                    removed: false,
                },
            )
        })
        .collect()
}

/// `ExperienceOrb#tick` for every orb the caller reports loaded, one dimension
/// at a time: the 20-tick scan, the follow refresh, the age count that ends at
/// `LIFETIME` and the merge. Returns the entities to destroy, in merge order.
fn xp_orb_tick(loaded: impl Fn(&xp_orbs::XpOrb) -> bool) -> Vec<i32> {
    let players = xp_orb_players();
    let mut rows = lk(xps());
    let mut model = lk(xp_orb_model());
    let index: HashMap<i32, usize> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| (row.eid, at))
        .collect();
    let mut groups: Vec<(DimId, Vec<xp_orbs::XpOrb>)> = Vec::new();
    for row in rows.iter() {
        let dim = entity_dim_of(row.eid);
        let orb = xp_orb_of(row, &model);
        match groups.iter_mut().find(|(group, _)| *group == dim) {
            Some((_, orbs)) => orbs.push(orb),
            None => groups.push((dim, vec![orb])),
        }
    }
    let mut next: HashMap<i32, xp_orbs::XpOrb> = HashMap::with_capacity(rows.len());
    let mut gone: Vec<i32> = Vec::new();
    for (dim, orbs) in groups {
        let views: Vec<xp_orbs::OrbPlayer> = players
            .iter()
            .filter(|(player_dim, _)| *player_dim == dim)
            .map(|(_, player)| *player)
            .collect();
        let mut pool = xp_orbs::XpOrbPool::from_orbs(orbs);
        gone.extend(pool.tick(&views, &loaded));
        for orb in pool.orbs() {
            xp_project_orb(orb, dim, &mut rows, &index, &mut next);
        }
    }
    // A merged or expired orb leaves both stores: the projection above wrote
    // only the survivors, and the model table is rebuilt from them so an entry
    // another lane retired cannot outlive its row.
    rows.retain(|row| next.contains_key(&row.eid));
    for eid in &gone {
        clear_entity_dim(*eid);
    }
    *model = next;
    gone
}

// ---------- extension registry plumbing (weapons, attributes, effects) ----------
// Every mod-facing table below shares one shape: a bounded registry behind a
// `megu_core::ext_gate::ExtGate`, so an unmodded process answers each lookup with
// a single relaxed load and never takes the lock or allocates.

/// A `&'static str` interner for registry names. A registry that answers a name
/// back to a caller (`attr_key_name`, `effect_registry_name`) hands out `&'static
/// str`, which a `String` read out of a locked map cannot satisfy; interning the
/// name once at registration is what makes the borrow legal.
pub(crate) type ExtensionNameCache = OnceLock<Mutex<HashMap<Box<str>, &'static str>>>;

/// Intern `name` once, answering the same `'static` string on every later call.
///
/// One allocation per distinct name is leaked on purpose: the registry hands the
/// name out as `&'static str` for the whole process, and `cache` is what makes the
/// leak happen exactly once. `None` once `cache` already holds `cap` names, which is
/// the bound that keeps an endless stream of new names from pinning memory.
pub(crate) fn intern_extension_name(
    cache: &'static ExtensionNameCache,
    cap: usize,
    name: &str,
) -> Option<&'static str> {
    let mut interned = cache
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = interned.get(name) {
        return Some(*existing);
    }
    if interned.len() >= cap {
        return None;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    interned.insert(name.into(), leaked);
    Some(leaked)
}

/// The canonical key of an extension registry name: a trimmed `namespace:path` in a
/// namespace of the extension's own.
///
/// A bare name is `minecraft`'s, and the dense vanilla tables own that namespace, so
/// accepting one would give a single effect or attribute two ids — the exact split
/// this registry exists to remove. `None` when the name is empty, has no namespace,
/// carries a second `:` or claims `minecraft`.
pub(crate) fn extension_registry_key(name: &str) -> Option<String> {
    let name = name.trim();
    let (namespace, path) = name.split_once(':')?;
    if namespace.is_empty() || path.is_empty() || path.contains(':') {
        return None;
    }
    if namespace.eq_ignore_ascii_case("minecraft") {
        return None;
    }
    Some(name.to_owned())
}

// ---------- mod weapon / tool rows ----------
// Vanilla prices a weapon from the item's own `attribute_modifiers`
// (`vanilla_weapon_attack_damage`, `attack_cooldown`, both reading
// `assets/item_facts_1211.json`); an item no registry and no pack prices used to fall
// back to the `0.25` bare-hand speed and `1.0` damage. This table is the row a modded
// item registers instead.

/// How many weapon rows one process may register.
const MAX_MOD_WEAPON_SPECS: usize = 1024;

/// How many distinct weapon names one process may intern.
const MAX_INTERNED_WEAPON_NAMES: usize = 4096;

/// One registered weapon/tool row: what the item contributes, in the same units the
/// item-facts table carries.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ModWeaponSpec {
    /// Total melee attack damage the item contributes, bare-handed base included —
    /// the number `vanilla_weapon_attack_damage` answers for a vanilla weapon.
    attack_damage: f32,
    /// `generic.attack_speed` in attacks per second, i.e. `1.0 / attack_cooldown`.
    attack_speed: f64,
    /// Vanilla `Tier` level the tool mines at (`0` wood .. `4` netherite).
    mining_tier: i64,
}

/// Registered weapon rows, keyed by canonical item name (a `minecraft:` prefix is
/// dropped, so the bare names `item_to_name` answers and a pack's namespaced spelling
/// meet in one slot).
static MOD_WEAPON_SPECS: OnceLock<Mutex<HashMap<Box<str>, ModWeaponSpec>>> = OnceLock::new();

/// Interned weapon names, one per registered row.
static MOD_WEAPON_NAMES: ExtensionNameCache = OnceLock::new();

/// The seam gate: `false` on an unmodded process, which is every vanilla attack.
static MOD_WEAPON_SPEC_GATE: ExtGate = ExtGate::new();

fn mod_weapon_specs() -> &'static Mutex<HashMap<Box<str>, ModWeaponSpec>> {
    MOD_WEAPON_SPECS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The registry key of an item name: `minecraft:` is dropped, every other namespace is
/// kept, because `minecraft:carrot` and `carrot` are the same item.
fn mod_weapon_key(item_name: &str) -> &str {
    let name = item_name.trim();
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Does the vanilla item-facts table already price `item_name`? A name it answers keeps
/// that price, so a registration cannot shadow a vanilla sword, axe, mace or trident.
/// Both facts come from the artifact: a weapon carries an `attack_damage` modifier and a
/// tool carries a `minecraft:tool` component.
fn vanilla_weapon_table_answers(item_name: &str) -> bool {
    let bare = mod_weapon_key(item_name);
    item_attribute_modifiers(bare).is_some_and(|rows| {
        rows.iter()
            .any(|row| row.attribute == ATTR_ATTACK_DAMAGE_NAME)
    }) || item_tool_spec(bare).is_some()
}

/// Register (or replace) a modded weapon/tool row and answer its canonical name.
///
/// `base_damage` is the item's total melee contribution (bare-handed base included,
/// exactly what the item-facts table stores) and `attack_speed` is attacks per second, so
/// `attack_cooldown` answers `1.0 / attack_speed` instead of the `0.25` bare-hand
/// fallback. `mining_tier` is the vanilla `Tier` level the tool mines at.
///
/// `None` when the row is unusable — an empty name, a non-finite or negative damage, a
/// non-finite or non-positive attack speed, a negative tier, a name the item facts
/// already price, or a table already at `MAX_MOD_WEAPON_SPECS`.
///
/// The consumer is the mod loader that reads a pack's item declarations; nothing in
/// this crate calls it on the vanilla path.
const _: fn(&str, f32, f64, i64) -> Option<&'static str> = register_mod_weapon_spec;
pub(crate) fn register_mod_weapon_spec(
    item_name: &str,
    base_damage: f32,
    attack_speed: f64,
    mining_tier: i64,
) -> Option<&'static str> {
    let key = mod_weapon_key(item_name);
    if key.is_empty()
        || !base_damage.is_finite()
        || base_damage < 0.0
        || !attack_speed.is_finite()
        || attack_speed <= 0.0
        || mining_tier < 0
    {
        return None;
    }
    if vanilla_weapon_table_answers(key) {
        return None;
    }
    // Interned before the rows lock: the name cache and the row table are two
    // independent locks, and no caller ever holds both at once.
    let interned = intern_extension_name(&MOD_WEAPON_NAMES, MAX_INTERNED_WEAPON_NAMES, key)?;
    let mut rows = mod_weapon_specs()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let at_cap = rows.len() >= MAX_MOD_WEAPON_SPECS;
    let spec = ModWeaponSpec {
        attack_damage: base_damage,
        attack_speed,
        mining_tier,
    };
    match rows.entry(key.into()) {
        std::collections::hash_map::Entry::Occupied(mut row) => {
            row.insert(spec);
        }
        std::collections::hash_map::Entry::Vacant(row) => {
            if at_cap {
                return None;
            }
            row.insert(spec);
        }
    }
    MOD_WEAPON_SPEC_GATE.arm();
    Some(interned)
}

/// Drop every registered weapon row and park the seam gate; answers how many went away.
const _: fn() -> usize = clear_mod_weapon_specs;
pub(crate) fn clear_mod_weapon_specs() -> usize {
    let mut rows = mod_weapon_specs()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let removed = rows.len();
    rows.clear();
    if removed > 0 {
        // Parked inside the lock, so "parked" can only ever mean "no rows": a
        // registration that lands after this arms the gate again.
        let seen = MOD_WEAPON_SPEC_GATE.snapshot();
        MOD_WEAPON_SPEC_GATE.park_if_stable(seen);
    }
    removed
}

/// The row registered for an item name, `None` while the seam is unarmed.
fn mod_weapon_spec(item_name: &str) -> Option<ModWeaponSpec> {
    if !MOD_WEAPON_SPEC_GATE.is_armed() {
        return None;
    }
    mod_weapon_specs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(mod_weapon_key(item_name))
        .copied()
}

/// The registered row for a stack's item id: the item registry resolves the name, so a
/// modded item id answers its own row once the loader has named the item.
fn mod_weapon_spec_of_item(item: i64) -> Option<ModWeaponSpec> {
    if !MOD_WEAPON_SPEC_GATE.is_armed() {
        return None;
    }
    mod_weapon_spec(item_to_name(item)?)
}

/// The declared profile of a registered weapon row — attack damage, attack speed and
/// mining tier — so a loader (or a tooltip path) reads back what it declared instead of
/// re-deriving it. `None` for a name nothing registered.
const _: fn(&str) -> Option<(f32, f64, i64)> = mod_weapon_attack_profile;
pub(crate) fn mod_weapon_attack_profile(item_name: &str) -> Option<(f32, f64, i64)> {
    let spec = mod_weapon_spec(item_name)?;
    Some((spec.attack_damage, spec.attack_speed, spec.mining_tier))
}

// ---------- vanilla item attribute facts ----------
// Vanilla keeps an item's default attribute modifiers on the item class
// (`Item.getAttributeModifiers`), and `ItemStack.applyAttributeModifiers` reads the
// stack's own `minecraft:attribute_modifiers` component first and falls back to that
// default when the component is absent or empty. `assets/item_facts_1211.json` carries
// the default per item, extracted from the pinned 1.21.1 jar, so nothing in this file
// restates a weapon's damage or an armour piece's defence. Numeric item ids shift
// between registries, so every read is by name.

/// `Attributes.ATTACK_DAMAGE` as the artifact spells it.
const ATTR_ATTACK_DAMAGE_NAME: &str = "minecraft:generic.attack_damage";
/// `Attributes.ATTACK_SPEED` as the artifact spells it.
const ATTR_ATTACK_SPEED_NAME: &str = "minecraft:generic.attack_speed";

/// `Player.createAttributes`' bare-handed `generic.attack_damage` base.
const BARE_HAND_ATTACK_DAMAGE: f32 = 1.0;
/// The same registry default for `generic.attack_speed`, in attacks per second.
const BASE_ATTACK_SPEED: f64 = 4.0;

/// `true` when the pinned item-facts artifact loaded. The three component lookups answer
/// `None` both for "this item carries no such component" (the vanilla answer) and for
/// "the artifact is unmounted" (a missing data path), so every consumer tells the two
/// apart through this before falling back.
fn item_facts_are_loaded() -> bool {
    item_facts().is_some()
}

/// Ceiling on the "report once per distinct key" sets this module keeps.
///
/// Every one of them is keyed by a name a loaded pack declares, and the line it
/// guards is a diagnostic that has already fired once; past the ceiling the set
/// stops taking new keys, so the notices stay a bounded budget instead of
/// growing with the data set. Keys already recorded keep their "reported"
/// answer, so nothing repeats.
const MAX_NOTICE_KEYS: usize = 1024;

/// Report `key` through `seen` when it has not been reported before and the set
/// still has room under `max`, recording it so the answer sticks.
fn note_once(seen: &OnceLock<Mutex<HashSet<String>>>, key: &str, max: usize) -> bool {
    let mut reported = seen
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if reported.contains(key) || reported.len() >= max {
        return false;
    }
    reported.insert(key.to_owned());
    true
}

/// One line per answer per process naming the consumer that had to fall back because
/// `assets/item_facts_1211.json` is unmounted; the loader has already logged the file and
/// the generator, so this names what it took down. A fallback here is never silent: the
/// deleted tables are exactly the shape that hid a missing data path behind a copy of the
/// numbers it stood in for.
fn note_item_facts_fallback(what: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    /// Distinct item-facts consumers the fallback line is reported for.
    const MAX_FALLBACK_NOTICES: usize = MAX_NOTICE_KEYS;
    if note_once(&SEEN, what, MAX_FALLBACK_NOTICES) {
        eprintln!(
            "megu-server: item facts: the {what} lookup has no data path, so vanilla items \
             answer the bare-handed defaults until the artifact loads"
        );
    }
}

/// One line per unmappable attribute name: a modifier for an attribute this build has no
/// protocol id for cannot be folded, and dropping it silently would understate the value.
fn note_unmapped_item_attribute(attribute: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    /// Distinct attribute names the fold reports as unmappable.
    const MAX_ATTRIBUTE_NOTICES: usize = MAX_NOTICE_KEYS;
    if note_once(&SEEN, attribute, MAX_ATTRIBUTE_NOTICES) {
        eprintln!(
            "megu-server: item facts: attribute `{attribute}` has no protocol id in this \
             build, so an item modifier for it cannot be folded"
        );
    }
}

/// Fold one item's pinned default `attribute_modifiers` for `attribute_id` into `folded`,
/// counting only rows whose declared slot group applies to `equipped_in`. Answers whether
/// the item carried a matching row at all.
///
/// This is the artefact's half of `ItemStack.applyAttributeModifiers`: the rows come
/// straight from the borrowed facts slice, so a damage-path fold allocates nothing.
fn fold_default_item_modifiers(
    name: &str,
    attribute_id: i32,
    equipped_in: ItemAttrSlotGroup,
    folded: &mut (f64, f64, f64),
) -> bool {
    let Some(facts) = item_attribute_modifiers(name) else {
        return false;
    };
    let mut found = false;
    for fact in facts {
        let Some(id) = attr_key_id(&fact.attribute) else {
            note_unmapped_item_attribute(&fact.attribute);
            continue;
        };
        if id as i32 != attribute_id || !fact.slot.applies_to(equipped_in) {
            continue;
        }
        found = true;
        fold_equip_modifier(folded, fact.amount, fact.operation);
    }
    found
}

/// `ItemStack.applyAttributeModifiers`'s source for one equipped stack, folded for one
/// attribute: the stack's own component when it carries modifiers, else the item's pinned
/// default. A stack whose component exists but is empty falls back to the default, exactly
/// as vanilla's `modifiers().isEmpty()` branch does.
fn fold_stack_modifiers(
    stack: &Stack,
    attribute_id: i32,
    equipped_in: ItemAttrSlotGroup,
    folded: &mut (f64, f64, f64),
) -> bool {
    if let Some(component) = stack_attr_modifiers(&stack.2) {
        if !component.modifiers.is_empty() {
            let mut found = false;
            for m in &component.modifiers {
                if m.attribute_id != attribute_id || !m.slot.applies_to(equipped_in) {
                    continue;
                }
                found = true;
                fold_equip_modifier(folded, m.amount, m.operation);
            }
            return found;
        }
    }
    item_to_name(stack.0).is_some_and(|name| {
        fold_default_item_modifiers(name, attribute_id, equipped_in, folded)
    })
}

/// One attribute of a single item held in `equipped_in`, resolved from the item's default
/// modifiers onto the registry `base` the way `AttributeInstance.calculateValue` does.
/// `None` when the item carries no modifier for that attribute at all.
fn item_attribute_value(
    name: &str,
    attribute: &str,
    base: f64,
    equipped_in: ItemAttrSlotGroup,
) -> Option<f64> {
    let attribute_id = attr_key_id(attribute)? as i32;
    let mut folded = (0.0, 0.0, 1.0);
    fold_default_item_modifiers(name, attribute_id, equipped_in, &mut folded)
        .then_some((base + folded.0) * (1.0 + folded.1) * folded.2)
}

/// The item's own `generic.attack_speed` contribution: the bare-handed `4.0` folded with
/// the item's modifier, which is what vanilla's item rows encode as a delta.
fn item_attack_speed(name: &str) -> Option<f64> {
    item_attribute_value(
        name,
        ATTR_ATTACK_SPEED_NAME,
        BASE_ATTACK_SPEED,
        ItemAttrSlotGroup::MainHand,
    )
}

/// `ItemTags.SWORDS`/`ItemTags.AXES` membership through the mounted packs. Vanilla's
/// melee path asks two classes: `Player.attack` sweeps for a sword and
/// `LivingEntity.canDisableShield` is true for an axe, so a pack that adds a sword or
/// moves one between classes reaches this answer instead of a hardcoded id band.
///
/// A tag no enabled pack defines is a missing data path, not an empty tag: it is reported
/// once, and the answer stays `false` (vanilla's answer for an item outside the tag).
fn pack_item_tag_contains(tag: &str, item_name: &str) -> bool {
    let bare = item_fact_key(item_name);
    if datapack_tag_known("item", tag) {
        return datapack_tag_contains("item", tag, &format!("minecraft:{bare}"));
    }
    if !vanilla_datapack_loaded() {
        let bare_tag = tag.strip_prefix("minecraft:").unwrap_or(tag);
        if let Some(members) = vanilla_item_tags().get(bare_tag) {
            return members.contains(bare);
        }
    }
    note_unmounted_item_tag(tag);
    false
}

/// One line per tag per process for the fallback in [`pack_item_tag_contains`]. The
/// deleted id band answered sword/axe class without a pack; a boot with no vanilla pack
/// must say so instead of silently dropping the sweep and the axe shield-disable.
fn note_unmounted_item_tag(tag: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    /// Distinct item tags the missing-pack line is reported for.
    const MAX_ITEM_TAG_NOTICES: usize = MAX_NOTICE_KEYS;
    if note_once(&SEEN, tag, MAX_ITEM_TAG_NOTICES) {
        eprintln!(
            "megu-server: item tags: `#{tag}` is not defined by any enabled pack, so no \
             item answers it; mount the vanilla datapack for sword/axe class membership"
        );
    }
}

/// `Player.attack`'s sweeping branch: `getMainHandItem()` is in `ItemTags.SWORDS`.
const TOOL_KIND_SWORD: i64 = 0;
/// `LivingEntity.canDisableShield`'s axe branch: `ItemTags.AXES`, the item set
/// `AxeItem` covers in the pinned 1.21.1 registry.
const TOOL_KIND_AXE: i64 = 3;
/// Neither a sword nor an axe: no sweep and no shield disable.
const TOOL_KIND_NONE: i64 = -1;

/// The weapon class the melee path distinguishes: [`TOOL_KIND_SWORD`],
/// [`TOOL_KIND_AXE`] or [`TOOL_KIND_NONE`].
fn vanilla_tool_kind(item: i64) -> i64 {
    let Some(name) = item_to_name(item) else {
        return TOOL_KIND_NONE;
    };
    if pack_item_tag_contains("minecraft:swords", name) {
        TOOL_KIND_SWORD
    } else if pack_item_tag_contains("minecraft:axes", name) {
        TOOL_KIND_AXE
    } else {
        TOOL_KIND_NONE
    }
}

// Vanilla 1.21.1 attack cooldown: seconds per full charge,
// `1.0 / getAttributeValue(ATTACK_SPEED)`. The item's `attribute_modifiers` encode the
// attack-speed delta from bare-handed 4.0, so the answer is `1.0 / (4.0 + delta)`.
fn attack_cooldown(item: i64) -> f64 {
    // A registered row answers before the item facts, so a modded sword keeps its
    // declared speed instead of the `0.25` bare-hand fallback. One relaxed gate load on
    // an unmodded server.
    if let Some(spec) = mod_weapon_spec_of_item(item) {
        return 1.0 / spec.attack_speed;
    }
    if !item_facts_are_loaded() {
        note_item_facts_fallback("attack speed");
        return 1.0 / BASE_ATTACK_SPEED;
    }
    item_to_name(item)
        .and_then(item_attack_speed)
        .map_or(1.0 / BASE_ATTACK_SPEED, |speed| 1.0 / speed)
}

/// `data/minecraft/enchantment/sharpness.json`: linear `1.0 + 0.5*(level-1)`.
fn vanilla_sharpness_damage(level: i64) -> f32 {
    if level > 0 { 0.5 * level as f32 + 0.5 } else { 0.0 }
}

/// Total melee attack damage of the held item, including the player's bare-handed base
/// point: `getAttributeValue(ATTACK_DAMAGE)` for the item alone, i.e. the registry `1.0`
/// folded with the item's own `generic.attack_damage` modifier. A modded item answers its
/// registered row instead.
fn vanilla_weapon_attack_damage(item: i64) -> f32 {
    if let Some(spec) = mod_weapon_spec_of_item(item) {
        return spec.attack_damage;
    }
    if !item_facts_are_loaded() {
        note_item_facts_fallback("melee attack damage");
        return BARE_HAND_ATTACK_DAMAGE;
    }
    item_to_name(item)
        .and_then(|name| {
            item_attribute_value(
                name,
                ATTR_ATTACK_DAMAGE_NAME,
                f64::from(BARE_HAND_ATTACK_DAMAGE),
                ItemAttrSlotGroup::MainHand,
            )
        })
        .map_or(BARE_HAND_ATTACK_DAMAGE, |damage| damage as f32)
}

// ---------- attribute modifiers on equipped items ----------
// Protocol 767 attribute registry ids (`minecraft:attribute`); the same order
// `attr_key_id` encodes on the wire.
const ATTR_ARMOR: i32 = 0;
const ATTR_ARMOR_TOUGHNESS: i32 = 1;
#[cfg(test)]
const ATTR_ATTACK_DAMAGE: i32 = 2;
const ATTR_ATTACK_SPEED: i32 = 4;
const ATTR_KNOCKBACK_RESISTANCE: i32 = 15;
#[cfg(test)]
const ATTR_MAX_HEALTH: i32 = 18;

/// Vanilla `AttributeInstance.calculateValue` order: `(base + Σadd_value) *
/// (1 + Σadd_multiplied_base) * Π(1 + add_multiplied_total)`, where only
/// modifiers whose slot group matches the slot the item is equipped in count.
///
/// The modifier source is `fold_stack_modifiers`, so a stack's own
/// `attribute_modifiers` component and an item's pinned vanilla default both reach
/// this fold — that is `ItemStack.applyAttributeModifiers`'s precedence, not a table
/// beside it.
fn apply_item_attribute_modifiers(
    base: f64,
    equipped: &[(ItemAttrSlotGroup, &Stack)],
    attribute_id: i32,
) -> f64 {
    let mut folded = (0.0, 0.0, 1.0);
    for (equipped_in, stack) in equipped {
        fold_stack_modifiers(stack, attribute_id, *equipped_in, &mut folded);
    }
    (base + folded.0) * (1.0 + folded.1) * folded.2
}

/// The items vanilla's `getAttributeModifiers` sees for a living player:
/// main hand, off hand, and the four armor slots. Stacks are cloned so no
/// inventory lock is held while the modifiers are evaluated.
fn equipped_pairs(c: &Client) -> Vec<(ItemAttrSlotGroup, Stack)> {
    let inv = lk(&c.inv);
    let held_slot = *lk(&c.held);
    let mut out = Vec::with_capacity(6);
    if let Some(st) = inv.get(&(36 + held_slot)) {
        out.push((ItemAttrSlotGroup::MainHand, st.clone()));
    }
    if let Some(st) = inv.get(&45) {
        out.push((ItemAttrSlotGroup::OffHand, st.clone()));
    }
    for (slot, grp) in [
        (5i16, ItemAttrSlotGroup::Head),
        (6, ItemAttrSlotGroup::Chest),
        (7, ItemAttrSlotGroup::Legs),
        (8, ItemAttrSlotGroup::Feet),
    ] {
        if let Some(st) = inv.get(&slot) {
            out.push((grp, st.clone()));
        }
    }
    out
}

/// One live equipment-derived attribute modifier, in the shape the attribute
/// sync carries: vanilla `AttributeModifier.STREAM_CODEC` (1.21.1 bytecode,
/// `buu.<clinit>`) writes `ResourceLocation id, Double amount, VarInt
/// operation`. The id is what makes a client-side copy of the same modifier
/// replace instead of stack (`AttributeInstance.addOrUpdateTransientModifier`).
#[derive(Clone, Debug, PartialEq)]
struct EquipAttributeModifier {
    /// Namespaced modifier id: an item component's `modifier_id` or an
    /// enchantment effect's `id`.
    id: String,
    amount: f64,
    operation: ItemAttrOp,
}

/// One player's live equipment attribute layer, rebuilt from the equipped
/// stacks by `refresh_equip_attrs`.
#[derive(Clone, Default)]
struct EquipAttributeLayer {
    /// Vanilla `AttributeInstance.calculateValue` fold of every equipped
    /// modifier — `(base + Σ add_value) → + that × Σ multiply_base → ×
    /// Π(1 + multiply_total)` — keyed by attribute id. This is what `attr_of`
    /// resolves on top of the base value.
    folded: HashMap<i32, (f64, f64, f64)>,
    /// Modifiers that came from *enchantment* effects
    /// (`effects.minecraft:attributes`), keyed by attribute id and carrying the
    /// dataset's modifier id. Vanilla attaches them to the attribute instance
    /// as transient modifiers, and a dirty instance syncs `(base, modifiers)`
    /// to the tracking clients: this is the set `sync_equip_attribute_rows`
    /// publishes. Item-component modifiers are not repeated here — the client
    /// already holds the stack and its component.
    enchantment: HashMap<i32, Vec<EquipAttributeModifier>>,
}

/// Fold one modifier into the `(add_value, multiply_base, multiply_total)`
/// triple `attr_of` resolves, mirroring `AttributeInstance.calculateValue`.
fn fold_equip_modifier(folded: &mut (f64, f64, f64), amount: f64, operation: ItemAttrOp) {
    match operation {
        ItemAttrOp::AddValue => folded.0 += amount,
        ItemAttrOp::AddMultipliedBase => folded.1 += amount,
        ItemAttrOp::AddMultipliedTotal => folded.2 *= 1.0 + amount,
    }
}

type EquippedAttributes = HashMap<String, EquipAttributeLayer>;

/// Per-player cache of each player's live equipment attribute layer. `attr_of`
/// is reached from paths that already hold the health lock (main.rs player
/// tick), so it must not take the inventory lock; the cache is refreshed on the
/// exhaustion hook (per tick per client) and on every melee charge instead.
static EQUIP_ATTRS: OnceLock<Mutex<EquippedAttributes>> = OnceLock::new();
fn equip_attrs() -> &'static Mutex<EquippedAttributes> {
    EQUIP_ATTRS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn refresh_equip_attrs(c: &Client) {
    let equipped = equipped_pairs(c);
    let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
        equipped.iter().map(|(g, s)| (*g, s)).collect();
    let mut layer = EquipAttributeLayer::default();
    // Item `minecraft:attribute_modifiers` components: `getAttributeModifiers`
    // offers them for any attribute, so the fold is not limited to the ids
    // `attr_of` used to name.
    //
    // The layer deliberately holds *only* the component rows. An item's pinned default
    // modifier (`assets/item_facts_1211.json`, an armour piece's defence, a weapon's
    // damage/speed) is added by the call sites that know which held item they price:
    // `play_protocol_combat::melee_attack_calc` adds `vanilla_weapon_attack_damage - 1`
    // on top of this base and `melee_attack_speed` adds `attack_cooldown`'s delta, and
    // `armor_pts_of` / `armor_toughness_of` / `knockback_resist_of` fold it directly.
    // Folding the defaults here as well would count every vanilla item twice, so moving
    // them into this layer means deleting those contributions in the same change.
    for (equipped_in, stack) in &pairs {
        let Some(amc) = stack_attr_modifiers(&stack.2) else {
            continue;
        };
        for md in &amc.modifiers {
            if !md.slot.applies_to(*equipped_in) {
                continue;
            }
            let folded = layer
                .folded
                .entry(md.attribute_id)
                .or_insert((0.0, 0.0, 1.0));
            fold_equip_modifier(folded, md.amount, md.operation);
        }
    }
    // `EnchantmentHelper.updateEnchantments`: the enchantment attribute
    // effects of every equipped stack, gated by the enchantment's own `slots`
    // and evaluated at the level the stack carries. `enchantment_attribute_effects`
    // owns the datapack read, so no enchantment id or amount appears here.
    for (slot, stack) in &pairs {
        for (enchantment, level) in enchantments_get(&stack.2) {
            for effect in enchantment_attribute_effects(enchantment, level, *slot) {
                let Some(id) = attr_key_id(&effect.attribute) else {
                    continue;
                };
                let id = id as i32;
                let folded = layer.folded.entry(id).or_insert((0.0, 0.0, 1.0));
                fold_equip_modifier(folded, effect.amount, effect.operation);
                let wire = EquipAttributeModifier {
                    id: effect.modifier,
                    amount: effect.amount,
                    operation: effect.operation,
                };
                // One modifier per id (vanilla collects the enchantment once at
                // its highest equipped level), so a repeated id keeps the
                // larger amount instead of stacking twice.
                let list = layer.enchantment.entry(id).or_default();
                match list.iter_mut().find(|existing| existing.id == wire.id) {
                    Some(existing) if wire.amount > existing.amount => *existing = wire,
                    Some(_) => {}
                    None => list.push(wire),
                }
            }
        }
    }
    layer
        .folded
        .retain(|_, (add, mb, mt)| *add != 0.0 || *mb != 0.0 || *mt != 1.0);
    lk(equip_attrs()).insert(c.name.clone(), layer);
}

/// Vanilla `Player.currentItemAttackStrengthDelay` source: the effective
/// `generic.attack_speed`. A stack that carries an `attribute_modifiers` component
/// replaces the item's vanilla default, so the whole attribute is resolved through the
/// codec; otherwise the item's own default modifier (`assets/item_facts_1211.json`, or a
/// registered weapon row) supplies the delta — `attack_cooldown` answers
/// `1.0 / (4.0 + delta)` — which is preserved on top of any `/attribute`-set base.
fn melee_attack_speed(me: &Client, item: i64) -> f64 {
    let base = lk(attrs())
        .get(&format!("p:{}", me.name))
        .and_then(|m| m.get("generic.attack_speed"))
        .copied()
        .unwrap_or(BASE_ATTACK_SPEED);
    let equipped = equipped_pairs(me);
    let mainhand_has_component = equipped
        .iter()
        .find(|(g, _)| *g == ItemAttrSlotGroup::MainHand)
        .is_some_and(|(_, st)| comp_get(&st.2, COMP_ATTRIBUTE_MODIFIERS).is_some());
    let pairs: Vec<(ItemAttrSlotGroup, &Stack)> = equipped.iter().map(|(g, s)| (*g, s)).collect();
    if mainhand_has_component {
        return apply_item_attribute_modifiers(base, &pairs, ATTR_ATTACK_SPEED);
    }
    let item_speed = 1.0 / attack_cooldown(item);
    let others: Vec<(ItemAttrSlotGroup, &Stack)> = equipped
        .iter()
        .filter(|(g, _)| *g != ItemAttrSlotGroup::MainHand)
        .map(|(g, s)| (*g, s))
        .collect();
    apply_item_attribute_modifiers(
        base + item_speed - BASE_ATTACK_SPEED,
        &others,
        ATTR_ATTACK_SPEED,
    )
}

/// Per-entity attack-strength state (`Player.attackStrengthTicker`): the tick
/// of the last attack reset, the held slot/item it was taken with, and the
/// wall stamp mirrored into `Client.last_melee` (a wall stamp that does not
/// match is an out-of-band write — tests set the field directly — and is then
/// honoured as a reset instead of being treated as cooldown progress).
struct AttackTicker {
    tick: u64,
    held_slot: i16,
    item: i64,
    wall: Option<Instant>,
}
static ATTACK_TICKERS: OnceLock<Mutex<HashMap<i32, AttackTicker>>> = OnceLock::new();
fn attack_tickers() -> &'static Mutex<HashMap<i32, AttackTicker>> {
    ATTACK_TICKERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn main_hand_item_id(c: &Client) -> (i16, i64) {
    let held_slot = *lk(&c.held);
    let item = lk(&c.inv)
        .get(&(36 + held_slot))
        .filter(|st| st.1 > 0)
        .map_or(0, |st| st.0);
    (held_slot, item)
}

/// Vanilla `Player.tick()` (`cmx.l()` offsets 341-372): whenever the main-hand
/// item changes (`!ItemStack.isSameItem(lastItemInMainHand, mainHand)`), call
/// `Player.resetAttackStrengthTicker()` (`cmx.gs()`). Called once per player
/// per tick from `player_movement_exhaustion` and immediately on hotbar slot
/// changes (`C2S_SET_HELD_SLOT` / `C2S_PICK_ITEM`).
fn sync_main_hand_attack_ticker(c: &Client) {
    let now_tick = TICK_IDX.load(Ordering::Relaxed);
    let (held_slot, item) = main_hand_item_id(c);
    let mut map = lk(attack_tickers());
    match map.get_mut(&c.eid) {
        Some(st) => {
            if st.item != item {
                st.tick = now_tick;
                st.held_slot = held_slot;
                st.item = item;
                st.wall = None;
            } else {
                st.held_slot = held_slot;
            }
        }
        None => {
            // Vanilla initializes `lastItemInMainHand = ItemStack.EMPTY` (0):
            // observing a non-empty main-hand item resets the ticker to
            // `now_tick`; observing empty hand leaves the player ready.
            let tick = if item == 0 { 0 } else { now_tick };
            map.insert(
                c.eid,
                AttackTicker {
                    tick,
                    held_slot,
                    item,
                    wall: None,
                },
            );
        }
    }
}
// vanilla 1.9+ `Player.getAttackStrengthScale(0.5)`: ticks since the last
// attack reset scaled by `20 / attack_speed`, clamped to 1.0. Driven by
// TICK_IDX so `/tick freeze` and tick lag freeze the recharge instead of
// drifting on wall-clock time.
fn melee_charge(me: &Arc<Client>, item: i64) -> f32 {
    let speed_eff = lk(&me.effs).iter().fold(1.0_f32, |speed, effect| {
        match effect.id {
            2 | 3 => speed * effects::effect_attribute_modifier(
                effect.id + 1, effect.amp, effects::EffectAttribute::AttackSpeed,
            ),
            _ => speed,
        }
    });
    let speed = melee_attack_speed(me, item) * f64::from(speed_eff.max(0.001));
    let delay_ticks = 20.0 / speed.max(0.001);
    let now_tick = TICK_IDX.load(Ordering::Relaxed);
    let held_slot = *lk(&me.held);
    let mut lm = lk(&me.last_melee);
    let wall_ticks =
        u64::try_from(lm.elapsed().as_millis() / u128::from(TICK_MS)).unwrap_or(u64::MAX);
    let mut map = lk(attack_tickers());
    let elapsed = match map.get(&me.eid) {
        // Ticker is live and the wall stamp is untouched: game ticks only.
        Some(st) if st.wall == Some(*lm) => {
            if st.held_slot == held_slot && st.item == item {
                now_tick.saturating_sub(st.tick)
            } else {
                // Held-item switch: vanilla resets the ticker, so zero ticks
                // have elapsed on the new item's clock.
                0
            }
        }
        // Ticker reset by `sync_main_hand_attack_ticker` (no wall stamp recorded yet).
        Some(st) if st.wall.is_none() => {
            if st.held_slot == held_slot && st.item == item {
                now_tick.saturating_sub(st.tick)
            } else {
                0
            }
        }
        // Out-of-band write of last_melee (or first attack): treat the wall
        // age as the tick age, so direct field writes still mean what they
        // used to mean for callers that never touch TICK_IDX.
        _ => wall_ticks,
    };
    let charge = ((elapsed as f64 + 0.5) / delay_ticks).clamp(0.0, 1.0) as f32;
    *lm = Instant::now();
    map.insert(
        me.eid,
        AttackTicker {
            tick: now_tick,
            held_slot,
            item,
            wall: Some(*lm),
        },
    );
    refresh_equip_attrs(me);
    charge
}
/// `#minecraft:undead` (1.21.1): every member Smite's +2.5/level bonus applies to.
const ENCHANT_TARGET_UNDEAD: &[&str] = &[
    "bogged",
    "drowned",
    "husk",
    "phantom",
    "skeleton",
    "skeleton_horse",
    "stray",
    "wither",
    "wither_skeleton",
    "zombie",
    "zombie_horse",
    "zombie_villager",
    "zombified_piglin",
    "zoglin",
];
/// `#minecraft:arthropod` (1.21.1): Bane of Arthropods' damage/slowdown family.
const ENCHANT_TARGET_ARTHROPOD: &[&str] =
    &["bee", "cave_spider", "endermite", "silverfish", "spider"];
/// `#minecraft:sensitive_to_impaling` (1.21.1) — the whole aquatic family. The
/// tag name differs from the issue's `#minecraft:aquatic` shorthand; the
/// membership is the same 12 rows vanilla lists.
const ENCHANT_TARGET_AQUATIC: &[&str] = &[
    "axolotl",
    "cod",
    "dolphin",
    "elder_guardian",
    "glow_squid",
    "guardian",
    "pufferfish",
    "salmon",
    "squid",
    "tadpole",
    "tropical_fish",
    "turtle",
];
fn enchant_target_in(etype: i64, names: &[&str]) -> bool {
    entity_spec_by_id(etype).is_some_and(|entity| {
        names.contains(&entity.name.strip_prefix("minecraft:").unwrap_or(""))
    })
}
fn enchantment_targets_undead(etype: i64) -> bool {
    enchant_target_in(etype, ENCHANT_TARGET_UNDEAD)
}
fn enchantment_targets_arthropod(etype: i64) -> bool {
    enchant_target_in(etype, ENCHANT_TARGET_ARTHROPOD)
}
fn enchantment_targets_aquatic(etype: i64) -> bool {
    enchant_target_in(etype, ENCHANT_TARGET_AQUATIC)
}
/// The three type-gated enchantments that pay flat damage: Smite (34) against
/// `#minecraft:undead`, Bane of Arthropods (1) against `#minecraft:arthropod`
/// and Impaling (15) against `#minecraft:sensitive_to_impaling`.
const ENCHANT_SMITE: i64 = 34;
const ENCHANT_BANE_OF_ARTHROPODS: i64 = 1;
const ENCHANT_IMPALING: i64 = 15;
/// One enchantment's `minecraft:damage` effect value: `2.5` per level
/// (`data/minecraft/enchantment/{smite,bane_of_arthropods,impaling}.json`, the
/// `add`/`linear` line every one of them carries).
const TYPED_ENCHANT_DAMAGE_PER_LEVEL: f32 = 2.5;

/// `EnchantmentHelper.modifyDamage`'s type-gated terms (1.21.1): every matching
/// enchantment on `comps` adds a flat `2.5 * level` to the hit. `Player.attack`
/// and `ThrownTrident.onHitEntity` both run this, so melee and thrown tridents
/// share the one formula.
fn typed_damage_bonus(comps: &Comps, etype: i64) -> f32 {
    [
        (ENCHANT_SMITE, enchantment_targets_undead(etype)),
        (ENCHANT_BANE_OF_ARTHROPODS, enchantment_targets_arthropod(etype)),
        (ENCHANT_IMPALING, enchantment_targets_aquatic(etype)),
    ]
    .into_iter()
    .filter(|&(_, applies)| applies)
    .map(|(enchant, _)| TYPED_ENCHANT_DAMAGE_PER_LEVEL * enchant_level(comps, enchant) as f32)
    .sum()
}
/// Facts `Player.attack` (1.21.1) evaluates for its critical-hit flag, captured
/// at swing time so the packet handler stays stateless.
#[derive(Clone, Copy, Debug, Default)]
struct CritContext {
    attack_charge: f32,
    fall_distance: f32,
    on_ground: bool,
    on_climbable: bool,
    in_water: bool,
    has_blindness: bool,
    is_passenger: bool,
    is_sprinting: bool,
    /// Vanilla requires `entity instanceof LivingEntity` — boats, item frames
    /// and other non-living entities never take a critical hit. (Armor stands
    /// *are* LivingEntity in vanilla and therefore can be.)
    target_is_living: bool,
}

/// Vanilla 1.21.1 `Player.attack` crit predicate (`cmx.e` offsets 264..335): a
/// charged falling blow that is not grounded, climbing, wet, blinded, riding, or
/// sprinting, against a living target. Sprint-hits pay knockback instead of the
/// 1.5x. Gliding is deliberately **not** in the predicate — none of the terms
/// reads `fallFlying`, so an elytra crit is legal in vanilla.
fn is_vanilla_critical_hit(ctx: &CritContext) -> bool {
    ctx.attack_charge > 0.9
        && ctx.fall_distance > 0.0
        && !ctx.on_ground
        && !ctx.on_climbable
        && !ctx.in_water
        && !ctx.has_blindness
        && !ctx.is_passenger
        && !ctx.is_sprinting
        && ctx.target_is_living
}

#[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
fn melee_critical_allowed(
    charge: f32,
    grounded: bool,
    falling: bool,
    // Kept in the signature for the placement/simulation callers. Vanilla
    // `Player.attack` has no `fallFlying` term, so a gliding player crits.
    _fall_flying: bool,
    sprinting: bool,
    in_water: bool,
    climbing: bool,
    blind: bool,
) -> bool {
    is_vanilla_critical_hit(&CritContext {
        attack_charge: charge,
        fall_distance: if falling { 1.0 } else { 0.0 },
        on_ground: grounded,
        on_climbable: climbing,
        in_water,
        has_blindness: blind,
        is_passenger: false,
        is_sprinting: sprinting,
        target_is_living: true,
    })
}

/// Vanilla `Player.attack` damage order (1.21.1): the attribute base is scaled
/// by `0.2 + 0.8 * charge^2`, the critical multiplier applies to that scaled
/// base only, and the enchantment bonus (`getDamageBonus`, scaled by a bare
/// `charge`) is added afterwards — a crit never multiplies Smite/Bane/Sharpness.
fn melee_hit_damage(base: f32, enchant_bonus: f32, charge: f32, critical: bool) -> f32 {
    melee_hit_damage_with_bonus(base, enchant_bonus, charge, critical, 0.0)
}

/// Exact `Player.attack` ordering: weapon/effect base is charge-scaled, the
/// mace smash bonus is added after that scale, the critical factor multiplies
/// only this base-plus-smash total, and enchantment damage (scaled by bare
/// charge) is added last.
fn melee_hit_damage_with_bonus(
    base: f32,
    enchant_bonus: f32,
    charge: f32,
    critical: bool,
    post_scale_bonus: f32,
) -> f32 {
    let scaled_base = base * (0.2 + 0.8 * charge * charge) + post_scale_bonus;
    let scaled_bonus = enchant_bonus * charge;
    scaled_base * if critical { 1.5 } else { 1.0 } + scaled_bonus
}
fn fire_aspect_duration_ticks(level: i64) -> i32 {
    server_ticks(80 * level.max(0) as u64) as i32
}
// Vanilla `Entity.baseTick` (`bsr.au`): fire deals 1 HP whenever
// `remainingFireTicks % 20 == 0`, not on the global world tick modulo.
fn fire_tick_update(remaining: i32, _tick: u64, fire_immune: bool) -> (i32, bool) {
    let period = (server_ticks(MOB_BURN_TICK_GT) as i32).max(1);
    let damage = remaining > 0 && remaining % period == 0 && !fire_immune;
    (remaining.saturating_sub(1).max(0), damage)
}

// ---------- per-mob fire ticks (issue #78) ----------
// `Entity.remainingFireTicks` keyed by entity id, held here rather than on the
// mob record so weapon ignition can never alias the creeper fuse countdown or
// the sunlight-burn refresh the environment tick owns. Values are server
// ticks, matching `fire_aspect_duration_ticks`/`fire_tick_update`.
static MOB_FIRE_TICKS: OnceLock<Mutex<EntityIntMap<u32>>> = OnceLock::new();
fn mob_fire_ticks() -> &'static Mutex<EntityIntMap<u32>> {
    MOB_FIRE_TICKS.get_or_init(Mutex::default)
}
/// Vanilla `Entity.igniteForTicks` (`bsr.g` offsets 0..13): only extends the
/// burn when the new duration exceeds the remaining ticks, without touching
/// `Mob.fuse` or `Mob.fire_ticks` bookkeeping owned elsewhere.
fn ignite_mob(eid: i32, ticks: u32) {
    if ticks == 0 {
        return;
    }
    let became_on_fire = {
        let mut map = lk(mob_fire_ticks());
        let entry = map.entry(eid).or_insert(0);
        let was_off = *entry == 0;
        if *entry < ticks {
            *entry = ticks;
        }
        was_off
    };
    if became_on_fire {
        sync_entity_fire_flag(eid, true);
    }
}
/// The mob's remaining weapon/environmental burn, in server ticks.
fn mob_fire_ticks_of(eid: i32) -> u32 {
    lk(mob_fire_ticks())
        .get(&eid)
        .copied()
        .unwrap_or(0)
}
/// Vanilla water/rain extinguish (`Entity.isInWaterOrRain`): clears the burn.
fn extinguish_mob_fire(eid: i32) {
    let was_on_fire = lk(mob_fire_ticks()).remove(&eid).is_some_and(|t| t > 0);
    if was_on_fire {
        sync_entity_fire_flag(eid, false);
    }
}
pub(crate) fn has_burning_mobs() -> bool {
    !lk(mob_fire_ticks()).is_empty()
}

pub(crate) fn is_mob_on_fire(eid: i32) -> bool {
    lk(mob_fire_ticks()).contains_key(&eid)
}

/// One server tick of burning on the map store: decrements cleanly, pays
/// `1.0` HP every `MOB_BURN_TICK_GT` game ticks, never damages a fire-immune
/// mob, and goes out in water or rain. Returns the fire damage for the tick.
/// The per-tick driver is `mob_fire_and_persistence_tick_step`.
pub(crate) fn tick_mob_fire(eid: i32, tick: u64, fire_immune: bool, wet: bool) -> bool {
    let (damage, extinguished) = {
        let mut map = lk(mob_fire_ticks());
        if wet {
            let was_on = map.remove(&eid).is_some_and(|t| t > 0);
            (false, was_on)
        } else {
            let Some(entry) = map.get_mut(&eid) else {
                return false;
            };
            let (remaining, damage) = fire_tick_update(*entry as i32, tick, fire_immune);
            if remaining > 0 {
                *entry = remaining as u32;
                (damage, false)
            } else {
                map.remove(&eid);
                (damage, true)
            }
        }
    };
    if extinguished {
        sync_entity_fire_flag(eid, false);
    }
    damage
}

/// Vanilla `LivingEntity.hurtCurrentlyUsedShield`: `1 + floor(amount)`
/// durability attempts, and only when the blocked hit is worth 3+.
fn vanilla_shield_attempts(damage: f32) -> i64 {
    if damage >= 3.0 {
        1 + damage.floor() as i64
    } else {
        0
    }
}
fn damage_shield_attempts(me: &Arc<Client>, attempts: i64) {
    let sh = name_to_item("shield").unwrap_or(-9);
    let slots = [45i16, 36 + *lk(&me.held)];
    let mut inv = lk(&me.inv);
    for slot in slots {
        let Some(st) = inv.get_mut(&slot) else {
            continue;
        };
        if st.0 != sh {
            continue;
        }
        if comp_get(&st.2, COMP_UNBREAKABLE).is_some() {
            return;
        }
        let unb = enchant_level(&st.2, 39);
        let maxd = comp_varint(&st.2, COMP_MAX_DAMAGE)
            .or_else(|| tool_max_damage(st.0))
            .unwrap_or(336);
        let mut add = 0i64;
        for _ in 0..attempts.max(0) {
            if unb == 0 || world_rng::next_u64().is_multiple_of((unb + 1) as u64) {
                add += 1
            }
        }
        let dmg = comp_varint(&st.2, COMP_DAMAGE).unwrap_or(0) + add;
        if dmg >= maxd {
            inv.remove(&slot);
        } else {
            comp_set_varint(&mut st.2, COMP_DAMAGE, dmg);
        }
        return;
    }
}

// ---------- VANILLA-COMBAT-2: missing 1.21.1 combat & survival parity ----------
//
// Wind-charge bursts (launch, fall reset, TRIGGER block interaction), the
// shield's 180° block arc with no raise-time term and its 100-tick axe
// disable, totem death protection with the void/`/kill` source exclusions, and
// trident Loyalty/Riptide/Channeling. Constants were read out of the 1.21.1
// server jar (`coh`/`cog`/`dcp`/`ddn`/`dco`, `cmx`, `buk`, `bsu`).

/// Which charge produced a wind burst — a thrown `WindCharge` item or the
/// Breeze's own `BreezeWindCharge` projectile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WindChargeKind {
    Player,
    Breeze,
}

/// The `Level.explode` arguments each charge supplies, plus the direct-hit
/// damage its `onHitEntity` pays (the burst itself always deals 0).
#[derive(Clone, Copy, Debug)]
struct WindChargeProfile {
    /// Explosion power; the launch reach is `radius * 2` (vanilla `hurtEntities`
    /// scans `power * 2`).
    radius: f64,
    /// `AdvancedExplosionDamageCalculator.getKnockbackMultiplier`.
    knockback_multiplier: f64,
    /// `onHitEntity` damage.
    #[cfg(all(test, megu_vanilla_data))]
    direct_hit_damage: f32,
}

/// `AbstractWindCharge.onHitEntity` (`cof.a` in the pinned jar): the hit entity
/// takes `fconst_1` — one point of `minecraft:wind_charge` damage — before the
/// charge bursts at its own position. Both charge kinds share the amount.
const WIND_CHARGE_DIRECT_HIT_DAMAGE: f32 = 1.0;

fn wind_charge_profile(kind: WindChargeKind) -> WindChargeProfile {
    match kind {
        // `coh` (`WindCharge`): explode power 1.2, `Optional.of(1.22f)` in the
        // `ddn` damage calculator, `ExplosionInteraction.TRIGGER`.
        WindChargeKind::Player => WindChargeProfile {
            radius: 1.2,
            knockback_multiplier: 1.22,
            #[cfg(all(test, megu_vanilla_data))]
            direct_hit_damage: WIND_CHARGE_DIRECT_HIT_DAMAGE,
        },
        // `cog` (`BreezeWindCharge`): explode power 3.0, same TRIGGER
        // interaction and an unmodified 1.0 knockback multiplier in 1.21.1.
        WindChargeKind::Breeze => WindChargeProfile {
            radius: 3.0,
            knockback_multiplier: 1.0,
            #[cfg(all(test, megu_vanilla_data))]
            direct_hit_damage: WIND_CHARGE_DIRECT_HIT_DAMAGE,
        },
    }
}

/// The wind-burst fall-distance reset: vanilla records the burst's Y so the
/// mace combo only counts the drop below it ("accumulates fall damage only
/// when falling below the Y level where the wind burst hit").
fn wind_charge_reset_fall(c: &Client, burst_y: f64) {
    if burst_y.is_finite() {
        *lk(&c.fall_from) = burst_y;
    }
}

/// `ExplosionInteraction.TRIGGER` on one block: non-iron doors, trapdoors and
/// fence gates flip `open`; levers flip `powered`; buttons press (the redstone
/// pass schedules the vanilla release); bells ring. Blocks held by a redstone
/// signal and the iron variants never move. Returns whether it triggered.
fn wind_charge_trigger_at(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let st = block_at_dim(dim, x, y, z);
    if st == 0 {
        return false;
    }
    let name = reg.name_of(st);
    let powered = reg
        .get_prop(st, "powered")
        .map(|p| p == "true")
        .unwrap_or(false);
    let set = |st2: u32, prop: &str, val: &str, px: i32, py: i32, pz: i32| -> bool {
        let nst = reg.with_prop(st2, prop, val);
        if nst == st2 {
            return false;
        }
        set_block_dim(dim, px, py, pz, nst);
        note_block_update_dim(dim, px, py, pz, nst);
        true
    };
    if is_lever_name(name) {
        return set(st, "powered", if powered { "false" } else { "true" }, x, y, z);
    }
    if reg.in_tag(st, "minecraft:buttons") || name.ends_with("_button") {
        return !powered && set(st, "powered", "true", x, y, z);
    }
    if is_bell_name(name) {
        if powered {
            return false;
        }
        bell_ring_dim(dim, (x, y, z));
        return true;
    }
    let iron_path = block_path(name);
    let iron = iron_path == "iron_door" || iron_path == "iron_trapdoor";
    let toggleable =
        name.ends_with("_door") || name.ends_with("_trapdoor") || name.ends_with("_fence_gate");
    if !toggleable || iron || powered {
        return false;
    }
    let opened = reg
        .get_prop(st, "open")
        .map(|v| v == "true")
        .unwrap_or(false);
    let val = if opened { "false" } else { "true" };
    let ok = set(st, "open", val, x, y, z);
    // `DoorBlock.setOpen` flips both halves, not just the half the burst hit.
    if ok && name.ends_with("_door") {
        for oy in [-1i32, 1] {
            let ost = block_at_dim(dim, x, y + oy, z);
            if reg.name_of(ost) == name {
                set(ost, "open", val, x, y + oy, z);
            }
        }
    }
    ok
}

/// The TRIGGER pass over the burst's block radius.
fn wind_charge_trigger_blocks(dim: DimId, impact: [f64; 3], radius: f64) -> usize {
    if !impact.iter().all(|v| v.is_finite()) || !radius.is_finite() {
        return 0;
    }
    let [bx, by, bz] = impact.map(|v| v.floor() as i32);
    let r = radius.ceil() as i32;
    let mut hits = 0;
    let mut visited_doors: HashSet<(i32, i32, i32)> = HashSet::new();
    for dx in -r..=r {
        for dy in -r..=r {
            for dz in -r..=r {
                if (dx * dx + dy * dy + dz * dz) as f64 > radius * radius + 1e-9 {
                    continue;
                }
                let pos = (bx + dx, by + dy, bz + dz);
                if visited_doors.contains(&pos) {
                    continue;
                }
                let is_door = breg().is_some_and(|reg| {
                    reg.name_of(block_at_dim(dim, pos.0, pos.1, pos.2))
                        .ends_with("_door")
                });
                if wind_charge_trigger_at(dim, pos.0, pos.1, pos.2) {
                    hits += 1;
                    if is_door {
                        visited_doors.insert(pos);
                        visited_doors.insert((pos.0, pos.1 - 1, pos.2));
                        visited_doors.insert((pos.0, pos.1 + 1, pos.2));
                    }
                    wind_charge_note_neighbors(dim, pos.0, pos.1, pos.2);
                }
            }
        }
    }
    hits
}

/// The `neighborUpdate` a triggered block sends to each face: adjacent note
/// blocks re-evaluate their instrument and the redstone signal, and a rising
/// edge plays the stored note — the vanilla `NoteBlock.neighborChanged` the
/// wind-burst toggle provokes. A played note also refreshes every allay in
/// the vanilla hearing radius.
fn wind_charge_note_neighbors(dim: DimId, x: i32, y: i32, z: i32) {
    let Some(reg) = breg() else {
        return;
    };
    let now = live_block_entity_time();
    for (dx, dy, dz) in [
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
        (0, 0, 1),
        (0, 0, -1),
    ] {
        let pos = (x + dx, y + dy, z + dz);
        if reg.name_of(block_at_dim(dim, pos.0, pos.1, pos.2)) != "minecraft:note_block" {
            continue;
        }
        if note_block_refresh_instrument_dim(dim, pos).is_none() {
            continue;
        }
        let has_signal = live_crafter_powered(reg, (dim, pos.0, pos.1, pos.2), now);
        let Some((_, played)) = note_block_power_dim(dim, pos, has_signal) else {
            continue;
        };
        if played {
            note_block_play_effect_dim(dim, pos);
        }
    }
}

/// Applies a wind-charge burst through the one blast owner: the charge's own
/// `Level.explode` arguments (power from the kind, `ExplosionInteraction.TRIGGER`,
/// no fire, the `GUST_EMITTER` particle pair, `shouldDamageEntity == false` and
/// the `1.22` knockback multiplier) plus the `WindCharge` boss gate. Because the
/// owner carries the launch inside `ClientboundExplodePacket`, the push is an
/// additive impulse the client adds to its own delta movement instead of the
/// velocity-replacing `0x5a` motion packet this path used before, and a mob is
/// pushed through the additive `mob_apply_knockback_impulse` instead of having
/// its position snapped by a teleport.
///
/// The thrower's fall distance still resets to the burst Y: that is
/// `WindCharge`-specific bookkeeping, not part of the blast.
fn wind_charge_burst(dim: DimId, kind: WindChargeKind, impact: [f64; 3], thrower_eid: i32) {
    let profile = wind_charge_profile(kind);
    let mut source = DamageSource::new("explosion");
    if thrower_eid >= 0 {
        source = source.with_cause(thrower_eid);
    }
    explode_level(
        &ExplosionSpec::new(
            dim,
            impact,
            profile.radius as f32,
            ExplosionInteraction::Trigger,
            source,
        )
        .without_entity_damage()
        .with_knockback_multiplier(profile.knockback_multiplier)
        .with_presentation(match kind {
            WindChargeKind::Player => EXPLOSION_PRESENTATION_WIND_CHARGE,
            WindChargeKind::Breeze => EXPLOSION_PRESENTATION_BREEZE_GUST,
        })
        .with_boss_hit(BossHit::WindCharge),
    );
    if thrower_eid >= 0 {
        for c in client_snapshot() {
            if c.eid == thrower_eid {
                wind_charge_reset_fall(&c, impact[1]);
                break;
            }
        }
    }
}

// ---------- mace smash (Density damage / Wind Burst launch) ----------

/// Effects from an accepted mace hit, applied by the combat tick.
struct MaceSmash {
    dim: DimId,
    target: i32,
    center: [f64; 3],
    origin: [f64; 3],
    level: i64,
    fall: f32,
}
static MACE_SMASHES: OnceLock<Mutex<HashMap<i32, MaceSmash>>> = OnceLock::new();
fn mace_smashes() -> &'static Mutex<HashMap<i32, MaceSmash>> {
    MACE_SMASHES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Vanilla `WindBurstEnchantment` (id 41): the wielder is flung `0.3 +
/// 0.9 * level` blocks upward — I=1.2, II=2.1, III=3.0.
/// Vanilla `MaceItem.getAttackDamageBonus` tier arithmetic. The 1.5-block
/// airborne check is a gate, not an offset subtracted from the fall distance:
/// falls through 3 blocks pay 4 per block, the next 5 pay 2 per block, and
/// every block after 8 pays 1.
pub fn mace_smash_bonus_damage(fall_blocks: f32) -> f32 {
    if fall_blocks <= 0.0 {
        0.0
    } else if fall_blocks <= 3.0 {
        4.0 * fall_blocks
    } else if fall_blocks <= 8.0 {
        12.0 + 2.0 * (fall_blocks - 3.0)
    } else {
        fall_blocks + 14.0
    }
}

/// Combined unenchanted smash and Density bonus for one qualifying hit.
pub fn mace_smash_damage_bonus(fall_blocks: f32, density_level: i32) -> f32 {
    if fall_blocks <= 1.5 {
        0.0
    } else {
        mace_smash_bonus_damage(fall_blocks)
            + density_smash_bonus_damage(density_level.max(0), fall_blocks)
    }
}

/// `CombatRules.getDamageAfterAbsorb` with Breach, then Resistance and the
/// protection-family EPF. The armor half is `breach_armor_effectiveness` over
/// the live armored points, so this path and `mob_melee_mitigate` share one
/// expression instead of respelling `1 - armor_dmg_factor - 0.15 * level`.
fn dmg_after_breach(c: &Client, raw: f32, kind: u8, breach_level: i64) -> f32 {
    let armor_effectiveness =
        breach_armor_effectiveness(player_armored_points(c, raw), breach_level);
    let arm = f64::from(raw) * (1.0 - armor_effectiveness);
    let resisted = arm * resistance_damage_factor(c);
    (resisted * (1.0 - 0.04 * enchant_epf(c, kind) as f64)) as f32
}

fn wind_burst_bounce_velocity(level: i64) -> f64 {
    // `wind_burst.json` lookup: I/II/III are exactly 1.2, 1.75 and 2.2.
    match level {
        1 => 1.2,
        2 => 1.75,
        3.. => 2.2,
        _ => 0.0,
    }
}

fn mace_attack_fall(me: &Client, item: i64) -> f32 {
    if item_to_name(item) != Some("mace") {
        return 0.0;
    }
    let (_, y, _, _, _, grounded) = *lk(&me.pos);
    if grounded || *lk(&me.fall_fly) {
        return 0.0;
    }
    (*lk(&me.fall_from) - y) as f32
}

/// Called after the victim accepts damage. Reset the fall immediately so a
/// second attack before the next combat tick cannot reuse it.
fn queue_mace_smash(me: &Client, held: &Stack, fall: f32, target: i32, center: [f64; 3]) {
    if fall <= 1.5 {
        return;
    }
    let (x, y, z, ..) = *lk(&me.pos);
    wind_charge_reset_fall(me, y);
    let smash = MaceSmash {
        dim: *lk(&me.dim),
        target,
        center,
        origin: [x, y, z],
        level: enchant_level(&held.2, 41),
        fall,
    };
    lk(mace_smashes()).insert(me.eid, smash);
}

/// Vanilla `MaceItem.getKnockbackPower`: `(3.5 - distance) * 0.7 * heavy *
/// (1 - generic.knockback_resistance)` over the 3D feet-to-feet distance, with
/// the push `(dir.x * power, 0.7, dir.z * power)` — the vertical component is
/// a constant and never sees the resistance factor.
fn mace_smash_impulse(
    center: [f64; 3],
    pos: [f64; 3],
    heavy: f64,
    knockback_resistance: f64,
) -> Option<[f64; 3]> {
    let dx = pos[0] - center[0];
    let dy = pos[1] - center[1];
    let dz = pos[2] - center[2];
    let distance = dx.hypot(dy).hypot(dz);
    let power = (3.5 - distance) * 0.7 * heavy * (1.0 - knockback_resistance);
    if power <= 0.0 {
        return None;
    }
    let length = distance.max(0.01);
    Some([dx / length * power, 0.7, dz / length * power])
}

/// Vanilla `Explosion.hurtEntities` knockback for the mace Wind Burst
/// enchantment: a knockback-only burst of radius 3.5 centered on the
/// attacker. `d14 = feet_distance / 3.5` gates inclusion (`<= 1`), the push
/// direction is the normalized `(dx, eye_y - cy, dz)` delta, and the strength
/// is `(1 - d14) * level_multiplier * (1 -
/// generic.explosion_knockback_resistance)` — every entity in range,
/// attacker and victim included. `seenPercent` is approximated as full, the
/// same simplification the wind-charge burst path already uses.
fn wind_burst_explosion_impulse(
    center: [f64; 3],
    target_pos: [f64; 3],
    target_eye_y: f64,
    level_multiplier: f64,
    explosion_knockback_resist: f64,
) -> Option<[f64; 3]> {
    const RADIUS: f64 = 3.5;
    let dx = target_pos[0] - center[0];
    let dz = target_pos[2] - center[2];
    let feet = (dx * dx + (target_pos[1] - center[1]).powi(2) + dz * dz).sqrt();
    if feet / RADIUS > 1.0 {
        return None;
    }
    let dy = target_eye_y - center[1];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len <= 1e-9 || !level_multiplier.is_finite() {
        return None;
    }
    let strength =
        (1.0 - feet / RADIUS) * level_multiplier * (1.0 - explosion_knockback_resist.clamp(0.0, 1.0));
    Some([dx / len * strength, dy / len * strength, dz / len * strength])
}

/// Record `impulse` as the mob's `deltaMovement` and move it through the same
/// collision sweep other entity motion uses, then broadcast the resulting
/// pose to tracking clients.
fn mob_apply_knockback_impulse(m: &Arc<Mob>, impulse: [f64; 3]) {
    let (x, y, z, yaw, pitch) = {
        let mut pos = lk(&m.pos);
        {
            let mut vel = lk(&m.vel);
            vel[0] += impulse[0];
            vel[1] += impulse[1];
            vel[2] += impulse[2];
        }
        let (width, height) = mob_dimensions(m.etype);
        let on_ground = mob_has_support_dim(m.dim, m.etype, pos.0, pos.1, pos.2);
        let (next, _) = step_entity_move_dim(
            m.dim,
            [pos.0, pos.1, pos.2],
            width,
            height,
            impulse,
            on_ground,
            0.6,
        );
        pos.0 = next[0];
        pos.1 = next[1];
        pos.2 = next[2];
        *pos
    };
    broadcast_seen(m.eid, |_| (0x70, entity_teleport(m.eid, x, y, z, yaw, pitch, true)));
}

fn mace_smash_pet_exempt(mob: &Arc<Mob>, attacker_uuid: [u8; 16]) -> bool {
    lk(live_mob_states())
        .get(&mob.eid)
        .and_then(|state| state.behavior.as_ref())
        .is_some_and(|behavior| match behavior {
            MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet) => {
                pet.owner == Some(attacker_uuid)
            }
            _ => false,
        })
}

fn wind_burst_apply(c: &Arc<Client>, smash: MaceSmash) {
    let heavy = if smash.fall > 5.0 { 2.0 } else { 1.0 };
    let attacker_uuid = c.uuid;
    let attacker_uuid_str = uuid_text(&attacker_uuid);
    let attacker_is_op = client_permission_level(c) >= 4;
    let attacker_team = p3b_team_of(&c.name);
    let nearby: Vec<_> = lk(mobs()).iter().cloned().collect();
    for m in nearby {
        if m.dim != smash.dim
            || m.eid == smash.target
            || mace_smash_pet_exempt(&m, attacker_uuid)
            || *lk(&m.hp) <= 0.0
        {
            continue;
        }
        let (x, y, z, ..) = *lk(&m.pos);
        if !attacker_is_op
            && !can_entity_be_pushed_or_lured(
                smash.dim,
                x.floor() as i32,
                z.floor() as i32,
                &attacker_uuid_str,
                false,
            )
        {
            continue;
        }
        let Some(impulse) = mace_smash_impulse(smash.center, [x, y, z], heavy, 0.0) else {
            continue;
        };
        // Record vanilla `deltaMovement`, then move this tick's impulse
        // through the same collision sweep other entity motion uses. The
        // old radial pulse rewrote the position directly, so a mob could
        // be shoved through a wall.
        mob_apply_knockback_impulse(&m, impulse);
    }
    // Nearby players are living entities for the radial pulse too. They receive
    // a velocity packet rather than a position rewrite; the attacker's own Wind
    // Burst launch below remains the only impulse the wielder gets.
    for player in client_snapshot() {
        if player.eid == c.eid
            || player.eid == smash.target
            || *lk(&player.dim) != smash.dim
            || player.is_spectator()
            || *lk(&player.hp) <= 0.0
            || (attacker_team.is_some()
                && attacker_team == p3b_team_of(&player.name))
        {
            continue;
        }
        let (x, y, z, ..) = *lk(&player.pos);
        let Some(impulse) = mace_smash_impulse(
            smash.center,
            [x, y, z],
            heavy,
            knockback_resist_of(&player),
        ) else {
            continue;
        };
        let packet = velocity_pkt(
            player.eid,
            (impulse[0] * 8000.0) as i16,
            (impulse[1] * 8000.0) as i16,
            (impulse[2] * 8000.0) as i16,
        );
        if let Ok(mut sock) = player.sock.lock() {
            let _ = send_packet(&mut sock, 0x5a, packet.clone());
        }
        broadcast_seen_ex(player.eid, player.eid, |_| (0x5a, packet.clone()));
    }
    // `MaceItem`'s smash: `levelEvent(null, 2013, pos, 750)` — the block-local
    // mace event, so `globalEvent=false` on the 64-block ring regardless of the
    // `globalSoundEvents` gamerule. The ring is measured from the block cell
    // the smash centre falls in, the same coordinate the packet carries.
    let [x, y, z] = smash.center;
    sync_local_world_event(
        smash.dim,
        x.floor() as i32,
        y.floor() as i32,
        z.floor() as i32,
        2013,
        750,
        -1,
    );
    if smash.level > 0 {
        // Vanilla `WindBurstEnchantment`: a knockback-only explosion of radius
        // 3.5 centered on the attacker, hitting every entity in range —
        // attacker and victim included — scaled by the per-level multiplier.
        let multiplier = wind_burst_bounce_velocity(smash.level);
        let burst_mobs: Vec<_> = lk(mobs()).iter().cloned().collect();
        for m in burst_mobs {
            if m.dim != smash.dim || *lk(&m.hp) <= 0.0 {
                continue;
            }
            let (mx, my, mz, ..) = *lk(&m.pos);
            if !attacker_is_op
                && !can_entity_be_pushed_or_lured(
                    smash.dim,
                    mx.floor() as i32,
                    mz.floor() as i32,
                    &attacker_uuid_str,
                    false,
                )
            {
                continue;
            }
            let eye = my + f64::from(entity_eye_height_1211(m.etype));
            let Some(impulse) = wind_burst_explosion_impulse(
                smash.origin,
                [mx, my, mz],
                eye,
                multiplier,
                0.0,
            ) else {
                continue;
            };
            mob_apply_knockback_impulse(&m, impulse);
        }
        for player in client_snapshot() {
            if *lk(&player.dim) != smash.dim
                || player.is_spectator()
                || *lk(&player.hp) <= 0.0
            {
                continue;
            }
            let (px, py, pz, ..) = *lk(&player.pos);
            let eye = client_eye_y(&player, smash.dim, px, py, pz);
            let Some(impulse) = wind_burst_explosion_impulse(
                smash.origin,
                [px, py, pz],
                eye,
                multiplier,
                explosion_knockback_resist_of(&player),
            ) else {
                continue;
            };
            let packet = velocity_pkt(
                player.eid,
                (impulse[0] * 8000.0) as i16,
                (impulse[1] * 8000.0) as i16,
                (impulse[2] * 8000.0) as i16,
            );
            if let Ok(mut sock) = player.sock.lock() {
                let _ = send_packet(&mut sock, 0x5a, packet.clone());
            }
            broadcast_seen_ex(player.eid, player.eid, |_| (0x5a, packet.clone()));
        }
        let power = wind_burst_bounce_strength(smash.level as i32, smash.fall, false);
        let [x, y, z] = smash.origin;
        let pulse = explosion_pkt_with_power(x, y, z, power, &[]);
        broadcast_near_packet(smash.dim, x, y, z, -1, 0x20, &pulse);
    }
}

// ---------- shield arc / axe disable ----------

/// `disableShield`/`ServerGamePacketListenerImpl` shield cooldown — 100 game
/// ticks (5s at 20 TPS).
const SHIELD_DISABLE_GT: u32 = 100;
/// Wall-clock form of the disable window the `shield_cd` timestamp tracks.
const SHIELD_DISABLE_DUR: Duration = Duration::from_secs(5);

/// eid -> the server tick the Riptide spin attack ends (`startAutoSpinAttack`).
static RIPTIDE_SPIN: OnceLock<Mutex<HashMap<i32, u64>>> = OnceLock::new();
fn riptide_spin() -> &'static Mutex<HashMap<i32, u64>> {
    RIPTIDE_SPIN.get_or_init(|| Mutex::new(HashMap::new()))
}
/// kind==1 (trident) projectile eids already seen on a tick (Riptide resolves
/// on first observation).
static TRIDENT_SEEN: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
fn trident_seen() -> &'static Mutex<HashSet<i32>> {
    TRIDENT_SEEN.get_or_init(|| Mutex::new(HashSet::new()))
}
/// kind==1 projectile eids currently in Loyalty return flight.
static TRIDENT_RETURNING: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
fn trident_returning() -> &'static Mutex<HashSet<i32>> {
    TRIDENT_RETURNING.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Per-tick state maintenance for this lane: prunes the eid-keyed lane maps
/// against the live client set.
fn combat2_state_tick() {
    let cls = client_snapshot();
    let mut live = HashSet::with_capacity(cls.len());
    for c in &cls {
        live.insert(c.eid);
    }
    lk(riptide_spin())
        .retain(|eid, _| live.contains(eid));
    {
        // Deliver the knockback and Wind Burst from accepted hits.
        let mut smashes = lk(mace_smashes());
        let mut drained = Vec::new();
        for c in &cls {
            if let Some(smash) = smashes.remove(&c.eid) {
                drained.push((Arc::clone(c), smash));
            }
        }
        smashes.retain(|eid, _| live.contains(eid));
        drop(smashes);
        for (c, smash) in drained {
            if *lk(&c.dim) == smash.dim {
                wind_burst_apply(&c, smash);
            }
        }
    }
    {
        // Both prune targets are usually empty on an idle server, and building
        // the live-mob set is O(live mobs) per tick. Read the two tables first,
        // one guard at a time, and skip the scan when neither can drop a row.
        let prune_last_hurt = !lk(mob_last_hurt_amount()).is_empty();
        let prune_effects = !lk(mob_effects()).is_empty();
        if prune_last_hurt || prune_effects {
            let live_mobs: HashSet<i32> = lk(mobs()).iter().map(|mob| mob.eid).collect();
            if prune_last_hurt {
                let mut last_hurt = lk(mob_last_hurt_amount());
                last_hurt.retain(|eid, _| live_mobs.contains(eid));
                bound_mob_last_hurt_amount(&mut last_hurt);
            }
            if prune_effects {
                let mut effects = lk(mob_effects());
                effects.retain(|eid, _| live_mobs.contains(eid));
                bound_mob_effects(&mut effects);
            }
        }
    }
    tick_mob_effects_step();
    spin_attack_step();
    wind_charge_projectile_step();
    fireworks_step();
}

/// `LivingEntity.aiStep`'s auto-spin tick: one spin tick per server tick for
/// every player a Riptide release armed. The swept box is the box the player
/// held at the previous tick joined with the current one — vanilla calls
/// `checkAutoSpinAttack(aabb, getBoundingBox())` — and the first living mob it
/// catches takes `autoSpinAttackDmg` (8.0) through the same armor/resistance
/// pipeline as a melee hit, is pushed away from the spinner, and ends the spin.
fn spin_attack_step() {
    let now = TICK_IDX.load(Ordering::Relaxed);
    let expired: Vec<i32> = {
        let mut spins = lk(riptide_spin());
        let expired: Vec<i32> = spins
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(eid, _)| *eid)
            .collect();
        for eid in &expired {
            spins.remove(eid);
        }
        expired
    };
    // A finished spin clears `DATA_LIVING_ENTITY_FLAGS` bit 4 once.
    if !expired.is_empty() {
        for c in client_snapshot() {
            if expired.contains(&c.eid) {
                broadcast_spin_flags(&c, false);
            }
        }
    }
    let armed: Vec<Arc<Client>> = {
        let spins = lk(riptide_spin());
        client_snapshot()
            .into_iter()
            .filter(|c| spins.contains_key(&c.eid))
            .collect()
    };
    if armed.is_empty() {
        return;
    }
    let live_mobs = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut mob_dead: Vec<(i32, i64, f64, f64, f64)> = Vec::new();
    for spinner in armed {
        let dim = *lk(&spinner.dim);
        let (px, py, pz, ..) = *lk(&spinner.pos);
        let (lx, ly, lz) = *lk(&spinner.lastp);
        let (half_w, height) = if *lk(&spinner.sneaking) {
            (0.3, 1.5)
        } else {
            (0.3, 1.8)
        };
        let swept_min = [px.min(lx) - half_w, py.min(ly), pz.min(lz) - half_w];
        let swept_max = [
            px.max(lx) + half_w,
            py.max(ly) + height,
            pz.max(lz) + half_w,
        ];
        let mut hit = false;
        for m in live_mobs.iter().filter(|m| m.dim == dim) {
            // `iter().filter()` hands out `&&Arc<Mob>`; one coercion keeps the
            // helpers below on their `&Mob`/`&Arc<Mob>` contracts.
            let m: &Arc<Mob> = m;
            let (mx, my, mz, ..) = *lk(&m.pos);
            let (mw, mh) = entity_dimensions_1211(m.etype);
            let half = f64::from(mw) / 2.0;
            let inside = swept_min[0] <= mx + half
                && swept_max[0] >= mx - half
                && swept_min[1] <= my + f64::from(mh)
                && swept_max[1] >= my
                && swept_min[2] <= mz + half
                && swept_max[2] >= mz - half;
            if !inside || !live_mob_hit_allowed(m, spinner.eid, BossHit::Other, MobLootDirect::Attacker) {
                continue;
            }
            let Some(accepted) = mob_melee_hurt_gate(m, TRIDENT_SPIN_DAMAGE) else {
                continue;
            };
            let accepted = live_wolf_armor_absorb(m, "player_attack", accepted);
            let damage = mob_melee_mitigate(m, accepted, 0);
            let mut health = lk(&m.hp);
            if *health <= 0.0 {
                continue;
            }
            *health -= damage;
            let dead = *health <= 0.0;
            drop(health);
            execute_note_last_attacker(m.eid, spinner.eid);
            mob_hurt_sound_eid(m.eid);
            // `LivingEntity.knockback(0.4, dx, dz)` away from the spinner.
            let (dx, dz) = (mx - px, mz - pz);
            let len = (dx * dx + dz * dz).sqrt().max(1e-9);
            mob_apply_knockback_impulse(m, [dx / len * 0.4, 0.4, dz / len * 0.4]);
            if dead {
                mob_dead.push((m.eid, m.etype, mx, my, mz));
            }
            hit = true;
            break;
        }
        if hit {
            lk(riptide_spin()).remove(&spinner.eid);
            broadcast_spin_flags(&spinner, false);
        }
    }
    for (deid, etype, mx, my, mz) in mob_dead {
        kill_mob(deid, etype, mx, my, mz);
    }
}

/// Move each in-flight firework and detonate it when its component-derived
/// fuse expires. Vanilla firework explosions damage entities only — they do
/// not break blocks.
fn fireworks_step() {
    let mut expired = Vec::new();
    {
        let mut fws = lk(fireworks());
        for f in fws.iter_mut() {
            f.ttl -= 1;
            f.x += f.dx;
            f.y += f.dy;
            f.z += f.dz;
            if f.ttl <= 0 {
                expired.push((f.eid, f.owner, f.x, f.y, f.z, f.explosions));
            }
        }
        fws.retain(|f| !expired.iter().any(|(e, ..)| *e == f.eid));
    }
    for (eid, owner, x, y, z, explosions) in expired {
        let fdim = entity_dim_of(eid);
        clear_entity_dim(eid);
        firework_explode(fdim, x, y, z, explosions, owner);
        broadcast_seen_destroy(eid);
    }
    // Vanilla `FireworkRocketEntity.tick` for `/summon minecraft:firework_rocket`:
    // increments `Life` every tick and explodes + discards once `Life > LifeTime`.
    let summoned_rockets: Vec<(i32, DimId, f64, f64, f64)> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| etype_is(m.etype, "firework_rocket"))
        .map(|m| {
            let (x, y, z, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
            (m.eid, m.dim, x, y, z)
        })
        .collect();
    let mut summoned_expired = Vec::new();
    if !summoned_rockets.is_empty() {
        let mut extras = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (eid, dim, x, y, z) in summoned_rockets {
            let (cur_life, lifetime) = with_entity_key(eid, |key| {
                (
                    extras
                        .get(key)
                        .and_then(|t| t.get("Life"))
                        .and_then(data_nbt_f64)
                        .map_or(0i32, |v| v as i32),
                    extras
                        .get(key)
                        .and_then(|t| t.get("LifeTime"))
                        .and_then(data_nbt_f64)
                        .map_or(0i32, |v| v as i32),
                )
            });
            // Vanilla `FireworkRocketEntity.tick` checks `life > lifetime` BEFORE
            // incrementing `life`, so a freshly summoned rocket (`Life: 0, LifeTime: 0`)
            // survives its first tick and explodes on the second.
            if cur_life > lifetime {
                with_entity_key(eid, |key| extras.remove(key));
                summoned_expired.push((eid, dim, x, y, z));
            } else {
                let next_life = cur_life.saturating_add(1);
                // The record exists from the summon onward, so the steady state
                // updates it in place instead of paying an owned key for `entry`.
                let in_place = with_entity_key(eid, |key| match extras.get_mut(key) {
                    Some(ExecTag::Compound(fields)) => {
                        fields
                            .insert(crate::nbt::NbtString::text("Life"), ExecTag::Int(next_life));
                        true
                    }
                    Some(_) => true,
                    None => false,
                });
                if !in_place {
                    let mut fields = std::collections::BTreeMap::new();
                    fields.insert(crate::nbt::NbtString::text("Life"), ExecTag::Int(next_life));
                    extras.insert(format!("e:{eid}"), ExecTag::Compound(fields));
                }
            }
        }
    }
    for (eid, dim, x, y, z) in summoned_expired {
        let _ = remove_live_mob(eid);
        with_entity_key(eid, |key| tags().lock().unwrap_or_else(|e| e.into_inner()).remove(key));
        firework_explode(dim, x, y, z, 0, -1);
        broadcast_seen_destroy(eid);
    }
}

fn firework_damage_base(explosions: i64) -> f32 {
    // 1.21.1 bytecode adds two damage per star to the five-damage base.
    (5.0 + 2.0 * explosions.max(0) as f64) as f32
}

/// Vanilla `FireworkRocketEntity.explode`: `5 + 2 * stars` damage inside
/// a five-block radius, scaled by distance and requiring collision visibility
/// to the feet or midpoint. Fireworks never break blocks.
fn firework_explode(dim: DimId, x: f64, y: f64, z: f64, explosions: i64, owner: i32) {
    // `FireworkRocketEntity.explode` builds its `ClientboundExplodePacket` by
    // hand rather than through `Level.explode` (it applies the star damage
    // itself), with power 5.0 and `ExplosionInteraction.NONE` — the `KEEP`
    // block interaction: no cells are removed and the client draws the small
    // particle whatever the power.
    let packet = explosion_pkt(
        x,
        y,
        z,
        5.0,
        &[],
        ExplosionBlockInteraction::Keep,
        EXPLOSION_PRESENTATION_DEFAULT,
        [0.0; 3],
    );
    broadcast_near(dim, x, y, z, -1, |_c| (0x20, packet.clone()));
    if explosions <= 0 {
        return;
    }
    let base_power = firework_damage_base(explosions);
    let firework_visible = |target: [f64; 3], height: f64| {
        [0.0, 0.5].into_iter().any(|part| {
            !collider_ray_hit(
                dim,
                [x, y, z],
                [target[0], target[1] + height * part, target[2]],
            )
        })
    };
    let scaled_damage = |distance: f64| {
        base_power * ((5.0 - distance) / 5.0).max(0.0).sqrt() as f32
    };
    let cls = client_snapshot();
    let owner_is_player = owner >= 0 && cls.iter().any(|p| p.eid == owner);
    let pvp_allowed = !owner_is_player || effective_pvp_enabled(dim.dimension_id());
    for cl in &cls {
        if *lk(&cl.dim) != dim {
            continue;
        }
        let direct_owner = cl.eid == owner;
        if !direct_owner && !pvp_allowed {
            continue;
        }
        let (px, py, pz, ..) = *lk(&cl.pos);
        let dd = ((px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2)).sqrt();
        // Vanilla hurts the shooter for the unscaled star damage first, then
        // excludes that entity from the nearby-entity sweep.
        if (direct_owner
            || (dd < 5.0 && firework_visible([px, py, pz], 1.8)))
            && !matches!(*lk(&cl.gm), 1 | 3)
        {
            let raw = if direct_owner { base_power } else { scaled_damage(dd) };
            // Mod-suite `EntityDamagePre`: a cancelled/rewritten hit skips
            // or reshapes this player's share of the blast.
            let Some(raw) = live_mod_entity_damage_pre(raw) else {
                continue;
            };
            let Some((accepted, _)) = damage_after_invulnerability(cl, raw) else {
                continue;
            };
            let source = if owner >= 0 {
                DamageSource::new("fireworks").with_cause(owner)
            } else {
                DamageSource::new("fireworks")
            };
            player_hurt_apply(cl, accepted, &source, Some(raw));
        }
    }
    for mob in lk(mobs()).iter() {
        if mob.dim != dim {
            continue;
        }
        let (mx, my, mz, ..) = *lk(&mob.pos);
        let dd = ((mx - x).powi(2) + (my - y).powi(2) + (mz - z).powi(2)).sqrt();
        let (_, mob_height) = entity_dimensions_1211(mob.etype);
        let direct_owner = mob.eid == owner;
        if direct_owner || (dd < 5.0 && firework_visible([mx, my, mz], f64::from(mob_height))) {
            let amount = if direct_owner { base_power } else { scaled_damage(dd) };
            // Mod-suite `EntityDamagePre` for blast-damaged mobs.
            let Some(dmg) = live_mod_entity_damage_pre(amount) else {
                continue;
            };
            let Some(accepted) = mob_melee_hurt_gate(mob, dmg) else {
                continue;
            };
            let accepted = live_wolf_armor_absorb(mob, "fireworks", accepted);
            let dmg = mob_mitigate_damage(mob, accepted, 2, 0);
            let mut hp = lk(&mob.hp);
            *hp = (*hp - dmg).max(0.0);
            drop(hp);
            execute_note_last_attacker(mob.eid, owner);
        }
    }
}

/// Per-mob age for `wind_charge`/`breeze_wind_charge` projectile entities.
fn wind_charge_ages() -> &'static Mutex<HashMap<i32, u16>> {
    static AGES: OnceLock<Mutex<HashMap<i32, u16>>> = OnceLock::new();
    AGES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Optional thrower entity id for thrown `wind_charge` projectiles so they do
/// not collide with their own thrower on spawn and can credit fall-reset/damage.
fn wind_charge_throwers() -> &'static Mutex<HashMap<i32, i32>> {
    static THROWERS: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    THROWERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn retain_wind_charge_throwers(seen: &HashSet<i32>) {
    lk(wind_charge_throwers()).retain(|eid, _| seen.contains(eid));
}

/// `AbstractWindCharge.onHitEntity`: the first living entity one charge meets
/// takes `WIND_CHARGE_DIRECT_HIT_DAMAGE` of `minecraft:wind_charge` damage —
/// through the same hurt window, wolf armor, armor/resistance pipeline as any
/// other hit — and the charge bursts where it struck. Returns whether anything
/// was hit, so the caller bursts once.
///
/// The victim is resolved before any of that runs: `mobs()` is a plain `Mutex`
/// and the death path (`mob_env_die` -> `remove_live_mob`) takes it again.
fn wind_charge_strike_entity(
    dim: DimId,
    self_eid: i32,
    at: [f64; 3],
    thrower_eid: i32,
) -> bool {
    let victim = {
        let mobs = lk(mobs());
        mobs.iter()
            .filter(|m| m.eid != self_eid && m.dim == dim && *lk(&m.hp) > 0.0)
            .find(|m| {
                let (mx, my, mz, ..) = *lk(&m.pos);
                let (width, height) = entity_dimensions_1211(m.etype);
                let half = f64::from(width) / 2.0;
                mx - half <= at[0]
                    && at[0] <= mx + half
                    && my <= at[1]
                    && at[1] <= my + f64::from(height)
                    && mz - half <= at[2]
                    && at[2] <= mz + half
            })
            .cloned()
    };
    if let Some(m) = victim {
        if live_mob_hit_allowed(&m, thrower_eid, BossHit::WindCharge, MobLootDirect::Projectile) {
            if let Some(raw) = live_mod_entity_damage_pre(WIND_CHARGE_DIRECT_HIT_DAMAGE) {
                if let Some(accepted) = mob_melee_hurt_gate(&m, raw) {
                    let accepted = live_wolf_armor_absorb(&m, "wind_charge", accepted);
                    let damage = mob_melee_mitigate(&m, accepted, 0);
                    let (mx, my, mz, ..) = *lk(&m.pos);
                    let hp = {
                        let mut h = lk(&m.hp);
                        *h -= damage;
                        *h
                    };
                    execute_note_last_attacker(m.eid, thrower_eid);
                    broadcast_seen(m.eid, |_c| (0x24, hurt_anim(m.eid)));
                    mob_hurt_sound_eid(m.eid);
                    if hp <= 0.0 {
                        // `WindCharge.onHitEntity` damages through
                        // `level.damageSources().windCharge(this, thrower)`, so the
                        // thrower is the killing source's attacker even though this
                        // lane is the environmental death lane.
                        let source = if thrower_eid > 0 {
                            DamageSource::new("wind_charge").with_cause(thrower_eid)
                        } else {
                            DamageSource::new("wind_charge")
                        };
                        record_mob_loot_damage_source(m.eid, &source);
                        mob_env_die(m.eid, m.etype, mx, my, mz, *lk(&m.fire_ticks) > 0);
                    }
                }
            }
        }
        return true;
    }
    let cls = client_snapshot();
    let thrower_is_player = thrower_eid >= 0 && cls.iter().any(|p| p.eid == thrower_eid);
    if thrower_is_player && !effective_pvp_enabled(dim.dimension_id()) {
        return false;
    }
    for c in &cls {
        if *lk(&c.dim) != dim || matches!(*lk(&c.gm), 1 | 3) || c.eid == thrower_eid {
            continue;
        }
        let (px, py, pz, ..) = *lk(&c.pos);
        let eye = f64::from(player_eye_height_for_state(
            *lk(&c.sneaking),
            *lk(&c.fall_fly),
            client_abilities_flying_bit(c.eid),
        ));
        if !(px - 0.3 <= at[0]
            && at[0] <= px + 0.3
            && py <= at[1]
            && at[1] <= py + eye
            && pz - 0.3 <= at[2]
            && at[2] <= pz + 0.3)
        {
            continue;
        }
        let Some(raw) = live_mod_entity_damage_pre(WIND_CHARGE_DIRECT_HIT_DAMAGE) else {
            continue;
        };
        let eval = evaluate_shield_block(&shield_hit_ctx(c, at, raw));
        if eval.blocked && client_is_blocking(c) {
            damage_shield_attempts(c, eval.durability_attempts);
            play_world_sound(
                dim,
                "item.shield.block",
                SOUND_SOURCE_PLAYERS,
                px,
                py,
                pz,
                1.0,
                0.9,
            );
            return true;
        }
        let Some((accepted, _)) = damage_after_invulnerability(c, raw) else {
            continue;
        };
        player_hurt_apply(
            c,
            accepted,
            &DamageSource::new("wind_charge"),
            Some(accepted),
        );
        return true;
    }
    false
}

/// Wind-charge projectiles (`wind_charge`, `breeze_wind_charge`) spawned by
/// `/summon` or a spawn egg live in the mob store: they are entities, not AI
/// mobs, and the generic velocity pass already moves them. Burst each charge
/// on the first entity it meets (`onHitEntity`, which pays the direct hit),
/// on the first solid-block contact, or after its vanilla 200-tick lifetime.
fn wind_charge_projectile_step() {
    let player_charge = name_to_etype("wind_charge");
    let breeze_charge = name_to_etype("breeze_wind_charge");
    let Some(reg) = breg() else {
        return;
    };
    // Snapshot the charges before any per-charge work: both the direct hit and
    // the burst take the mob table again.
    struct WindChargeSnapshot {
        eid: i32,
        dim: DimId,
        kind: WindChargeKind,
        at: [f64; 3],
        yaw: f32,
        pitch: f32,
        vel: [f64; 3],
    }
    let charges: Vec<WindChargeSnapshot> = {
        let mobs = lk(mobs());
        mobs.iter()
            .filter_map(|mob| {
                let kind = if Some(mob.etype) == player_charge {
                    WindChargeKind::Player
                } else if Some(mob.etype) == breeze_charge {
                    WindChargeKind::Breeze
                } else {
                    return None;
                };
                let (x, y, z, yaw, pitch) = *lk(&mob.pos);
                let vel = *lk(&mob.vel);
                Some(WindChargeSnapshot {
                    eid: mob.eid,
                    dim: mob.dim,
                    kind,
                    at: [x, y, z],
                    yaw,
                    pitch,
                    vel,
                })
            })
            .collect()
    };
    let mut bursts = Vec::new();
    let mut seen = HashSet::new();
    for WindChargeSnapshot {
        eid,
        dim,
        kind,
        at,
        yaw,
        pitch,
        vel,
    } in charges
    {
        let thrower_eid = lk(wind_charge_throwers()).get(&eid).copied().unwrap_or(-1);
        let mut hit_entity = wind_charge_strike_entity(dim, eid, at, thrower_eid);
        let mut hit_solid = !hit_entity
            && reg.is_solid(block_at_dim(
                dim,
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ));
        let mut cur = at;
        if !hit_entity && !hit_solid {
            let speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
            if speed.is_finite() && speed > 1e-6 {
                let steps = ((speed / 0.25).ceil() as usize).clamp(1, 16);
                let inv = 1.0 / (steps as f64);
                for _ in 0..steps {
                    cur = [
                        cur[0] + vel[0] * inv,
                        cur[1] + vel[1] * inv,
                        cur[2] + vel[2] * inv,
                    ];
                    if wind_charge_strike_entity(dim, eid, cur, thrower_eid) {
                        hit_entity = true;
                        break;
                    }
                    if reg.is_solid(block_at_dim(
                        dim,
                        cur[0].floor() as i32,
                        cur[1].floor() as i32,
                        cur[2].floor() as i32,
                    )) {
                        hit_solid = true;
                        break;
                    }
                }
            }
        }
        let expired = {
            let mut ages = lk(wind_charge_ages());
            let age = ages.entry(eid).or_insert(0);
            *age = age.saturating_add(1);
            let expired = *age >= 200;
            if hit_entity || hit_solid || expired {
                ages.remove(&eid);
            }
            expired
        };
        if hit_entity || hit_solid || expired {
            let charge = {
                let mobs = lk(mobs());
                mobs.iter().find(|m| m.eid == eid).cloned()
            };
            if let Some(charge) = charge {
                *lk(&charge.hp) = 0.0;
            }
            bursts.push((dim, kind, cur, thrower_eid));
        } else {
            if cur != at {
                let charge = {
                    let mobs = lk(mobs());
                    mobs.iter().find(|m| m.eid == eid).cloned()
                };
                if let Some(charge) = charge {
                    *lk(&charge.pos) = (cur[0], cur[1], cur[2], yaw, pitch);
                }
            }
            seen.insert(eid);
        }
    }
    lk(wind_charge_ages()).retain(|eid, _| seen.contains(eid));
    retain_wind_charge_throwers(&seen);
    for (dim, kind, impact, thrower_eid) in bursts {
        wind_charge_burst(dim, kind, impact, thrower_eid);
    }
}

/// The attack a shield may block: blocker's cooldown, the damage-source gate,
/// the two horizontal direction vectors, the attacker disable data and the raw
/// damage (for the durability calc). `isBlocking()` itself requires 5 ticks of
/// active block use, so `shield_hit_ctx` folds `client_is_blocking` in.
#[derive(Clone, Copy, Debug)]
struct ShieldAttackCtx {
    /// A previous 100-tick disable is still running.
    cooldown_active: bool,
    /// `DamageTypeTags.BYPASSES_SHIELD` — nothing blocks it.
    unblockable: bool,
    /// Horizontal unit view vector of the blocker.
    look: [f64; 2],
    /// Horizontal unit vector blocker -> damage source.
    to_attacker: [f64; 2],
    /// `LivingEntity.canDisableShield` — the attacker's main-hand item is an
    /// axe, which disables the shield outright with no roll.
    attacker_can_disable: bool,
    /// Raw incoming damage for the `hurtCurrentlyUsedShield` durability calc.
    damage: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ShieldBlock {
    blocked: bool,
    /// `1 + floor(damage)` when damage >= 3 else 0 (`hurtCurrentlyUsedShield`).
    durability_attempts: i64,
    /// `Some(100)` when `disableShield` arms the 100-tick cooldown.
    disable_ticks: Option<u32>,
}

/// `LivingEntity.isDamageSourceBlocked` + `blockUsingShield`: the frontal
/// 180° hemisphere (`dot(look_xz, to_attacker_xz) > 0`), the unblockable-source
/// and running-cooldown gates, the main-hand-axe disable and the shield
/// durability math. The pinned `btn.f` bytecode (offsets 0..126) has no
/// `getTicksUsingItem` term, so an active shield blocks immediately.
fn evaluate_shield_block(ctx: &ShieldAttackCtx) -> ShieldBlock {
    let miss = ShieldBlock {
        blocked: false,
        durability_attempts: 0,
        disable_ticks: None,
    };
    if ctx.unblockable || ctx.cooldown_active {
        return miss;
    }
    let dot = ctx.look[0] * ctx.to_attacker[0] + ctx.look[1] * ctx.to_attacker[1];
    if dot.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return miss;
    }
    let durability_attempts = vanilla_shield_attempts(ctx.damage);
    // `LivingEntity.canDisableShield` is `getWeaponItem().getItem() instanceof
    // AxeItem` and `Player.blockedByShield` then calls `disableShield`, which
    // arms the full 100-tick `Items.SHIELD` cooldown unconditionally: no
    // chance roll, no Efficiency or sprinting term.
    let disable_ticks = ctx.attacker_can_disable.then_some(SHIELD_DISABLE_GT);
    ShieldBlock {
        blocked: true,
        durability_attempts,
        disable_ticks,
    }
}

/// Verifies that `c` actually holds a `minecraft:shield` item in either the
/// offhand (slot 45) or currently selected mainhand hotbar slot.
fn client_holds_shield(c: &Client) -> bool {
    let Some(shield_id) = name_to_item("shield") else {
        return false;
    };
    let main_slot = 36 + (*lk(&c.held)).clamp(0, 8);
    let inv = lk(&c.inv);
    [45i16, main_slot]
        .into_iter()
        .any(|slot| inv.get(&slot).is_some_and(|st| st.0 == shield_id && st.1 > 0))
}

const SHIELD_RAISE_DELAY_GT: u64 = 5;
fn client_is_blocking(c: &Client) -> bool {
    if !*lk(&c.blocking) {
        return false;
    }
    let start = item_use_start_ticks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&c.eid)
        .copied();
    start.is_some_and(|t| TICK_IDX.load(Ordering::Relaxed).saturating_sub(t) >= server_ticks(SHIELD_RAISE_DELAY_GT))
}
/// Builds the pure attack context for a hit on `c` from `attacker`: the
/// wall-clock cooldown flag and the two horizontally-normalized direction
/// vectors vanilla compares.
fn shield_hit_ctx(c: &Client, attacker: [f64; 3], damage: f32) -> ShieldAttackCtx {
    let (px, _, pz, yaw, _, _) = {
        let p = lk(&c.pos);
        *p
    };
    let yr = (yaw as f64).to_radians();
    // Vanilla getViewVector horizontal projection: (-sin yaw, cos yaw).
    let look_raw = [-yr.sin(), yr.cos()];
    let ln = (look_raw[0] * look_raw[0] + look_raw[1] * look_raw[1]).sqrt();
    let look = if ln > 1e-9 {
        [look_raw[0] / ln, look_raw[1] / ln]
    } else {
        [0.0, 1.0]
    };
    let to_raw = [attacker[0] - px, attacker[2] - pz];
    let tn = (to_raw[0] * to_raw[0] + to_raw[1] * to_raw[1]).sqrt();
    let to_attacker = if tn > 1e-9 {
        [to_raw[0] / tn, to_raw[1] / tn]
    } else {
        [0.0, 0.0]
    };
    ShieldAttackCtx {
        cooldown_active: lk(&c.shield_cd).elapsed() <= SHIELD_DISABLE_DUR,
        unblockable: !client_holds_shield(c) || !client_is_blocking(c),
        look,
        to_attacker,
        attacker_can_disable: false,
        damage,
    }
}

/// Vanilla `LivingEntity.canDisableShield()` (`btn.fK` in the pinned 1.21.1
/// mappings): `getMainHandItem().getItem() instanceof AxeItem`. It is a
/// held-item predicate with no mob-type term, so the answer follows the loadout:
/// a zombie that picked an axe up disables a shield, and a Vindicator whose axe
/// was replaced by a stick does not.
///
/// The axe class is the `#minecraft:axes` tag [`vanilla_tool_kind`] reads — the
/// same item set `AxeItem` covers in the pinned registry, resolved through the
/// mounted packs so a pack that extends the tag reaches this answer too.
///
/// `Warden.canDisableShield()` (`cmb.fK`) is the only override in the jar and
/// returns `iconst_1`, i.e. the warden disables a shield with an empty hand.
fn mob_can_disable_shield(mob: &Mob) -> bool {
    mob_disable_shield_without_a_weapon(mob.etype) || mob_main_hand_is_axe(mob)
}

/// DEBT (AGENTS.md exception): `Warden.canDisableShield`'s constant-`true`
/// override is a method body on the class, so no datapack or item file carries
/// it. The owner is the per-class `canDisableShield` override set, and the missing
/// extractor is a `can_disable_shield` column of
/// `assets/vanilla_world_facts_1211.json#entity_types` (lane MA-1's artefact).
/// Until that column lands this names the single overriding class from the
/// pinned `cmb` bytecode — it is not a mob-family guess.
fn mob_disable_shield_without_a_weapon(etype: i64) -> bool {
    entity_spec_by_name("warden").is_some_and(|spec| spec.id == etype)
}

/// A mob's live `EquipmentSlot.MainHand` stack. `mob_equipment` (`play_protocol.rs`)
/// is filled by `mob_equipment_packet` when the entity's spawn packets are built,
/// so an absent entry means the loadout was never announced: vanilla's empty
/// main hand, which cannot disable a shield.
fn mob_main_hand_stack(mob: &Mob) -> Stack {
    mob_equipment()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
        .map(|eq| eq.get(EquipmentSlot::MainHand).clone())
        .unwrap_or_default()
}

/// `getMainHandItem().getItem() instanceof AxeItem`.
fn mob_main_hand_is_axe(mob: &Mob) -> bool {
    vanilla_tool_kind(mob_main_hand_stack(mob).0) == TOOL_KIND_AXE
}

/// `Player.disableShield`: arm the 100-tick cooldown, stop using the item and
/// broadcast Entity Event 30 (shield break sound/animation) to trackers.
fn apply_shield_disable(c: &Client) {
    *lk(&c.blocking) = false;
    c.eat_start.lock().unwrap_or_else(|e| e.into_inner()).take();
    c.bow_draw.lock().unwrap_or_else(|e| e.into_inner()).take();
    item_use_start_ticks().lock().unwrap_or_else(|e| e.into_inner()).remove(&c.eid);
    let _ = stop_active_item_use(c);
    *lk(&c.shield_cd) = Instant::now();
    if let Some(shield_id) = name_to_item("shield") {
        let mut cp = Vec::new();
        write_varint(&mut cp, shield_id);
        write_varint(&mut cp, 100);
        let _ = send_packet(&mut lk(&c.sock), 0x17, cp);
    }
    let event = entity_event_pkt(c.eid, 30);
    let _ = send_packet(&mut lk(&c.sock), 0x1f, event.clone());
    broadcast_seen(c.eid, |_| (0x1f, event.clone()));
}

// ---------- totem of undying ----------

/// Vanilla `DamageTypeTags.BYPASSES_INVULNERABILITY` splits sources that can
/// trigger `checkTotemDeathProtection` from `fellOutOfWorld`/`generic_kill`,
/// which always bypass it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TotemDamageKind {
    Ordinary,
    Void,
    Kill,
}

/// `LivingEntity.checkTotemDeathProtection`: on lethal ordinary damage a held
/// totem (offhand first, then the selected main-hand slot) is consumed, hp is
/// set to 1, existing effects are cleared, the vanilla grant applies
/// (Regeneration II 900t, Absorption II 100t, Fire Resistance I 800t) and
/// entity status 35 goes out. Void and `/kill` sources bypass protection.
/// Returns whether a totem popped.
fn try_trigger_totem_of_undying(c: &Client, hp_after_damage: f32, kind: TotemDamageKind) -> bool {
    if kind != TotemDamageKind::Ordinary
        || hp_after_damage > 0.0
        || *lk(&c.gm) == 1
    {
        return false;
    }
    let mut inv = lk(&c.inv);
    let held_k = 36i16 + (*lk(&c.held));
    for k in [45i16, held_k] {
        if let Some(st) = inv.get(&k).cloned().filter(|s| s.0 == 1163) {
            if st.1 <= 1 {
                inv.remove(&k);
            } else {
                inv.insert(k, (st.0, st.1 - 1, st.2));
            }
            let now = inv.get(&k).cloned().unwrap_or((0, 0, Vec::new()));
            drop(inv);
            *lk(&c.hp) = 1.0;
            resync_slot(c, 0, k, &now);
            // entity_status 35 = totem use; i32 entity id + i8 status
            let mut st_pkt = Vec::new();
            st_pkt.extend_from_slice(&c.eid.to_be_bytes());
            st_pkt.push(35);
            let _ = send_packet(&mut lk(&c.sock), 0x1f, st_pkt.clone());
            broadcast_seen(c.eid, |_c| (0x1f, st_pkt.clone()));
            let (px, py, pz, ..) = {
                let p = lk(&c.pos);
                *p
            };
            let snd = sound_pkt_named_src("item.totem.use", SOUND_SOURCE_PLAYERS, px, py, pz);
            broadcast_seen(c.eid, |_c| (0x68, snd.clone()));
            // Death protection replaces existing effects with the vanilla grant set.
            grant_totem_effects(c, &mut lk(&c.effs));
            let _ = send_packet(&mut lk(&c.sock), 0x5d, health_pkt_c(1.0, c));
            // `CriteriaTriggers.USED_TOTEM.trigger(player, stack)` fires inside
            // `Inventory.removeItem` for the totem that was just spent, so the
            // item the criterion names is the consumed stack itself.
            adv_event_item(&c.name, "used_totem", st.0);
            return true;
        }
    }
    false
}

// ---------- trident specials ----------

/// `TridentItem` durability ceiling (`MAX_DAMAGE = 250` in the 1.21.1 item
/// table) and `isTooDamagedToUse`'s gate: `damage >= MAX_DAMAGE - 1` refuses
/// both the throw (`releaseUsing` returns before the projectile branch) and the
/// right-click (`use` returns `InteractionResult.FAIL`).
const TRIDENT_MAX_DAMAGE: i64 = 250;
/// `TridentItem.getMaxStackSize` is the item default of 1 — a trident never
/// stacks, so every path that puts one back in an inventory or on the ground
/// writes exactly this count.
const TRIDENT_STACK_LIMIT: i64 = 1;
/// `startAutoSpinAttack(20, 8.0F, stack)`: the spin lives 20 game ticks and
/// `Player.attack` pays `autoSpinAttackDmg` for each living entity the swept
/// box catches.
const TRIDENT_SPIN_TICKS: u32 = 20;
const TRIDENT_SPIN_DAMAGE: f32 = 8.0;
/// `LivingEntity.DATA_LIVING_ENTITY_FLAGS` bit 4 (`LIVING_ENTITY_FLAG_SPIN_ATTACK`).
const LIVING_FLAG_SPIN_ATTACK: u8 = 0x04;
/// `net.minecraft.world.entity.LivingEntity.DATA_LIVING_ENTITY_FLAGS` — the
/// `Byte` at class-tree index 8 (`proto/src/entity_metadata.rs`,
/// `living_entity::LIVING_FLAGS`).
const META_INDEX_LIVING_ENTITY_FLAGS: u8 = 8;
/// `SoundSource.PLAYERS` — the source `TridentItem.releaseUsing` passes for the
/// throw and riptide release sounds.
const SOUND_SOURCE_PLAYERS: u32 = 7;

/// `TridentItem.isTooDamagedToUse`: a trident at `MAX_DAMAGE - 1` damage is
/// spent and refuses every use.
fn trident_too_damaged(comps: &Comps) -> bool {
    comp_varint(comps, COMP_DAMAGE).unwrap_or(0) >= TRIDENT_MAX_DAMAGE - 1
}

/// `ThrownTrident.onHitEntity`'s base damage: vanilla's `8.0F` literal.
/// `play_protocol` bakes an unconditional `2.5 * Impaling` term into the
/// projectile's `dmg` at throw time, which vanilla gates on
/// `#minecraft:sensitive_to_impaling`; taking that term back out here is what
/// makes both callers below exact.
fn thrown_trident_base_damage(a: &Arrow) -> f32 {
    let unconditional =
        TYPED_ENCHANT_DAMAGE_PER_LEVEL * enchant_level(&a.ret_comps, ENCHANT_IMPALING) as f32;
    (a.dmg - unconditional).max(0.0)
}

/// The damage a thrown trident deals to a victim of type `etype` (`None` for a
/// player, which is never in the impaling tag): the base plus every type-gated
/// enchantment term on the trident's own components.
fn thrown_trident_hit_damage(a: &Arrow, etype: Option<i64>) -> f32 {
    thrown_trident_base_damage(a)
        + etype.map_or(0.0, |t| typed_damage_bonus(&a.ret_comps, t))
}

/// `AbstractArrow.a(LivingEntity)`'s integer damage:
/// `Mth.ceil(clamp(speed * baseDamage, 0, 2^31-1))`, then a `critArrow`
/// hit adds `nextInt(dmg / 2 + 2)` capped at `Integer.MAX_VALUE`.
/// `speed` is the velocity the collision sweep travelled with — vanilla
/// reads `getDeltaMovement().length()` at impact, before this tick's
/// drag/gravity update.
fn arrow_speed_damage(speed: f64, base: f64, crit: bool) -> f32 {
    let dmg = megu_core::projectile::arrow_impact_damage(speed, base);
    if crit && dmg > 0 {
        let bound = megu_core::projectile::arrow_crit_roll_bound(dmg);
        let roll = world_rng::next_below(bound);
        return megu_core::projectile::arrow_crit_damage(dmg, roll) as f32;
    }
    dmg as f32
}

/// The damage an arrow-family projectile deals on entity impact. Arrows
/// scale `baseDamage` (2.0 plus the weapon's power-enchantment bonus) by
/// impact speed; `ThrownTrident.a(Lewz;)` instead passes a flat
/// enchant-adjusted 8.0 to `hurt` — no speed term, no crit bonus. Rows
/// saved before `dmg_base` existed (`0.0`) keep the baked `dmg`.
fn arrow_impact_damage(a: &Arrow, speed: f64, etype: Option<i64>) -> f32 {
    if a.kind == 1 {
        return thrown_trident_hit_damage(a, etype);
    }
    if a.dmg_base > 0.0 {
        return arrow_speed_damage(speed, f64::from(a.dmg_base), a.crit);
    }
    a.dmg
}

/// `Projectile.shoot`'s launch vector (`cnp.d(DDDFF)`): the aim direction
/// is normalized, each axis gains `(nextDouble - nextDouble) *
/// 0.0172275 * inaccuracy`, and the result is scaled by `velocity`.
/// Delegates to `megu_core::projectile::projectile_launch_velocity` with the
/// world RNG stream.
fn projectile_launch_velocity(aim: [f64; 3], velocity: f64, inaccuracy: f64) -> [f64; 3] {
    let mut rand = world_rng::next_f64;
    megu_core::projectile::projectile_launch_velocity(aim, velocity, inaccuracy, &mut rand)
}

/// `Entity.getLookAngle` from stored yaw/pitch — the direction
/// `ProjectileDeflection` (`cnq.b`) hands a deflected projectile.
fn entity_look_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    megu_core::projectile::view_vector(f64::from(pitch), f64::from(yaw))
}

/// `ThrownTrident.tick`'s return whoosh: `playSound(TRIDENT_RETURN, 10.0F,
/// 1.0F)` from the entity's own `SoundSource.NEUTRAL`, once per return.
fn trident_return_whoosh(a: &Arrow) {
    let snd = sound_pkt_named_ex(
        "item.trident.return",
        SOUND_SOURCE_NEUTRAL,
        a.x,
        a.y,
        a.z,
        10.0,
        1.0,
    );
    broadcast_seen(a.eid, |_c| (0x68, snd.clone()));
}

/// `set_entity_data` (0x58) body for `LivingEntity.DATA_LIVING_ENTITY_FLAGS`, a
/// `Byte` at index 8.
fn living_entity_flags_pkt(eid: i32, flags: u8) -> Vec<u8> {
    encode_set_entity_data(
        eid,
        &[MetaEntry::new(
            META_INDEX_LIVING_ENTITY_FLAGS,
            MetaValue::Byte(flags),
        )],
    )
}

/// `startAutoSpinAttack`'s flag sync: vanilla writes the living-entity flag bit
/// server-side and lets the tracker pass carry it, so every watcher plus the
/// spinner itself sees the spinning pose.
fn broadcast_spin_flags(c: &Client, spinning: bool) {
    let flags = if spinning { LIVING_FLAG_SPIN_ATTACK } else { 0 };
    let pkt = living_entity_flags_pkt(c.eid, flags);
    broadcast_seen_packet(c.eid, 0x58, &pkt);
    if let Ok(mut sock) = c.sock.lock() {
        let _ = send_packet(&mut sock, 0x58, pkt);
    }
}

/// Generic `LivingEntity.setLivingEntityFlag` active-item-use metadata sync
/// (`DATA_LIVING_ENTITY_FLAGS`, index 8: bit 0 = using item, bit 1 = offhand).
/// Broadcasts `S2C_SET_ENTITY_DATA` (`0x58`) to trackers and the using player.
fn broadcast_living_use_item_flags(c: &Client, using: bool, offhand: bool) {
    let flags = if using {
        0x01 | if offhand { 0x02 } else { 0x00 }
    } else {
        0x00
    };
    let pkt = living_entity_flags_pkt(c.eid, flags);
    broadcast_seen_packet(c.eid, 0x58, &pkt);
    if let Ok(mut sock) = c.sock.lock() {
        let _ = send_packet(&mut sock, 0x58, pkt);
    }
}

/// `TridentItem.releaseUsing`'s riptide impulse magnitude: the enchantment's
/// `minecraft:trident_spin_attack_strength` value, an `add`/`linear` effect with
/// `base 1.5` and `per_level_above_first 0.75`
/// (`data/minecraft/enchantment/riptide.json`), i.e. `3.0 * (1 + level) / 4.0`.
fn riptide_strength(level: i64) -> f64 {
    3.0 * (1.0 + level as f64) / 4.0
}

/// `evaluate_trident_special` inputs: enchant levels read off the thrown
/// trident (Loyalty 19 / Riptide 31 / Channeling 5) and the situation flags
/// each vanilla branch reads.
#[derive(Clone, Copy, Debug, Default)]
struct TridentSpecialCtx {
    loyalty: i64,
    riptide: i64,
    channeling: i64,
    /// `TridentItem.isTooDamagedToUse` on the thrown stack.
    too_damaged: bool,
    /// `Entity.isInWaterOrRain` for the thrower.
    wet: bool,
    /// `onGround` of the thrower — vanilla adds a small vertical boost.
    on_ground: bool,
    /// Unit look vector of the thrower.
    look: [f64; 3],
    /// Trident position (return origin) and the owner's eye position
    /// (return target).
    trident: [f64; 3],
    owner: [f64; 3],
    /// `level.isThundering()`.
    thundering: bool,
    /// `level.canSeeSky(hitBlockPos)`.
    open_sky: bool,
}

/// `TridentItem.releaseUsing`'s launch payload.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RiptideLaunch {
    /// `push(look.normalize() * riptide_strength)` — vanilla scales the unit
    /// look vector by the enchantment's spin-attack-strength value.
    velocity: [f64; 3],
    /// `startAutoSpinAttack(20)`.
    spin_ticks: u32,
    /// `move(SELF, 0..1.2..0)` when released on the ground, else 0.
    ground_boost: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RiptideOutcome {
    /// No Riptide on the trident.
    NotRiptide,
    /// Riptide present but the thrower is dry — `releaseUsing` refuses the
    /// throw entirely (no projectile, the item stays in hand).
    Refused,
    Launch(RiptideLaunch),
}

#[derive(Clone, Copy, Debug)]
struct TridentSpecial {
    /// `ThrownTrident`'s Loyalty return impulse `dir * 0.05 * loyalty` toward
    /// the owner's eye — it applies even below `min_y` (the return survives
    /// the void). `None` without Loyalty 1..=3.
    loyalty_return: Option<[f64; 3]>,
    riptide: RiptideOutcome,
    /// `ThrownTrident` channeling lightning: thunderstorm AND open sky.
    channeling_lightning: bool,
}

fn evaluate_trident_special(ctx: &TridentSpecialCtx) -> TridentSpecial {
    let loyalty_return = if (1..=3).contains(&ctx.loyalty)
        && ctx
            .trident
            .iter()
            .chain(ctx.owner.iter())
            .all(|v| v.is_finite())
    {
        let d = [
            ctx.owner[0] - ctx.trident[0],
            ctx.owner[1] - ctx.trident[1],
            ctx.owner[2] - ctx.trident[2],
        ];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if n > 1e-9 {
            let s = 0.05 * ctx.loyalty as f64;
            Some([d[0] / n * s, d[1] / n * s, d[2] / n * s])
        } else {
            None
        }
    } else {
        None
    };
    let riptide = if !(1..=3).contains(&ctx.riptide) {
        RiptideOutcome::NotRiptide
    } else if ctx.too_damaged || !ctx.wet || !ctx.look.iter().all(|v| v.is_finite()) {
        RiptideOutcome::Refused
    } else {
        let n = (ctx.look[0] * ctx.look[0] + ctx.look[1] * ctx.look[1] + ctx.look[2] * ctx.look[2])
            .sqrt();
        if n <= 1e-9 {
            RiptideOutcome::Refused
        } else {
            let speed = riptide_strength(ctx.riptide);
            RiptideOutcome::Launch(RiptideLaunch {
                velocity: [
                    ctx.look[0] / n * speed,
                    ctx.look[1] / n * speed,
                    ctx.look[2] / n * speed,
                ],
                spin_ticks: TRIDENT_SPIN_TICKS,
                ground_boost: if ctx.on_ground { 1.2 } else { 0.0 },
            })
        }
    };
    TridentSpecial {
        loyalty_return,
        riptide,
        channeling_lightning: ctx.channeling > 0 && ctx.thundering && ctx.open_sky,
    }
}

/// `Level.canSeeSky`: sky light reaches a position only through zero-opacity
/// states — air and glass pass, while leaves and water attenuate below 15.
fn can_see_sky(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    if !dim.has_skylight() {
        return false;
    }
    let Some(reg) = breg() else {
        return false;
    };
    let top = dim.min_y() + dim.height();
    for yy in y.max(dim.min_y())..top {
        if reg.opacity_of(block_at_dim(dim, x, yy, z)) != 0 {
            return false;
        }
    }
    true
}

/// `Entity.isInWaterOrRain` for a client: the AABB touches water, or it is
/// raining at a position with open sky.
fn trident_thrower_wet(c: &Client) -> bool {
    let (x, y, z, ..) = {
        let p = lk(&c.pos);
        *p
    };
    let dim = *lk(&c.dim);
    let sneaking = *lk(&c.sneaking);
    let fall_fly = *lk(&c.fall_fly);
    if aabb_in_water_with(player_bounding_box(x, y, z, sneaking, fall_fly), &|bx, by, bz| {
        block_at_dim(dim, bx, by, bz)
    }) {
        return true;
    }
    RAINING.load(Ordering::Relaxed) > 0
        && can_see_sky(
            dim,
            x.floor() as i32,
            (y + f64::from(player_eye_height_for_state(
                sneaking,
                fall_fly,
                client_abilities_flying_bit(c.eid),
            )))
            .floor() as i32,
            z.floor() as i32,
        )
}

/// Vanilla Riptide never despawns the item — `releaseUsing` keeps it in hand.
/// The local throw consumed it already, so it is pushed back into the held
/// slot (or dropped at the feet when the hand has moved on).
fn trident_restore(c: &Arc<Client>, item: i64, comps: &Comps) {
    if item <= 0 {
        return;
    }
    let hs = 36 + *lk(&c.held);
    {
        let mut inv = lk(&c.inv);
        if let std::collections::hash_map::Entry::Vacant(e) = inv.entry(hs) {
            e.insert((item, TRIDENT_STACK_LIMIT as u8, comps.clone()));
            let st = inv.get(&hs).cloned().unwrap_or((0, 0, Vec::new()));
            drop(inv);
            resync_slot(c, 0, hs, &st);
            return;
        }
    }
    let dim = *lk(&c.dim);
    let (x, y, z, ..) = {
        let p = lk(&c.pos);
        *p
    };
    spawn_drop_in_dim(
        Drop {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            x,
            y,
            z,
            item,
            cnt: 1,
            comps: comps.clone(),
            age: 0,
            target: None,
            thrower: None,
        },
        dim,
    );
}
// vanilla hurtArmor: each worn piece pays max(1, floor(raw/4)); each
// piece rolls its own Unbreaking. Returns slots that broke (for resync).
fn damage_armor(me: &Client, raw_dmg: f32) {
    let per = (raw_dmg / 4.0).floor().max(1.0) as i64;
    let mut broke = false;
    {
        let mut inv = lk(&me.inv);
        for slot in [5i16, 6, 7, 8] {
            let Some(st) = inv.get_mut(&slot) else {
                continue;
            };
            let Some(maxd) = comp_varint(&st.2, COMP_MAX_DAMAGE).or_else(|| armor_max_damage(st.0))
            else {
                continue;
            };
            if comp_get(&st.2, COMP_UNBREAKABLE).is_some() {
                continue;
            }
            let unb = enchant_level(&st.2, 39);
            let mut add = 0i64;
            for _ in 0..per {
                let roll = (world_rng::next_u64() >> 40) as f32 / (1u32 << 24) as f32;
                if unbreaking_consumes_durability(unb as i32, roll, true) {
                    add += 1
                }
            }
            let dmg = comp_varint(&st.2, COMP_DAMAGE).unwrap_or(0) + add;
            if dmg >= maxd {
                inv.remove(&slot);
                broke = true;
            } else {
                comp_set_varint(&mut st.2, COMP_DAMAGE, dmg);
            }
        }
        *lk(&me.armor_pts) = armor_pts_of(&inv);
    }
    if broke {
        let (x, y, z, ..) = {
            let p = lk(&me.pos);
            *p
        };
        let snd = sound_pkt_named_src("entity.item.break", SOUND_SOURCE_PLAYERS, x, y + 1.0, z);
        broadcast(-1, |_c| (0x68, snd.clone()));
    }
    // resync the four armor slots (cheap: keeps client honest)
    for slot in [5i16, 6, 7, 8] {
        let st = lk(&me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        let mut p = vec![0u8];
        write_varint(&mut p, i64::from(inv_state_next(me)));
        p.extend_from_slice(&slot.to_be_bytes());
        p.extend_from_slice(&slot_wire(&st));
        if let Ok(mut w) = me.sock.lock() {
            let _ = send_packet(&mut w, 0x15, p);
        }
    }
}

#[cfg(test)]
fn xp_level(total: i64) -> (i32, f32) {
    let mut l = 0i32;
    let mut acc = 0i64;
    let mut next = 7i64;
    while total >= acc + next {
        acc += next;
        l += 1;
        next = xp_needed_for_next_level(l);
    }
    (l, ((total - acc) as f32 / next as f32).clamp(0.0, 1.0))
}
fn xp_orb_pkt(eid: i32, x: f64, y: f64, z: f64, count: i16) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&count.to_be_bytes());
    p
}

/// `Explosion.BlockInteraction` in the pinned jar's declaration order:
/// `KEEP`, `DESTROY`, `DESTROY_WITH_DECAY`, `TRIGGER_BLOCK`. The wire carries
/// the ordinal, so a shifted value silently changes what the client breaks and
/// which particle it draws (`radius >= 2` picks the large one only when the
/// interaction is not `KEEP`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExplosionBlockInteraction {
    Keep,
    Destroy,
    DestroyWithDecay,
    TriggerBlock,
}

impl ExplosionBlockInteraction {
    /// The wire ordinal is the enum's declaration index.
    fn wire(self) -> i64 {
        match self {
            ExplosionBlockInteraction::Keep => 0,
            ExplosionBlockInteraction::Destroy => 1,
            ExplosionBlockInteraction::DestroyWithDecay => 2,
            ExplosionBlockInteraction::TriggerBlock => 3,
        }
    }

    /// `BlockInteraction.shouldAffectBlocklikeBlocks`: only the two `DESTROY`
    /// arms remove blocks and roll their drops.
    fn destroys_blocks(self) -> bool {
        matches!(
            self,
            ExplosionBlockInteraction::Destroy | ExplosionBlockInteraction::DestroyWithDecay
        )
    }
}

/// `ParticleTypes` ids in the 1.21.1 client registry order. `Explosion`'s
/// default constructor passes `EXPLOSION` (22) as the small option and
/// `EXPLOSION_EMITTER` (21) as the large one; the client picks between them on
/// `radius >= 2`.
const PARTICLE_EXPLOSION: i64 = 22;
const PARTICLE_EXPLOSION_EMITTER: i64 = 21;
/// The pair `WindCharge.explode` passes by hand instead of the `Explosion`
/// default: `ParticleTypes.GUST_EMITTER_SMALL` (26) as the small option and
/// `GUST_EMITTER_LARGE` (25) as the large one, same declaration-order ids.
const PARTICLE_GUST_EMITTER_SMALL: i64 = 26;
const PARTICLE_GUST_EMITTER_LARGE: i64 = 25;
/// `ExplosionParticleInfo` + `ExplosionSound`: the presentation triple a single
/// `Explosion` carries, one per blast (`Explosion`'s default constructor fills
/// `ExplosionParticleInfo.DEFAULT` and `SoundEvents.GENERIC_EXPLODE`).
/// `sound` is resolved at packet-encode time against `assets/sound_facts_1211.json`
/// (`sound_event_id_by_name`) so no numeric `SOUND_EVENT` registry ordinal is
/// hardcoded in production code.
#[derive(Clone, Copy)]
struct ExplosionPresentation {
    small_particle: i64,
    large_particle: i64,
    sound: &'static str,
}

const EXPLOSION_PRESENTATION_DEFAULT: ExplosionPresentation = ExplosionPresentation {
    small_particle: PARTICLE_EXPLOSION,
    large_particle: PARTICLE_EXPLOSION_EMITTER,
    sound: "entity.generic.explode",
};

/// `WindCharge.explode` (`coh.a`): `GUST_EMITTER_SMALL` / `GUST_EMITTER_LARGE`
/// paired with `SoundEvents.WIND_CHARGE_BURST` (`entity.wind_charge.wind_burst`).
const EXPLOSION_PRESENTATION_WIND_CHARGE: ExplosionPresentation = ExplosionPresentation {
    small_particle: PARTICLE_GUST_EMITTER_SMALL,
    large_particle: PARTICLE_GUST_EMITTER_LARGE,
    sound: "entity.wind_charge.wind_burst",
};

/// `BreezeWindCharge.explode` (`cog.a`) and `WindChargedMobEffect.onMobRemoved`
/// (`bsi.a`): `GUST_EMITTER_SMALL` / `GUST_EMITTER_LARGE` paired with
/// `SoundEvents.BREEZE_WIND_CHARGE_BURST` (`entity.breeze.wind_burst`).
const EXPLOSION_PRESENTATION_BREEZE_GUST: ExplosionPresentation = ExplosionPresentation {
    small_particle: PARTICLE_GUST_EMITTER_SMALL,
    large_particle: PARTICLE_GUST_EMITTER_LARGE,
    sound: "entity.breeze.wind_burst",
};

/// `ClientboundExplodePacket` (S2C 0x20 in protocol 767 — one above the
/// `0x1f` Entity Event this binary already sends) carries the blast centre,
/// the destroyed-cell offsets and the client-side presentation. Field order and
/// types follow the pinned jar's `write(RegistryFriendlyByteBuf)`:
/// `x/y/z` doubles, `power` float, `VarInt` count plus three signed bytes per
/// cell, the per-viewer knockback as three floats, then the block-interaction
/// enum ordinal, the small and large `ParticleOptions` registry ids, and the
/// `Holder<SoundEvent>`.
///
/// `knockback` is the vanilla per-viewer impulse: `ClientLevel.handleExplosion`
/// *adds* it to the player's delta movement, so it is a displacement the client
/// applies once, never a velocity replacement.
#[allow(clippy::too_many_arguments)]
fn explosion_pkt(
    x: f64,
    y: f64,
    z: f64,
    power: f32,
    records: &[(i8, i8, i8)],
    block_interaction: ExplosionBlockInteraction,
    presentation: ExplosionPresentation,
    knockback: [f32; 3],
) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&power.to_be_bytes());
    write_varint(&mut p, records.len() as i64);
    for &(ox, oy, oz) in records {
        p.push(ox as u8);
        p.push(oy as u8);
        p.push(oz as u8);
    }
    for v in knockback {
        p.extend_from_slice(&v.to_be_bytes());
    }
    write_varint(&mut p, block_interaction.wire());
    write_varint(&mut p, presentation.small_particle);
    write_varint(&mut p, presentation.large_particle);
    if let Some(id) = sound_event_id_by_name(presentation.sound) {
        write_varint(&mut p, i64::from(id) + 1);
    } else {
        write_varint(&mut p, 0);
        write_str(&mut p, &sound_identifier(presentation.sound));
        p.push(0);
    }
    p
}

/// The `ExplosionInteraction.TRIGGER` form (`TRIGGER_BLOCK`) with no cells and
/// no knockback: wind charges and the mace's Wind Burst never remove blocks but
/// still show the vanilla blast.
fn explosion_pkt_with_power(
    x: f64, y: f64, z: f64, power: f32, records: &[(i8, i8, i8)],
) -> Vec<u8> {
    explosion_pkt(
        x,
        y,
        z,
        power,
        records,
        ExplosionBlockInteraction::TriggerBlock,
        EXPLOSION_PRESENTATION_DEFAULT,
        [0.0; 3],
    )
}
// vanilla xp on death: hostile mobs 5, animals 1-3
fn mob_xp(etype: i64) -> i16 {
    if [22i64, 19, 77, 87].contains(&etype) {
        (1 + world_rng::next_u64() % 3) as i16
    } else {
        5
    }
}
/// Shared post-death loot scatter: the entity's vanilla `entities/<mob>` table
/// gated on the mob-loot gamerule. `facts` is the dying entity's snapshot (fire,
/// age, sheared/wool colour, slime size, captaincy) taken *before*
/// `remove_live_mob`, because that drops the per-eid registries vanilla reads
/// `LootContextParams.THIS_ENTITY` from.
fn mob_death_drops(
    deid: i32,
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    facts: MobLootFacts,
    credit: MobLootCredit,
) {
    if GR_MOB_LOOT.load(Ordering::Relaxed) != 1 {
        // The roll is suppressed, but the per-eid hit record must not linger
        // for the next mob that reuses this death lane.
        lk(mob_loot_hits()).remove(&deid);
        return;
    }
    for (item, cnt, comps) in mob_loot_roll(Some(deid), dim, etype, pos, facts, credit) {
        drop_spawn_scattered(dim, pos[0], pos[1], pos[2], item, cnt, comps, 0, None, None);
    }
}

/// The death lane for a killing `DamageSource` the caller owns: the recorded
/// accepted hit (melee, arrow, trident, riptide) or typed blast record supplies
/// `ATTACKING_ENTITY`, its weapon and the damage type, so Looting and attacker
/// equipment apply exactly as vanilla's `dropFromLootTable` does.
fn kill_mob(deid: i32, etype: i64, mx: f64, my: f64, mz: f64) {
    kill_mob_with_credit(deid, etype, mx, my, mz, MobLootCredit::KillingHit);
}

/// The death lane for damage that names no attacking entity: `/kill`,
/// `/execute kill`, `/damage`, conduit shocks and instant-damage magic. Vanilla
/// builds that `LootContext` from `genericKill`/the effect's own source, which
/// carries `LAST_DAMAGE_PLAYER` only through the 100-tick `lastHurtByPlayer`
/// memory — never `ATTACKING_ENTITY` — so Looting and attacker equipment must
/// not boost the drops.
fn kill_mob_memory_credit(deid: i32, etype: i64, mx: f64, my: f64, mz: f64) {
    kill_mob_with_credit(deid, etype, mx, my, mz, MobLootCredit::MemoryOnly);
}

fn kill_mob_with_credit(
    deid: i32,
    etype: i64,
    mx: f64,
    my: f64,
    mz: f64,
    credit: MobLootCredit,
) {
    extinguish_mob_fire(deid);
    let is_baby = live_mob_ages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&deid)
        .is_some_and(|&age| age < 0)
        || with_entity_key(deid, |key| {
            data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .is_some_and(|tag| {
                    tag.get("Age").and_then(data_nbt_f64).is_some_and(|a| a < 0.0)
                        || tag
                            .get("IsBaby")
                            .and_then(data_nbt_f64)
                            .is_some_and(|b| b != 0.0)
                })
        });
    let was_saddled = saddled_mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&deid);
    let mut facts = mob_loot_facts(deid, false);
    let Some((mob, state)) = remove_live_mob(deid) else { return };
    facts.burning = *lk(&mob.fire_ticks) > 0;
    facts.size = mob_state_size(&state);
    // `EndCrystal.hurt`: an accepted hit detonates the crystal at power 6.0
    // (`Interaction.BLOCK`, no fire) before the entity is gone. Blast damage is
    // the one exception — the crystal's own `IS_EXPLOSION` exclusion keeps a
    // crystal destroyed by an explosion from re-entering the blast, and that
    // arm never reaches `kill_mob` (`explosion_hurt_entities`).
    if entity_spec_by_id(etype).is_some_and(|spec| spec.name == "minecraft:end_crystal") {
        explode_level(&ExplosionSpec::new(
            mob.dim,
            [mx, my, mz],
            6.0,
            ExplosionInteraction::Block,
            DamageSource::new("explosion"),
        ));
    }
    live_mob_death(&mob, state, [mx, my, mz]);
    broadcast_seen_destroy(deid);
    if !is_baby {
        mob_death_drops(deid, mob.dim, etype, [mx, my, mz], facts, credit);
        if was_saddled && GR_MOB_LOOT.load(Ordering::Relaxed) == 1 {
            if let Some(saddle) = name_to_item("saddle") {
                drop_spawn_scattered(mob.dim, mx, my, mz, saddle, 1, Vec::new(), 0, None, None);
            }
        }
        let xp = mob_xp(etype);
        if !notify_sculk_catalyst_mob_death(mob.dim, [mx, my, mz], xp) {
            xp_spawn_dim(mob.dim, mx, my, mz, xp);
        }
    } else {
        lk(mob_loot_hits()).remove(&deid);
    }
    // spawn streams via interest_tick
}

fn mob_env_die(deid: i32, etype: i64, mx: f64, my: f64, mz: f64, burning: bool) {
    extinguish_mob_fire(deid);
    // environmental death (suffocation/drowning/fall): drops but no XP —
    // vanilla only drops XP when recently hurt by a player
    let mut facts = mob_loot_facts(deid, burning);
    let Some((mob, state)) = remove_live_mob(deid) else { return };
    facts.size = mob_state_size(&state);
    live_mob_death(&mob, state, [mx, my, mz]);
    broadcast_seen_destroy(deid);
    // The environmental lane has no killing `DamageSource`, so only the
    // `lastHurtByPlayer` memory (`killed_by_player`) is provable here.
    mob_death_drops(
        deid,
        mob.dim,
        etype,
        [mx, my, mz],
        facts,
        MobLootCredit::MemoryOnly,
    );
}
fn roll_loot_seeded(pools: &[LootPool], seed: i64) -> Vec<Stack> {
    let mut rng = crate::generation_math::Lcg::new(seed as u64);
    let mut out: Vec<Stack> = Vec::new();
    for pl in pools {
        if pl.chance < 1.0 && rng.next_f32() > pl.chance {
            continue;
        }
        for _ in 0..pl.rolls {
            if pl.entries.is_empty() {
                continue;
            }
            let idx = rng.next_bound(pl.entries.len() as i32) as usize;
            let e = &pl.entries[idx];
            let span = (e.max - e.min + 1) as i32;
            let cnt = e.min + (rng.next_bound(span.max(1)) as u8);
            if cnt > 0 {
                let mut st: Stack = (e.item, cnt, Vec::new());
                apply_loot_funcs(&mut st, &pl.funcs);
                apply_loot_funcs(&mut st, &e.funcs);
                out.push(st);
            }
        }
    }
    out
}
/// What the loot roll needs from the dying entity that the live `Mob` record no
/// longer carries once `remove_live_mob` has run: vanilla reads these off
/// `LootContextParams.THIS_ENTITY` (`Entity.getFlags`, `Sheep.getColor`,
/// `Slime.getSize`, `Raider.isCaptain`).
#[derive(Clone, Copy, Debug, Default)]
struct MobLootFacts {
    burning: bool,
    baby: bool,
    sheared: bool,
    /// Wool colour dye id — the `<colour>` segment of `entities/<mob>/<colour>`.
    colour: u8,
    /// `type_specific.size` for slime-like entities.
    size: Option<i32>,
    captain: bool,
}

fn mob_loot_facts(deid: i32, burning: bool) -> MobLootFacts {
    MobLootFacts {
        burning,
        baby: is_baby(deid),
        sheared: is_sheared(deid),
        colour: sheep_wool_color(deid),
        size: None,
        captain: lk(live_raid_captains()).contains_key(&deid),
    }
}

/// `Slime.getSize()` from the live behavior state; `None` for every other mob,
/// which is what makes a `type_specific.size` predicate fail closed.
fn mob_state_size(state: &Option<LiveMobState>) -> Option<i32> {
    match state.as_ref().and_then(|state| state.behavior.as_ref()) {
        Some(MobBehaviorState::Slime { behavior, .. }) => Some(behavior.size as i32),
        _ => None,
    }
}

/// The `LootContext` entity parameters one accepted hit leaves behind. Vanilla
/// builds them from the *live* attacker at loot time: `Entity.dropFromLootTable`
/// passes `damageSource.getEntity()` as `ATTACKING_ENTITY` and
/// `getDirectEntity()` as `DIRECT_ATTACKING_ENTITY`, and
/// `EnchantedCountIncreaseFunction`/`RandomChanceWithEnchantedBonus` ask the
/// attacking entity for its enchantment level
/// (`EnchantmentHelper.getEnchantmentLevel`, the max over its equipped
/// stacks). This server rolls mob loot after the attacker's inventory may have
/// moved on, so the equipment levels are copied at hit time.
#[derive(Clone, Debug, Default)]
struct MobLootHit {
    attacker_type: Option<String>,
    direct_attacker_type: Option<String>,
    /// `entity_properties` equipment for `entity: "direct_attacker"`: the
    /// direct entity's enchantment levels when it is a living entity, `None`
    /// for a projectile/explosion direct entity. Carried per participant so an
    /// arrow kill cannot cook meat off the shooter's Fire Aspect sword.
    direct_attacker_equipment: Option<std::collections::BTreeMap<String, i32>>,
    attacker_is_player: bool,
    tool_item: Option<String>,
    enchantments: std::collections::BTreeMap<String, i32>,
    /// `DamageSource.getType()` resource name (`explosion`, `lightning_bolt`).
    damage_type: Option<String>,
    /// Whether the attacker fields came from a typed `DamageSource` that owns
    /// the kill (the explosion and lightning lanes), rather than from an
    /// accepted hit whose source may not be the one that killed the mob.
    source_is_killing: bool,
    /// `LivingEntity.getLuck()` of the killing player: `LootContext`'s `LUCK`
    /// parameter, which scales pool `bonus_rolls` and entry `quality`. `0.0`
    /// unless the killing source's entity is a player.
    luck: f32,
    tick: u64,
}

/// How much of a recorded hit a death roll may use. `DamageSource` owns
/// `ATTACKING_ENTITY`; only a lane that knows the killing source may supply the
/// attacker and its weapon. The environmental lane knows only the 100-tick
/// `lastHurtByPlayer` memory, so it keeps `killed_by_player` and nothing else.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MobLootCredit {
    /// The death came from the recorded accepted hit (`kill_mob`, the melee
    /// death lane): attacker, weapon and damage type are that hit.
    KillingHit,
    /// The environmental lane: `killed_by_player` from the memory only, unless
    /// a `DamageSource` record marked the context as the killing source.
    /// `/kill`, `/damage`, conduit and instant-damage magic deaths all land
    /// here: vanilla's `genericKill`/`magic` source names no attacking entity,
    /// so Looting and attacker equipment must not apply.
    MemoryOnly,
}

/// `DamageSource.getDirectEntity()` for one accepted hit. `EntityPredicate`
/// evaluates `predicate.equipment` against that entity, and only a
/// `LivingEntity` has equipment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MobLootDirect {
    /// The direct entity is the attacker itself (melee, sweep, riptide spin):
    /// the attacker's own equipment is the predicate input.
    Attacker,
    /// The direct entity is a projectile or blast entity (arrow, thrown
    /// trident, wind charge, explosion): not a `LivingEntity`, so every
    /// equipment predicate is false even though the shooter's mainhand carries
    /// the enchantment.
    Projectile,
}

/// `LivingEntity.lastHurtByPlayerMemoryTime`: vanilla forgets the killer after
/// 100 ticks, so a mob that heals up and dies later drops no player loot.
const MOB_LOOT_HIT_WINDOW_TICKS: u64 = 100;
const MAX_MOB_LOOT_HITS: usize = 1024;

fn mob_loot_hits() -> &'static Mutex<HashMap<i32, MobLootHit>> {
    static HITS: OnceLock<Mutex<HashMap<i32, MobLootHit>>> = OnceLock::new();
    HITS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record or update one mob's last-hit context, keeping the map bounded: stale
/// entries are evicted first, and only an all-fresh full map is cleared.
fn remember_mob_loot_hit(deid: i32, update: impl FnOnce(&mut MobLootHit)) {
    let now = TICK_IDX.load(Ordering::Relaxed);
    let mut hits = lk(mob_loot_hits());
    if hits.len() >= MAX_MOB_LOOT_HITS && !hits.contains_key(&deid) {
        hits.retain(|_, hit| now.saturating_sub(hit.tick) <= MOB_LOOT_HIT_WINDOW_TICKS);
        if hits.len() >= MAX_MOB_LOOT_HITS {
            hits.clear();
        }
    }
    let hit = hits.entry(deid).or_default();
    update(hit);
    hit.tick = now;
}

/// Consume the hit context that qualifies the death roll. A stale record is
/// dropped instead of being used: vanilla's 100-tick memory window is the
/// owner of "did a player/mob actually get this kill".
fn take_mob_loot_hit(deid: i32) -> Option<MobLootHit> {
    let hit = lk(mob_loot_hits()).remove(&deid)?;
    let now = TICK_IDX.load(Ordering::Relaxed);
    (now.saturating_sub(hit.tick) <= MOB_LOOT_HIT_WINDOW_TICKS).then_some(hit)
}

fn loot_entity_type(etype: i64) -> Option<String> {
    entity_spec_by_id(etype).map(|spec| spec.name.to_string())
}

/// The entity type and player-ness a damage-source participant reports, read
/// the way vanilla's `DamageSource.getEntity()` resolves: a client is the
/// registry's `minecraft:player` row, a mob is its own type.
///
/// Lock order: the client lookup answers first, so the `mobs()` probe only runs
/// for a mob participant. Every hurt path that reports a mob attacker reaches
/// this with no `mobs()` guard held (the melee/sweep loops that hold it report
/// a client attacker and return before the probe).
fn loot_participant(eid: i32) -> (Option<String>, bool) {
    if eid <= 0 {
        return (None, false);
    }
    if lk(clients()).iter().any(|client| client.eid == eid) {
        return (name_to_etype("player").and_then(loot_entity_type), true);
    }
    let mob = lk(mobs()).iter().find(|mob| mob.eid == eid).cloned();
    (mob.and_then(|mob| loot_entity_type(mob.etype)), false)
}

/// Fold equipment stack enchantments the way
/// `EnchantmentHelper.getEnchantmentLevel` does: the level of one enchantment
/// across a living entity is the max over its equipped stacks.
fn loot_enchantment_levels(stacks: &[Stack], out: &mut std::collections::BTreeMap<String, i32>) {
    for stack in stacks.iter().filter(|stack| stack.1 > 0) {
        for (id, level) in enchantments_get(&stack.2) {
            let Some(name) = enchant_name(id) else { continue };
            let level = level.clamp(0, i64::from(i32::MAX)) as i32;
            let entry = out.entry(name.to_string()).or_insert(0);
            *entry = (*entry).max(level);
        }
    }
}

/// The attacking entity's mainhand item plus its equipment enchantment levels.
/// A player's six `EquipmentSlot`s are inventory menu slots 5..=8 (armor) plus
/// the selected hotbar slot and the offhand.
fn loot_attacker_equipment(
    attacker: i32,
) -> (Option<String>, std::collections::BTreeMap<String, i32>) {
    let mut enchantments = std::collections::BTreeMap::new();
    if attacker <= 0 {
        return (None, enchantments);
    }
    let client = lk(clients())
        .iter()
        .find(|client| client.eid == attacker)
        .cloned();
    if let Some(client) = client {
        let selected = *lk(&client.held);
        let mainhand = {
            let inventory = lk(&client.inv);
            let mainhand = inventory
                .get(&held_player_menu_slot(selected))
                .cloned()
                .unwrap_or((0, 0, Vec::new()));
            let mut equipment: Vec<Stack> = inventory
                .iter()
                .filter(|(slot, _)| (5..=8i16).contains(*slot) || **slot == OFFHAND_MENU_SLOT)
                .map(|(_, stack)| stack.clone())
                .collect();
            equipment.push(mainhand.clone());
            loot_enchantment_levels(&equipment, &mut enchantments);
            mainhand
        };
        let tool = if mainhand.0 != 0 {
            item_to_name(mainhand.0).map(str::to_string)
        } else {
            None
        };
        return (tool, enchantments);
    }
    let equipment = lk(mob_equipment())
        .get(&attacker)
        .map(|equipment| equipment.slots.to_vec());
    if let Some(equipment) = equipment {
        loot_enchantment_levels(&equipment, &mut enchantments);
        let mainhand = &equipment[EquipmentSlot::MainHand as usize];
        let tool = if mainhand.0 != 0 {
            item_to_name(mainhand.0).map(str::to_string)
        } else {
            None
        };
        return (tool, enchantments);
    }
    (None, enchantments)
}

/// `LivingEntity.getLuck()` for the killing player. This server models
/// `generic.luck` through the Luck/Unluck effect pair (`effects::luck_loot_bonus`),
/// so a non-client attacker carries none and returns `0.0`.
fn loot_attacker_luck(attacker: i32) -> f32 {
    if attacker <= 0 {
        return 0.0;
    }
    // The `clients()` guard must be released before the per-client effect lock:
    // other lanes take them in the opposite nesting order.
    let client = lk(clients())
        .iter()
        .find(|client| client.eid == attacker)
        .cloned();
    let Some(client) = client else { return 0.0 };
    // `Eff.id` is the zero-based internal form; the effect-attribute helpers
    // read the one-based registry ids `effects::effect_registry_id_of_internal`
    // maps it back to (the loaded `potion_facts` rows, or the pinned fallback).
    let effects: Vec<(i32, i32)> = lk(&client.effs)
        .iter()
        .filter_map(|effect| {
            crate::effects::effect_registry_id_of_internal(effect.id).map(|id| (id, effect.amp))
        })
        .collect();
    crate::effects::luck_loot_bonus(&effects)
}

/// An accepted hit: record who landed it and with what. Called from the shared
/// hurt gate, so it covers melee, sweeps, arrows/tridents, riptide spins and
/// thrown charges — every path that reports a damaging entity.
///
/// `direct` carries `DamageSource.getDirectEntity()`'s shape, because vanilla's
/// `entity_properties` equipment predicate asks the *direct* entity: a melee
/// hit's direct entity is the attacker (equipment applies), a projectile's is
/// the arrow/trident/wind charge (not living, so no equipment).
fn record_mob_loot_attacker(deid: i32, source: i32, direct: MobLootDirect) {
    if source <= 0 {
        return;
    }
    let (attacker_type, attacker_is_player) = loot_participant(source);
    let (tool_item, enchantments) = loot_attacker_equipment(source);
    let luck = loot_attacker_luck(source);
    let (direct_attacker_type, direct_attacker_equipment) = match direct {
        MobLootDirect::Attacker => (attacker_type.clone(), Some(enchantments.clone())),
        MobLootDirect::Projectile => (None, None),
    };
    remember_mob_loot_hit(deid, |hit| {
        hit.attacker_type = attacker_type;
        hit.attacker_is_player = attacker_is_player;
        hit.tool_item = tool_item;
        hit.enchantments = enchantments;
        hit.direct_attacker_type = direct_attacker_type;
        hit.direct_attacker_equipment = direct_attacker_equipment;
        hit.luck = luck;
        // A plain hit is not necessarily the killing source: the environmental
        // lane must not read it as one.
        hit.source_is_killing = false;
        // The hit's own source is the only damage-source fact for this hit: a
        // stale `damage_type` from an earlier explosion/lightning record would
        // otherwise survive into the death roll.
        hit.damage_type = None;
    });
}

/// `#minecraft:is_lightning` membership. The 1.21.1 tag's only value is
/// `minecraft:lightning_bolt` (`data/minecraft/tags/damage_type/is_lightning.json`
/// in the pinned jar).
fn damage_type_is_lightning(damage_type: &str) -> bool {
    damage_type.trim_start_matches("minecraft:") == "lightning_bolt"
}

/// A typed damage source as the death roll sees it: the killer and direct
/// attacker it names, and the damage type's tag facts. Used by paths that own
/// a `DamageSource` (the explosion lanes) so `damage_source_properties` and
/// `type_specific`/`equipment` conditions evaluate against what actually hit.
fn record_mob_loot_damage_source(deid: i32, source: &DamageSource<'_>) {
    let (attacker_type, attacker_is_player) = source.cause.map_or((None, false), loot_participant);
    let (tool_item, enchantments) = source
        .cause
        .map_or((None, std::collections::BTreeMap::new()), loot_attacker_equipment);
    // The direct entity's equipment: a living direct entity (a mob projectile's
    // shooter only when `direct == cause`, which does not happen for the blast
    // lanes) carries equipment; a projectile/explosion does not.
    let (direct_attacker_type, direct_attacker_equipment) =
        loot_direct_attacker(source.direct);
    let luck = source.cause.map_or(0.0, loot_attacker_luck);
    let damage_type = source.damage_type.to_string();
    remember_mob_loot_hit(deid, |hit| {
        hit.attacker_type = attacker_type;
        hit.attacker_is_player = attacker_is_player;
        hit.tool_item = tool_item;
        hit.enchantments = enchantments;
        hit.direct_attacker_type = direct_attacker_type;
        hit.direct_attacker_equipment = direct_attacker_equipment;
        hit.damage_type = Some(damage_type);
        hit.luck = luck;
        hit.source_is_killing = true;
    });
}

/// `LootContextParams.DIRECT_ATTACKING_ENTITY` facts for one entity id: its
/// registry type and — only when the id names a living entity (a client or a
/// mob) — its equipment enchantment levels. A projectile, explosion or unknown
/// id is not a `LivingEntity`, so it answers `(None, None)` and every
/// `entity_properties` equipment/type predicate on it fails closed.
fn loot_direct_attacker(
    eid: Option<i32>,
) -> (
    Option<String>,
    Option<std::collections::BTreeMap<String, i32>>,
) {
    let Some(eid) = eid.filter(|eid| *eid > 0) else {
        return (None, None);
    };
    let (entity_type, _) = loot_participant(eid);
    if entity_type.is_none() {
        return (None, None);
    }
    let (_, equipment) = loot_attacker_equipment(eid);
    (entity_type, Some(equipment))
}

/// The loot-table path a mob's death rolls: `minecraft:entities/zombie` for a bare
/// entity name, `mymod:entities/shadow_knight` for a namespaced one.
///
/// The namespace is the entity's own, exactly as a resource location defaults an
/// unqualified name to `minecraft`, so a modded entity reads its pack's table instead of
/// a `minecraft:` path that names nothing.
fn entity_loot_table_id(entity_name: &str) -> String {
    match entity_name.trim().split_once(':') {
        Some((namespace, path)) => format!("{namespace}:entities/{path}"),
        None => format!("minecraft:entities/{}", entity_name.trim()),
    }
}

fn mob_loot_table_id(etype: i64) -> String {
    entity_registry_1211()
        .get(usize::try_from(etype).unwrap_or(usize::MAX))
        .map(|spec| entity_loot_table_id(spec.name))
        // A numeric id nothing names: report the id itself rather than a path a
        // namespace-less lookup would misattribute to `minecraft`.
        .unwrap_or_else(|| format!("minecraft:entities/{etype}"))
}

/// The table a dying entity rolls. `Sheep.getDefaultLootTable` reads a
/// `entities/<mob>/<colour>` variant table for a wooled sheep and the plain
/// `entities/<mob>` (mutton only) while sheared. The variant is resolved by
/// probing the mounted data instead of carrying a per-entity table here: an
/// entity whose colour state names no mounted variant table keeps its base
/// table, and the probe never invents one.
fn mob_loot_table_id_for(etype: i64, facts: MobLootFacts) -> String {
    let base = mob_loot_table_id(etype);
    if facts.sheared {
        return base;
    }
    let colour = megu_core::dye_and_items::DyeColor::by_id(facts.colour)
        .unwrap_or(megu_core::dye_and_items::DyeColor::White);
    let variant = format!("{base}/{}", colour.name());
    if crate::chest_loot::loot_table_available(&variant) {
        variant
    } else {
        base
    }
}

/// The vanilla `LootContext` for one entity roll: the `THIS_ENTITY` facts
/// always, plus the hit parameters the death lane can prove. `/loot kill`
/// passes no hit — vanilla builds that context from
/// `damageSources().genericKill()`, which names no attacking entity.
fn mob_loot_context(
    etype: i64,
    facts: MobLootFacts,
    hit: Option<&MobLootHit>,
    credit: MobLootCredit,
) -> crate::chest_loot::LootContext {
    let mut context = crate::chest_loot::LootContext {
        this_entity_type: loot_entity_type(etype),
        this_on_fire: facts.burning,
        this_is_baby: facts.baby,
        this_entity_size: facts.size,
        this_is_captain: facts.captain,
        ..Default::default()
    };
    if let Some(hit) = hit {
        context.killed_by_player = hit.attacker_is_player;
        if credit == MobLootCredit::KillingHit || hit.source_is_killing {
            context.attacker_entity_type = hit.attacker_type.clone();
            context.direct_attacker_entity_type = hit.direct_attacker_type.clone();
            context.direct_attacker_equipment = hit.direct_attacker_equipment.clone();
            context.enchantments = hit.enchantments.clone();
            context.tool_item = hit.tool_item.clone();
            context.luck = hit.luck;
            context.damage_source_is_lightning = hit
                .damage_type
                .as_deref()
                .is_some_and(damage_type_is_lightning);
        }
    }
    context
}

/// Rolls that had to use the data-less fallback. Any non-zero count means this
/// install mounts no table for that entity (or a mod shipped none), not a
/// normal answer; `MOB_LOOT_TRACE` prints the id.
static MOB_LOOT_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// Last resort only: drops for an entity whose table this install does not
/// mount at all. The first occurrence always prints (an install with no tables
/// must say so once, not only under a trace flag); repeats stay quiet unless
/// `MOB_LOOT_TRACE` asks for them, so a data-less run cannot flood stderr.
fn mob_loot_data_less_fallback(table_id: &str, etype: i64, facts: MobLootFacts) -> Vec<Stack> {
    static ONCE: OnceLock<()> = OnceLock::new();
    MOB_LOOT_FALLBACKS.fetch_add(1, Ordering::Relaxed);
    if ONCE.set(()).is_ok() || crate::trace_env::env_flag!("MOB_LOOT_TRACE") {
        eprintln!(
            "megu-server: mob loot: no mounted table for {table_id} (etype {etype}); using the \
             data-less per-entity fallback — mount `datapacks/vanilla` for authoritative drops"
        );
    }
    let names: &[&str] = match etype {
        124 => &["rotten_flesh"],
        22 => &["beef", "leather"],
        23 => &["gunpowder"],
        91 => &["bone", "arrow"],
        19 => &["chicken", "feather"],
        77 => &["porkchop"],
        87 => &["mutton", "white_wool"],
        _ => &[],
    };
    names
        .iter()
        .filter_map(|n| name_to_item(n).map(|i| (i, 1u8, Vec::new())))
        .map(|mut st| {
            if facts.burning {
                if let Some(c) = smelt_result(st.0) {
                    st.0 = c;
                }
            }
            st
        })
        .collect()
}

/// Roll one entity's loot: the mounted `entities/<mob>` table through the
/// generic vanilla evaluator under the death context, then the live mod loot
/// modifiers as a post-vanilla seam. Materialization goes through the shared
/// `loot_item_to_stack_logged` component-aware converter used by container and
/// block loot.
///
/// `deid` names the entity whose recorded killing hit supplies the attacker
/// facts; `/loot kill` has no such record and goes through
/// [`mob_loot_from_command`] instead.
fn mob_loot_roll(
    deid: Option<i32>,
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    facts: MobLootFacts,
    credit: MobLootCredit,
) -> Vec<Stack> {
    let hit = deid.and_then(take_mob_loot_hit);
    let context = mob_loot_context(etype, facts, hit.as_ref(), credit);
    mob_loot_roll_in_context(dim, etype, pos, facts, context)
}

/// `/loot ... kill <target>`: vanilla builds its `LootContext` from
/// `damageSources().genericKill()` and then adds the command source entity as
/// the optional `LAST_DAMAGE_PLAYER` (players only), `ATTACKING_ENTITY` and
/// `DIRECT_ATTACKING_ENTITY`, with `THIS_ENTITY` the looted entity and `ORIGIN`
/// the source position. A player-run command therefore earns
/// `killed_by_player` loot and rolls `EnchantedCountIncreaseFunction` off that
/// player's equipment. `TOOL` stays absent — vanilla does not put the
/// attacker's mainhand into it for this source, so `match_tool` must stay
/// closed.
fn mob_loot_from_command(
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    facts: MobLootFacts,
    source_eid: Option<i32>,
) -> Vec<Stack> {
    let mut context = mob_loot_context(etype, facts, None, MobLootCredit::KillingHit);
    if let Some(source) = source_eid.filter(|eid| *eid > 0) {
        let (attacker_type, attacker_is_player) = loot_participant(source);
        let (_tool_item, enchantments) = loot_attacker_equipment(source);
        context.killed_by_player = attacker_is_player;
        context.attacker_entity_type = attacker_type.clone();
        context.direct_attacker_entity_type = attacker_type;
        // The command source *is* the direct entity vanilla adds, so the
        // `direct_attacker` equipment predicate reads its equipment too.
        context.direct_attacker_equipment = Some(enchantments.clone());
        context.enchantments = enchantments;
        context.luck = loot_attacker_luck(source);
    }
    mob_loot_roll_in_context(dim, etype, pos, facts, context)
}

/// The shared entity-roll tail: one evaluator, one materializer, one world-RNG
/// draw, then the live mod loot-modifier seam.
fn mob_loot_roll_in_context(
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    facts: MobLootFacts,
    context: crate::chest_loot::LootContext,
) -> Vec<Stack> {
    let table_id = mob_loot_table_id_for(etype, facts);
    let now = TICK_IDX.load(Ordering::Relaxed);
    let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
    let drops: Vec<Stack> =
        match crate::chest_loot::evaluate_loot_table_by_id(&table_id, &context, &mut rng) {
            Some(items) => items
                .iter()
                .filter_map(|item| loot_item_to_stack_logged(item, None))
                .collect(),
            None => mob_loot_data_less_fallback(&table_id, etype, facts),
        };
    crate::apply_live_mod_loot_modifiers(
        &table_id,
        dim,
        Some((
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        )),
        context.killed_by_player,
        context.tool_item.as_deref(),
        drops,
        now,
    )
}

// vanilla mob damage scales with difficulty: easy min(d/2+1,d),
// normal d, hard d*1.5; peaceful hostiles don't exist.
fn diff_mob_dmg(d: f32) -> f32 {
    match DIFFICULTY.load(Ordering::Relaxed) {
        0 => 0.0,
        1 => (d / 2.0 + 1.0).min(d),
        3 => d * 1.5,
        _ => d,
    }
}
// Vanilla `Player.hurt` (`cmx.a` offsets 60..124): explosions are
// `scalesWithDifficulty()`, so players use the same Easy `min(d/2+1, d)` /
// Hard `d*1.5` / Peaceful `0` scaling as mob attacks.
fn diff_expl_dmg(d: f32) -> f32 {
    diff_mob_dmg(d)
}
/// `LivingEntity.getArmorToughness()`'s worn half: the `generic.armor_toughness`
/// modifiers of the equipped pieces, resolved through `fold_stack_modifiers` —
/// each piece's own `attribute_modifiers` component when the stack carries one, else
/// its pinned vanilla default. `0.0 + ...` is not an empty fold: vanilla's base for the
/// attribute is the registry default, which every armour material adds onto.
fn armor_toughness_of(pairs: &[(ItemAttrSlotGroup, &Stack)]) -> f64 {
    apply_item_attribute_modifiers(0.0, pairs, ATTR_ARMOR_TOUGHNESS)
}

/// `LivingEntity.getAttributeValue(KNOCKBACK_RESISTANCE)`: the worn pieces' modifiers
/// layered on the registry default of `0.0`, clamped to the attribute's `[0, 1]` domain
/// the way `LivingEntity.knockback` reads it.
fn knockback_resist_of(c: &Client) -> f64 {
    let equipped = equipped_pairs(c);
    let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
        equipped.iter().map(|(g, s)| (*g, s)).collect();
    apply_item_attribute_modifiers(0.0, &pairs, ATTR_KNOCKBACK_RESISTANCE).clamp(0.0, 1.0)
}
/// `CombatRules.getDamageAfterAbsorb`'s armored points `g`, the one owner for
/// both the player (`armor_dmg_factor`) and mob (`mob_melee_mitigate`) armor
/// paths: armor weakened by the incoming damage scaled on armor toughness,
/// clamped to `[armor * 0.2, 20]`.
fn combat_armored_points(armor: f64, toughness: f64, raw: f32) -> f64 {
    let f = 2.0 + toughness / 4.0;
    let v = armor - f64::from(raw) / f;
    let lo = armor * 0.2;
    if v < lo {
        lo
    } else {
        v.min(20.0)
    }
}

/// `EnchantmentHelper.modifyArmorEffectiveness`: Breach's
/// `minecraft:armor_effectiveness` `add` effect (`-0.15` per level,
/// `data/minecraft/enchantment/breach.json`) applies to the armor-effectiveness
/// fraction `g / 25`, clamped to `[0, 1]`, and the hit is then scaled by
/// `1 - effectiveness`. Levels therefore stack additively on the fraction, not
/// multiplicatively on the reduction. The single owner of that arithmetic.
fn breach_armor_effectiveness(armored_points: f64, breach_level: i64) -> f64 {
    (armored_points / 25.0 - 0.15 * breach_level.max(0) as f64).clamp(0.0, 1.0)
}

/// `getArmorValue()` for the armor points that survive into
/// `getDamageAfterAbsorb`: `armor_pts` already carries the worn pieces'
/// modifiers (their own component, else the piece's pinned vanilla default); only
/// hand-held items still add on top.
fn player_armored_points(c: &Client, raw: f32) -> f64 {
    let equipped = equipped_pairs(c);
    let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
        equipped.iter().map(|(g, s)| (*g, s)).collect();
    let hand_pairs: Vec<(ItemAttrSlotGroup, &Stack)> = pairs
        .iter()
        .filter(|(g, _)| {
            matches!(
                g,
                ItemAttrSlotGroup::MainHand | ItemAttrSlotGroup::OffHand
            )
        })
        .copied()
        .collect();
    let armor = f64::from(*lk(&c.armor_pts))
        + apply_item_attribute_modifiers(0.0, &hand_pairs, ATTR_ARMOR);
    combat_armored_points(armor, armor_toughness_of(&pairs), raw)
}

// vanilla `CombatRules.getDamageAfterAbsorb`: the fraction of the hit the armor
// does not stop is `1 - g/25`, so armor points are capped at 20/25 = 80%.
fn armor_dmg_factor(c: &Client, raw: f32) -> f64 {
    1.0 - player_armored_points(c, raw) / 25.0
}
// Shared vanilla Protection-family EPF accumulator across worn armor component
// slices, capped at the vanilla ceiling of 20. `kind`: 0 generic (Protection),
// 1 fall (Feather Falling 3x), 2 explosion (Blast Protection 2x), 3 projectile
// (Projectile Protection 2x), 4 fire (Fire Protection 2x).
fn armor_comps_epf<'a>(comps_iter: impl IntoIterator<Item = &'a Comps>, kind: u8) -> i64 {
    let mut epf = 0i64;
    for comps in comps_iter {
        epf += enchant_level(comps, 27); // protection
        match kind {
            1 => epf += 3 * enchant_level(comps, 9),  // feather_falling
            2 => epf += 2 * enchant_level(comps, 3),  // blast_protection
            3 => epf += 2 * enchant_level(comps, 26), // projectile_protection
            4 => epf += 2 * enchant_level(comps, 11), // fire_protection
            _ => {}
        }
    }
    epf.min(20)
}

/// Shared vanilla `DamageTypeFlags` → EPF resolver used by both `Client`
/// (`damage_type_epf`) and `Mob` (`mob_damage_type_epf`).
fn armor_comps_epf_for_flags<F>(mut kind_epf: F, flags: &DamageTypeFlags) -> i64
where
    F: FnMut(u8) -> i64,
{
    let base = kind_epf(0);
    let mut epf = base;
    for (covered, kind) in [
        (flags.is_fall, 1u8),
        (flags.is_explosion, 2),
        (flags.is_projectile, 3),
        (flags.is_fire, 4),
    ] {
        if covered {
            epf += kind_epf(kind) - base;
        }
    }
    epf.min(20)
}

/// Shared vanilla `LivingEntity.getDamageAfterMagicAbsorb` Resistance factor:
/// `(25 - 5 * (amp + 1)) / 25`, clamped at `>= 0.0`.
fn effs_resistance_damage_factor(effs: &[Eff]) -> f64 {
    let amp = effs
        .iter()
        .filter(|effect| effect.left > 0 && effect.id == 10)
        .map(|effect| i64::from(effect.amp))
        .max();
    amp.map_or(1.0, |amp| {
        ((25.0 - 5.0 * (amp as f64 + 1.0)) / 25.0).max(0.0)
    })
}

/// Canonical vanilla `LivingEntity.actuallyHurt` mitigation pipeline shared by
/// both `Client` (`damage_source_mitigated`) and `Mob`
/// (`mob_damage_source_mitigated`, `mob_mitigate_damage`):
/// 1. Armor absorb (`getDamageAfterArmorAbsorb`, skipped for `bypasses_armor`).
/// 2. `bypasses_effects` short-circuit (returns post-armor untouched).
/// 3. Resistance (`getDamageAfterMagicAbsorb`, skipped for `bypasses_resistance`).
/// 4. Protection-family EPF (skipped for `bypasses_enchantments`).
fn living_mitigate_damage(
    raw: f32,
    armor_effectiveness: f64,
    resistance_factor: f64,
    epf: i64,
    flags: &DamageTypeFlags,
) -> f32 {
    let after_armor = if flags.bypasses_armor {
        f64::from(raw)
    } else {
        f64::from(raw) * (1.0 - armor_effectiveness)
    };
    if flags.bypasses_effects {
        return after_armor as f32;
    }
    let after_resistance = if flags.bypasses_resistance {
        after_armor
    } else {
        after_armor * resistance_factor
    };
    if after_resistance <= 0.0 {
        return 0.0;
    }
    if flags.bypasses_enchantments {
        return after_resistance as f32;
    }
    (after_resistance * (1.0 - 0.04 * epf as f64)) as f32
}

fn enchant_epf(c: &Client, kind: u8) -> i64 {
    let inv = lk(&c.inv);
    armor_comps_epf(
        [5i16, 6, 7, 8]
            .into_iter()
            .filter_map(|slot| inv.get(&slot).map(|(_, _, comps)| comps)),
        kind,
    )
}
#[cfg(all(test, megu_vanilla_data))]
fn dmg_after(c: &Client, raw: f32, kind: u8) -> f32 {
    dmg_after_breach(c, raw, kind, 0)
}
// call AFTER the hp write: if hp hit 0 and a totem is held (main or
// offhand), consume it — vanilla sets hp to 1, fires entity_status 35,
// plays the totem animation+sound, grants absorption/regen/fire_resist.
// Damage taken below the world bottom is `fellOutOfWorld` (the void caller in
// the main tick only applies it there), a `BYPASSES_INVULNERABILITY` source
// vanilla's `checkTotemDeathProtection` never sees.

/// `Entity.checkBelowWorld`'s floor: vanilla applies `out_of_world` once an
/// entity's Y drops below `level.getMinBuildHeight() - 64`, so the Overworld
/// floor is -128 and the Nether/End floor is -64 (their `min_y` is 0). A custom
/// `dimension_type` moves it with its own declared height.
fn void_damage_floor(dim: DimId) -> f64 {
    f64::from(dim.min_y()) - 64.0
}

fn totem_check(c: &Client) {
    let hp = *lk(&c.hp);
    let kind = {
        let p = lk(&c.pos);
        let below = p.1 < void_damage_floor(*lk(&c.dim));
        if c.generic_kill_pending.load(Ordering::SeqCst) {
            TotemDamageKind::Kill
        } else if below {
            TotemDamageKind::Void
        } else {
            TotemDamageKind::Ordinary
        }
    };
    let _ = try_trigger_totem_of_undying(c, hp, kind);
}
// Both death-protection paths own the effect guard; do not acquire it here.
fn totem_effects(ef: &mut Vec<Eff>) {
    ef.clear();
    // Vanilla grants 900 / 100 / 800 game ticks. At 20TPS a server tick is a game
    // tick, so these are also the stored server-tick values and the wire takes
    // them unchanged; there is no conversion left to apply.
    for (name, amp, dur) in [
        ("regeneration", 1, 900),
        ("absorption", 1, 100),
        ("fire_resistance", 0, 800),
    ] {
        let id = name_to_effect(name).expect("totem effect must exist in the effect registry");
        ef.push(Eff {
            id,
            amp,
            left: server_ticks(dur) as i32,
        });
    }
}
fn grant_totem_effects(c: &Client, ef: &mut Vec<Eff>) {
    for e in ef.iter() {
        let packet = remove_effect_pkt(c.eid, e.id);
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x43, packet.clone());
        }
        broadcast_seen(c.eid, |_| (0x43, packet.clone()));
    }
    totem_effects(ef);
    *lk(&c.absorb) = 8.0;
    for e in ef.iter() {
        // The wire uses game ticks even while the simulation stores server ticks.
        let packet = entity_effect_pkt(c.eid, e.id, e.amp, e.left);
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x76, packet.clone());
        }
        broadcast_seen(c.eid, |_| (0x76, packet.clone()));
    }
}
/// `LivingEntity.getArmorValue()` over the four armour slots. Each piece contributes
/// through `fold_stack_modifiers` — its own `attribute_modifiers` component when the
/// stack carries one, else its pinned vanilla default — and the worn set joins
/// `calculateValue`'s three-stage fold on the registry base of `0.0`. Vanilla
/// (`btn.eK` offsets 0..10) answers `Mth.floor(getAttributeValue(ARMOR))`, so a
/// fractional 10.5 reduces as 10, never as 11.
fn armor_pts_of(inv: &HashMap<i16, Stack>) -> i32 {
    let slots = [
        (5i16, ItemAttrSlotGroup::Head),
        (6, ItemAttrSlotGroup::Chest),
        (7, ItemAttrSlotGroup::Legs),
        (8, ItemAttrSlotGroup::Feet),
    ];
    let mut pairs: Vec<(ItemAttrSlotGroup, &Stack)> = Vec::new();
    for (slot, grp) in slots {
        if let Some(st) = inv.get(&slot) {
            pairs.push((grp, st));
        }
    }
    apply_item_attribute_modifiers(0.0, &pairs, ATTR_ARMOR).floor() as i32
}

/// The pre-model merge kernel, kept only as the differential's oracle: a
/// distance-only scan (`dist^2 < 1.0`) that ignores `ExperienceOrb`'s value and
/// id-group gates and picks its survivor by age.
///
/// The environment pass is `xp_orb_tick` now, so nothing in production calls
/// this. `merge_tests` still holds it to its verbatim full-pairwise reference
/// until that lane is re-pinned against the model.
///
/// Returns the eaten eids in the order the merge produced them, which is the order
/// the destroy packet goes out in, so it is part of the contract rather than an
/// artifact. Duplicates are possible and are kept: an orb eaten by an earlier `i`
/// is still a candidate for a later one, because the removal happens after the
/// whole scan (`retain` once, not per pair).
///
/// Bucketed by integer cell. Two positions less than 1.0 apart differ by at most
/// one on each axis after `floor`, so only the own cell and its 26 neighbours can
/// satisfy `dist^2 < 1.0`; a cell whose coordinates are at the i32 limit has no
/// neighbour there and `checked_add` says so rather than wrapping into a cell that
/// aliases. Iterating `i` in order, collecting its candidates in ascending index
/// order and breaking on the first match is the same sequence of comparisons the
/// full pairwise scan made, so which orb is eaten does not change. Sorting the orbs
/// first, or visiting candidates in any other order, *would* change it.
#[cfg(test)]
fn merge_xp_orbs(xl: &mut [Xp]) -> Vec<i32> {
    // Nothing to pair: an idle world must not pay even the merger borrow.
    if xl.len() < 2 {
        return Vec::new();
    }
    // `ReusableCellMerger::merge_orbs` reproduces this scan bit-identically —
    // integer cell buckets, ascending-index candidates, `dist^2 < 1.0`, the
    // dimension side table including the cleared-eid quirk — out of one
    // retained scratch instead of a fresh `CellBuckets` per pass.
    XP_DROP_MERGER.with(|m| {
        m.borrow_mut()
            .merge_orbs(
                xl,
                |eid| u64::from(entity_dim_of(eid).raw()),
                clear_entity_dim,
            )
            .to_vec()
    })
}

/// Finite segment geometry. Unlike Valence's inclusive infinite ray, pinned
/// AABB.clip tests entering faces, with epsilon on transverse bounds and open t.
#[derive(Clone, Copy)]
struct Aabb {
    min: [f64; 3],
    max: [f64; 3],
}
impl Aabb {
    fn new(a: [f64; 3], b: [f64; 3]) -> Self {
        Self {
            min: std::array::from_fn(|i| a[i].min(b[i])),
            max: std::array::from_fn(|i| a[i].max(b[i])),
        }
    }
    fn contains(&self, point: [f64; 3]) -> bool {
        (0..3).all(|i| self.min[i] <= point[i] && point[i] < self.max[i])
    }
    fn clip(&self, start: [f64; 3], end: [f64; 3]) -> Option<[f64; 3]> {
        const EPSILON: f64 = 1.0e-7;
        let delta: [f64; 3] = std::array::from_fn(|i| end[i] - start[i]);
        let mut nearest = 1.0;
        let mut hit = false;
        for axis in 0..3 {
            let face = if delta[axis] > EPSILON {
                self.min[axis]
            } else if delta[axis] < -EPSILON {
                self.max[axis]
            } else {
                continue;
            };
            let t = (face - start[axis]) / delta[axis];
            let j = (axis + 1) % 3;
            let k = (axis + 2) % 3;
            let p = start[j] + t * delta[j];
            let q = start[k] + t * delta[k];
            if 0.0 < t
                && t < nearest
                && self.min[j] - EPSILON < p
                && p < self.max[j] + EPSILON
                && self.min[k] - EPSILON < q
                && q < self.max[k] + EPSILON
            {
                nearest = t;
                hit = true;
            }
        }
        hit.then(|| std::array::from_fn(|i| start[i] + nearest * delta[i]))
    }
}

/// Adapter for historical segment regression fixtures.
#[cfg(all(test, megu_vanilla_data))]
fn projectile_segment_hits(
    start: [f64; 3],
    end: [f64; 3],
    target: (f64, f64, f64),
    rx: f64,
    y_lo: f64,
    y_hi: f64,
) -> bool {
    let vel = std::array::from_fn(|i| end[i] - start[i]);
    let mut spec = ProjectileKind::Arrow.spec();
    spec.hit_margin = 0.0;
    sweep_projectile_segment(
        start,
        vel,
        spec,
        -1,
        &mut FlightContacts::default(),
        |_| None,
        [(
            1,
            (
                [target.0 - rx, target.1 - y_lo, target.2 - rx],
                [target.0 + rx, target.1 + y_hi, target.2 + rx],
            ),
        )],
    )
    .is_some()
}

/// Vanilla `LivingEntity.invulnerableTime` for mobs is ten game ticks
/// (`hurt`'s `invulnerableTime > 10` gate). The melee/sweep gates in
/// play_protocol.rs read `Mob.hurt_at` as a wall instant (500 ms), so this
/// per-tick pass keeps the wall stamp in agreement with the tick stamp:
/// while `TICK_IDX - last_hurt_tick < 10` the wall stamp is pushed into the
/// future (its `elapsed()` saturates to 0, so the gate stays shut even under
/// `/tick freeze` or lag), and once the window has closed the stamp is backed
/// out to exactly the hurt instant so downstream readers — `recently_hurt`'s
/// two-second XP window and despawn observation — see the same wall time they
/// always did. A fresh wall stamp with no tick stamp (paths that still write
/// only `hurt_at`) is adopted into the tick window on the next tick.
const MOB_HURT_WINDOW_GT: u64 = 10;

static MOB_LAST_HURT_AMOUNT: OnceLock<Mutex<EntityIntMap<f32>>> = OnceLock::new();
fn mob_last_hurt_amount() -> &'static Mutex<EntityIntMap<f32>> {
    MOB_LAST_HURT_AMOUNT.get_or_init(Mutex::default)
}
static MOB_EFFECTS: OnceLock<Mutex<EntityIntMap<Vec<Eff>>>> = OnceLock::new();
fn mob_effects() -> &'static Mutex<EntityIntMap<Vec<Eff>>> {
    MOB_EFFECTS.get_or_init(Mutex::default)
}
static MOB_ABSORPTION_AMOUNTS: OnceLock<Mutex<EntityIntMap<f32>>> = OnceLock::new();
fn mob_absorption_amounts() -> &'static Mutex<EntityIntMap<f32>> {
    MOB_ABSORPTION_AMOUNTS.get_or_init(Mutex::default)
}
/// Hard ceiling on `MOB_LAST_HURT_AMOUNT` rows. Both side tables mirror live
/// mobs, which `MOB_CAP` already bounds, and the per-tick retain drops ids the
/// mob list no longer holds — so this is the defensive backstop for a burst of
/// inserts between two sweeps. Evicting a row only re-opens that mob's hurt
/// window on its next hit.
const MAX_MOB_LAST_HURT_ENTRIES: usize = MAX_ALL_MOB_DESPAWN_ENTRIES;
/// Hard ceiling on `MOB_EFFECTS` rows, for the same reason: an evicted entry
/// re-reads as "no effects" until the next application writes it again.
const MAX_MOB_EFFECTS_ENTRIES: usize = MAX_ALL_MOB_DESPAWN_ENTRIES;

/// Enforce [`MAX_MOB_LAST_HURT_ENTRIES`] after the live-id retain sweep.
/// HashMap iteration order is arbitrary; any excess row is re-seeded on the
/// evicted mob's next hurt.
fn bound_mob_last_hurt_amount(map: &mut EntityIntMap<f32>) {
    while map.len() > MAX_MOB_LAST_HURT_ENTRIES {
        let Some(eid) = map.keys().next().copied() else {
            break;
        };
        map.remove(&eid);
    }
}

/// Enforce [`MAX_MOB_EFFECTS_ENTRIES`] after the live-id retain sweep.
fn bound_mob_effects(map: &mut EntityIntMap<Vec<Eff>>) {
    while map.len() > MAX_MOB_EFFECTS_ENTRIES {
        let Some(eid) = map.keys().next().copied() else {
            break;
        };
        map.remove(&eid);
    }
}
fn mob_resistance_damage_factor(mob: &Mob) -> f64 {
    lk(mob_effects())
        .get(&mob.eid)
        .map_or(1.0, |effs| effs_resistance_damage_factor(effs))
}

/// Vanilla `LivingEntity.tickEffects` for all non-player mobs sharing the
/// canonical `mob_effects()` table: decrements finite durations (leaving
/// `i32::MAX` infinite effects intact), applies Regeneration (`50 >> amp`),
/// non-lethal Poison (`25 >> amp`, down to 1.0 HP, immune on `#minecraft:undead`
/// and spiders), and lethal Wither (`40 >> amp`, immune on wither/wither_skeleton)
/// through `apply_mob_damage_mitigated`, and broadcasts `0x43` RemoveMobEffect
/// plus Glowing shared-flag (`0x40`) clear on expiry.
fn tick_mob_effects_step() {
    enum MobEffectAction {
        Heal(f32),
        Poison(f32),
        Wither(f32),
    }

    let mut actions: Vec<(i32, MobEffectAction)> = Vec::new();
    let mut expired: Vec<(i32, i32)> = Vec::new();
    {
        let mut store = lk(mob_effects());
        if store.is_empty() {
            return;
        }
        let tick_now = TICK_IDX.load(Ordering::Relaxed);
        store.retain(|&eid, list| {
            for e in list.iter_mut() {
                let duration = e.left;
                if e.left != i32::MAX {
                    e.left -= 1;
                }
                let due = |iv: i32| -> bool {
                    if duration == i32::MAX {
                        tick_now.is_multiple_of(iv as u64)
                    } else {
                        duration % iv == 0
                    }
                };
                match e.id {
                    9 => {
                        let iv = server_ticks(
                            crate::effects::periodic_effect_interval(50, e.amp) as u64,
                        )
                        .max(1) as i32;
                        if due(iv) {
                            actions.push((
                                eid,
                                MobEffectAction::Heal(crate::effects::regeneration_heal(e.amp)),
                            ));
                        }
                    }
                    18 => {
                        let iv = server_ticks(
                            crate::effects::periodic_effect_interval(25, e.amp) as u64,
                        )
                        .max(1) as i32;
                        if due(iv) {
                            actions.push((
                                eid,
                                MobEffectAction::Poison(crate::effects::poison_damage(e.amp)),
                            ));
                        }
                    }
                    19 => {
                        let iv = server_ticks(
                            crate::effects::periodic_effect_interval(40, e.amp) as u64,
                        )
                        .max(1) as i32;
                        if due(iv) {
                            actions.push((
                                eid,
                                MobEffectAction::Wither(crate::effects::wither_damage(e.amp)),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            list.retain(|e| {
                if e.left <= 0 {
                    expired.push((eid, e.id));
                    false
                } else {
                    true
                }
            });
            !list.is_empty()
        });
    }

    if actions.is_empty() && expired.is_empty() {
        return;
    }

    let mob_snap: HashMap<i32, Arc<Mob>> = lk(mobs())
        .iter()
        .map(|m| (m.eid, Arc::clone(m)))
        .collect();

    for (eid, action) in actions {
        let Some(mob) = mob_snap.get(&eid) else {
            continue;
        };
        let undead = enchantment_targets_undead(mob.etype);
        let spec_name = entity_spec_by_id(mob.etype).map(|s| s.name).unwrap_or("");
        match action {
            MobEffectAction::Heal(amount) => {
                if undead {
                    continue;
                }
                let max_hp = entity_spec_by_id(mob.etype)
                    .map(|s| s.max_health)
                    .unwrap_or(20.0);
                let next = {
                    let mut h = lk(&mob.hp);
                    if *h <= 0.0 || *h >= max_hp {
                        continue;
                    }
                    *h = (*h + amount).min(max_hp);
                    *h
                };
                broadcast_mob_meta(mob.eid, META_INDEX_HEALTH, MetaValue::Float(next));
            }
            MobEffectAction::Poison(amount) => {
                if undead
                    || matches!(spec_name, "minecraft:spider" | "minecraft:cave_spider")
                {
                    continue;
                }
                let cur_hp = *lk(&mob.hp);
                if cur_hp <= 1.0 {
                    continue;
                }
                let src = DamageSource::new("magic");
                let mitigated = mob_damage_source_mitigated(mob, amount, &src, 0);
                let capped = mitigated.min((cur_hp - 1.0).max(0.0));
                if capped > 0.0 {
                    let _ = apply_mob_damage(
                        mob,
                        capped,
                        &src,
                        None,
                        MobDeathMode::Kill(MobLootCredit::MemoryOnly),
                    );
                }
            }
            MobEffectAction::Wither(amount) => {
                if matches!(spec_name, "minecraft:wither" | "minecraft:wither_skeleton") {
                    continue;
                }
                let _ = apply_mob_damage_mitigated(
                    mob,
                    amount,
                    &DamageSource::new("wither"),
                    None,
                    MobDeathMode::Kill(MobLootCredit::MemoryOnly),
                );
            }
        }
    }

    let glowing_id = name_to_effect("minecraft:glowing");
    let absorption_id = name_to_effect("minecraft:absorption");
    for (eid, eff_id) in expired {
        broadcast_seen(eid, move |_c| (0x43, remove_effect_pkt(eid, eff_id)));
        if Some(eff_id) == absorption_id {
            lk(mob_absorption_amounts()).remove(&eid);
        }
        if Some(eff_id) == glowing_id {
            if let Some(mob) = mob_snap.get(&eid) {
                let fire_bit = u8::from(*lk(&mob.fire_ticks) > 0);
                broadcast_mob_meta(eid, META_INDEX_SHARED_FLAGS, MetaValue::Byte(fire_bit));
            }
        }
    }
}

/// Vanilla 1.21.1 mob natural `generic.armor` base attribute derived from the
/// extracted `assets/vanilla_world_facts_1211.json` class hierarchy (no
/// hardcoded entity-name table):
/// - `Zombie` family (`Zombie`, `ZombieVillager`, `Husk`, `Drowned`,
///   `ZombifiedPiglin`) inherits `Zombie.createAttributes()` `ARMOR = 2.0`
/// - `WitherBoss.createAttributes()` sets `ARMOR = 4.0`
/// - `MagmaCube` base armor is `3.0`
fn mob_natural_armor(etype: i64) -> f64 {
    let Some(spec) = entity_spec_by_id(etype) else {
        return 0.0;
    };
    let Some(row) = entity_type_fact_row(spec.name) else {
        return 0.0;
    };
    if row.get("can_pick_up_loot_owner").map(J::str)
        == Some("net.minecraft.world.entity.monster.Zombie")
    {
        return 2.0;
    }
    match row.get("entity_class").map(J::str) {
        Some("net.minecraft.world.entity.boss.wither.WitherBoss") => 4.0,
        Some("net.minecraft.world.entity.monster.MagmaCube") => 3.0,
        _ => 0.0,
    }
}

/// Mob armor is tracked in the equipment side table rather than `Mob` itself,
/// layered on top of the mob's natural base armor (`mob_natural_armor`).
/// Resolve the four armor slots through the same item rows and explicit
/// `attribute_modifiers` codec players use.
fn mob_armor_values(mob: &Mob) -> (f64, f64) {
    let (base_armor, base_toughness) = with_entity_key(mob.eid, |key| {
        let has_base_armor = lk(attrs())
            .get(key)
            .is_some_and(|m| m.contains_key("generic.armor"));
        let has_armor_attr = has_base_armor
            || attr_modifiers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .is_some_and(|m| m.contains_key("generic.armor"));
        let base_armor = if has_armor_attr {
            attr_effective_of(key, "generic.armor")
        } else {
            mob_natural_armor(mob.etype)
        };
        let has_base_tough = lk(attrs())
            .get(key)
            .is_some_and(|m| m.contains_key("generic.armor_toughness"));
        let has_tough_attr = has_base_tough
            || attr_modifiers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .is_some_and(|m| m.contains_key("generic.armor_toughness"));
        let base_toughness = if has_tough_attr {
            attr_effective_of(key, "generic.armor_toughness")
        } else {
            0.0
        };
        (base_armor, base_toughness)
    });
    let equipment = lk(mob_equipment());
    let Some(eq) = equipment.get(&mob.eid) else {
        return (base_armor, base_toughness);
    };
    let slot_rows = [
        (EquipmentSlot::Feet, ItemAttrSlotGroup::Feet),
        (EquipmentSlot::Legs, ItemAttrSlotGroup::Legs),
        (EquipmentSlot::Chest, ItemAttrSlotGroup::Chest),
        (EquipmentSlot::Head, ItemAttrSlotGroup::Head),
    ];
    let mut owned: Vec<(ItemAttrSlotGroup, Stack)> = Vec::new();
    for (slot, group) in slot_rows {
        let stack = eq.get(slot).clone();
        if stack.1 == 0 {
            continue;
        }
        owned.push((group, stack));
    }
    let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
        owned.iter().map(|(group, stack)| (*group, stack)).collect();
    (
        apply_item_attribute_modifiers(base_armor, &pairs, ATTR_ARMOR),
        apply_item_attribute_modifiers(base_toughness, &pairs, ATTR_ARMOR_TOUGHNESS),
    )
}

/// Protection-family EPF across a mob's four worn armor slots, capped at the
/// vanilla ceiling of 20. `kind` matches `enchant_epf`: 0 generic (Protection),
/// 1 fall (Feather Falling 3x), 2 explosion (Blast Protection 2x),
/// 3 projectile (Projectile Protection 2x), 4 fire (Fire Protection 2x).
fn mob_enchant_epf(mob: &Mob, kind: u8) -> i64 {
    let equipment = lk(mob_equipment());
    let Some(eq) = equipment.get(&mob.eid) else {
        return 0;
    };
    armor_comps_epf(
        [
            EquipmentSlot::Feet,
            EquipmentSlot::Legs,
            EquipmentSlot::Chest,
            EquipmentSlot::Head,
        ]
        .into_iter()
        .map(|slot| &eq.get(slot).2),
        kind,
    )
}

fn mob_damage_type_epf(mob: &Mob, flags: &DamageTypeFlags) -> i64 {
    armor_comps_epf_for_flags(|kind| mob_enchant_epf(mob, kind), flags)
}

fn mob_melee_epf(mob: &Mob) -> i64 {
    mob_enchant_epf(mob, 0)
}

/// `LivingEntity.actuallyHurt` for a typed damage source on a mob: shares the
/// exact `living_mitigate_damage` pipeline with players, honoring
/// `bypasses_armor`, `bypasses_effects`, `bypasses_resistance`,
/// `bypasses_enchantments`, and typed Protection-family EPF.
fn mob_damage_source_mitigated(
    mob: &Mob,
    raw: f32,
    source: &DamageSource<'_>,
    breach_level: i64,
) -> f32 {
    let flags = damage_source_flags(source);
    if !flags.bypasses_invulnerability {
        if flags.is_fire
            && (mob_fire_immune(mob.etype)
                || name_to_effect("fire_resistance").is_some_and(|fire_res_id| {
                    lk(mob_effects())
                        .get(&mob.eid)
                        .is_some_and(|rows| rows.iter().any(|e| e.id == fire_res_id && e.left > 0))
                }))
        {
            return 0.0;
        }
        if flags.is_fall
            && (mob_fall_damage_immune(mob.etype)
                || name_to_effect("slow_falling").is_some_and(|slow_fall_id| {
                    lk(mob_effects())
                        .get(&mob.eid)
                        .is_some_and(|rows| rows.iter().any(|e| e.id == slow_fall_id && e.left > 0))
                }))
        {
            return 0.0;
        }
        if flags.is_projectile && etype_is(mob.etype, "enderman") {
            return 0.0;
        }
    }
    // Vanilla `Witch.applyDamageAfterMagicAbsorb`: 85% reduction against
    // `#minecraft:witch_resistant_to` magic sources across every damage path
    // (`/damage`, splash/lingering potions, `/effect instant_damage`, fangs).
    let effective_raw = if flags.is_magic
        && entity_spec_by_id(mob.etype).is_some_and(|spec| spec.name == "minecraft:witch")
    {
        raw * 0.15
    } else if !flags.bypasses_invulnerability && etype_is(mob.etype, "ender_dragon") {
        // Vanilla `EnderDragon.hurt(EnderDragonPart, DamageSource, float)`:
        // head strikes deal full damage while body/wing/tail strikes pay
        // `damage / 4 + 1`.
        dragon_part_damage(dragon_combat_part_for_attacker(mob, source.cause), raw)
    } else {
        raw
    };
    let (armor, toughness) = mob_armor_values(mob);
    let armor_effectiveness = breach_armor_effectiveness(
        combat_armored_points(armor, toughness, effective_raw),
        breach_level,
    );
    living_mitigate_damage(
        effective_raw,
        armor_effectiveness,
        mob_resistance_damage_factor(mob),
        mob_damage_type_epf(mob, &flags),
        &flags,
    )
}

/// `LivingEntity.actuallyHurt` for a damage hit on a mob: armor with Breach
/// subtracted from the armor-effectiveness fraction, Resistance, and
/// protection-family EPF (`kind` matches `enchant_epf`).
fn mob_mitigate_damage(mob: &Mob, raw: f32, kind: u8, breach_level: i64) -> f32 {
    let (armor, toughness) = mob_armor_values(mob);
    let armor_effectiveness =
        breach_armor_effectiveness(combat_armored_points(armor, toughness, raw), breach_level);
    living_mitigate_damage(
        raw,
        armor_effectiveness,
        mob_resistance_damage_factor(mob),
        mob_enchant_epf(mob, kind),
        &DamageTypeFlags::default(),
    )
}

/// `LivingEntity.actuallyHurt` for a player melee hit on a mob: armor with
/// Breach subtracted from the armor-effectiveness fraction, generic Protection
/// EPF, and any Resistance rows the mob-effect table carries for the victim.
fn mob_melee_mitigate(mob: &Mob, raw: f32, breach_level: i64) -> f32 {
    mob_mitigate_damage(mob, raw, 0, breach_level)
}

/// Vanilla mob melee invulnerability: inside the ten-game-tick window a new
/// hit lands only for its excess over the stored incoming amount. Outside the
/// window the full amount lands. Returns the differential amount to apply.
fn mob_melee_hurt_gate(mob: &Mob, amount: f32) -> Option<f32> {
    let now_tick = TICK_IDX.load(Ordering::Relaxed);
    let elapsed = lk(&mob.last_hurt_tick).map(|tick| now_tick.saturating_sub(tick));
    let (accepted, in_window) = match elapsed {
        Some(ticks) if ticks < MOB_HURT_WINDOW_GT => {
            let last = lk(mob_last_hurt_amount())
                .get(&mob.eid)
                .copied()
                .unwrap_or(0.0);
            if amount <= last {
                return None;
            }
            (amount - last, true)
        }
        _ => (amount, false),
    };
    if !in_window {
        *lk(&mob.last_hurt_tick) = Some(now_tick);
        *lk(&mob.hurt_at) = Instant::now();
    }
    lk(mob_last_hurt_amount()).insert(mob.eid, amount);
    Some(accepted)
}

/// The 1.21.1 mob kinds whose `isSensitiveToWater()` returns `true`: the
/// enderman, blaze, snow golem and strider classes all answer
/// `iconst_1; ireturn` to the `LivingEntity` accessor (`fl`) in the pinned
/// jar (blaze `cjm`, enderman `cjt`, snow golem `cgc`, strider `ckq`).
const WATER_SENSITIVE_ETYPES: [i64; 4] = [8, 33, 96, 103];

/// The column's sky height for the rain check. A column the generator has
/// already built is read without waiting (`peek_cols_dim` never blocks); an
/// unbuilt or contended one reports `None`, and the caller defers the rain
/// half of the tick rather than stalling the tick thread on worldgen.
fn live_sky_height(dim: DimId, bx: i32, bz: i32) -> Option<i32> {
    if dim != DimId::Overworld {
        return None;
    }
    if !worldgen::enabled() {
        return Some(height_at_dim(dim, bx, bz));
    }
    match worldgen::peek_cols_dim(dim, bx >> 4, bz >> 4) {
        worldgen::PeekCols::Ready(cols) => {
            Some(cols.surface((bx & 15) as usize, (bz & 15) as usize))
        }
        _ => None,
    }
}

/// `LivingEntity.tick`'s water-sensitivity tail, verified against the pinned
/// 1.21.1 jar (class `bul`, method `m_`): once per tick, off the client and
/// while `isSensitiveToWater() && isInWaterRainOrBubble()`, the entity takes
/// `hurt(damageSources().drown(), 1.0f)`. `isInWaterRainOrBubble` is water,
/// rain on a sky-exposed column, or a bubble column cut — a bubble column
/// cell is a fluid cell here, so it reads as water.
///
/// The `hurt` call runs the ordinary hurt window, so the 1.0 drown tick lands
/// through `mob_melee_hurt_gate` and the armor/resistance pipeline; `drown` is
/// inside `#minecraft:bypasses_wolf_armor`, so a wolf's body armor never eats
/// it. The enderman's escape teleport is the behavior tick's own response to
/// the same two observations, not this pass.
fn living_water_sensitivity_tick() {
    let Some(reg) = breg() else {
        return;
    };
    let raining = RAINING.load(Ordering::Relaxed) != 0;
    // Take the positions under the mob lock and nothing else: the hazard reads
    // below touch block storage and generator state, which must not nest
    // inside it.
    let wet: Vec<(i32, i64, DimId, f64, f64, f64)> = {
        let mobs = lk(mobs());
        mobs.iter()
            .filter(|mob| WATER_SENSITIVE_ETYPES.contains(&mob.etype))
            .map(|mob| {
                let (x, y, z, ..) = *lk(&mob.pos);
                (mob.eid, mob.etype, mob.dim, x, y, z)
            })
            .collect()
    };
    for (eid, etype, dim, x, y, z) in wet {
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let in_water = reg.has_water(block_at_dim(dim, bx, by, bz));
        let in_rain =
            raining && live_sky_height(dim, bx, bz).is_some_and(|sky| by + 1 >= sky);
        let amount = ai_enderman_water_hazard_damage(in_water, in_rain);
        if amount <= 0.0 {
            continue;
        }
        let mob = {
            let mobs = lk(mobs());
            mobs.iter().find(|m| m.eid == eid).cloned()
        };
        let Some(mob) = mob else { continue };
        if *lk(&mob.hp) <= 0.0 {
            continue;
        }
        let Some(accepted) = mob_melee_hurt_gate(&mob, amount) else {
            continue;
        };
        let damage = mob_melee_mitigate(&mob, accepted, 0);
        let hp = {
            let mut h = lk(&mob.hp);
            *h -= damage;
            *h
        };
        broadcast_seen(eid, |_c| (0x24, hurt_anim(eid)));
        mob_hurt_sound_eid(eid);
        if hp <= 0.0 {
            mob_env_die(eid, etype, x, y, z, *lk(&mob.fire_ticks) > 0);
        }
    }
}

fn mob_hurt_window_tick() {
    let now_tick = TICK_IDX.load(Ordering::Relaxed);
    let now = Instant::now();
    let reg = breg();
    for mob in lk(mobs()).iter() {
        // `LayeredCauldronBlock.entityInside`: a burning entity standing in a
        // water or powder-snow cauldron is extinguished; water drops a level
        // (level 1 empties) and powder snow becomes water at the same level.
        if *lk(&mob.fire_ticks) > 0 {
            if let Some(reg) = reg {
                let (mx, my, mz, ..) = *lk(&mob.pos);
                let (bx, by, bz) = (mx.floor() as i32, my.floor() as i32, mz.floor() as i32);
                let st = block_at_dim(mob.dim, bx, by, bz);
                if let Some(state) = cauldron_state_of(reg, st) {
                    let quenched = cauldron_extinguish(state);
                    if quenched != state {
                        if let Some(next) = quenched.to_state(reg) {
                            set_block_dim(mob.dim, bx, by, bz, next);
                            note_block_update_dim(mob.dim, bx, by, bz, next);
                        }
                        *lk(&mob.fire_ticks) = 0;
                    }
                }
            }
        }
        let mut hurt_tick = lk(&mob.last_hurt_tick);
        let mut hurt_at = lk(&mob.hurt_at);
        match *hurt_tick {
            Some(t) if now_tick.saturating_sub(t) < MOB_HURT_WINDOW_GT => {
                *hurt_at = now + Duration::from_secs(3600);
            }
            Some(_) => {
                if hurt_at.elapsed() < Duration::from_millis(500) {
                    *hurt_at = now - Duration::from_millis(500);
                }
            }
            None => {
                if hurt_at.elapsed() < Duration::from_millis(500) {
                    *hurt_tick = Some(now_tick);
                    *hurt_at = now + Duration::from_secs(3600);
                }
            }
        }
    }
}

fn apply_arrow_punch(mob: &Mob, dx: f64, dz: f64, level: i32) {
    let speed = dx.hypot(dz).max(0.01);
    let distance = 0.6 * f64::from(level);
    let (x, y, z, yaw, pitch) = {
        let mut pos = lk(&mob.pos);
        pos.0 += dx / speed * distance;
        pos.2 += dz / speed * distance;
        *pos
    };
    broadcast_seen(mob.eid, |_| (0x70, entity_teleport(mob.eid, x, y, z, yaw, pitch, true)));
}

/// One recorded projectile hit on a player victim: shield gate,
/// invulnerability, absorption/armor/totem and the hurt+health packets,
/// then the vanilla death line when the hit killed.
struct ArrowHit {
    dim: DimId,
    victim: i32,
    dmg: f32,
    ax: f64,
    az: f64,
    owner: i32,
    kind: u8,
    weapon: Option<String>,
    arrow: i32,
    /// `AbstractArrow.pierceLevel` at contact time: a stood `hurt` only
    /// discards the projectile while this is 0.
    pierce: i32,
}

/// Trident pre-flight gate for `arrow_tick`: Loyalty return flight and the
/// first-observation Riptide resolve. `true` means the projectile was consumed
/// this tick (the caller's `continue`).
fn arrow_trident_gate(
    a: &mut Arrow,
    eid: i32,
    dead: &mut Vec<i32>,
    returning: &mut HashSet<i32>,
    seen_tridents: &mut HashSet<i32>,
) -> bool {
    // Loyalty return flight (`ThrownTrident.tick` once `dealtDamage` is set):
    // `delta = delta * 0.95 + dir(owner_eye).normalize() * 0.05 * loyalty`,
    // the trident's own Y follows `dir.y * 0.015 * loyalty`, and the return
    // whoosh plays once on the first return tick. No dimension floor gates it,
    // so a trident below `min_y` still comes home.
    if returning.contains(&eid) {
        let owner_pos = lk(clients())
            .iter()
            .find(|c| c.eid == a.owner && *lk(&c.dim) == entity_dim_of(eid))
            .map(|c| {
                let p = lk(&c.pos);
                let eye = f64::from(player_eye_height_for_state(
                    *lk(&c.sneaking),
                    *lk(&c.fall_fly),
                    client_abilities_flying_bit(c.eid),
                ));
                (p.0, p.1 + eye, p.2)
            });
        // `ThrownTrident.isAcceptibleReturnOwner`, false path: the trident is
        // spawned as an item entity where it hangs, in its own dimension
        // (`arrow_land_tridents` does the drop), never deleted outright.
        let Some((ox, oy, oz)) = owner_pos else {
            returning.remove(&eid);
            seen_tridents.remove(&eid);
            dead.push(eid);
            return true;
        };
        let eval = evaluate_trident_special(&TridentSpecialCtx {
            loyalty: a.loy,
            trident: [a.x, a.y, a.z],
            owner: [ox, oy, oz],
            ..Default::default()
        });
        let d = [ox - a.x, oy - a.y, oz - a.z];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if n <= 1.0 {
            returning.remove(&eid);
            seen_tridents.remove(&eid);
            dead.push(eid);
            return true;
        }
        let imp = eval.loyalty_return.unwrap_or([0.0; 3]);
        a.dx = a.dx * 0.95 + imp[0];
        a.dy = a.dy * 0.95 + imp[1];
        a.dz = a.dz * 0.95 + imp[2];
        // `setPosRaw(getX(), getY() + d.y * 0.015 * loyalty, getZ())`.
        a.y += (d[1] / n) * 0.015 * a.loy as f64;
        a.x += a.dx;
        a.y += a.dy;
        a.z += a.dz;
        let (ax, ay, az) = (a.x, a.y, a.z);
        broadcast_seen(eid, |_c| {
            (0x70, entity_teleport(eid, ax, ay, az, 0.0, 0.0, true))
        });
        return true;
    }
    // Riptide resolves the first tick the projectile is observed:
    // vanilla `releaseUsing` never spawns one — the thrower is
    // propelled along the look vector (wet-only) and keeps the item.
    if seen_tridents.insert(eid) {
        let riptide = enchant_level(&a.ret_comps, 31);
        if (1..=3).contains(&riptide) {
            let owner = lk(clients())
                .iter()
                .find(|c| c.eid == a.owner && *lk(&c.dim) == entity_dim_of(eid))
                .cloned();
            if let Some(oc) = owner {
                let (x, y, z, yaw, pitch, on_ground) = *lk(&oc.pos);
                let (yr, pr) = ((yaw as f64).to_radians(), (pitch as f64).to_radians());
                let eval = evaluate_trident_special(&TridentSpecialCtx {
                    riptide,
                    too_damaged: trident_too_damaged(&a.ret_comps),
                    wet: trident_thrower_wet(&oc),
                    on_ground,
                    look: [
                        -yr.sin() * pr.cos(),
                        -pr.sin(),
                        yr.cos() * pr.cos(),
                    ],
                    ..Default::default()
                });
                if let RiptideOutcome::Launch(launch) = eval.riptide {
                    let pkt = velocity_pkt(
                        oc.eid,
                        (launch.velocity[0] * 8000.0) as i16,
                        (launch.velocity[1] * 8000.0) as i16,
                        (launch.velocity[2] * 8000.0) as i16,
                    );
                    if let Ok(mut w) = oc.sock.lock() {
                        let _ = send_packet(&mut w, 0x5a, pkt.clone());
                    }
                    broadcast_seen_ex(oc.eid, oc.eid, |_c| (0x5a, pkt.clone()));
                    lk(riptide_spin()).insert(
                        oc.eid,
                        TICK_IDX.load(Ordering::Relaxed) + server_ticks(u64::from(launch.spin_ticks)),
                    );
                    broadcast_spin_flags(&oc, true);
                    if launch.ground_boost > 0.0 {
                        let mut p = lk(&oc.pos);
                        p.1 += launch.ground_boost;
                    }
                    // The release sound is the enchantment's `trident_sound`
                    // entry for the highest level: riptide_1..3.
                    let snd = sound_pkt_named_ex(
                        &format!("item.trident.riptide_{riptide}"),
                        SOUND_SOURCE_PLAYERS,
                        x,
                        y,
                        z,
                        1.0,
                        1.0,
                    );
                    broadcast_seen(oc.eid, |_c| (0x68, snd.clone()));
                }
                // Refused launches also never leave the hand.
                trident_restore(&oc, a.ret_item, &a.ret_comps);
                a.ret_item = 0;
                dead.push(eid);
                return true;
            }
        }
    }
    false
}

/// Stuck-arrow TTL countdown and the survival pickup pass
/// (`AbstractArrow.tryPickup`/`b_(cmx)`). Always consumes the tick.
fn arrow_stuck_step(a: &mut Arrow, eid: i32, adim: DimId, dead: &mut Vec<i32>) {
    // `AbstractArrow.l()`: `shakeTime` decrements every tick; `b_(cmx)`
    // refuses pickup while it is still positive.
    if a.shake > 0 {
        a.shake -= 1;
    }
    let mut policy = ProjectileDespawnPolicy {
        ground_life: ARROW_GROUND_LIFE_TICKS
            .saturating_sub(u32::try_from(a.ttl.max(0)).unwrap_or(0)),
    };
    let family = match a.kind {
        1 => ProjectileFamily::Trident,
        2 => ProjectileFamily::SpectralArrow,
        _ => ProjectileFamily::Arrow,
    };
    if policy.tick(ProjectileTick {
        family,
        in_ground: true,
        returning_to_owner: false,
        y: a.y,
        min_y: crate::worldgen::min_y_dim(adim),
        chunk_loaded: true,
    }) {
        a.ttl = 0;
        dead.push(eid);
        return;
    }
    a.ttl = (ARROW_GROUND_LIFE_TICKS - policy.grounded_ticks()) as i32;
    if a.shake > 0 {
        return;
    }
    // `intangible_projectile` ammo maps to `Pickup.CREATIVE_ONLY`: only a
    // creative player can lift it (`cnd(bsx,DDD,…)` ctor).
    let pickup_mode = if comp_get(&a.ret_comps, COMP_INTANGIBLE_PROJECTILE).is_some() {
        2
    } else {
        a.pickup
    };
    if pickup_mode == 0 {
        return;
    }
    let creative_only = pickup_mode == 2;
    // Vanilla: a stuck arrow is picked up on contact. `b_(cmx)` gates on
    // the pickup enum — DISALLOWED never, ALLOWED for any non-spectator,
    // CREATIVE_ONLY for creative only.
    let (ax, ay, az) = (a.x, a.y, a.z);
    let grab = {
        lk(clients())
            .iter()
            .filter(|c| *lk(&c.dim) == adim && *lk(&c.hp) > 0.0)
            .find(|c| {
                let gm = *lk(&c.gm);
                if gm == 3 || (creative_only && gm != 1) {
                    return false;
                }
                let p = lk(&c.pos);
                let (dx, dy, dz) = (p.0 - ax, (p.1 + 0.9) - ay, p.2 - az);
                dx * dx + dy * dy + dz * dz < 1.3
            })
            .cloned()
    };
    let Some(c) = grab else {
        return;
    };
    // `player.getInventory().add(stack)`: merge into a matching partial
    // stack first, then the first empty slot; a full inventory refuses
    // the pickup and the arrow stays put.
    let pickup_stack = if a.ret_item != 0 {
        (a.ret_item, 1, a.ret_comps.clone())
    } else {
        (802, 1, Vec::new())
    };
    let slot: i16 = {
        let mut inv = lk(&c.inv);
        let merge = (9..=44i16).find(|sl| {
            inv.get(sl)
                .map(|(i, n, cp)| *i == pickup_stack.0 && *cp == pickup_stack.2 && *n < 64)
                .unwrap_or(false)
        });
        let empty = (9..=44i16).find(|sl| !inv.contains_key(sl));
        let Some(slot) = merge.or(empty) else {
            return;
        };
        let mut st = inv
            .get(&slot)
            .cloned()
            .unwrap_or((pickup_stack.0, 0, pickup_stack.2));
        st.1 += 1;
        inv.insert(slot, st);
        slot
    };
    let st = lk(&c.inv)
        .get(&slot)
        .cloned()
        .unwrap_or((pickup_stack.0, 1, Vec::new()));
    let mut p = vec![0u8];
    write_varint(&mut p, i64::from(inv_state_next(&c)));
    p.extend_from_slice(&slot.to_be_bytes());
    p.extend_from_slice(&slot_wire(&st));
    if let Ok(mut w) = c.sock.lock() {
        let _ = send_packet(&mut w, 0x15, p);
    }
    dead.push(eid);
}

/// The connection authority for `Player.abilities.flying`: the bit
/// `ServerboundPlayerAbilitiesPacket` last wrote for this connection, the same
/// field `ServerPlayer` reads (`ServerPlayerEntity.isCreative` is the game mode,
/// while the pose predicate needs the ability flag). A client that never sent
/// abilities is on foot, which is the packet's own default.
fn client_abilities_flying_bit(eid: i32) -> bool {
    client_abilities_flying()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .copied()
        .unwrap_or(false)
}

/// Snapshot target geometry once per projectile family, without retaining
/// world or entity locks across damage callbacks.
fn projectile_targets(players: &[Arc<Client>]) -> Vec<(DimId, i32, ProjectileBounds)> {
    let mut targets = Vec::new();
    for m in lk(mobs()).iter() {
        if *lk(&m.hp) <= 0.0 {
            continue;
        }
        let (x, y, z, ..) = *lk(&m.pos);
        let (width, height) = entity_dimensions_1211(m.etype);
        let r = f64::from(width) * 0.5;
        targets.push((
            m.dim,
            m.eid,
            ([x - r, y, z - r], [x + r, y + f64::from(height), z + r]),
        ));
    }
    for c in players {
        // Vanilla `Entity.canBeHitByProjectile` excludes only spectators;
        // creative players still collide — `hurt` fails and the arrow
        // deflects instead of being skipped outright.
        if *lk(&c.gm) == 3 || *lk(&c.hp) <= 0.0 {
            continue;
        }
        let dim = *lk(&c.dim);
        let (x, y, z, ..) = *lk(&c.pos);
        let sneaking = *lk(&c.sneaking);
        let flying = *lk(&c.fall_fly);
        let swimming =
            *lk(&c.sprinting) && aabb_in_water_dim(dim, player_bounding_box(x, y, z, false, false));
        // `Player.updatePlayerPose`'s full input set: the shift key shrinks the box only
        // while `abilities.flying` is clear, so a creative/spectator player descending
        // with shift keeps the standing hitbox. The server's authority for that bit is
        // the flying flag `ServerboundPlayerAbilitiesPacket` last set on the connection,
        // the same field `ServerPlayer` reads.
        let abilities_flying = client_abilities_flying_bit(c.eid);
        let pose = megu_core::pose_ray::movement_pose_for_state(
            megu_core::pose_ray::PoseInput {
                crouching: sneaking,
                swimming,
                fall_flying: flying,
                abilities_flying,
            },
            |pose| player_pose_fits(dim, x, y, z, f64::from(pose.dimensions().height)),
        );
        targets.push((dim, c.eid, pose.dimensions().bounds([x, y, z])));
    }
    targets
}

// Projectile stores have literal constructors and can be drained on disconnect
// or reload. Retire flight history for IDs absent from the preceding pass.
#[derive(Default)]
struct ProjectileFlights(HashMap<i32, (FlightContacts, bool)>);

impl ProjectileFlights {
    fn begin(store: &OnceLock<Mutex<Self>>) -> std::sync::MutexGuard<'_, Self> {
        let mut flights = lk(store.get_or_init(Default::default));
        flights.0.retain(|_, (_, present)| std::mem::take(present));
        flights
    }

    fn track(&mut self, eid: i32) -> &mut FlightContacts {
        let (flight, present) = self.0.entry(eid).or_default();
        *present = true;
        flight
    }
}

struct ProjectilePath<'a> {
    kind: ProjectileKind,
    dim: DimId,
    owner: i32,
    targets: &'a [(DimId, i32, ProjectileBounds)],
}

impl ProjectilePath<'_> {
    fn hit(
        &self,
        pos: [f64; 3],
        vel: [f64; 3],
        flight: &mut FlightContacts,
    ) -> Option<ProjectileImpact> {
        let reg = breg();
        sweep_projectile_segment(
            pos,
            vel,
            self.kind.spec(),
            self.owner,
            flight,
            |[x, y, z]| {
                let state = block_at_dim(self.dim, x, y, z);
                // The gateway is a special impact for pearls despite its empty shape.
                let gateway =
                    self.kind == ProjectileKind::EnderPearl && is_end_gateway_state(state);
                let full_cube = gateway || (reg.is_none() && !mob_passable(state));
                reg.into_iter()
                    .flat_map(move |r| r.collision_boxes(state))
                    .chain(full_cube.then_some(([0.; 3], [1.; 3])))
            },
            self.targets
                .iter()
                .filter(|(dim, ..)| *dim == self.dim)
                .map(|&(_, id, bounds)| (id, bounds)),
        )
    }

    fn step(&self, pos: [f64; 3], vel: [f64; 3]) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = pos.map(|p| p.floor() as i32);
        let wet = breg().is_some_and(|r| r.has_water(block_at_dim(self.dim, x, y, z)));
        step_projectile_kinematics(pos, vel, wet, self.kind.spec())
    }
}

/// Channeling gate for a trident mob hit: thunder and open sky above the
/// struck position (punch carries the enchant level for kind==1).
fn arrow_channeling_hit(a: &Arrow, mx: f64, my: f64, mz: f64, adim: DimId) -> bool {
    a.kind == 1
        && a.punch > 0
        && evaluate_trident_special(&TridentSpecialCtx {
            channeling: i64::from(a.punch),
            thundering: THUNDERING.load(Ordering::Relaxed) > 0,
            open_sky: THUNDERING.load(Ordering::Relaxed) > 0
                && can_see_sky(
                    adim,
                    mx.floor() as i32,
                    my.floor() as i32,
                    mz.floor() as i32,
                ),
            ..Default::default()
        })
        .channeling_lightning
}

/// The lightning a channeling trident calls on a mob hit: 5 damage, a creeper
/// fuse and the thunder/bolt packets.
fn arrow_channeling_effect(m: &Mob, mx: f64, my: f64, mz: f64) {
    *lk(&m.hp) -= 5.0;
    mob_hurt_sound(m);
    *lk(&m.fuse) = server_ticks(CREEPER_FUSE_GT) as i32; // ignite ~5s
    // A channeling trident summons a real `LightningBolt`, whose damage source
    // is `lightning_bolt` (`#minecraft:is_lightning`). The bolt names no
    // attacking entity, so the death roll sees the lightning tag without
    // inventing a killer.
    record_mob_loot_damage_source(m.eid, &DamageSource::new("lightning_bolt"));
    let be = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    lk(bolts()).push((be, server_ticks(BOLT_LIFE_GT) as i32));
    broadcast(-1, |_c| (0x01, spawn_typed_pkt(be, 64, mx, my, mz)));
    let ts = sound_pkt_named_src(
        "entity.lightning_bolt.thunder",
        SOUND_SOURCE_WEATHER,
        mx,
        my,
        mz,
    );
    broadcast(-1, |_c| (0x68, ts.clone()));
}

/// Apply mob damage and its effects. The flight loop resolves piercing and Loyalty.
/// `ArrowStrike::Failed` mirrors vanilla `hurt` answering false — the
/// projectile takes `AbstractArrow.a(Lewz;)`'s deflect branch.
/// `AbstractArrow.onHitEntity`'s three exits for a mob contact: `hurt`
/// answered false (deflect), a landed hit, or the `bsx.H` (enderman)
/// early `return` — damage is applied but the projectile is neither
/// discarded nor damped and keeps flying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrowStrike {
    Failed,
    Hit,
    Enderman,
}

fn arrow_strike_mob(a: &Arrow, m: &Mob, mob_dead: &mut Vec<(i32, i64, f64, f64, f64)>) -> ArrowStrike {
    if etype_is(m.etype, "enderman") {
        return ArrowStrike::Enderman;
    }
    // Vanilla `Shulker.hurt`: a closed shulker (`peek == 0`) rejects any
    // `AbstractArrow` projectile and takes the deflect branch (`hurt == false`).
    if etype_is(m.etype, "shulker") {
        let closed = lk(live_mob_states())
            .get(&m.eid)
            .and_then(|st| match &st.behavior {
                Some(MobBehaviorState::Shulker(shulker)) => Some(shulker.rejects_projectile()),
                _ => None,
            })
            .unwrap_or_else(|| {
                with_entity_key(m.eid, |key| {
                    data_entity_extras()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(key)
                        .and_then(|tag| tag.get("Peek"))
                        .and_then(data_nbt_f64)
                        .unwrap_or(0.0)
                        <= 0.0
                })
            });
        if closed {
            return ArrowStrike::Failed;
        }
    }
    let (mx, my, mz, ..) = *lk(&m.pos);
    let kind = match a.kind {
        0 | 2 => BossHit::Arrow,
        1 => BossHit::Trident,
        _ => BossHit::Other,
    };
    if !live_mob_hit_allowed(m, a.owner, kind, MobLootDirect::Projectile) {
        return ArrowStrike::Failed;
    }
    let speed = (a.dx * a.dx + a.dy * a.dy + a.dz * a.dz).sqrt();
    // `AbstractArrow.a(LivingEntity)`: impact damage scales the base by the
    // velocity the sweep travelled with, not a value baked at launch.
    // Mod-suite `EntityDamagePre` for the struck mob: a cancelled hit is
    // consumed like any other failed `hurt`.
    let raw = arrow_impact_damage(a, speed, Some(m.etype));
    let Some(dmg) = live_mod_entity_damage_pre(raw) else {
        return ArrowStrike::Failed;
    };
    // `Wolf.actuallyHurt` runs inside `hurt`: an armored wolf's body stack eats
    // the arrow or trident (neither is in `#minecraft:bypasses_wolf_armor`) and
    // the wolf keeps its health.
    let dmg = live_wolf_armor_absorb(m, if a.kind == 1 { "trident" } else { "arrow" }, dmg);
    *lk(&m.hurt_at) = Instant::now();
    *lk(&m.last_hurt_tick) = Some(TICK_IDX.load(Ordering::Relaxed));
    let dh = {
        let mut h = lk(&m.hp);
        *h -= dmg;
        *h
    };
    execute_note_last_attacker(m.eid, a.owner);
    broadcast_seen(m.eid, |_c| (0x24, hurt_anim(m.eid)));
    let dmg_type = if a.kind == 1 { "trident" } else { "arrow" };
    let mut source = DamageSource::new(dmg_type).with_direct(a.eid);
    if a.owner >= 0 {
        source = source.with_cause(a.owner);
    }
    if let Some(body) = damage_event_packet(m.eid, &source) {
        broadcast_seen_packet(m.eid, 0x1a, &body);
    }
    let health_meta = mob_health_metadata(m.eid, dh.max(0.0));
    broadcast_seen_packet(m.eid, 0x58, &health_meta);
    mob_hurt_sound_eid(m.eid);
    // `bsx.H` is `EntityType.ENDERMAN` (registry 33): `onHitEntity` returns
    // right after `hurt`, skipping knockback, the ignite guard, punch, post-hit
    // enchants and the discard/damp tail — the projectile flies on.
    let is_enderman = etype_is(m.etype, "enderman");
    // Vanilla `LivingEntity.hurt`: every accepted projectile hit (even without
    // Punch) applies base knockback `0.4 * (1 - knockback_resistance)` and
    // marks velocity dirty (`S2C_SET_ENTITY_MOTION` / `0x5a`), except Endermen
    // which return early before knockback/post-hit hooks.
    if !is_enderman {
        let kb_res = with_entity_key(m.eid, |key| {
            attr_of(key, "generic.knockback_resistance")
        })
        .clamp(0.0, 1.0);
        let kb_scale = (1.0 - kb_res).max(0.0);
        if kb_scale > 0.0 {
            let horiz = a.dx.hypot(a.dz);
            let (kx, kz) = if horiz > 1.0e-6 {
                (a.dx / horiz, a.dz / horiz)
            } else {
                (0.0, 0.0)
            };
            let vx = kx * 0.4 * kb_scale;
            let vy = 0.35 * kb_scale;
            let vz = kz * 0.4 * kb_scale;
            {
                let mut vel = lk(&m.vel);
                vel[0] = vel[0] * 0.5 + vx;
                vel[1] = (vel[1] * 0.5 + vy).min(0.4);
                vel[2] = vel[2] * 0.5 + vz;
            }
            let vp = velocity_pkt(
                m.eid,
                clamp_entity_velocity_i16(vx),
                clamp_entity_velocity_i16(vy),
                clamp_entity_velocity_i16(vz),
            );
            broadcast_seen(m.eid, |_c| (0x5a, vp.clone()));
        }
    }
    if dh <= 0.0 {
        mob_dead.push((m.eid, m.etype, mx, my, mz));
        let on = lk(clients())
            .iter()
            .find(|c| c.eid == a.owner)
            .map(|c| c.name.clone());
        if let Some(on) = on {
            adv_event(&on, "player_killed_entity", Some(m.etype));
        }
    }
    if is_enderman {
        return ArrowStrike::Enderman;
    }
    if a.fire > 0 && !mob_fire_immune(m.etype) {
        *lk(&m.fire_ticks) = a.fire;
        ignite_mob(m.eid, a.fire.max(0) as u32);
        broadcast_mob_meta(m.eid, META_INDEX_SHARED_FLAGS, MetaValue::Byte(0x01));
    }
    if a.kind == 2 {
        // `SpectralArrow.doPostHurtEffects`: apply Glowing (200 ticks = 10s)
        // and sync entity shared-flags bit 0x40 (glowing).
        let glow_ticks = server_ticks(200) as i32;
        if let Some(glow_id) = name_to_effect("minecraft:glowing") {
            let mut ce = mob_effects()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let list = ce.entry(m.eid).or_default();
            list.retain(|e| e.id != glow_id);
            list.push(Eff {
                id: glow_id,
                amp: 0,
                left: glow_ticks,
            });
        }
        let fire_bit = u8::from(*lk(&m.fire_ticks) > 0);
        broadcast_mob_meta(
            m.eid,
            META_INDEX_SHARED_FLAGS,
            MetaValue::Byte(fire_bit | 0x40),
        );
    }
    if a.kind == 0 && !a.ret_comps.is_empty() && dh > 0.0 {
        // `Arrow.doPostHurtEffects`: apply tipped-arrow `potion_contents`
        // effects (full scale for instantaneous heal/harm, 1/8 duration for
        // timed effects).
        let synth_potion = (name_to_item("potion").unwrap_or(0), 1, a.ret_comps.clone());
        if let Some(contents) = live_potion_contents(&synth_potion) {
            let mut all_effects: Vec<CustomPotionEffect> = Vec::new();
            if let Some(pkind) = contents.kind {
                all_effects.extend_from_slice(potion_effect_specs(pkind));
            }
            all_effects.extend(contents.custom_effects.iter().cloned());
            let facts = potion_facts();
            for effect in &all_effects {
                let Some(row) = usize::try_from(effect.effect)
                    .ok()
                    .and_then(|id| facts.mob_effects.get(id))
                else {
                    continue;
                };
                if row.is_instantenous {
                    let is_harm = match row.name {
                        "instant_damage" => true,
                        "instant_health" => false,
                        _ => continue,
                    };
                    let delta = effects::instant_effect_health_delta(
                        is_harm,
                        effect.amplifier,
                        enchantment_targets_undead(m.etype),
                        1.0,
                    )
                    .round();
                    if delta > 0.0 {
                        let max_hp = entity_spec_by_id(m.etype)
                            .map(|spec| spec.max_health)
                            .unwrap_or(20.0);
                        let next_hp = {
                            let mut hp = lk(&m.hp);
                            *hp = (*hp + delta).min(max_hp);
                            *hp
                        };
                        broadcast_mob_meta(m.eid, 9, MetaValue::Float(next_hp));
                    } else if delta < 0.0 {
                        let next_hp = {
                            let mut hp = lk(&m.hp);
                            *hp = (*hp + delta).max(0.0);
                            *hp
                        };
                        broadcast_mob_meta(m.eid, 9, MetaValue::Float(next_hp));
                        if next_hp <= 0.0 && !mob_dead.iter().any(|(id, ..)| *id == m.eid) {
                            mob_dead.push((m.eid, m.etype, mx, my, mz));
                        }
                    }
                } else {
                    let dur_gt = (effect.duration / 8).max(1) as u64;
                    if let Some(eff_id) = live_effect_id(row.name) {
                        let mut ce = mob_effects()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let list = ce.entry(m.eid).or_default();
                        list.retain(|e| e.id != eff_id);
                        list.push(Eff {
                            id: eff_id,
                            amp: effect.amplifier,
                            left: server_ticks(dur_gt) as i32,
                        });
                    }
                }
            }
        }
    }
    if a.punch > 0 && (a.kind == 0 || a.kind == 2) {
        apply_arrow_punch(m, a.dx, a.dz, a.punch);
    }
    if arrow_channeling_hit(a, mx, my, mz, m.dim) {
        arrow_channeling_effect(m, mx, my, mz);
    }
    ArrowStrike::Hit
}

/// Thrown tridents land as pickupable drops; loyalty returns at the owner's feet.
fn arrow_land_tridents(
    ar: &mut Vec<Arrow>,
    dead: &[i32],
    returning: &mut HashSet<i32>,
    seen_tridents: &mut HashSet<i32>,
) {
    let landed: Vec<_> = ar
        .iter()
        .filter(|a| dead.contains(&a.eid) && a.ret_item > 0)
        .map(|a| {
            (
                entity_dim_of(a.eid),
                a.owner,
                a.x,
                a.y,
                a.z,
                a.loy,
                a.ret_item,
                a.ret_comps.clone(),
            )
        })
        .collect();
    ar.retain(|a| !dead.contains(&a.eid));
    returning.retain(|eid| ar.iter().any(|a| a.eid == *eid));
    seen_tridents.retain(|eid| ar.iter().any(|a| a.eid == *eid));
    for (dim, ow, lx, ly, lz, loy, ri, rc) in landed {
        let (tx, ty, tz) = if loy > 0 {
            lk(clients())
                .iter()
                .find(|c| c.eid == ow && *lk(&c.dim) == dim)
                .map(|c| {
                    let p = lk(&c.pos);
                    (p.0, p.1, p.2)
                })
                .unwrap_or((lx, ly, lz))
        } else {
            (lx, ly, lz)
        };
        drop_spawn_in_dim(
            dim,
            DropSpawn {
                x: tx,
                y: ty,
                z: tz,
                item: ri,
                cnt: TRIDENT_STACK_LIMIT as u8,
                comps: rc,
                age: 0,
                target: None,
                thrower: None,
            },
        );
    }
}

/// One recorded projectile hit on a player victim: shield gate,
/// invulnerability, absorption/armor/totem and the hurt+health packets,
/// then the vanilla death line when the hit killed. `Ok(())` means the hit
/// stood (or, for a trident, that its post-hit tail already ran);
/// `Err(vel)` is `AbstractArrow.a(Lewz;)`'s deflect branch — the projectile
/// survives with `vel` as its new delta movement.
fn arrow_apply_hit(hit: ArrowHit) -> Result<(), [f64; 3]> {
    let ArrowHit {
        dim,
        victim: veid,
        dmg: admg,
        ax,
        az,
        owner: owner_eid,
        kind: proj_kind,
        weapon: proj_weapon,
        pierce: proj_pierce,
        ..
    } = hit;
    let cls: Vec<Arc<Client>> = client_snapshot();
    let Some(c) = cls.iter().find(|c| c.eid == veid && *lk(&c.dim) == dim) else {
        return Ok(());
    };
    // `ProjectileDeflection` (`cnq.b`): the victim's look direction at
    // 0.2× — arrows only; `ThrownTrident.a(Lewz;)` has no deflect branch.
    let deflect_vel = || {
        let (_, _, _, yaw, pitch, _) = *lk(&c.pos);
        let look = entity_look_vector(yaw, pitch);
        [look[0] * 0.2, look[1] * 0.2, look[2] * 0.2]
    };
    let failed = || {
        if proj_kind == 1 {
            Ok(())
        } else {
            Err(deflect_vel())
        }
    };
    if *lk(&c.gm) == 1 {
        return failed();
    }
    // Vanilla `ServerPlayer.canHarmPlayer`: when PvP is disabled for this
    // dimension, projectiles fired by another player cannot harm the victim.
    // Self-shots (`owner_eid == veid`) stay allowed (e.g. punch-bow boosting).
    if owner_eid >= 0
        && owner_eid != veid
        && cls.iter().any(|p| p.eid == owner_eid)
        && !effective_pvp_enabled(dim.dimension_id())
    {
        return failed();
    }
    // Mod-suite `EntityDamagePre` for the struck player: a cancelled
    // hit counts as a failed `hurt`.
    let Some(admg) = live_mod_entity_damage_pre(admg) else {
        return failed();
    };
    // `isBlocking` (five active ticks) ANDs the evaluator's answer so a
    // lowered or still-raising shield blocks nothing.
    // Piercing arrows (`AbstractArrow.getPierceLevel() > 0`) bypass shields.
    let mut shield_ctx = shield_hit_ctx(c, [ax, 0.0, az], admg);
    shield_ctx.unblockable = proj_pierce > 0;
    let eval = evaluate_shield_block(&shield_ctx);
    let blocked_ar = eval.blocked && client_is_blocking(c);
    // Vanilla `LivingEntity.hurt` spends the shield before the invulnerability
    // differential and returns `false` (no damage, no hurt anim/sound), so
    // `AbstractArrow.onHitEntity` takes the deflection branch (`failed()`).
    if blocked_ar {
        damage_shield_attempts(c, eval.durability_attempts);
        let (vx, vy, vz, ..) = *lk(&c.pos);
        play_world_sound(
            dim,
            "item.shield.block",
            SOUND_SOURCE_PLAYERS,
            vx,
            vy,
            vz,
            1.0,
            0.9,
        );
        return failed();
    }
    let Some((ad, _)) = damage_after_invulnerability(c, admg) else {
        // `invulnerableTime > 10 && amount <= lastHurt`: `hurt` returns
        // false, so the projectile takes the deflect branch.
        return failed();
    };
    let damage_type = if proj_kind == 1 { "trident" } else { "arrow" };
    let source = if owner_eid >= 0 {
        DamageSource::new(damage_type).with_cause(owner_eid)
    } else {
        DamageSource::new(damage_type)
    };
    let hh = player_hurt_apply(c, ad, &source, (ad > 0.0).then_some(ad));
    let vname = c.name.clone();
    // Legacy skeleton shots carry a negative owner sentinel.
    let attacker = if owner_eid >= 0 {
        cls.iter().find(|p| p.eid == owner_eid).map(|p| p.name.clone())
            .or_else(|| damage_attacker_name(&format!("m:{owner_eid}"), &cls))
    } else {
        Some("Skeleton".to_owned())
    };
    broadcast_seen_ex(veid, veid, |_c| (0x24, hurt_anim(veid)));
    mob_hurt_sound_eid(veid);
    if hh <= 0.0 && GR_SHOW_DEATH_MESSAGES.load(Ordering::Relaxed) != 0 {
        let line = system_chat(&format_vanilla_death_message(
            &vname,
            damage_type,
            attacker.as_deref(),
            proj_weapon.as_deref(),
        ));
        broadcast(-1, |_c| (0x6c, line.clone()));
    }
    Ok(())
}

fn arrow_tick() {
    mob_hurt_window_tick();
    living_water_sensitivity_tick();
    combat2_state_tick();
    let mut dead: Vec<i32> = vec![];
    let mut hits: Vec<ArrowHit> = vec![];
    let mut mob_dead: Vec<(i32, i64, f64, f64, f64)> = vec![];
    // The projectile store is the only store this sweep writes, so the tick
    // integrates a snapshot and applies it back under one short guard at the
    // end. No global store guard is held across worldgen probes, the client
    // registry, the mob store or the trident bookkeeping.
    let mut ar = lk(arrows()).clone();
    static FLIGHTS: OnceLock<Mutex<ProjectileFlights>> = OnceLock::new();
    let mut flights = ProjectileFlights::begin(&FLIGHTS);
    if ar.is_empty() {
        return;
    }
    let targets = projectile_targets(&client_snapshot());
    // The hot gate is resolved up front from the same snapshot the loop walks,
    // so the region guard is dropped before any other store is locked and the
    // pre-check costs one read lock for the whole sweep instead of one per
    // arrow. Positions are only mutated after their own arrow's gate ran.
    let hot: Vec<bool> = {
        let region = region_guard();
        ar.iter()
            .map(|a| region.is_hot(a.x as i32, a.z as i32))
            .collect()
    };
    // Loyalty bookkeeping works on a copy; the delta is applied after the
    // sweep so a concurrent insert is never clobbered by this tick's view.
    let mut returning: HashSet<i32> = lk(trident_returning()).clone();
    let mut seen_tridents: HashSet<i32> = lk(trident_seen()).clone();
    let returning_before = returning.clone();
    let seen_before = seen_tridents.clone();
    for (idx, a) in ar.iter_mut().enumerate() {
    let eid = a.eid;
    // The projectile's own dimension: block probes, target filters and
    // the channeling sky check all resolve against `adim`'s world.
    let adim = entity_dim_of(eid);
    let flight = flights.track(eid);
    if !hot[idx] {
        continue;
    }
    let mut flight_policy = ProjectileDespawnPolicy::new();
    let family = match a.kind {
        1 => ProjectileFamily::Trident,
        2 => ProjectileFamily::SpectralArrow,
        _ => ProjectileFamily::Arrow,
    };
    if flight_policy.tick(ProjectileTick {
        family,
        in_ground: false,
        returning_to_owner: a.kind == 1 && returning.contains(&eid),
        y: a.y,
        min_y: crate::worldgen::min_y_dim(adim),
        chunk_loaded: true,
    }) {
        dead.push(eid);
        continue;
    }
        if a.kind == 1
            && arrow_trident_gate(a, eid, &mut dead, &mut returning, &mut seen_tridents)
        {
            continue;
        }
        if a.stuck {
            arrow_stuck_step(a, eid, adim, &mut dead);
            continue;
        }
        let path = ProjectilePath {
            kind: if a.kind == 1 {
                ProjectileKind::Trident
            } else {
                ProjectileKind::Arrow
            },
            dim: adim,
            owner: a.owner,
            targets: &targets,
        };
        let pos = [a.x, a.y, a.z];
        let vel = [a.dx, a.dy, a.dz];
        let (end, next_vel) = path.step(pos, vel);
        if a.last_hit >= 0 && !flight.pierced.contains(&a.last_hit) {
            flight.pierced.push(a.last_hit);
        }
        loop {
            let Some(hit) = path.hit(pos, vel, flight) else {
                [a.x, a.y, a.z] = end;
                [a.dx, a.dy, a.dz] = next_vel;
                break;
            };
            [a.x, a.y, a.z] = hit.point;
            let ProjectileContact::Entity(id) = hit.contact else {
                if let ProjectileContact::Block { cell, normal, .. } = hit.contact {
                    if a.fire > 0
                        && breg().is_some_and(|reg| {
                            reg.name_of(block_at_dim(adim, cell[0], cell[1], cell[2]))
                                == "minecraft:tnt"
                        })
                    {
                        set_block_dim(adim, cell[0], cell[1], cell[2], 0);
                        note_block_update_dim(adim, cell[0], cell[1], cell[2], 0);
                        let teid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                        primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
                            eid: teid,
                            x: f64::from(cell[0]) + 0.5,
                            y: f64::from(cell[1]),
                            z: f64::from(cell[2]) + 0.5,
                            left: server_ticks(TNT_FUSE_GT) as i32,
                        });
                        set_entity_dim(teid, adim);
                        play_world_sound(
                            adim,
                            "entity.tnt.primed",
                            SOUND_SOURCE_BLOCKS,
                            f64::from(cell[0]) + 0.5,
                            f64::from(cell[1]),
                            f64::from(cell[2]) + 0.5,
                            1.0,
                            1.0,
                        );
                        a.ttl = 0;
                        break;
                    }
                    if shatter_decorated_pot_on_projectile_hit(adim, (cell[0], cell[1], cell[2])) {
                        if a.kind == 1 && a.loy > 0 {
                            trident_return_whoosh(a);
                            returning.insert(eid);
                        }
                        break;
                    }
                    // Downstream consumers (`w1_arrow_tick_inner`,
                    // `projectilesCanBreakBlocks`) re-derive the struck
                    // cell with `floor(pos)`. A point on a max-side face
                    // floors into the air cell beside the block, so park
                    // the stuck position a centimetre inside the struck
                    // cell — the same nudge `main.rs`'s mob-projectile
                    // path applies to its hit point.
                    if normal != [0; 3] {
                        a.x -= f64::from(normal[0]) * 0.01;
                        a.y -= f64::from(normal[1]) * 0.01;
                        a.z -= f64::from(normal[2]) * 0.01;
                    }
                }
                if a.kind == 1 && a.loy > 0 {
                    // Loyalty trident: `ThrownTrident.tick`'s return
                    // branch (`l()`), whoosh once on the first tick.
                    [a.dx, a.dy, a.dz] = [0.0; 3];
                    trident_return_whoosh(a);
                    returning.insert(eid);
                } else {
                    // `AbstractArrow.a(Lewy;)`: inGround + shakeTime 7 —
                    // tridents included; a loyalty-0 trident sticks and
                    // stays pickup-able exactly like an arrow.
                    a.stuck = true;
                    a.shake = 7;
                    a.ttl = server_ticks(ARROW_TTL_GT) as i32;
                    [a.dx, a.dy, a.dz] = [0.0; 3];
                }
                break;
            };
            let speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
            let mob = lk(mobs())
                .iter()
                .find(|m| m.eid == id && m.dim == adim)
                .cloned();
            if a.kind == 1 && a.last_hit == -2 {
                // `ThrownTrident.a(exc,exc)`: once `dealtDamage` is set
                // the entity sweep reports nothing — a trident can only
                // ever strike one entity.
                flight.pierced.push(id);
                continue;
            }
            if a.kind == 1 {
                // `ThrownTrident.a(Lewz;)`: flat enchant-adjusted damage,
                // then `deltaMovement *= (-0.01, -0.1, -0.01)` plus
                // `item.trident.hit`. The trident never discards on an
                // entity hit; only a successful hit on an enderman
                // (`bsx.H`, registry 33) skips the damp tail.
                let mut damp = true;
                match &mob {
                    Some(m) => {
                        damp = !(arrow_strike_mob(a, m, &mut mob_dead)
                            == ArrowStrike::Enderman);
                    }
                    None => {
                        hits.push(ArrowHit {
                            dim: adim,
                            victim: id,
                            dmg: arrow_impact_damage(a, speed, None),
                            ax: a.x,
                            az: a.z,
                            owner: a.owner,
                            kind: a.kind,
                            weapon: renamed_custom_name(&a.ret_comps),
                            arrow: eid,
                            pierce: a.pierce,
                        });
                    }
                }
                if damp {
                    [a.dx, a.dy, a.dz] = [a.dx * -0.01, a.dy * -0.1, a.dz * -0.01];
                    let snd = sound_pkt_named_ex(
                        "item.trident.hit",
                        SOUND_SOURCE_NEUTRAL,
                        a.x,
                        a.y,
                        a.z,
                        1.0,
                        1.0,
                    );
                    broadcast_seen(eid, |_c| (0x68, snd.clone()));
                }
                if a.loy > 0 {
                    trident_return_whoosh(a);
                    returning.insert(eid);
                }
                a.last_hit = -2;
                break;
            }
            // `AbstractArrow.a(Lewz;)`: the hit set grows before `hurt`
            // runs; a contact beyond `pierceLevel + 1` entries discards
            // the arrow without touching the victim.
            if a.pierce > 0 && flight.pierced.len() > a.pierce as usize {
                dead.push(eid);
                break;
            }
            if a.pierce > 0 && !flight.pierced.contains(&id) {
                flight.pierced.push(id);
            }
            if let Some(m) = mob {
                match arrow_strike_mob(a, &m, &mut mob_dead) {
                    ArrowStrike::Failed => {
                        // `hurt` failed: the deflect branch hands the
                        // projectile the victim's look direction at 0.2× —
                        // it survives and keeps flying.
                        let (_, _, _, yaw, pitch) = *lk(&m.pos);
                        let look = entity_look_vector(yaw, pitch);
                        [a.dx, a.dy, a.dz] = [look[0] * 0.2, look[1] * 0.2, look[2] * 0.2];
                        break;
                    }
                    ArrowStrike::Enderman => {
                        // `bsx.H` early `return`: the arrow passed
                        // through — it is not discarded and keeps
                        // scanning this tick's segment. The pierce>0
                        // pre-check above already recorded the id.
                        if !flight.pierced.contains(&id) {
                            flight.pierced.push(id);
                        }
                        a.last_hit = id;
                        continue;
                    }
                    ArrowStrike::Hit => {
                        if a.pierce <= 0 {
                            dead.push(eid);
                            break;
                        }
                    }
                }
            } else {
                hits.push(ArrowHit {
                    dim: adim,
                    victim: id,
                    dmg: arrow_impact_damage(a, speed, None),
                    ax: a.x,
                    az: a.z,
                    owner: a.owner,
                    kind: a.kind,
                    weapon: renamed_custom_name(&a.ret_comps),
                    arrow: eid,
                    pierce: a.pierce,
                });
                if a.pierce <= 0 {
                    // Vanilla decides discard-vs-deflect only after
                    // `hurt` returns; `arrow_apply_hit` resolves it.
                    break;
                }
            }
            a.last_hit = id;
        }
        flight.age_ticks = flight.age_ticks.saturating_add(1);
        broadcast_seen(eid, |_c| {
            (0x70, entity_teleport(eid, a.x, a.y, a.z, 0.0, 0.0, true))
        });
    }
    for (deid, etype, mx, my, mz) in mob_dead {
        kill_mob(deid, etype, mx, my, mz);
    }
    // `AbstractArrow.a(Lewz;)` resolves discard-vs-deflect only after
    // `hurt` returns: a stood hit on a non-piercing arrow discards it, a
    // failed hit deflects it (the projectile survives on the victim's
    // look direction) and voids every hit queued behind it.
    let mut failed_arrows: HashSet<i32> = HashSet::new();
    let mut deflected: Vec<(i32, [f64; 3])> = Vec::new();
    for hit in hits {
        if failed_arrows.contains(&hit.arrow) {
            continue;
        }
        let arrow_eid = hit.arrow;
        let (hit_kind, hit_pierce) = (hit.kind, hit.pierce);
        match arrow_apply_hit(hit) {
            Ok(()) => {
                if hit_kind != 1 && hit_pierce <= 0 && !dead.contains(&arrow_eid) {
                    dead.push(arrow_eid);
                }
            }
            Err(vel) => {
                failed_arrows.insert(arrow_eid);
                deflected.push((arrow_eid, vel));
            }
        }
    }
    for (eid, vel) in deflected {
        if let Some(a) = ar.iter_mut().find(|a| a.eid == eid) {
            [a.dx, a.dy, a.dz] = vel;
        }
    }
    // `arrow_land_tridents` is also the only sweep that retains dead
    // projectiles out of the store, so it must run after `arrow_apply_hit`
    // has finished queueing player-hit deaths into `dead` — landing it
    // earlier left those arrows alive to strike again next tick. It runs on
    // the snapshot and the loyalty copies, so it takes no store guard.
    arrow_land_tridents(&mut ar, &dead, &mut returning, &mut seen_tridents);
    // Apply: the store is locked once for the merge. Each eid this tick
    // integrated is re-verified against the live rows, so an arrow another
    // thread removed meanwhile stays removed and one it added keeps its own
    // state, and the rows this tick retired are dropped under the same guard.
    {
        let mut store = lk(arrows());
        let index: HashMap<i32, usize> = store.iter().enumerate().map(|(i, s)| (s.eid, i)).collect();
        for a in ar.drain(..) {
            if let Some(&slot) = index.get(&a.eid) {
                store[slot] = a;
            }
        }
        store.retain(|s| !dead.contains(&s.eid));
    }
    // Apply the loyalty delta: inserts and removals only, so neither store
    // loses an entry another path added while the sweep was running.
    for eid in returning.difference(&returning_before) {
        lk(trident_returning()).insert(*eid);
    }
    for eid in returning_before.difference(&returning) {
        lk(trident_returning()).remove(eid);
    }
    for eid in seen_tridents.difference(&seen_before) {
        lk(trident_seen()).insert(*eid);
    }
    for eid in seen_before.difference(&seen_tridents) {
        lk(trident_seen()).remove(eid);
    }
    for eid in &dead {
        broadcast_seen_destroy(*eid);
        clear_entity_dim(*eid);
    }
}
// ---------- MEGA-SCALE T1: power-aware batched & tick-sliced explosions ----------

/// One tick's block-removal ceiling for a queued mega-blast slice. An ordinary
/// TNT (power 4) destroys a few dozen cells and never reaches it; a modded
/// power-24+ blast drains at this rate per `primed_tick`, so no single tick
/// ever freezes.
const MEGA_BLAST_MAX_PER_TICK: usize = 16_384;
/// Explosions at or below this power (vanilla TNT=4, creeper=3, end crystal=6)
/// apply in the same call with the exact vanilla `Explosion.collectBlocks`
/// march. Anything larger — and any blast whose destroyed set would not fit
/// one slice — queues concentric rings instead.
const MEGA_BLAST_IMMEDIATE_POWER: f64 = 8.0;
/// The scrubbed power ceiling. Larger requests still compute against the
/// clamped volume; a blast box beyond the kernel's own cell bound fails
/// closed with zero removals instead of allocating without bound.
const MEGA_BLAST_MAX_POWER: f64 = 64.0;
/// Pending blast plans retained across ticks. A fuller queue fails the newest
/// blast closed rather than letting continuations pile up without bound.
const MEGA_BLAST_QUEUE_CAP: usize = 64;
/// Stack size coalesced explosion drops are chunked to: at most 1/64 of the
/// naive one-entity-per-block count, with every item conserved.
const MEGA_BLAST_STACK: u32 = 64;
/// Vanilla's never-recorded resistance tier (`bedrock`, `barrier`, end portal
/// frames, command blocks): no ray can afford the cell anyway, but the flag
/// keeps the destroyed set honest regardless of float state.
const BLAST_INDESTRUCTIBLE_RESISTANCE: f32 = 3_600_000.0;
/// Fluid resistance floor for fluid-bearing states — vanilla's
/// `max(blockResistance, fluidResistance)` in `Explosion`.
const BLAST_FLUID_RESISTANCE: f32 = 100.0;

/// Per-state blast resistance, parsed once from the `resistance` column of
/// the same `blocks_1211.json` `breg` loads (the registry keeps `hardness`
/// but not this field, so the explosion kernel reads its own copy). A missing
/// or corrupt asset falls back to `hardness`, mapping the negative
/// unbreakable sentinel to vanilla's 3.6M immovable tier so the fail state
/// stays safe.
fn blast_resistance_of(st: u32) -> f32 {
    static TABLE: OnceLock<Option<Vec<f32>>> = OnceLock::new();
    match TABLE.get_or_init(blast_resistance_table).as_ref() {
        Some(t) => t.get(st as usize).copied().unwrap_or(0.6),
        None => {
            let h = breg().map(|r| r.hardness_of(st)).unwrap_or(0.6);
            if h < 0.0 {
                BLAST_INDESTRUCTIBLE_RESISTANCE
            } else {
                h
            }
        }
    }
}

fn blast_resistance_table() -> Option<Vec<f32>> {
    let paths = crate::block_registry::VersionAssetPaths::resolve();
    let md = crate::json::jparse(&std::fs::read(&paths.blocks).ok()?)?
        .as_arr()?
        .clone();
    let count = md
        .iter()
        .filter_map(|b| crate::json::jnum(b, "maxStateId"))
        .fold(0.0, f64::max) as usize
        + 1;
    let mut table = vec![0.6f32; count];
    for b in &md {
        let resistance = crate::json::jnum(b, "resistance").unwrap_or(0.6) as f32;
        let lo = crate::json::jnum(b, "minStateId")? as usize;
        let hi = (crate::json::jnum(b, "maxStateId")? as usize).min(count - 1);
        for slot in &mut table[lo..=hi] {
            *slot = resistance;
        }
    }
    Some(table)
}

/// One sampled world cell for the blast kernels. `state == 0` is air — the
/// ray pays only the step drain. A fluid-bearing cell resists at
/// `max(block, fluid)` like vanilla's `Explosion` fluid branch; `liquid()`
/// states (water/lava/bubble columns) and the 3.6M-resistance tier attenuate
/// rays but are never recorded destroyed.
#[derive(Clone, Copy)]
struct BlastSample {
    state: u32,
    resistance: f32,
    indestructible: bool,
}

fn blast_cell_at(dim: DimId, x: i32, y: i32, z: i32) -> BlastSample {
    let st = block_at_dim(dim, x, y, z);
    if st == 0 {
        return BlastSample {
            state: 0,
            resistance: 0.0,
            indestructible: false,
        };
    }
    let mut resistance = blast_resistance_of(st);
    let mut indestructible = resistance >= BLAST_INDESTRUCTIBLE_RESISTANCE;
    if let Some(reg) = breg() {
        if reg.is_liquid(st) {
            resistance = resistance.max(BLAST_FLUID_RESISTANCE);
            indestructible |= reg.is_liquid_block(st);
        }
    }
    BlastSample {
        state: st,
        resistance,
        indestructible,
    }
}

/// One destroyed block recorded by a blast raycast.
#[derive(Clone, Copy)]
struct BlastRemoval {
    pos: [i32; 3],
}

/// The destroyed-cell set of one explosion, as the active kernel returned it.
enum BlastOut {
    #[cfg(feature = "mod-suite")]
    Offload(mod_offload::explosion_batch::BlastResult),
    #[cfg(not(feature = "mod-suite"))]
    Local(Vec<BlastRemoval>),
}

impl BlastOut {
    fn removal_count(&self) -> usize {
        match self {
            #[cfg(feature = "mod-suite")]
            Self::Offload(r) => r.cells.len(),
            #[cfg(not(feature = "mod-suite"))]
            Self::Local(v) => v.len(),
        }
    }

    fn into_removals(self) -> Vec<BlastRemoval> {
        match self {
            #[cfg(feature = "mod-suite")]
            Self::Offload(r) => r
                .cells
                .iter()
                .map(|c| BlastRemoval { pos: c.pos })
                .collect(),
            #[cfg(not(feature = "mod-suite"))]
            Self::Local(v) => v,
        }
    }
}

/// Compute one explosion's destroyed-cell set: the
/// `mod_offload::explosion_batch` kernel (snapshot cache + the 1,352-ray
/// vanilla march) under `mod-suite`, or the equivalent pure-std kernel
/// otherwise. `None` fails closed — the blast volume exceeded the bounded
/// cache and zero cells are removed.
#[cfg(feature = "mod-suite")]
fn blast_compute(dim: DimId, origin: [f64; 3], power: f32, seed: u64) -> Option<BlastOut> {
    let source = |x: i32, y: i32, z: i32| {
        let s = blast_cell_at(dim, x, y, z);
        mod_offload::explosion_batch::BlastCell {
            block_id: s.state,
            drop_item: 0,
            blast_resistance: s.resistance,
            drop_count: 0,
            flags: if s.indestructible {
                mod_offload::explosion_batch::FLAG_INDESTRUCTIBLE
            } else {
                0
            },
        }
    };
    lk(blast_engine())
        .blast(&source, origin, power, seed)
        .ok()
        .map(BlastOut::Offload)
}

#[cfg(feature = "mod-suite")]
fn blast_engine() -> &'static Mutex<mod_offload::explosion_batch::ExplosionBatch> {
    static E: OnceLock<Mutex<mod_offload::explosion_batch::ExplosionBatch>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(mod_offload::explosion_batch::ExplosionBatch::new()))
}

#[cfg(not(feature = "mod-suite"))]
fn blast_compute(dim: DimId, origin: [f64; 3], power: f32, seed: u64) -> Option<BlastOut> {
    let mut engine = lk(blast_engine());
    if !(power.is_finite() && power > 0.0) || !engine.prepare(dim, origin, power) {
        return if engine.prepared_empty() {
            Some(BlastOut::Local(Vec::new()))
        } else {
            None
        };
    }
    Some(BlastOut::Local(engine.march(origin, power, seed)))
}

#[cfg(not(feature = "mod-suite"))]
fn blast_engine() -> &'static Mutex<LocalBlastCache> {
    static E: OnceLock<Mutex<LocalBlastCache>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(LocalBlastCache::default()))
}

// The local kernel is the same bounded snapshot + vanilla march the
// mod-offload engine runs: a flat cell array over the blast box, 1,352
// surface rays of the 16x16x16 direction grid, per-ray power
// `power * (0.7 + rand * 0.6)`, `0.3`-block steps paying
// `(resistance + 0.3) * 0.3` per non-air cell plus an unconditional `0.225`
// drain, and a per-cell density grid so duplicates collapse to one removal.
#[cfg(not(feature = "mod-suite"))]
const BLAST_RAY_GRID: i32 = 16;
#[cfg(not(feature = "mod-suite"))]
const BLAST_RAY_STEP: f64 = 0.3;
#[cfg(not(feature = "mod-suite"))]
const BLAST_STEP_DRAIN: f32 = 0.225;
#[cfg(not(feature = "mod-suite"))]
const BLAST_BLOCK_COST: f32 = 0.3;
#[cfg(not(feature = "mod-suite"))]
const BLAST_REACH_FACTOR: f64 = 1.75;
#[cfg(not(feature = "mod-suite"))]
const BLAST_BOUNDS_MARGIN: i64 = 2;
/// The fail-closed bound on the sampled blast volume.
#[cfg(not(feature = "mod-suite"))]
const BLAST_MAX_CACHE_CELLS: usize = 6_000_000;
/// Per-ray step cap; unreachable for finite powers (each step drains
/// `BLAST_STEP_DRAIN`) and only guards against pathological float states.
#[cfg(not(feature = "mod-suite"))]
const BLAST_MAX_RAY_STEPS: u32 = 1 << 20;

#[cfg(not(feature = "mod-suite"))]
fn local_blast_bounds(origin: [f64; 3], power: f32) -> Option<([i64; 3], [i64; 3])> {
    if !origin.iter().all(|v| v.is_finite()) {
        return None;
    }
    let extent =
        (f64::from(power) * BLAST_REACH_FACTOR).ceil() as i64 + BLAST_BOUNDS_MARGIN;
    let mut min = [0i64; 3];
    let mut max = [0i64; 3];
    for axis in 0..3 {
        let center = origin[axis].floor() as i64;
        min[axis] = center.saturating_sub(extent);
        max[axis] = center.saturating_add(extent);
    }
    Some((min, max))
}

/// Deterministic xorshift64* identical to the mod-offload stream, so a given
/// `(world, origin, power, seed)` marches identically in both builds.
#[cfg(not(feature = "mod-suite"))]
struct LocalBlastRng(u64);

#[cfg(not(feature = "mod-suite"))]
impl LocalBlastRng {
    fn new(seed: u64) -> Self {
        let mut state = seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(0xD1B5_4A32_D192_ED03);
        if state == 0 {
            state = 0x2545_F491_4F6C_DD1D;
        }
        Self(state)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / 16_777_216.0)
    }
}

#[cfg(not(feature = "mod-suite"))]
#[derive(Default)]
struct LocalBlastCache {
    min: [i64; 3],
    dims: [usize; 3],
    cells: Vec<BlastSample>,
    density: Vec<f32>,
}

#[cfg(not(feature = "mod-suite"))]
impl LocalBlastCache {
    /// Rebuild the snapshot; `false` when the volume exceeds
    /// `BLAST_MAX_CACHE_CELLS` — the caller fails closed with zero removals.
    fn prepare(&mut self, dim: DimId, origin: [f64; 3], power: f32) -> bool {
        let Some((min, max)) = local_blast_bounds(origin, power) else {
            self.dims = [0; 3];
            self.cells.clear();
            return true;
        };
        let mut dims = [0usize; 3];
        let mut volume = 1usize;
        for axis in 0..3 {
            dims[axis] = (max[axis] - min[axis] + 1).max(0) as usize;
            volume = volume.saturating_mul(dims[axis]);
        }
        if volume > BLAST_MAX_CACHE_CELLS {
            return false;
        }
        self.min = min;
        self.dims = dims;
        self.cells.clear();
        self.cells.reserve(volume);
        for lz in 0..dims[2] {
            for ly in 0..dims[1] {
                for lx in 0..dims[0] {
                    self.cells.push(blast_cell_at(
                        dim,
                        min[0].saturating_add(lx as i64) as i32,
                        min[1].saturating_add(ly as i64) as i32,
                        min[2].saturating_add(lz as i64) as i32,
                    ));
                }
            }
        }
        true
    }

    fn prepared_empty(&self) -> bool {
        self.cells.is_empty()
    }

    #[inline]
    fn index_of(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let (lx, ly, lz) = (
            x as i64 - self.min[0],
            y as i64 - self.min[1],
            z as i64 - self.min[2],
        );
        if lx < 0
            || ly < 0
            || lz < 0
            || lx >= self.dims[0] as i64
            || ly >= self.dims[1] as i64
            || lz >= self.dims[2] as i64
        {
            return None;
        }
        Some((lz * self.dims[1] as i64 + ly) as usize * self.dims[0] + lx as usize)
    }

    /// March all 1,352 surface rays and return the destroyed cells sorted by
    /// `(x, y, z)` — out-of-cache positions read as air and are never
    /// recorded, matching the bounded blast domain exactly.
    fn march(&mut self, origin: [f64; 3], power: f32, seed: u64) -> Vec<BlastRemoval> {
        self.density.clear();
        self.density.resize(self.cells.len(), 0.0);
        let mut rng = LocalBlastRng::new(seed);
        let grid = BLAST_RAY_GRID as usize;
        for i in 0..grid {
            for j in 0..grid {
                for k in 0..grid {
                    let (iu, ju, ku) = (i as i32, j as i32, k as i32);
                    if iu != 0
                        && iu != BLAST_RAY_GRID - 1
                        && ju != 0
                        && ju != BLAST_RAY_GRID - 1
                        && ku != 0
                        && ku != BLAST_RAY_GRID - 1
                    {
                        continue;
                    }
                    let mut dx = (f64::from(iu) / 15.0) * 2.0 - 1.0;
                    let mut dy = (f64::from(ju) / 15.0) * 2.0 - 1.0;
                    let mut dz = (f64::from(ku) / 15.0) * 2.0 - 1.0;
                    let len = (dx * dx + dy * dy + dz * dz).sqrt();
                    dx /= len;
                    dy /= len;
                    dz /= len;
                    let mut remaining = power * (0.7 + rng.next_f32() * 0.6);
                    let (mut px, mut py, mut pz) = (origin[0], origin[1], origin[2]);
                    let mut steps = 0u32;
                    while remaining > 0.0 && steps < BLAST_MAX_RAY_STEPS {
                        steps += 1;
                        let (bx, by, bz) =
                            (px.floor() as i32, py.floor() as i32, pz.floor() as i32);
                        let idx = self.index_of(bx, by, bz);
                        let cell = idx
                            .map(|at| self.cells[at])
                            .unwrap_or(BlastSample {
                                state: 0,
                                resistance: 0.0,
                                indestructible: false,
                            });
                        if cell.state != 0 {
                            let resistance = if cell.resistance.is_nan() {
                                0.0
                            } else {
                                cell.resistance.max(0.0)
                            };
                            remaining -= (resistance + BLAST_BLOCK_COST) * BLAST_BLOCK_COST;
                        }
                        if remaining > 0.0 && cell.state != 0 && !cell.indestructible {
                            if let Some(at) = idx {
                                let slot = &mut self.density[at];
                                if remaining > *slot {
                                    *slot = remaining;
                                }
                            }
                        }
                        px += dx * BLAST_RAY_STEP;
                        py += dy * BLAST_RAY_STEP;
                        pz += dz * BLAST_RAY_STEP;
                        remaining -= BLAST_STEP_DRAIN;
                    }
                }
            }
        }
        let (sx, sy) = (self.dims[0], self.dims[0] * self.dims[1]);
        let mut out: Vec<BlastRemoval> = self
            .density
            .iter()
            .enumerate()
            .filter(|(_, &d)| d > 0.0)
            .map(|(idx, _)| {
                let lz = idx / sy;
                let rem = idx % sy;
                BlastRemoval {
                    pos: [
                        self.min[0].saturating_add((rem % sx) as i64) as i32,
                        self.min[1].saturating_add((rem / sx) as i64) as i32,
                        self.min[2].saturating_add(lz as i64) as i32,
                    ],
                }
            })
            .collect();
        out.sort_by_key(|r| r.pos);
        out
    }
}

/// Concentric-ring slicing of a big destroyed set — `MegaBlastPlan` under
/// `mod-suite`, the same distance-sorted cursor otherwise. Each
/// `next_slice` emits at most `MEGA_BLAST_MAX_PER_TICK` removals.
struct MegaBlastSlices {
    #[cfg(feature = "mod-suite")]
    plan: mod_offload::explosion_batch::MegaBlastPlan,
    #[cfg(not(feature = "mod-suite"))]
    plan: LocalBlastPlan,
}

#[cfg(not(feature = "mod-suite"))]
struct LocalBlastPlan {
    removals: Vec<(f64, BlastRemoval)>,
    cursor: usize,
    budget: usize,
}

#[cfg(not(feature = "mod-suite"))]
impl LocalBlastPlan {
    fn new(center: [f64; 3], mut removals: Vec<BlastRemoval>, budget: usize) -> Self {
        let mut keyed: Vec<(f64, BlastRemoval)> = removals
            .drain(..)
            .map(|r| {
                let dx = f64::from(r.pos[0]) + 0.5 - center[0];
                let dy = f64::from(r.pos[1]) + 0.5 - center[1];
                let dz = f64::from(r.pos[2]) + 0.5 - center[2];
                (dx * dx + dy * dy + dz * dz, r)
            })
            .collect();
        // Concentric rings: nearest first, deterministic position tiebreak.
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.pos.cmp(&b.1.pos)));
        Self {
            removals: keyed,
            cursor: 0,
            budget: budget.max(1),
        }
    }

    fn is_complete(&self) -> bool {
        self.cursor >= self.removals.len()
    }

    fn next_slice(&mut self) -> Option<Vec<BlastRemoval>> {
        if self.is_complete() {
            return None;
        }
        let end = (self.cursor + self.budget).min(self.removals.len());
        let out = self.removals[self.cursor..end]
            .iter()
            .map(|&(_, r)| r)
            .collect();
        self.cursor = end;
        Some(out)
    }
}

/// One queued mega-blast: its plan plus the dimension, origin, power and
/// resolved block interaction the per-slice removals and explosion packets
/// carry. The drop-decay class rides along because the rings land on later
/// ticks, after the originating call's scope is gone.
struct MegaBlastJob {
    dim: DimId,
    center: [f64; 3],
    power: f32,
    block_interaction: ExplosionBlockInteraction,
    drop_kind: ExplosionDropKind,
    slices: MegaBlastSlices,
}

impl MegaBlastJob {
    fn new(
        dim: DimId,
        center: [f64; 3],
        power: f32,
        out: BlastOut,
        block_interaction: ExplosionBlockInteraction,
        drop_kind: ExplosionDropKind,
    ) -> Self {
        let slices = match out {
            #[cfg(feature = "mod-suite")]
            BlastOut::Offload(result) => MegaBlastSlices {
                plan: mod_offload::explosion_batch::MegaBlastPlan::new(
                    &result,
                    MEGA_BLAST_MAX_PER_TICK,
                ),
            },
            #[cfg(not(feature = "mod-suite"))]
            BlastOut::Local(removals) => MegaBlastSlices {
                plan: LocalBlastPlan::new(center, removals, MEGA_BLAST_MAX_PER_TICK),
            },
        };
        Self {
            dim,
            center,
            power,
            block_interaction,
            drop_kind,
            slices,
        }
    }

    fn is_complete(&self) -> bool {
        self.slices.plan.is_complete()
    }

    fn next_slice(&mut self) -> Option<Vec<BlastRemoval>> {
        #[cfg(feature = "mod-suite")]
        {
            self.slices.plan.next_slice().map(|s| {
                s.removals
                    .iter()
                    .map(|r| BlastRemoval { pos: r.pos })
                    .collect()
            })
        }
        #[cfg(not(feature = "mod-suite"))]
        {
            self.slices.plan.next_slice()
        }
    }
}

/// Pending mega-blast ring plans, drained one bounded slice per
/// `primed_tick`.
fn mega_blast_queue() -> &'static Mutex<std::collections::VecDeque<MegaBlastJob>> {
    static Q: OnceLock<Mutex<std::collections::VecDeque<MegaBlastJob>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
}

/// Collapse `(item, count)` pairs into <= `MEGA_BLAST_STACK` stacks in
/// ascending item order — `coalesce_item_counts` under `mod-suite`, the
/// same aggregate-and-chunk otherwise — conserving every dropped item.
#[cfg(feature = "mod-suite")]
fn coalesce_drop_counts(counts: &HashMap<i64, u64>) -> Vec<(i64, u32)> {
    mod_offload::explosion_batch::coalesce_item_counts(
        counts
            .iter()
            .map(|(&item, &count)| (item as u32, count.min(u64::from(u32::MAX)) as u32)),
        MEGA_BLAST_STACK,
    )
    .into_iter()
    .map(|s| (i64::from(s.item_id), s.count))
    .collect()
}

#[cfg(not(feature = "mod-suite"))]
fn coalesce_drop_counts(counts: &HashMap<i64, u64>) -> Vec<(i64, u32)> {
    let mut items: Vec<(i64, u64)> = counts.iter().map(|(&i, &c)| (i, c)).collect();
    items.sort_unstable();
    let mut out = Vec::new();
    for (item, mut left) in items {
        while left > 0 {
            let take = left.min(u64::from(MEGA_BLAST_STACK)) as u32;
            out.push((item, take));
            left -= u64::from(take);
        }
    }
    out
}

/// One applied slice of a blast's destroyed set.
#[derive(Default)]
struct BlastSlice {
    /// `ClientboundExplodePacket`'s record list, relative to the explosion's
    /// floored origin cell.
    offsets: Vec<(i8, i8, i8)>,
    /// The absolute cells this slice actually cleared, in removal order — the
    /// input `Explosion.finalizeExplosion`'s fire tail draws from.
    removed: Vec<[i32; 3]>,
}

/// Apply one removal slice to the live world: re-read each cell (a chain
/// detonation or an earlier slice may have beaten us to it), prime live TNT
/// with the vanilla 0.5-1.5s chain fuse, coalesce the surviving drops into
/// `MEGA_BLAST_STACK` chunks, and report the packet offsets relative to `base`
/// (the explosion's floored origin cell) plus the cells it cleared.
fn apply_blast_slice(dim: DimId, base: [i32; 3], removals: &[BlastRemoval]) -> BlastSlice {
    let mut offs: Vec<(i8, i8, i8)> = Vec::with_capacity(removals.len());
    let mut removed: Vec<[i32; 3]> = Vec::with_capacity(removals.len());
    let mut counts: HashMap<i64, u64> = HashMap::new();
    let mut first_pos: HashMap<i64, [i32; 3]> = HashMap::new();
    let mut primed_new: Vec<[i32; 3]> = Vec::new();
    let tile_drops = GR_DO_TILE_DROPS.load(Ordering::Relaxed) != 0;
    for r in removals {
        let [x, y, z] = r.pos;
        let st = block_at_dim(dim, x, y, z);
        if st == 0 {
            continue;
        }
        // Persistent claims: blocks inside a claimed chunk are immune to
        // every blast source (TNT, creepers, end crystals, respawn
        // anchors). Skipped cells stay in the world, never drop, and never
        // chain-prime TNT — matching how blast-immune blocks are simply
        // absent from the removal set.
        if !can_explosion_damage_block(dim, base[0], base[2], x, z, None) {
            continue;
        }
        // vanilla: TNT destroyed by an explosion primes itself — short fuse
        // (0.5-1.5s), this is what makes chains work
        let is_tnt = breg().is_some_and(|reg| reg.name_of(st) == "minecraft:tnt");
        if is_tnt {
            primed_new.push([x, y, z]);
        } else if tile_drops {
            // `block_destroy_drops` resolves the block's loot table with
            // `EXPLOSION_RADIUS` in context, so `survives_explosion` /
            // `explosion_decay` already did the per-item decay; only the
            // no-table asset fallback still owes the coarse per-block roll.
            for item in block_destroy_drops(st) {
                if item > 0 {
                    *counts.entry(item).or_insert(0) += 1;
                    first_pos.entry(item).or_insert([x, y, z]);
                }
            }
        }
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
        removed.push([x, y, z]);
        offs.push((
            (x - base[0]).clamp(-128, 127) as i8,
            (y - base[1]).clamp(-128, 127) as i8,
            (z - base[2]).clamp(-128, 127) as i8,
        ));
    }
    for [tx, ty, tz] in primed_new {
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        let jitter = ((tx.wrapping_mul(31) ^ tz.wrapping_mul(17) ^ ty) & 0x3ff) as u64;
        lk(primed()).push(Primed {
            eid,
            x: tx as f64 + 0.5,
            y: ty as f64,
            z: tz as f64 + 0.5,
            left: chain_fuse_left(jitter) as i32,
        });
        // A chained TNT stays in the dimension its block was destroyed in.
        set_entity_dim(eid, dim);
    }
    // One item entity per full stack, at the first destroyed cell of its
    // item, instead of one entity per block.
    for (item, count) in coalesce_drop_counts(&counts) {
        if let Some(&[px, py, pz]) = first_pos.get(&item) {
            drop_spawn_in_dim(
                dim,
                DropSpawn {
                    x: px as f64 + 0.5,
                    y: py as f64 + 0.5,
                    z: pz as f64 + 0.5,
                    item,
                    cnt: count as u8,
                    comps: Vec::new(),
                    age: 0,
                    target: None,
                    thrower: None,
                },
            );
        }
    }
    BlastSlice { offsets: offs, removed }
}

// ---------- vanilla explosion visibility and damage ----------
fn collision_voxel_ray_hit(
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
    start: [f64; 3],
    end: [f64; 3],
) -> bool {
    let state = block_at_dim(dim, bx, by, bz);
    if state == 0 {
        return false;
    }
    if let Some(reg) = breg() {
        for (min, max) in reg.collision_boxes(state) {
            let min = [
                min[0] + f64::from(bx),
                min[1] + f64::from(by),
                min[2] + f64::from(bz),
            ];
            let max = [
                max[0] + f64::from(bx),
                max[1] + f64::from(by),
                max[2] + f64::from(bz),
            ];
            let shape = Aabb::new(min, max);
            if shape.contains(start) || shape.clip(start, end).is_some() {
                return true;
            }
        }
        return false;
    }
    if !mob_passable(state) {
        let shape = Aabb::new(
            [f64::from(bx), f64::from(by), f64::from(bz)],
            [
                f64::from(bx) + 1.0,
                f64::from(by) + 1.0,
                f64::from(bz) + 1.0,
            ],
        );
        return shape.contains(start) || shape.clip(start, end).is_some();
    }
    false
}

/// Whether a ray hits block collision geometry (`ClipContext.Block.COLLIDER`).
/// The traversal is the same voxel DDA shape vanilla's block clip uses; each
/// entered voxel contributes every collision shape of its block state.
fn collider_ray_hit(dim: DimId, start: [f64; 3], end: [f64; 3]) -> bool {
    let delta = [
        end[0] - start[0],
        end[1] - start[1],
        end[2] - start[2],
    ];
    if delta.iter().all(|d| d.abs() < 1.0e-8) {
        let voxel = start.map(|v| v.floor() as i32);
        return collision_voxel_ray_hit(dim, voxel[0], voxel[1], voxel[2], start, end);
    }
    let mut voxel = start.map(|v| v.floor() as i32);
    let mut step = [0i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for axis in 0..3 {
        if delta[axis] > 1.0e-12 {
            step[axis] = 1;
            let next = f64::from(voxel[axis]) + 1.0;
            t_max[axis] = (next - start[axis]) / delta[axis];
            t_delta[axis] = 1.0 / delta[axis];
        } else if delta[axis] < -1.0e-12 {
            step[axis] = -1;
            t_max[axis] = (f64::from(voxel[axis]) - start[axis]) / delta[axis];
            t_delta[axis] = -1.0 / delta[axis];
        }
    }
    for _ in 0..1024 {
        if collision_voxel_ray_hit(dim, voxel[0], voxel[1], voxel[2], start, end) {
            return true;
        }
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if !t_max[axis].is_finite() || t_max[axis] > 1.0 {
            return false;
        }
        voxel[axis] += step[axis];
        t_max[axis] += t_delta[axis];
    }
    true
}

/// Vanilla `Explosion.getSeenPercent`: cast rays from a grid over the target
/// AABB towards the explosion centre and return the unobstructed fraction.
/// X/Z samples carry the vanilla half-remainder inset; Y does not.
fn seen_percent(center: [f64; 3], aabb: Aabb, dim: DimId) -> f32 {
    let [min, max] = [aabb.min, aabb.max];
    let step = [
        1.0 / ((max[0] - min[0]) * 2.0 + 1.0),
        1.0 / ((max[1] - min[1]) * 2.0 + 1.0),
        1.0 / ((max[2] - min[2]) * 2.0 + 1.0),
    ];
    let inset = [
        (1.0 - (1.0 / step[0]).floor() * step[0]) / 2.0,
        0.0,
        (1.0 - (1.0 / step[2]).floor() * step[2]) / 2.0,
    ];
    if step.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return 0.0;
    }
    let mut visible = 0i32;
    let mut total = 0i32;
    let mut x_frac = 0.0;
    while x_frac <= 1.0 {
        let mut y_frac = 0.0;
        while y_frac <= 1.0 {
            let mut z_frac = 0.0;
            while z_frac <= 1.0 {
                let sample = [
                    min[0] + (max[0] - min[0]) * x_frac + inset[0],
                    min[1] + (max[1] - min[1]) * y_frac,
                    min[2] + (max[2] - min[2]) * z_frac + inset[2],
                ];
                total += 1;
                if !collider_ray_hit(dim, sample, center) {
                    visible += 1;
                }
                z_frac += step[2];
            }
            y_frac += step[1];
        }
        x_frac += step[0];
    }
    if total == 0 {
        0.0
    } else {
        visible as f32 / total as f32
    }
}

fn player_explosion_aabb(x: f64, y: f64, z: f64) -> Aabb {
    Aabb::new([x - 0.3, y, z - 0.3], [x + 0.3, y + 1.8, z + 0.3])
}

fn explosion_knockback_strength(normalized_distance: f64, exposure: f32, resistance: f64) -> f64 {
    (1.0 - normalized_distance) * f64::from(exposure) * (1.0 - resistance.clamp(0.0, 1.0))
}

fn explosion_damage_value(power: f64, distance: f64, exposure: f32) -> f32 {
    if exposure <= 0.0 {
        return 0.0;
    }
    let double_radius = power * 2.0;
    let normalized = distance / double_radius;
    if normalized.is_nan() || normalized > 1.0 {
        return 0.0;
    }
    let impact = (1.0 - normalized) * f64::from(exposure);
    (((impact * impact + impact) / 2.0) * 7.0 * double_radius + 1.0) as f32
}

/// Drain one queued mega-blast slice per tick; `explode_level` also invokes
/// this once after enqueueing so the first ring still lands immediately.
fn mega_blast_tick_drain() {
    let (dim, center, power, block_interaction, drop_kind, removals) = {
        let mut q = lk(mega_blast_queue());
        let Some(job) = q.front_mut() else {
            return;
        };
        let Some(removals) = job.next_slice() else {
            q.pop_front();
            return;
        };
        let (dim, center, power) = (job.dim, job.center, job.power);
        let (block_interaction, drop_kind) = (job.block_interaction, job.drop_kind);
        if job.is_complete() {
            q.pop_front();
        }
        (dim, center, power, block_interaction, drop_kind, removals)
    };
    if removals.is_empty() {
        return;
    }
    let base = [
        center[0].floor() as i32,
        center[1].floor() as i32,
        center[2].floor() as i32,
    ];
    // The queued rings keep the blast's own drop-decay class: the block-entity
    // spill inside `set_block_dim` reads it through `w1_explosion_drop_allowed`.
    let slice = w1_explosion_scope(drop_kind, power, || {
        apply_blast_slice(dim, base, &removals)
    });
    broadcast_near(dim, center[0], center[1], center[2], -1, |_c| {
        (
            0x20,
            explosion_pkt(
                center[0],
                center[1],
                center[2],
                power,
                &slice.offsets,
                block_interaction,
                EXPLOSION_PRESENTATION_DEFAULT,
                [0.0; 3],
            ),
        )
    });
}

// ---------- EXPLODE-OWNER: one `Level.explode` ----------
//
// Vanilla's `Level.explode(source, damageSource, calculator, x, y, z, power,
// fire, interaction)` is the only explosion entry point: TNT, creepers, beds,
// respawn anchors, end crystals, wind charges, withers, fireballs and modded
// explosives all hand it the same argument shape, and it owns the gamerule
// mapping, the block ray, entity damage, knockback and the packet. Every call
// site below names a *cause* ([`ExplosionInteraction`]), never a block
// interaction or a griefing boolean.

/// `Level.ExplosionInteraction`: what produced the blast. `Level.getDestroyType`
/// maps it to an [`ExplosionBlockInteraction`] under the explosion gamerules,
/// and `mobGriefing` gates exactly one arm — `MOB`. TNT and block explosions
/// (beds, anchors, crystals) destroy blocks whatever `mobGriefing` says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExplosionInteraction {
    None,
    Block,
    Mob,
    Tnt,
    Trigger,
}

impl ExplosionInteraction {
    /// The `*ExplosionDropDecay` rule that chooses `DESTROY` versus
    /// `DESTROY_WITH_DECAY` for this cause; `NONE`/`TRIGGER` never destroy a
    /// block and roll nothing.
    fn drop_kind(self) -> Option<ExplosionDropKind> {
        match self {
            ExplosionInteraction::Block => Some(ExplosionDropKind::Block),
            ExplosionInteraction::Mob => Some(ExplosionDropKind::Mob),
            ExplosionInteraction::Tnt => Some(ExplosionDropKind::Tnt),
            ExplosionInteraction::None | ExplosionInteraction::Trigger => None,
        }
    }

    /// `Level.getDestroyType(ExplosionInteraction)`.
    fn block_interaction(self) -> ExplosionBlockInteraction {
        match self {
            ExplosionInteraction::None => ExplosionBlockInteraction::Keep,
            ExplosionInteraction::Trigger => ExplosionBlockInteraction::TriggerBlock,
            ExplosionInteraction::Mob if GR_MOB_GRIEFING.load(Ordering::Relaxed) == 0 => {
                ExplosionBlockInteraction::Keep
            }
            _ => match self.drop_kind() {
                Some(kind) if explosion_drop_decay_enabled(kind) => {
                    ExplosionBlockInteraction::DestroyWithDecay
                }
                _ => ExplosionBlockInteraction::Destroy,
            },
        }
    }
}

/// The vanilla `ExplosionInteraction` name a mod names, or `None` for anything
/// else — a mod cannot invent a cause, and the gamerules map a known one.
fn explosion_interaction_named(name: &str) -> Option<ExplosionInteraction> {
    Some(match name {
        "none" => ExplosionInteraction::None,
        "block" => ExplosionInteraction::Block,
        "mob" => ExplosionInteraction::Mob,
        "tnt" => ExplosionInteraction::Tnt,
        "trigger" => ExplosionInteraction::Trigger,
        _ => return None,
    })
}

/// One `Level.explode(...)` request, in the argument shape the pinned 1.21.1
/// overloads take: `power`, the `fire` flag, the interaction, the damage source
/// the blast carries (`damageSources().explosion(source, owner)`) and the
/// particle/sound pair the packet needs. `damage` also carries the owner, so a
/// player-caused blast keeps kill credit on the mobs it kills.
struct ExplosionSpec<'a> {
    dim: DimId,
    pos: [f64; 3],
    power: f32,
    fire: bool,
    interaction: ExplosionInteraction,
    damage: DamageSource<'a>,
    presentation: ExplosionPresentation,
    /// `ExplosionDamageCalculator.shouldDamageEntity`. `false` only for the
    /// wind charges, whose `AdvancedExplosionDamageCalculator` carries a `false`
    /// flag: they push every entity in range and damage none of them.
    damage_entities: bool,
    /// `ExplosionDamageCalculator.getKnockbackMultiplier`: `1.0` for the default
    /// calculator, `1.22` for the player-thrown wind charge.
    knockback_multiplier: f64,
    /// The `BossHit` shape a blast presents to a boss's damage-source gate. Only
    /// the wind charges supply one: `WitherBoss.isDamageSourceBlocked` absorbs
    /// `WindCharge` for free, so the burst must not push through the armor
    /// window. Every other caller leaves this `None` and the gate is untouched.
    boss_hit: Option<BossHit>,
    /// Vanilla `MinecartTNT.shouldBlockExplode`: a primed TNT minecart blast
    /// refuses to destroy `#minecraft:rails` or any block directly beneath one.
    spare_rails: bool,
}

impl<'a> ExplosionSpec<'a> {
    /// `Level.explode(source, x, y, z, power, false, interaction)` — no fire,
    /// default particles and the generic explode sound.
    fn new(
        dim: DimId,
        pos: [f64; 3],
        power: f32,
        interaction: ExplosionInteraction,
        damage: DamageSource<'a>,
    ) -> Self {
        Self {
            dim,
            pos,
            power,
            fire: false,
            interaction,
            damage,
            presentation: EXPLOSION_PRESENTATION_DEFAULT,
            damage_entities: true,
            knockback_multiplier: 1.0,
            boss_hit: None,
            spare_rails: false,
        }
    }

    fn with_fire(mut self, fire: bool) -> Self {
        self.fire = fire;
        self
    }

    /// The `shouldDamageEntity == false` calculator: push, never hurt.
    fn without_entity_damage(mut self) -> Self {
        self.damage_entities = false;
        self
    }

    fn with_knockback_multiplier(mut self, multiplier: f64) -> Self {
        self.knockback_multiplier = multiplier;
        self
    }

    fn with_presentation(mut self, presentation: ExplosionPresentation) -> Self {
        self.presentation = presentation;
        self
    }

    fn with_boss_hit(mut self, hit: BossHit) -> Self {
        self.boss_hit = Some(hit);
        self
    }

    /// Vanilla `MinecartTNT.shouldBlockExplode`: preserve rails and their
    /// supporting blocks under a primed TNT minecart explosion.
    fn sparing_rails(mut self) -> Self {
        self.spare_rails = true;
        self
    }
}

/// Whether `(x, y, z)` is a rail (`#minecraft:rails`) or directly supports one
/// at `(x, y + 1, z)`, matching Vanilla 1.21.1 `MinecartTNT.shouldBlockExplode`.
fn is_rail_or_rail_support(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let is_rail = |st: u32| reg.in_tag(st, "minecraft:rails") || is_rail_name(reg.name_of(st));
    is_rail(block_at_dim(dim, x, y, z)) || is_rail(block_at_dim(dim, x, y + 1, z))
}

/// Commit one pre-collected blast set to the world: applied immediately or
/// queued as bounded rings for mega-blasts. Returns the cells this tick
/// removed — the packet's record list plus the fire-aftermath input.
fn commit_exploded_blocks(
    dim: DimId,
    origin: [f64; 3],
    power: f64,
    block_interaction: ExplosionBlockInteraction,
    drop_kind: ExplosionDropKind,
    spare_rails: bool,
    out: BlastOut,
) -> BlastSlice {
    if power > MEGA_BLAST_IMMEDIATE_POWER || out.removal_count() > MEGA_BLAST_MAX_PER_TICK {
        // Queue the concentric-ring plan, then take this tick's slice — the
        // first ring still lands immediately when the queue was empty.
        let job = MegaBlastJob::new(dim, origin, power as f32, out, block_interaction, drop_kind);
        {
            let mut q = lk(mega_blast_queue());
            if q.len() < MEGA_BLAST_QUEUE_CAP {
                q.push_back(job);
            }
        }
        mega_blast_tick_drain();
        return BlastSlice::default();
    }
    let base = [
        origin[0].floor() as i32,
        origin[1].floor() as i32,
        origin[2].floor() as i32,
    ];
    let mut removals = out.into_removals();
    if spare_rails {
        removals.retain(|r| !is_rail_or_rail_support(dim, r.pos[0], r.pos[1], r.pos[2]));
    }
    apply_blast_slice(dim, base, &removals)
}

/// The single owner of `Level.explode`. Resolves the gamerule-mapped block
/// interaction, collects the raycast block set read-only, applies blast damage
/// to every living entity in the dimension while blocks are still intact
/// (`Explosion.hurtEntities`), commits the block removals, then emits one
/// `ClientboundExplodePacket` per viewer carrying that viewer's own knockback
/// impulse (`Explosion.finalizeExplosion`).
///
/// Returns whether the blast ran. Non-finite or non-positive input mutates
/// nothing, and a volume beyond the kernel's bounded cache fails closed.
fn explode_level(spec: &ExplosionSpec<'_>) -> bool {
    let [ex, ey, ez] = spec.pos;
    let power = f64::from(spec.power);
    // Fail closed: non-finite or non-positive input mutates nothing — a
    // NaN/infinite, zero or negative power is a no-op, not a hole in the world.
    if !(ex.is_finite() && ey.is_finite() && ez.is_finite() && power.is_finite() && power > 0.0) {
        return false;
    }
    let power = power.min(MEGA_BLAST_MAX_POWER);
    let block_interaction = spec.interaction.block_interaction();
    // `Explosion.explode`: collect `toBlow` read-only first so `hurtEntities`'s
    // `seen_percent` rays see the intact blocks before `finalizeExplosion`
    // clears them, while still failing closed if the volume exceeds the cache.
    let planned_blocks = if block_interaction.destroys_blocks() {
        // `mobGriefing` only narrows the MOB arm, and it narrowed it to `KEEP`;
        // every arm that still destroys blocks has a drop-decay class.
        let Some(kind) = spec.interaction.drop_kind() else {
            return false;
        };
        let Some(out) = blast_compute(spec.dim, spec.pos, power as f32, world_rng::next_u64())
        else {
            return false;
        };
        Some((kind, out))
    } else {
        None
    };
    let impulses = explosion_hurt_entities(spec, power);
    let slice = if let Some((kind, out)) = planned_blocks {
        // The drop-decay class rides the block-destruction phase: the
        // block-entity spill inside `set_block_dim` reads it through
        // `w1_explosion_drop_allowed`, so no call site sets it.
        w1_explosion_scope(kind, spec.power, || {
            commit_exploded_blocks(
                spec.dim,
                spec.pos,
                power,
                block_interaction,
                kind,
                spec.spare_rails,
                out,
            )
        })
    } else {
        BlastSlice::default()
    };
    // `TRIGGER_BLOCK` removes nothing and instead hands each cell in reach to
    // `BlockState.onExplosionHit`, which is the arm that opens iron-less doors
    // and trapdoors and toggles note blocks.
    if block_interaction == ExplosionBlockInteraction::TriggerBlock {
        explosion_trigger_blocks(spec.dim, spec.pos, power);
    }
    explosion_present(spec, power, block_interaction, &slice, &impulses);
    if spec.fire {
        explosion_place_fire(spec.dim, &slice.removed);
    }
    ac_note_explosion(spec.dim, spec.pos, power);
    true
}

/// `Explosion.BlockInteraction.TRIGGER_BLOCK`: the block half of a
/// non-destroying blast. The radius-scan implementation is shared with the
/// wind-charged effect burst, which triggers blocks without an explosion.
fn explosion_trigger_blocks(dim: DimId, origin: [f64; 3], radius: f64) {
    wind_charge_trigger_blocks(dim, origin, radius);
}

/// `Explosion.explode`'s `hitPlayers` membership inverted: a spectator, and a
/// creative player, are recorded with no knockback impulse — `finalizeExplosion`
/// sends `Vec3.ZERO` for anyone missing from the map. The damage half of the
/// same arm is `Player.isInvulnerableTo`, which denies spectator and creative
/// players unless the source bypasses invulnerability.
fn explosion_knockback_exempt(game_mode: u8) -> bool {
    game_mode == 1 || game_mode == 3
}

/// `Explosion.hurtEntities` plus the knockback map
/// `Explosion.finalizeExplosion` needs. The blast reaches every living entity in
/// the dimension — players *and* mobs — with the vanilla exposure arithmetic,
/// and the per-player impulse is returned rather than sent as a velocity
/// packet, because `ClientboundExplodePacket` carries it and the client adds it
/// to the player's delta movement.
fn explosion_hurt_entities(
    spec: &ExplosionSpec<'_>,
    power: f64,
) -> HashMap<i32, [f64; 3]> {
    let [ex, ey, ez] = spec.pos;
    let dim = spec.dim;
    let double_radius = power * 2.0;
    let mut impulses: HashMap<i32, [f64; 3]> = HashMap::new();
    for cl in client_snapshot() {
        if *lk(&cl.dim) != dim {
            continue;
        }
        let gm = *lk(&cl.gm);
        // `Explosion.explode` leaves a spectator out of `hitPlayers` entirely,
        // so the blast neither hurts nor pushes one (`Player.isInvulnerableTo`
        // is the damage half of the same rule).
        if gm == 3 {
            continue;
        }
        let pos = {
            let p = lk(&cl.pos);
            *p
        };
        let (px, py, pz, ..) = pos;
        let distance = ((px - ex).powi(2) + (py - ey).powi(2) + (pz - ez).powi(2)).sqrt();
        let normalized = distance / double_radius;
        if normalized.is_nan() || normalized > 1.0 {
            continue;
        }
        let exposure = seen_percent(spec.pos, player_explosion_aabb(px, py, pz), dim);
        if exposure <= 0.0 {
            continue;
        }
        if spec.damage_entities && gm != 1 {
            let raw = diff_expl_dmg(explosion_damage_value(power, distance, exposure));
            // Mod-suite `EntityDamagePre`: a cancelled/rewritten hit skips
            // or reshapes this player's share of the blast. Knockback is a
            // separate explosion impulse and is not gated by hurt immunity.
            if let Some(raw) = live_mod_entity_damage_pre(raw) {
                let flags = damage_type_flags(spec.damage.damage_type);
                let blocked = if !flags.bypasses_shield {
                    // Vanilla `LivingEntity.isDamageSourceBlocked`: explosion
                    // damage is not in `#minecraft:bypasses_shield`, so a
                    // raised shield facing the blast centre blocks the damage
                    // and wears durability while the blast knockback still runs.
                    let eval = evaluate_shield_block(&shield_hit_ctx(&cl, spec.pos, raw));
                    if eval.blocked && client_is_blocking(&cl) {
                        damage_shield_attempts(&cl, eval.durability_attempts);
                        play_world_sound(
                            dim,
                            "item.shield.block",
                            SOUND_SOURCE_PLAYERS,
                            px,
                            py,
                            pz,
                            1.0,
                            0.9,
                        );
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !blocked {
                    if let Some((accepted, _)) = damage_after_invulnerability(&cl, raw) {
                        player_hurt_apply(&cl, accepted, &spec.damage, Some(raw));
                    }
                }
            }
        }
        // Vanilla explosion knockback direction uses the eye-position delta,
        // while its strength is the impact fraction reduced by
        // `generic.explosion_knockback_resistance` (including Blast Protection)
        // and scaled by the calculator's knockback multiplier.
        let eye_y = client_eye_y(&cl, dim, px, py, pz);
        let impulse = scaled_blast_impulse(
            explosion_knockback_impulse(
                [px - ex, eye_y - ey, pz - ez],
                normalized,
                exposure,
                explosion_knockback_resist_of(&cl),
            ),
            spec.knockback_multiplier,
        );
        // `Explosion.explode` records a player in `hitPlayers` only outside the
        // `isSpectator || (isCreative && abilities.invulnerable)` arm, and
        // `finalizeExplosion` sends `Vec3.ZERO` for anyone missing from it. A
        // creative or spectator player therefore sees the blast and keeps its
        // momentum; the presenter already falls back to a zero impulse for a
        // missing entry. Spectators also skip the loop above, so this arm is the
        // predicate's second guard rather than the only one.
        if !explosion_knockback_exempt(gm) {
            impulses.insert(cl.eid, impulse);
        }
    }
    // Snapshot first: the mob death paths take `mobs()` again.
    let mobs_snapshot: Vec<Arc<Mob>> = lk(mobs()).iter().cloned().collect();
    for mob in mobs_snapshot {
        if mob.dim != dim || *lk(&mob.hp) <= 0.0 {
            continue;
        }
        let Some(entity) = entity_spec_by_id(mob.etype) else {
            continue;
        };
        // The wind charges carry a boss damage-source gate: `WitherBoss` absorbs
        // `WindCharge` while its armor window is up, so the burst must not push
        // it. Only a spec that names a `BossHit` consults the gate, so no other
        // blast records a loot attacker it never had.
        if let Some(hit) = spec.boss_hit {
            if !live_mob_hit_allowed(&mob, spec.damage.cause.unwrap_or(-1), hit, MobLootDirect::Projectile) {
                continue;
            }
        }
        let (mx, my, mz, ..) = *lk(&mob.pos);
        let distance = ((mx - ex).powi(2) + (my - ey).powi(2) + (mz - ez).powi(2)).sqrt();
        let normalized = distance / double_radius;
        if normalized.is_nan() || normalized > 1.0 {
            continue;
        }
        let exposure = seen_percent(spec.pos, mob_explosion_aabb(entity, mx, my, mz), dim);
        if exposure <= 0.0 {
            continue;
        }
        if spec.damage_entities {
            // Vanilla `Explosion.explode` (`dco.c` offsets 790..806) passes the
            // unscaled `getEntityDamageAmount` directly to `entity.hurt`; only
            // `Player.hurt` scales by difficulty, never `LivingEntity.hurt`.
            let raw = explosion_damage_value(power, distance, exposure);
            // Mod-suite `EntityDamagePre` for blast-damaged mobs: the same gate a
            // player's share of the same blast passes through.
            let Some(raw) = live_mod_entity_damage_pre(raw) else {
                continue;
            };
            let Some(accepted) = mob_melee_hurt_gate(&mob, raw) else {
                continue;
            };
            let damage = mob_damage_source_mitigated(&mob, accepted, &spec.damage, 0);
            if damage <= 0.0 {
                continue;
            }
            // The blast is this mob's last damage source: `Explosion.hurtEntities`
            // passes `level.damageSources().explosion(this, cause)`, which the
            // death roll reads for `damage_source_properties` and for the
            // attacker/direct-attacker entity parameters.
            record_mob_loot_damage_source(mob.eid, &spec.damage);
            if let Some(attacker) = spec.damage.cause.or(spec.damage.direct) {
                execute_note_last_attacker(mob.eid, attacker);
            }
            let hp = {
                let mut h = lk(&mob.hp);
                *h = (*h - damage).max(0.0);
                *h
            };
            broadcast_seen(mob.eid, |_c| (0x24, hurt_anim(mob.eid)));
            let health_meta = mob_health_metadata(mob.eid, hp.max(0.0));
            broadcast_seen_packet(mob.eid, 0x58, &health_meta);
            mob_hurt_sound_eid(mob.eid);
            if hp > 0.0 {
                // `Explosion.hurtEntities` pushes every entity in range, not just
                // players: a surviving mob takes the same impulse through
                // `entity.push`, which `mob_apply_knockback_impulse` models as a
                // delta-movement addition. The direction uses the eye delta the way
                // vanilla does for every entity except `PrimedTnt`. No mob in this
                // server carries a `generic.explosion_knockback_resistance` row, so
                // the resistance factor is the vanilla default of 0.
                let eye = my + f64::from(entity_eye_height_1211(mob.etype));
                let impulse = scaled_blast_impulse(
                    explosion_knockback_impulse(
                        [mx - ex, eye - ey, mz - ez],
                        normalized,
                        exposure,
                        0.0,
                    ),
                    spec.knockback_multiplier,
                );
                mob_apply_knockback_impulse(&mob, impulse);
                continue;
            }
            // `LivingEntity.die` drops loot either way; XP needs player kill credit,
            // and an end crystal detonates only for a direct hit — never for blast
            // damage (`EndCrystal.hurt`'s `IS_EXPLOSION` exclusion), so an explosion
            // here can never re-enter the blast.
            if entity.name != "minecraft:end_crystal" && damage_cause_is_player(&spec.damage) {
                kill_mob(mob.eid, mob.etype, mx, my, mz);
            } else {
                mob_env_die(mob.eid, mob.etype, mx, my, mz, *lk(&mob.fire_ticks) > 0);
            }
            continue;
        }
        // A blasting charge whose calculator refuses entity damage still pushes:
        // `WindCharge` explodes at power 1.2 with `shouldDamageEntity == false`
        // and a `1.22` knockback multiplier.
        let eye = my + f64::from(entity_eye_height_1211(mob.etype));
        let impulse = scaled_blast_impulse(
            explosion_knockback_impulse([mx - ex, eye - ey, mz - ez], normalized, exposure, 0.0),
            spec.knockback_multiplier,
        );
        mob_apply_knockback_impulse(&mob, impulse);
    }
    // Vanilla `Explosion.hurtEntities` + `ItemEntity.hurt`: item drops inside
    // the blast sphere with line-of-sight exposure are destroyed except
    // explosion-immune items (`#minecraft:explosions` / `minecraft:nether_star`).
    if spec.damage_entities {
        let drop_candidates: Vec<(i32, [f64; 3], i64)> = {
            let ds = lk(drops());
            ds.iter()
                .filter(|d| entity_dim_of(d.eid) == dim)
                .filter_map(|d| {
                    let dist = ((d.x - ex).powi(2) + (d.y - ey).powi(2) + (d.z - ez).powi(2)).sqrt();
                    let norm = dist / double_radius;
                    (!norm.is_nan() && norm <= 1.0).then_some((d.eid, [d.x, d.y, d.z], d.item))
                })
                .collect()
        };
        let mut destroyed_drops = Vec::new();
        for (eid, [dx, dy, dz], item_id) in drop_candidates {
            if item_to_name(item_id).is_some_and(nether_star_ignores_explosions) {
                continue;
            }
            let drop_box = Aabb::new(
                [dx - 0.125, dy, dz - 0.125],
                [dx + 0.125, dy + 0.25, dz + 0.125],
            );
            if seen_percent(spec.pos, drop_box, dim) > 0.0 {
                destroyed_drops.push(eid);
            }
        }
        if !destroyed_drops.is_empty() {
            lk(drops()).retain(|d| !destroyed_drops.contains(&d.eid));
            for eid in destroyed_drops {
                clear_entity_dim(eid);
                broadcast_seen_destroy(eid);
            }
        }
    }
    impulses
}

/// Vanilla `EnderDragon.hurt(EnderDragonPart, ...)`: infer whether an attack
/// landed on the dragon's head (front arc along facing yaw, or direct
/// unattributed damage) versus its body/wing/tail hitbox.
fn dragon_combat_part_for_attacker(mob: &Mob, cause_eid: Option<i32>) -> DragonCombatPart {
    let Some(attacker_eid) = cause_eid else {
        return DragonCombatPart::Head;
    };
    let attacker_pos = client_snapshot()
        .iter()
        .find(|c| c.eid == attacker_eid)
        .map(|c| {
            let (px, py, pz, ..) = *lk(&c.pos);
            [px, py, pz]
        })
        .or_else(|| {
            lk(mobs())
                .iter()
                .find(|m| m.eid == attacker_eid)
                .map(|m| {
                    let (mx, my, mz, ..) = *lk(&m.pos);
                    [mx, my, mz]
                })
        });
    let Some([ax, _, az]) = attacker_pos else {
        return DragonCombatPart::Head;
    };
    let (mx, _, mz, yaw, _) = *lk(&mob.pos);
    let dx = ax - mx;
    let dz = az - mz;
    let dist = dx.hypot(dz);
    if dist < 1e-6 {
        return DragonCombatPart::Head;
    }
    let rad = f64::from(yaw).to_radians();
    let forward = [-rad.sin(), rad.cos()];
    let dot = (dx * forward[0] + dz * forward[1]) / dist;
    if dot >= 0.35 {
        DragonCombatPart::Head
    } else {
        DragonCombatPart::Body
    }
}

/// Whether the blast's damage source names a live player as its cause: the
/// `LivingEntity.lastHurtByPlayer` credit that decides whether a killed mob
/// drops XP.
fn damage_cause_is_player(source: &DamageSource<'_>) -> bool {
    source
        .cause
        .is_some_and(|eid| client_snapshot().iter().any(|c| c.eid == eid))
}

/// `Entity.getBoundingBox()` for a live mob: the centered `width`/`height` box
/// the entity registry records, standing on the mob's position. Exposure rays
/// start from this box, not from the player column.
fn mob_explosion_aabb(spec: &EntitySpec, x: f64, y: f64, z: f64) -> Aabb {
    let half_width = f64::from(spec.width) / 2.0;
    let height = f64::from(spec.height);
    Aabb::new(
        [x - half_width, y, z - half_width],
        [x + half_width, y + height, z + half_width],
    )
}

/// `Explosion.hurtEntities`' per-entity impulse: the eye-relative direction
/// times [`explosion_knockback_strength`]. Vanilla applies it as
/// `entity.push(...)` — a velocity *addition* in blocks per tick — and hands the
/// same vector to the player's `ClientboundExplodePacket`, which the client adds
/// to delta movement. It is never a fixed-point velocity replacement.
fn explosion_knockback_impulse(
    delta: [f64; 3],
    normalized_distance: f64,
    exposure: f32,
    resistance: f64,
) -> [f64; 3] {
    let len = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if !len.is_finite() || len <= 1.0e-7 {
        return [0.0; 3];
    }
    let strength = explosion_knockback_strength(normalized_distance, exposure, resistance);
    [
        delta[0] / len * strength,
        delta[1] / len * strength,
        delta[2] / len * strength,
    ]
}

/// `Explosion.hurtEntities`' `knockbackMultiplier` factor. Vanilla folds it into
/// the strength before the resistance reduction; multiplying the finished
/// impulse is the same product, and it keeps the resistance clamp in one place.
fn scaled_blast_impulse(impulse: [f64; 3], multiplier: f64) -> [f64; 3] {
    if !multiplier.is_finite() || multiplier == 1.0 {
        return impulse;
    }
    [
        impulse[0] * multiplier,
        impulse[1] * multiplier,
        impulse[2] * multiplier,
    ]
}

/// `Explosion.finalizeExplosion(true)`: one packet per viewer, each carrying
/// that viewer's own impulse for the blast.
fn explosion_present(
    spec: &ExplosionSpec<'_>,
    power: f64,
    block_interaction: ExplosionBlockInteraction,
    slice: &BlastSlice,
    impulses: &HashMap<i32, [f64; 3]>,
) {
    let [x, y, z] = spec.pos;
    let power = power as f32;
    broadcast_near(spec.dim, x, y, z, -1, |cl| {
        let knockback = impulses
            .get(&cl.eid)
            .map(|v| [v[0] as f32, v[1] as f32, v[2] as f32])
            .unwrap_or([0.0; 3]);
        (
            0x20,
            explosion_pkt(
                x,
                y,
                z,
                power,
                &slice.offsets,
                block_interaction,
                spec.presentation,
                knockback,
            ),
        )
    });
}

/// `Explosion.finalizeExplosion`'s create-fire tail: one deterministic draw per
/// destroyed cell, one in three, placing `fire` only where the cell is now air
/// directly above a solid-render block. Cells arrive sorted, so a fixed world
/// and blast outcome consume the world RNG stream in a fixed order.
///
/// Only the immediate path has its removed cells at finalize time; a blast past
/// [`MEGA_BLAST_IMMEDIATE_POWER`] destroys its rings over later ticks and its
/// fire is not modeled — no vanilla call site is both `fire = true` and that
/// large.
fn explosion_place_fire(dim: DimId, removed: &[[i32; 3]]) {
    if removed.is_empty() {
        return;
    }
    let Some(reg) = breg() else {
        return;
    };
    let Some(fire) = name_to_state("fire") else {
        return;
    };
    let mut cells = removed.to_vec();
    cells.sort_unstable();
    for [x, y, z] in cells {
        if !world_rng::next_u64().is_multiple_of(3) {
            continue;
        }
        if block_at_dim(dim, x, y, z) != 0 {
            continue;
        }
        if !reg.is_solid_render(block_at_dim(dim, x, y - 1, z)) {
            continue;
        }
        set_block_dim(dim, x, y, z, fire);
        note_block_update_dim(dim, x, y, z, fire);
    }
}

/// `PrimedTnt`: power 4 in vanilla, `Interaction.TNT`, no fire. The power is a
/// parameter because the mega-scale kernel tests and modded TNT drive the same
/// path above vanilla's radius.
fn explode_tnt(dim: DimId, pos: [f64; 3], power: f64) {
    explode_level(&ExplosionSpec::new(
        dim,
        pos,
        power as f32,
        ExplosionInteraction::Tnt,
        DamageSource::new("explosion"),
    ));
}

/// `MinecartTNT` fuse detonation: TNT blast at `power` (4.0 in vanilla) that
/// spares `#minecraft:rails` and the block directly beneath any rail
/// (`MinecartTNT.shouldBlockExplode`).
fn explode_tnt_minecart(dim: DimId, pos: [f64; 3], power: f64) {
    explode_level(
        &ExplosionSpec::new(
            dim,
            pos,
            power as f32,
            ExplosionInteraction::Tnt,
            DamageSource::new("explosion"),
        )
        .sparing_rails(),
    );
}

/// `Creeper.getEntityData().get(DATA_IS_POWERED)`: the `powered` byte the
/// entity's `/data` NBT carries — `Creeper.readAdditionalSaveData` reads the
/// same key. `Creeper.thunderHit` writes it through [`creeper_set_powered`]
/// on a lightning strike; `/data` can also set it directly.
fn creeper_powered(eid: i32) -> bool {
    with_entity_key(eid, |key| {
        matches!(
            data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .and_then(|root| root.get("powered")),
            Some(ExecTag::Byte(v)) if *v != 0
        )
    })
}

/// `Creeper.thunderHit`'s `setPowered(true)`: write the same `powered` byte
/// `Creeper.readAdditionalSaveData`/`b(ub)` reads into the entity's `/data`
/// extras, so `creeper_powered` (explosion power, spawn meta) sees it.
fn creeper_set_powered(eid: i32) {
    let key = format!("e:{eid}");
    let mut extras = data_entity_extras()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut root = extras
        .get(&key)
        .cloned()
        .unwrap_or_else(|| ExecTag::Compound(Default::default()));
    if let ExecTag::Compound(fields) = &mut root {
        fields.insert(
            crate::nbt::NbtString::text("powered"),
            ExecTag::Byte(1),
        );
    }
    extras.insert(key, root);
}

/// `Creeper.explodeCreeper`'s radius arithmetic in the pinned jar:
/// `explosionRadius * (isPowered() ? 2.0F : 1.0F)` with the default radius 3 —
/// a charged creeper detonates at power 6, an ordinary one at power 3.
fn creeper_explosion_power(powered: bool) -> f32 {
    if powered {
        6.0
    } else {
        3.0
    }
}

/// A creeper's own detonation: `Level.explode(this, x, y, z, power, false, MOB)`
/// with the creeper as the damage source's cause.
fn explode_creeper(dim: DimId, pos: [f64; 3], eid: i32) {
    explode_level(&ExplosionSpec::new(
        dim,
        pos,
        creeper_explosion_power(creeper_powered(eid)),
        ExplosionInteraction::Mob,
        DamageSource::new("explosion").with_cause(eid),
    ));
}

/// TNT-shaped blast in `dim`: the raycast reads that dimension's blocks, the
/// removals write that dimension's overlay, chained TNT keeps the dimension,
/// and only that dimension's entities take blast damage.
fn explode_at_dim(dim: DimId, ex: f64, ey: f64, ez: f64, power: f64) {
    explode_tnt(dim, [ex, ey, ez], power);
}

fn primed_tick() {
    // Continuations first: one bounded slice from the oldest queued
    // mega-blast drains each tick, so a modded mega-TNT spreads across ticks
    // instead of stalling one.
    mega_blast_tick_drain();
    let mut boom: Vec<Primed> = Vec::new();
    {
        let mut pl = lk(primed());
        let region = region_guard();
        // Single stable partition: fuse counts down only while the chunk is
        // hot, survivors keep their order, and detonating entries are moved
        // out once — a 10,000-strong chain costs one pass instead of an
        // O(N^2) `Vec::remove` shift per blast.
        let mut w = 0;
        for r in 0..pl.len() {
            let mut p = pl[r];
            if !region.is_hot(p.x as i32, p.z as i32) {
                // fuse pauses while cold: no tick, no decrement
                pl[w] = p;
                w += 1;
            } else {
                p.left -= 1;
                if p.left <= 0 {
                    boom.push(p);
                } else {
                    pl[w] = p;
                    w += 1;
                }
            }
        }
        pl.truncate(w);
    }
    for p in boom {
        broadcast_seen_destroy(p.eid);
        let pdim = entity_dim_of(p.eid);
        clear_entity_dim(p.eid);
        explode_at_dim(pdim, p.x, p.y, p.z, 4.0);
    }
}

/// The shared accepted-hit gate. `direct` is the shape of the hit's
/// `DamageSource.getDirectEntity()`: a melee/sweep/riptide hit's direct entity
/// is the attacker itself, while a projectile hit's is the arrow/trident (not a
/// living entity). The death roll's `entity_properties` equipment predicate
/// depends on that distinction, so it is recorded with the hit rather than
/// guessed later from the attacker id.
fn live_mob_hit_allowed(mob: &Mob, source: i32, hit: BossHit, direct: MobLootDirect) -> bool {
    let accepted = if etype_is(mob.etype, "breeze")
        && matches!(hit, BossHit::Arrow | BossHit::Trident | BossHit::WindCharge)
    {
        false
    } else if !etype_any(mob.etype, &["ender_dragon", "shulker", "warden", "wither"]) {
        true
    } else {
        let mut states = lk(live_mob_states());
        let state = states
            .entry(mob.eid)
            .or_insert_with(|| LiveMobState::new(mob.etype));
        match &mut state.behavior {
            Some(MobBehaviorState::Wither(wither)) => !wither.immune_to(hit),
            Some(MobBehaviorState::EnderDragon(dragon)) => {
                !matches!(hit, BossHit::Arrow | BossHit::Trident) || !dragon.is_sitting()
            }
            Some(MobBehaviorState::Shulker(shulker)) => {
                !matches!(hit, BossHit::Arrow) || shulker.peek() != 0
            }
            Some(MobBehaviorState::Warden(warden)) => {
                if source > 0 {
                    warden.anger.add_direct_hit(source);
                }
                true
            }
            _ => true,
        }
    };
    // Only a hit the hurt gate accepted is the kill candidate: recording a
    // refused hit (a wither's armor window, a sitting dragon) would hand the
    // death roll an attacker that never damaged this mob.
    if accepted {
        record_mob_loot_attacker(mob.eid, source, direct);
    }
    accepted
}

// ---------- Wolf armor: the `EquipmentSlot.BODY` stack ----------
//
// 1.21.1 `Wolf.actuallyHurt` (javap of the pinned jar: class `cgh`, method
// `f`) short-circuits the whole `LivingEntity.actuallyHurt` chain while
// `canArmorAbsorb(source)` holds — `hasArmor()` (the body stack is in
// `#minecraft:wolf_armor`) and the damage type is outside
// `#minecraft:bypasses_wolf_armor`. The armor stack then pays
// `Mth.ceil(amount)` durability through `hurtAndBreak` and the wolf's health
// is untouched; a hit that breaks the stack empties the body slot through
// `setItemSlotAndDropWhenKilled(EquipmentSlot.BODY, EMPTY)` and plays the
// item-break sound.
//
// The body slot has no row in the shared mob `EntityEquipment`: that table
// models the six vanilla slots 0..=5 and `EquipmentSlot.BODY` is ordinal 6,
// used by wolves alone, so those stacks live here rather than growing a table
// owned elsewhere.

const MAX_WOLF_BODY_ARMOR_ENTRIES: usize = 8192;

static WOLF_BODY_ARMOR: OnceLock<Mutex<HashMap<i32, Stack>>> = OnceLock::new();

fn wolf_body_armor() -> &'static Mutex<HashMap<i32, Stack>> {
    WOLF_BODY_ARMOR.get_or_init(Mutex::default)
}

/// `ClientboundSetEquipmentPacket` for the body slot alone. `EquipmentSlot.BODY`
/// is ordinal `6` and the packet's slot byte is the raw ordinal, so this is the
/// one row no `EntityEquipment` helper writes. An empty stack is how trackers
/// learn the armor came off.
fn wolf_body_armor_packet(eid: i32, stack: &Stack) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(eid));
    // Last (only) entry, so no 0x80 continuation bit.
    p.push(6);
    p.extend_from_slice(&slot_wire(stack));
    p
}

/// The wolf's live `EquipmentSlot.BODY` stack for equipment sync: a fresh
/// tracker rebuilds a mob's `SetEquipment` through `mob_equipment_packet`,
/// whose shared six-slot table has no row for the body slot, so
/// `encode_set_equipment` merges this read and slot 6 reaches the wire.
pub(crate) fn live_wolf_body_armor(eid: i32) -> Option<Stack> {
    lk(wolf_body_armor())
        .get(&eid)
        .filter(|stack| stack.1 > 0)
        .cloned()
}

/// Durability left on a `wolf_armor` stack, `None` when the wolf wears nothing
/// or the stack is already spent — `hp_damage_after_armor` reads `Some(0)` as
/// "no armor", so a spent stack must not be reported as one.
fn wolf_armor_remaining(stack: &Stack) -> Option<u8> {
    if stack.0 == 0 || stack.1 == 0 {
        return None;
    }
    let max = comp_varint(&stack.2, COMP_MAX_DAMAGE)
        .unwrap_or(i64::from(AI_WOLF_ARMOR_MAX_DURABILITY))
        .clamp(1, i64::from(AI_WOLF_ARMOR_MAX_DURABILITY));
    let damage = comp_varint(&stack.2, COMP_DAMAGE).unwrap_or(0).max(0);
    let remaining = u8::try_from(max - damage.min(max)).unwrap_or(0);
    (remaining > 0).then_some(remaining)
}

/// Bill one absorbed hit to the wolf's body armor: `Mth.ceil(amount)` points,
/// each rolled against Unbreaking (`processDurabilityChange`'s
/// `1/(level + 1)` skip). Returns the surviving stack, empty when the hit
/// broke it.
fn wolf_armor_after_hit(stack: &Stack, amount: f32) -> Stack {
    let max = comp_varint(&stack.2, COMP_MAX_DAMAGE)
        .unwrap_or(i64::from(AI_WOLF_ARMOR_MAX_DURABILITY))
        .clamp(1, i64::from(AI_WOLF_ARMOR_MAX_DURABILITY));
    let unb = enchant_level(&stack.2, 39);
    let mut cost = 0i64;
    for _ in 0..ai_wolf_armor_durability_cost(amount) {
        if unb == 0 || world_rng::next_u64().is_multiple_of((unb + 1) as u64) {
            cost += 1;
        }
    }
    let damage = (comp_varint(&stack.2, COMP_DAMAGE).unwrap_or(0).max(0) + cost).min(max);
    let mut next = stack.clone();
    if damage >= max {
        return (0, 0, Vec::new());
    }
    comp_set_varint(&mut next.2, COMP_DAMAGE, damage);
    next
}

/// `Wolf.actuallyHurt` for one live hit on a wolf: returns the damage that
/// reaches the wolf's health — `0.0` when the body armor absorbed it — and
/// bills the armor stack. `amount` is the differential the hurt window already
/// accepted, exactly what vanilla hands `actuallyHurt`.
fn live_wolf_armor_absorb(mob: &Mob, damage_type: &str, amount: f32) -> f32 {
    if mob.etype != WOLF_ENTITY_TYPE || amount <= 0.0 {
        return amount;
    }
    let worn = wolf_body_armor()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
        .cloned();
    let Some(stack) = worn else { return amount };
    let remaining = wolf_armor_remaining(&stack);
    let absorbs = {
        let mut states = lk(live_mob_states());
        let state = states
            .entry(mob.eid)
            .or_insert_with(|| LiveMobState::new(mob.etype));
        if state.behavior.is_none() {
            state.behavior = MobBehaviorState::for_etype(mob.etype);
        }
        match &state.behavior {
            Some(MobBehaviorState::Wolf(pet)) => {
                pet.hp_damage_after_armor(damage_type, amount, remaining) == 0.0
            }
            _ => false,
        }
    };
    if !absorbs {
        return amount;
    }
    let after = wolf_armor_after_hit(&stack, amount);
    let (px, py, pz, ..) = *lk(&mob.pos);
    {
        let mut worn = wolf_body_armor().lock().unwrap_or_else(|e| e.into_inner());
        if after.1 == 0 {
            worn.remove(&mob.eid);
        } else {
            if worn.len() >= MAX_WOLF_BODY_ARMOR_ENTRIES && !worn.contains_key(&mob.eid) {
                worn.retain(|_, s| s.1 > 0);
            }
            worn.insert(mob.eid, after.clone());
        }
    }
    broadcast_seen(mob.eid, |_| (0x5b, wolf_body_armor_packet(mob.eid, &after)));
    if after.1 == 0 {
        let packet = sound_pkt_named_src("entity.item.break", SOUND_SOURCE_NEUTRAL, px, py, pz);
        broadcast_seen(mob.eid, |_| (0x68, packet.clone()));
    }
    0.0
}

/// A typed Vanilla 1.21.1 damage source. `damage_type` is the bare
/// `minecraft:damage_type` registry id; `cause`/`direct` are entity ids the
/// Damage Event packet reports (`id + 1` on the wire, `0` when absent).
#[derive(Clone, Copy)]
pub(crate) struct DamageSource<'a> {
    pub damage_type: &'a str,
    pub cause: Option<i32>,
    pub direct: Option<i32>,
}

impl<'a> DamageSource<'a> {
    pub(crate) const fn new(damage_type: &'a str) -> Self {
        Self {
            damage_type,
            cause: None,
            direct: None,
        }
    }
    pub(crate) const fn with_cause(mut self, cause: i32) -> Self {
        self.cause = Some(cause);
        self
    }
    pub(crate) const fn with_direct(mut self, direct: i32) -> Self {
        self.direct = Some(direct);
        self
    }
}

fn damage_source_flags(source: &DamageSource<'_>) -> DamageTypeFlags {
    damage_type_flags(source.damage_type)
}

/// `LivingEntity.checkTotemDeathProtection`'s source gate: `out_of_world` is
/// the void arm, `generic_kill` (and the `/kill` pending flag) the kill arm,
/// everything else ordinary.
fn damage_source_totem_kind(c: &Client, source: &DamageSource<'_>) -> TotemDamageKind {
    if source.damage_type == "generic_kill" || c.generic_kill_pending.load(Ordering::SeqCst) {
        return TotemDamageKind::Kill;
    }
    if source.damage_type == "out_of_world" {
        return TotemDamageKind::Void;
    }
    TotemDamageKind::Ordinary
}

/// `LivingEntity.hurt`'s cooldown window: only `#minecraft:bypasses_cooldown`
/// skips the 20→10 tick differential; void / `generic_kill` do not.
fn damage_after_invulnerability_typed(
    c: &Client,
    amount: f32,
    bypasses_cooldown: bool,
) -> Option<(f32, bool)> {
    if bypasses_cooldown {
        *lk(&c.last_hurt) = amount;
        *lk(&c.invulnerable) = server_ticks(20) as i32;
        return Some((amount, true));
    }
    damage_after_invulnerability(c, amount)
}
fn damage_type_bypasses_cooldown(damage_type: &str) -> bool {
    let ty = dt_legacy_id(damage_type.trim_start_matches("minecraft:"));
    vanilla_datapack_loaded()
        && datapack_tag_contains("damage_type", "minecraft:bypasses_cooldown", &dp_norm_id(ty))
}

/// `LivingEntity.actuallyHurt` for a typed source, the single mitigation chain
/// every hurt path shares: `getDamageAfterArmorAbsorb` (skipped for
/// `bypasses_armor`), then `getDamageAfterMagicAbsorb`, which is Resistance
/// followed by the protection-family EPF. The three magic-absorb tags each skip
/// their own stage: `bypasses_effects` (`starve`) returns before Resistance and
/// before EPF, `bypasses_resistance` (`out_of_world`, `generic_kill`) skips
/// Resistance alone, and `bypasses_enchantments` (`sonic_boom`) skips EPF alone.
/// EPF follows the source's fire/explosion/projectile/fall tags. The armor stage
/// is the unmodified `armor/25` fraction: Breach rides on the attacker's held
/// item, so the mace paths that own one add their level through
/// `dmg_after_breach` rather than through this source-shaped chain.
fn damage_source_mitigated(c: &Client, raw: f32, source: &DamageSource<'_>) -> f32 {
    let flags = damage_source_flags(source);
    let armor_effectiveness = if flags.bypasses_armor {
        0.0
    } else {
        1.0 - armor_dmg_factor(c, raw)
    };
    living_mitigate_damage(
        raw,
        armor_effectiveness,
        resistance_damage_factor(c),
        damage_type_epf(c, &flags),
        &flags,
    )
}

fn resistance_damage_factor(c: &Client) -> f64 {
    effs_resistance_damage_factor(&lk(&c.effs))
}

fn explosion_knockback_resist_of(c: &Client) -> f64 {
    refresh_equip_attrs(c);
    attr_of(&format!("p:{}", c.name), "generic.explosion_knockback_resistance").clamp(0.0, 1.0)
}

/// Protocol 767 Damage Event (`0x1a`) body for one victim. The type id comes
/// from the shared `minecraft:damage_type` wire table; absent cause/direct
/// entities encode as `0`, and entity sources carry no source position.
fn damage_event_packet(victim_eid: i32, source: &DamageSource<'_>) -> Option<Vec<u8>> {
    let type_id = damage_type_wire_id(source.damage_type)?;
    let mut packet = Vec::new();
    write_varint(&mut packet, i64::from(victim_eid));
    write_varint(&mut packet, i64::from(type_id));
    write_varint(
        &mut packet,
        source
            .cause
            .filter(|id| *id >= 0)
            .map_or(0, |id| i64::from(id) + 1),
    );
    write_varint(
        &mut packet,
        source
            .direct
            .filter(|id| *id >= 0)
            .map_or(0, |id| i64::from(id) + 1),
    );
    packet.push(0); // No explicit source position for these entity/environment sources.
    Some(packet)
}

/// Send the Damage Event to the victim and every same-dimension client already
/// tracking the victim entity (vanilla's `broadcast` to entity trackers).
fn broadcast_damage_event(victim: &Client, source: &DamageSource<'_>) {
    let dim = *lk(&victim.dim);
    let victim_eid = victim.eid;
    for viewer in client_snapshot() {
        if *lk(&viewer.dim) != dim {
            continue;
        }
        if viewer.eid != victim_eid && !lk(&viewer.seen).contains(&victim_eid) {
            continue;
        }
        if let Some(body) = damage_event_packet(victim_eid, source) {
            if let Ok(mut sock) = viewer.sock.lock() {
                let _ = send_packet(&mut sock, 0x1a, body);
            }
        }
    }
}

#[cfg(all(test, feature = "mod-suite"))]
fn live_mob_damage_player(
    player: &Arc<Client>,
    origin: [f64; 3],
    damage: f32,
    _protection_kind: Option<u8>,
    knockback_y: Option<f64>,
) -> bool {
    live_mob_damage_player_typed(
        player,
        origin,
        damage,
        &DamageSource::new("generic"),
        knockback_y,
    )
}

/// Vanilla `SonicBoom` behavior tick: once the 10.0 `sonic_boom` hit lands,
/// the target is pushed along the normalized warden-head → target-eye
/// direction — horizontal components `2.5`, vertical `0.5`, each scaled by
/// `(1 - generic.knockback_resistance)`. `origin` is the warden's feet
/// position; `cause` resolves its eye height for the head anchor.
fn sonic_boom_velocity(
    player: &Arc<Client>,
    origin: [f64; 3],
    cause: Option<i32>,
    kb_res: f64,
) -> Option<Vec<u8>> {
    let head_y = cause
        .and_then(|eid| {
            lk(mobs())
                .iter()
                .find(|mob| mob.eid == eid)
                .map(|mob| f64::from(entity_eye_height_1211(mob.etype)))
        })
        .unwrap_or(0.0);
    let source = [origin[0], origin[1] + head_y, origin[2]];
    let (px, py, pz, ..) = *lk(&player.pos);
    let dim = *lk(&player.dim);
    let target = [px, client_eye_y(player, dim, px, py, pz), pz];
    let dir = [
        target[0] - source[0],
        target[1] - source[1],
        target[2] - source[2],
    ];
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if len <= 1e-9 {
        return Some(velocity_pkt(player.eid, 0, 0, 0));
    }
    let kr = (1.0 - kb_res).clamp(0.0, 1.0);
    let (dx, dy, dz) = (dir[0] / len, dir[1] / len, dir[2] / len);
    Some(velocity_pkt(
        player.eid,
        (dx * 2.5 * kr * 8000.0) as i16,
        (dy * 0.5 * kr * 8000.0) as i16,
        (dz * 2.5 * kr * 8000.0) as i16,
    ))
}

fn live_mob_damage_player_typed(
    player: &Arc<Client>,
    origin: [f64; 3],
    damage: f32,
    source: &DamageSource<'_>,
    knockback_y: Option<f64>,
) -> bool {
    let flags = damage_source_flags(source);
    if !(flags.bypasses_invulnerability || matches!(*lk(&player.gm), 0 | 2))
        || *lk(&player.hp) <= 0.0
    {
        return false;
    }
    // Mod-suite `EntityDamagePre` (the `Entity.hurt` HEAD equivalent): lifted
    // Mixin bindings observe the hit and verified `onDamage` handlers may
    // rewrite the amount or cancel it outright before the shield gate.
    // `None` = cancelled; zero-mod builds pay one relaxed atomic load.
    let Some(damage) = live_mod_entity_damage_pre(damage) else {
        return false;
    };
    // The dimension the hit happened in is the victim's own, read before the
    // dispatch so the fleet never sees a lock held across guest code.
    let victim_dim = *lk(&player.dim);
    let Some(damage) =
        live_mod_dispatch_living_damage_pre(victim_dim, player.eid, source.damage_type, damage)
    else {
        return false;
    };
    if !flags.bypasses_shield {
        // Vanilla `isDamageSourceBlocked`: `isBlocking()` (five active ticks),
        // the 180° attacker arc and the disable cooldown gate the block.
        let eval = evaluate_shield_block(&shield_hit_ctx(player, origin, damage));
        if eval.blocked && client_is_blocking(player) {
            damage_shield_attempts(player, eval.durability_attempts);
            let (px, py, pz, ..) = *lk(&player.pos);
            let pdim = *lk(&player.dim);
            play_world_sound(
                pdim,
                "item.shield.block",
                SOUND_SOURCE_PLAYERS,
                px,
                py,
                pz,
                1.0,
                0.9,
            );
            return false;
        }
    }
    if damage <= 0.0 {
        return false;
    }
    let Some((accepted, _)) = damage_after_invulnerability_typed(
        player,
        damage,
        damage_type_bypasses_cooldown(source.damage_type),
    ) else {
        return false;
    };
    let armor_basis = (!flags.bypasses_armor).then_some(damage);
    player_hurt_apply(player, accepted, source, armor_basis);
    // Vanilla LivingEntity.knockback scales the horizontal push by
    // (1 - knockback_resistance); the vertical component is unaffected.
    // The warden sonic boom is the exception: `SonicBoom` behavior applies
    // its own `push` — horizontal `2.5`, vertical `0.5`, both scaled by
    // (1 - generic.knockback_resistance) along the normalized
    // warden-head → target-eye direction — and no LivingEntity knockback.
    let kb_res = knockback_resist_of(player);
    let velocity = if source.damage_type == "sonic_boom" {
        sonic_boom_velocity(player, origin, source.cause, kb_res)
    } else {
        knockback_y.map(|up| {
            let (x, _, z, ..) = *lk(&player.pos);
            let [dx, _, dz] = mob_behavior_unit([x - origin[0], 0.0, z - origin[2]]);
            velocity_pkt(
                player.eid,
                (dx * 3200.0 * (1.0 - kb_res)) as i16,
                (up * 8000.0) as i16,
                (dz * 3200.0 * (1.0 - kb_res)) as i16,
            )
        })
    };
    if let Some(packet) = &velocity {
        if let Ok(mut sock) = player.sock.lock() {
            let _ = send_packet(&mut sock, 0x5a, packet.clone());
        }
        broadcast_seen_ex(player.eid, player.eid, |_| (0x5a, packet.clone()));
    }
    true
}

fn live_mob_melee(mob: &Mob, player: &Arc<Client>, pos: [f64; 3], amount: f32, up: f64) {
    let scaled_damage = if etype_is(mob.etype, "warden") {
        let diff = DIFFICULTY.load(Ordering::Relaxed);
        if diff == 0 {
            0.0
        } else {
            warden_melee_damage(diff)
        }
    } else {
        diff_mob_dmg(amount)
    };
    // Vanilla `blockUsingShield`: a blocking hit from a mob whose main hand
    // holds an axe (`LivingEntity.canDisableShield`) — or from a warden, which
    // overrides it to `true` — arms the 100-tick shield disable even though the
    // blocked hit itself still costs durability.
    if mob_can_disable_shield(mob) {
        let mut ctx = shield_hit_ctx(player, pos, scaled_damage);
        ctx.attacker_can_disable = true;
        let eval = evaluate_shield_block(&ctx);
        if eval.blocked && client_is_blocking(player) {
            damage_shield_attempts(player, eval.durability_attempts);
            let (px, py, pz, ..) = *lk(&player.pos);
            let pdim = *lk(&player.dim);
            play_world_sound(
                pdim,
                "item.shield.block",
                SOUND_SOURCE_PLAYERS,
                px,
                py,
                pz,
                1.0,
                0.9,
            );
            if eval.disable_ticks.is_some() {
                apply_shield_disable(player);
            }
            return;
        }
    }
    let attack_type = match entity_spec_by_id(mob.etype).map(|spec| spec.name) {
        Some("minecraft:bee") => "sting",
        Some("minecraft:llama" | "minecraft:trader_llama") => "spit",
        Some("minecraft:goat") => "mob_attack_no_aggro",
        _ => "mob_attack",
    };
    if !live_mob_damage_player_typed(
        player,
        pos,
        scaled_damage,
        &DamageSource::new(attack_type).with_cause(mob.eid),
        Some(up),
    ) {
        return;
    }
    // `WitherSkeleton.doHurtTarget` (`cku.D`): inflicts Wither I for 200 game
    // ticks (10 s) whenever melee damage connects.
    if etype_is(mob.etype, "wither_skeleton") {
        if let Some(wither_id) = effects::effect_internal_id_by_name("wither") {
            live_mob_player_effect(player, wither_id, 200);
        }
    }
    let thorns = {
        let inv = lk(&player.inv);
        (5i16..=8)
            .filter_map(|slot| inv.get(&slot))
            .map(|stack| enchant_level(&stack.2, 38))
            .sum::<i64>()
    };
    if thorns > 0 && world_rng::next_u64() % 100 < (thorns * 15) as u64 {
        let _ = apply_mob_damage(
            mob,
            (1 + world_rng::next_u64() % 4) as f32,
            &DamageSource::new("thorns")
                .with_cause(player.eid)
                .with_direct(player.eid),
            None,
            MobDeathMode::Kill(MobLootCredit::MemoryOnly),
        );
    }
    if *lk(&player.hp) <= 0.0
        && GR_SHOW_DEATH_MESSAGES.load(Ordering::Relaxed) != 0
    {
        // Vanilla `DamageSources.mobAttack`: the attacker's display name is a
        // custom name when one is set, and a custom-named held item picks the
        // `... using <item>` line.
        let name = lk(mob_custom_names())
            .get(&mob.eid)
            .cloned()
            .unwrap_or_else(|| {
                entity_spec_by_id(mob.etype).map_or("mob".to_owned(), |spec| {
                    spec.name
                        .strip_prefix("minecraft:")
                        .unwrap_or(spec.name)
                        .to_owned()
                })
            });
        let weapon = lk(mob_equipment())
            .get(&mob.eid)
            .and_then(|eq| renamed_custom_name(&eq.get(EquipmentSlot::MainHand).2));
        let line = system_chat(&format_vanilla_death_message(
            &player.name,
            "mob_attack",
            Some(&name),
            weapon.as_deref(),
        ));
        broadcast(-1, |_| (0x6c, line.clone()));
    }
}

fn live_mob_explosion(dim: DimId, pos: [f64; 3], power: f32, _players: &[LiveMobPlayer<'_>]) {
    explode_level(&ExplosionSpec::new(
        dim,
        pos,
        power,
        ExplosionInteraction::Mob,
        DamageSource::new("explosion"),
    ));
}

/// A mob's own projectile detonating: `Level.explode(projectile, x, y, z, power,
/// fire, Interaction.MOB)`. `cause` is the shooter (or the source entity vanilla
/// passes), `direct` the projectile, so the damage packet and the mob kill
/// credit name the same entities vanilla does.
fn explode_mob_projectile(
    dim: DimId,
    pos: [f64; 3],
    power: f32,
    fire: bool,
    cause: Option<i32>,
    direct: Option<i32>,
) {
    let mut source = DamageSource::new("explosion");
    if let Some(cause) = cause {
        source = source.with_cause(cause);
    }
    if let Some(direct) = direct {
        source = source.with_direct(direct);
    }
    explode_level(
        &ExplosionSpec::new(dim, pos, power, ExplosionInteraction::Mob, source).with_fire(fire),
    );
}

fn live_witch_effect_id(potion: WitchPotion) -> i32 {
    match potion {
        WitchPotion::WaterBreathing => 12,
        WitchPotion::FireResistance => 11,
        WitchPotion::Healing => 5,
        WitchPotion::Swiftness => 0,
        WitchPotion::Slowness => 1,
        WitchPotion::Poison => 18,
        WitchPotion::Weakness => 17,
        WitchPotion::Harming => 6,
    }
}

fn live_mob_player_effect(client: &Client, id: i32, ticks: u16) {
    if !matches!(*lk(&client.gm), 0 | 2) || *lk(&client.hp) <= 0.0 {
        return;
    }
    let ticks = server_ticks(u64::from(ticks)) as i32;
    let mut effects = lk(&client.effs);
    if effects
        .iter()
        .any(|effect| effect.id == id && effect.left >= ticks)
    {
        return;
    }
    effects.retain(|effect| effect.id != id);
    effects.push(Eff {
        id,
        amp: 0,
        left: ticks,
    });
    drop(effects);
    let packet = entity_effect_pkt(client.eid, id, 0, ticks);
    if let Ok(mut sock) = client.sock.lock() {
        let _ = send_packet(&mut sock, 0x76, packet.clone());
    }
    broadcast_seen_ex(client.eid, client.eid, |_| (0x76, packet.clone()));
}

fn live_mob_death(mob: &Arc<Mob>, state: Option<LiveMobState>, pos: [f64; 3]) {
    let state = state.unwrap_or_else(|| LiveMobState::new(mob.etype));
    lk(sitting_cats()).remove(&mob.eid);
    // `Raider.die` → `Raid.removeFromRaid(_, false)`: the raid step counts a
    // real death as a defeat, so the kill lanes file the notice here — the
    // mob is already out of `mobs()` by the time the step scans.
    live_raid_note_death(mob.eid, mob.dim, pos);
    // `LivingEntity.die`'s `getDeathSound` — every kill path funnels here
    // before `broadcast_seen_destroy`, so the `sound_entity` packet still
    // reaches the mob's trackers. The death position arrives as a parameter
    // because several kill paths still hold the mob's `pos` guard here — the
    // emit cannot re-lock it on the same thread.
    mob_death_sound_pos(mob, pos[0], pos[1], pos[2]);
    let eff_pairs: Vec<(i32, i32)> = lk(mob_effects())
        .get(&mob.eid)
        .map(|rows| rows.iter().map(|e| (e.id + 1, e.amp)).collect())
        .unwrap_or_default();
    if !eff_pairs.is_empty() {
        let summary = effects::summarize_active_effects(&eff_pairs);
        effects::apply_effect_death_at(mob.eid, mob.dim, pos, &summary);
    }
    if let Some(behavior) = state.behavior {
        apply_live_mob_effects(mob, mob.dim, pos, behavior.on_death(), &[]);
    }
}

fn default_mob_hp(id: &str) -> f32 {
    let short = id.strip_prefix("minecraft:").unwrap_or(id);
    if matches!(short, "magma_cube" | "slime") {
        return 16.0;
    }
    if short == "wither" {
        return WitherBehavior::MAX_HP / 3.0;
    }
    if matches!(
        short,
        "elder_guardian" | "witch" | "cat" | "cow" | "pig" | "shulker"
            | "evoker" | "vindicator" | "pillager" | "piglin" | "spider"
            | "piglin_brute" | "hoglin" | "iron_golem" | "cave_spider"
            | "silverfish" | "sheep" | "camel" | "ender_dragon" | "warden" | "wolf"
            | "ghast" | "enderman"
    ) {
        return entity_spec_by_name(id)
            .map(|spec| spec.max_health)
            .unwrap_or(20.0);
    }
    20.0
}

fn name_to_effect(n: &str) -> Option<i32> {
    effects::effect_internal_id_by_name(n)
}
// The live Hunger effect is consumed by FoodData. The legacy effect tick's
// direct food decrement is keyed to 16, which remains the protocol registry ID.
const HUNGER_EFFECT: i32 = -16;
fn effect_wire_id(id: i32) -> i64 {
    i64::from(if id == HUNGER_EFFECT { 16 } else { id })
}
fn entity_effect_pkt(eid: i32, id: i32, amp: i32, ticks: i32) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    write_varint(&mut p, effect_wire_id(id));
    write_varint(&mut p, amp as i64);
    write_varint(&mut p, ticks as i64);
    p.push(0x06); // particles+icon
    p
}
fn remove_effect_pkt(eid: i32, id: i32) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    write_varint(&mut p, effect_wire_id(id));
    p
}

fn hurt_anim(eid: i32) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&0f32.to_be_bytes());
    p
}
fn health_pkt(hp: f32, food: i32, sat: f32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&hp.to_be_bytes());
    write_varint(&mut p, food as i64);
    p.extend_from_slice(&sat.to_be_bytes());
    p
}

// Runtime state attached to the connection, alongside the legacy health and XP fields.
struct PlayerMechanismSession {
    xp_bar: (i32, f32),
    food_timer: i32,
    menus: Arc<LiveMenuConnection>,
}

fn player_mechanism_sessions() -> &'static LockedMap<i32, PlayerMechanismSession> {
    static SESSIONS: Registry<i32, PlayerMechanismSession> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `LivingEntity.onClimbable` (`btn.p_`, offsets 0–69) for a player: not a
/// spectator, the feet block in `#minecraft:climbable`, or the trapdoor arm —
/// an open trapdoor at the feet with `Blocks.LADDER` (`dga.cO`) directly
/// below whose `facing` equals the trapdoor's.
fn player_on_climbable_dim(c: &Client, x: f64, y: f64, z: f64) -> bool {
    if *lk(&c.gm) == 3 {
        return false;
    }
    let dim = *lk(&c.dim);
    let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    let st = block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
    if reg.in_tag(st, "minecraft:climbable") {
        return true;
    }
    if !reg.name_of(st).ends_with("_trapdoor")
        || reg.get_prop(st, "open").as_deref() != Some("true")
    {
        return false;
    }
    let facing = reg.get_prop(st, "facing");
    let below = block_at_loaded_dim(dim, bx, by - 1, bz).unwrap_or(0);
    reg.name_of(below) == "minecraft:ladder"
        && facing.is_some()
        && reg.get_prop(below, "facing") == facing
}

/// `Entity.bn` -> `bo`: the dry→wet edge plays `getSplashSound` below speed
/// 0.25 and `getHighSpeedSplashSound` at or above it — players override both
/// getters to `entity.player.splash` / `entity.player.splash.high_speed`.
/// Vanilla runs the water state for every living entity and game mode, so
/// this rides the per-player map tick rather than the survival-gated
/// exhaustion hook. Volume is
/// `min(sqrt(dx²·0.2 + dy² + dz²·0.2) · (riding ? 0.9 : 0.2), 1)` over the
/// stored per-tick position delta — the server's `getDeltaMovement`
/// equivalent — at pitch `1 + (rand − rand) · 0.4`, PLAYERS source like every
/// `Entity.playSound`. Spectators force the touch flag false like vanilla's
/// vehicle gate; a dead player keeps tracking state but stays silent.
fn player_water_splash_tick(c: &Client) {
    let (x, y, z, ..) = *lk(&c.pos);
    let dim = *lk(&c.dim);
    let wet = *lk(&c.gm) != 3
        && aabb_in_water_dim(
            dim,
            player_bounding_box(x, y, z, *lk(&c.sneaking), *lk(&c.fall_fly)),
        );
    let alive = *lk(&c.hp) > 0.0;
    let (entered, dx, dy, dz) = {
        let mut touches = water_touch_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match touches.get(&c.eid) {
            Some(&(was_wet, lx, ly, lz)) => {
                let delta = (x - lx, y - ly, z - lz);
                touches.insert(c.eid, (wet, x, y, z));
                (!was_wet && wet, delta.0, delta.1, delta.2)
            }
            None => {
                touches.insert(c.eid, (wet, x, y, z));
                (false, 0.0, 0.0, 0.0)
            }
        }
    };
    if !(entered && alive) {
        return;
    }
    let speed = (dx * dx * 0.2 + dy * dy + dz * dz * 0.2).sqrt() as f32;
    let mounted = if vehicle_of(c.eid).is_some() {
        0.9
    } else {
        0.2
    };
    let volume = (speed * mounted).min(1.0);
    let pitch = 1.0 + (world_rng::next_f64() - world_rng::next_f64()) as f32 * 0.4;
    play_world_sound(
        dim,
        if volume < 0.25 {
            "entity.player.splash"
        } else {
            "entity.player.splash.high_speed"
        },
        SOUND_SOURCE_PLAYERS,
        x,
        y,
        z,
        volume,
        pitch,
    );
}

/// `ServerPlayer.checkMovementStatistics` (`aqv.b(DDD)`, offsets 0–452) for
/// one client per tick. Vanilla returns early for passengers and for
/// `didNotMove` (every delta exactly `0.0`), then picks exactly one arm:
/// `isSwimming` / `isEyeInFluid(WATER)` / `isInWater` charge
/// `0.01 * round(dist * 100) * 0.01` (3-D for the first two, horizontal for
/// water-walking), the on-ground arm charges `0.1 * cm * 0.01` only while
/// sprinting — crouching and walking literally multiply by `0.0` — and
/// climbing, fall-flying and ordinary flight charge nothing at all. Stats
/// (`awardStat`) have no counterpart here; only the exhaustion arm matters.
fn player_movement_exhaustion(c: &Client, (x, y, z): (f64, f64, f64)) -> f32 {
    // Once per client per tick, before the health lock is taken downstream:
    // keep the equipment attribute view attr_of reports current.
    refresh_equip_attrs(c);
    // Publish the enchantment-derived attribute rows the refresh just rebuilt,
    // once per change (vanilla syncs a dirty `AttributeInstance`). Runs here
    // because this hook is the one place that refreshes outside every lock the
    // melee path holds around the same call.
    sync_equip_attribute_rows(c);
    sync_main_hand_attack_ticker(c);
    let (lx, ly, lz) = std::mem::replace(&mut *lk(&c.lastp), (x, y, z));
    let (dx, dy, dz) = (x - lx, y - ly, z - lz);
    // Vanilla per-tick enchant consumers that ride the movement hook:
    // Frost Walker's `onEntityMoved` freeze around grounded feet and the
    // fishing rod's Lure / Luck of the Sea on the owner's live bobber.
    frost_walker_freeze(c);
    apply_fishing_enchants(c);
    let hunger = lk(&c.effs)
        .iter()
        .find(|effect| effect.id == HUNGER_EFFECT)
        .map_or(0.0, |effect| 0.005 * (effect.amp as f32 + 1.0));
    let mut movement = 0.0f32;
    if (dx != 0.0 || dy != 0.0 || dz != 0.0) && vehicle_of(c.eid).is_none() {
        let dim = *lk(&c.dim);
        let sneaking = *lk(&c.sneaking);
        let fall_fly = *lk(&c.fall_fly);
        let aabb = player_bounding_box(x, y, z, sneaking, fall_fly);
        // `Player.updateSwimming`: the swim flag is `isSprinting && isInWater`.
        let swimming =
            *lk(&c.sprinting) && aabb_in_water_dim(dim, aabb);
        let cm3 = ((dx * dx + dy * dy + dz * dz).sqrt() * 100.0).round() as i32;
        let cm2 = ((dx * dx + dz * dz).sqrt() * 100.0).round() as i32;
        if swimming || eye_in_fluid_with(
            x,
            y,
            z,
            player_eye_height_for_state(sneaking, fall_fly, client_abilities_flying_bit(c.eid)),
            EntityFluidKind::Water,
            &|bx, by, bz| block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0),
        ) {
            // isSwimming and isEyeInFluid(WATER) share the 3-D distance arm.
            if cm3 > 0 {
                movement = 0.01 * cm3 as f32 * 0.01;
            }
        } else if aabb_in_water_dim(dim, aabb) {
            if cm2 > 0 {
                movement = 0.01 * cm2 as f32 * 0.01;
            }
        } else if !player_on_climbable_dim(c, x, y, z) {
            let on_ground = lk(&c.pos).5;
            if on_ground && cm2 > 0 && *lk(&c.sprinting) {
                movement = 0.1 * cm2 as f32 * 0.01;
            }
        }
    }
    movement + hunger * GAME_TICKS_PER_TICK as f32
}

fn tick_player_food(c: &Client, hp: &mut f32, max_hp: f32, exhaustion: f32, t: u64) -> bool {
    let difficulty = match DIFFICULTY.load(Ordering::Relaxed) {
        0 => HungerDifficulty::Peaceful,
        1 => HungerDifficulty::Easy,
        3 => HungerDifficulty::Hard,
        _ => HungerDifficulty::Normal,
    };
    let natural_regeneration = GR_NATURAL_REGEN.load(Ordering::Relaxed) != 0;
    let mut sessions = lk(player_mechanism_sessions());
    let Some(session) = sessions.get_mut(&c.eid) else {
        return false;
    };
    let (mut food, mut sat, mut acc) = (
        lk(&c.food),
        lk(&c.sat),
        lk(&c.walk_acc),
    );
    let before = (*hp, *food, *sat);
    let mut data = FoodData {
        food_level: *food,
        last_food_level: *food,
        saturation: *sat,
        exhaustion: *acc as f32,
        tick_timer: session.food_timer,
    };
    data.add_exhaustion(exhaustion);
    // Peaceful recovery is separate from FoodData's exhaustion and food-based healing.
    if difficulty == HungerDifficulty::Peaceful && natural_regeneration {
        if t.is_multiple_of(server_ticks(20)) {
            *hp = (*hp + 1.0).min(max_hp);
            data.saturation = (data.saturation + 1.0).min(20.0);
        }
        if t.is_multiple_of(server_ticks(10)) {
            data.food_level = (data.food_level + 1).min(20);
        }
    }
    for _ in 0..GAME_TICKS_PER_TICK {
        match data.tick(*hp, max_hp, difficulty, natural_regeneration) {
            FoodTick::Heal(amount) => *hp = (*hp + amount).min(max_hp),
            FoodTick::Starve => {
                // `FoodData.starve` → `player.hurt(damageSources().starve(),
                // 1.0)`: the same typed pipeline under the caller-held hp
                // lock. `starve` is not `bypasses_invulnerability`, so the
                // hurt window still applies.
                let source = DamageSource::new("starve");
                if let Some((accepted, _)) = damage_after_invulnerability_typed(
                    c,
                    1.0,
                    damage_type_bypasses_cooldown(source.damage_type),
                ) {
                    player_hurt_apply_locked(c, hp, accepted, &source, Some(1.0), &mut data);
                }
            }
            FoodTick::None => {}
        }
    }
    *food = data.food_level;
    *sat = data.saturation;
    *acc = f64::from(data.exhaustion);
    session.food_timer = data.tick_timer;
    before != (*hp, *food, *sat)
}

fn reset_player_food(c: &Client) {
    let effects = std::mem::take(&mut *lk(&c.effs));
    for effect in effects {
        let packet = remove_effect_pkt(c.eid, effect.id);
        if let Ok(mut sock) = c.sock.lock() {
            let _ = send_packet(&mut sock, 0x43, packet.clone());
        }
        broadcast_seen(c.eid, |_| (0x43, packet.clone()));
    }
    *lk(&c.absorb) = 0.0;
    *lk(&c.air) = server_ticks(AIR_SUPPLY_GT) as i32;
    *lk(&c.invulnerable) = 0;
    *lk(&c.last_hurt) = 0.0;
    c.generic_kill_pending.store(false, Ordering::SeqCst);
    *lk(&c.blocking) = false;
    *lk(&c.sprinting) = false;
    *lk(&c.sneaking) = false;
    *lk(&c.fall_fly) = false;
    let mut sessions = lk(player_mechanism_sessions());
    if let Some(session) = sessions.get_mut(&c.eid) {
        session.food_timer = 0;
    }
    lk(attack_tickers()).remove(&c.eid);
    lk(equip_attrs()).remove(&c.name);
    lk(synced_equip_attrs()).remove(&c.eid);
    set_effect_max_health_bonus(&c.name, 0.0);
    let data = FoodData::default();
    *lk(&c.food) = data.food_level;
    *lk(&c.sat) = data.saturation;
    *lk(&c.walk_acc) = 0.0;
}

fn add_player_xp_points(xp: &mut PlayerXpState, points: i32) -> Result<(), ExperienceSetError> {
    // The adapter uses the Java i32 threshold when adding points. A level set by
    // a command can exceed the range in which both it and the next level fit.
    if xp_needed_for_next_level(xp.level) > i64::from(i32::MAX) - 9 {
        return Err(ExperienceSetError::PointsOutOfRange);
    }
    xp.give_experience_points(points);
    Ok(())
}

fn dropped_experience_points(level: i32, _progress: f32) -> i64 {
    // Vanilla `Player#getBaseExperienceReward`: seven points per level, capped
    // at 100. Progress inside the level never contributes.
    (i64::from(level.max(0)) * 7).min(100)
}

/// Reconstruct the level/progress pair from the cumulative XP table for the
/// rare no-session fallback. Fifteen levels already exceed the 100-point death
/// drop cap, so the scan need not follow command-inflated levels further.
fn xp_level_progress_from_total(total: i64) -> (i32, f32) {
    if total >= xp_points_for_level(15) {
        return (15, 0.0);
    }
    let mut level = 0i32;
    while level < 15 && total >= xp_points_for_level(level + 1) {
        level += 1;
    }
    let into_level = total - xp_points_for_level(level);
    let needed = xp_needed_for_next_level(level).max(1);
    (level, (into_level as f32 / needed as f32).clamp(0.0, 1.0))
}

fn take_dropped_experience(c: &Client) -> i64 {
    let mut total = lk(&c.xp);
    let previous_total = std::mem::take(&mut *total);
    let mut sessions = lk(player_mechanism_sessions());
    let Some(session) = sessions.get_mut(&c.eid) else {
        let (level, progress) = xp_level_progress_from_total(previous_total);
        return dropped_experience_points(level, progress);
    };
    let (level, progress) = std::mem::take(&mut session.xp_bar);
    dropped_experience_points(level, progress)
}

fn send_player_xp(
    c: &Client,
    update: impl FnOnce(&mut PlayerXpState) -> Result<(), ExperienceSetError>,
) -> Result<(), ExperienceSetError> {
    // Serialize changes and their packets for this player, including concurrent orb pickups.
    let mut total = lk(&c.xp);
    let mut sessions = lk(player_mechanism_sessions());
    let Some(session) = sessions.get_mut(&c.eid) else {
        return Ok(());
    };
    let mut xp = PlayerXpState {
        level: session.xp_bar.0,
        progress: session.xp_bar.1,
        total_experience: *total as i32,
    };
    update(&mut xp)?;
    session.xp_bar = (xp.level, xp.progress);
    *total = i64::from(xp.total_experience);
    drop(sessions);
    let mut p = xp.progress.to_be_bytes().to_vec();
    write_varint(&mut p, i64::from(xp.level));
    write_varint(&mut p, *total);
    if let Ok(mut w) = c.sock.lock() {
        let _ = send_packet(&mut w, 0x5c, p);
    }
    Ok(())
}

fn health_pkt_c(hp: f32, c: &Client) -> Vec<u8> {
    health_pkt(hp, *lk(&c.food), *lk(&c.sat))
}
// Vanilla food side-effects: `FoodProperties.effects()` of the item's `minecraft:food`
// component. `assets/item_facts_1211.json` carries each entry as an effect registry name,
// a duration, an amplifier and the chance the eat path rolls, so no item is named here.
//
// The eat path stores `Eff.id` in the internal (registry - 1, Hunger as `HUNGER_EFFECT`)
// form the effect machinery speaks, so the artifact's registry name resolves through the
// loaded mob-effect registry rather than a numeric literal.
//
// One row: `(chance %, internal effect id, amplifier, server ticks)`.
type FoodEffectRow = (u64, i32, i32, i32);

/// The artifact's `minecraft:food` effects for one item id, converted once and kept: the
/// artifact is immutable for the process, while the chance is rolled per eat.
fn food_effects(item: i64) -> &'static [FoodEffectRow] {
    static ROWS: OnceLock<Mutex<HashMap<i64, &'static [FoodEffectRow]>>> = OnceLock::new();
    /// Distinct item ids whose converted rows are kept. Every entry is a leaked
    /// `'static` slice, so the map holds the whole artifact's effect rows once
    /// and clearing at the ceiling only re-leaks a row the next eat asks for.
    const MAX_FOOD_EFFECT_ROWS: usize = 4096;
    let mut rows = ROWS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = rows.get(&item) {
        return cached;
    }
    let built: &'static [FoodEffectRow] = Box::leak(item_food_effect_rows(item).into_boxed_slice());
    if rows.len() >= MAX_FOOD_EFFECT_ROWS {
        rows.clear();
    }
    rows.insert(item, built);
    built
}

/// The one conversion behind [`food_effects`]: `FoodProperties.effects()` in list order,
/// which is the order the eat path applies them in.
fn item_food_effect_rows(item: i64) -> Vec<FoodEffectRow> {
    let Some(name) = item_to_name(item) else {
        return Vec::new();
    };
    let Some(facts) = item_food_effects(name) else {
        // A food whose component carries no effects (the vanilla answer) and a missing
        // artifact both answer `None`; only the second is a defect worth a line.
        if !item_facts_are_loaded() {
            note_item_facts_fallback("food effect");
        }
        return Vec::new();
    };
    let mut out = Vec::with_capacity(facts.len());
    for fact in facts {
        // `StatusEffectInstance`'s display flags are in the artifact but not in the row
        // the eat path stores (`Eff { id, amp, left }`), so a non-default value is
        // reported instead of being applied as if it were vanilla's `false/true/true`.
        if fact.ambient || !fact.show_particles || !fact.show_icon {
            note_untraveled_food_effect_flags(&fact.effect_id);
        }
        let Some(internal) = crate::effects::effect_registry_id(&fact.effect_id)
            .and_then(crate::effects::effect_internal_id)
        else {
            static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
            /// Distinct unregistered effect ids the food path reports.
            const MAX_FOOD_EFFECT_ID_NOTICES: usize = MAX_NOTICE_KEYS;
            if note_once(&SEEN, &fact.effect_id, MAX_FOOD_EFFECT_ID_NOTICES) {
                eprintln!(
                    "megu-server: item facts: food effect `{}` is not in the loaded \
                     mob-effect registry, so it cannot be applied",
                    fact.effect_id
                );
            }
            continue;
        };
        out.push((
            (fact.probability * 100.0).round().clamp(0.0, 100.0) as u64,
            internal,
            fact.amplifier,
            server_ticks(fact.duration_ticks.max(0) as u64) as i32,
        ));
    }
    out
}

/// One line per effect id for the display flags the eat path cannot carry (see the call
/// site in `item_food_effect_rows`). Vanilla's food rows all keep the `false/true/true`
/// defaults, so this fires only for pack-edited data — the same shape as the other
/// missing-data notices in this file, not a posture toward the shipped artifact.
fn note_untraveled_food_effect_flags(effect_id: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    /// Distinct effect ids the display-flag line is reported for.
    const MAX_FOOD_FLAG_NOTICES: usize = MAX_NOTICE_KEYS;
    if note_once(&SEEN, effect_id, MAX_FOOD_FLAG_NOTICES) {
        eprintln!(
            "megu-server: item facts: food effect `{effect_id}` sets ambient/particle/icon \
             flags the eat path cannot send; it is applied with vanilla's display defaults"
        );
    }
}
// damage absorbed by the absorption-effect pool before touching hp
/// `LivingEntity.hurt`'s invulnerability rule, from the 1.21.1 bytecode: while
/// `invulnerableTime > 10` a hit that does not bypass the cooldown is rejected
/// when it is equal or weaker, and otherwise applies only the difference - and
/// the timer is *not* refreshed, so the full-immunity window still ends ten
/// ticks after the hit that started it. Otherwise the hit applies in full and
/// the timer is set to 20 ticks.
///
/// Returns accepted damage before armour, absorption and effects, plus whether
/// this starts a new hurt window. Vanilla sends Damage Event on that new window.
/// A rejected hit leaves health and armour alone; callers resolve the shield
/// first (`hurtCurrentlyUsedShield` runs ahead of this gate in vanilla), so a
/// blocked hit reaches here with a zeroed amount and is rejected while
/// `invulnerableTime > 10`.
fn damage_after_invulnerability(c: &Client, amount: f32) -> Option<(f32, bool)> {
    let mut invulnerable = lk(&c.invulnerable);
    let mut last_hurt = lk(&c.last_hurt);
    if *invulnerable > 10 {
        if amount <= *last_hurt {
            return None;
        }
        let difference = amount - *last_hurt;
        *last_hurt = amount;
        return Some((difference, false));
    }
    *last_hurt = amount;
    *invulnerable = server_ticks(20) as i32;
    Some((amount, true))
}

fn hurt_absorb(c: &Client, dmg: f32) -> f32 {
    let mut a = lk(&c.absorb);
    if *a <= 0.0 {
        return dmg;
    }
    let r = (dmg - *a).max(0.0);
    *a = (*a - dmg).max(0.0);
    r
}

/// The `damage_type` codec's exhaustion default: what a source charges when no
/// loaded entry names it. Vanilla's own 47 rows all ship in
/// `datapacks/vanilla/data/minecraft/damage_type/`, so this arm is only reached
/// by a build that mounted no pack (or a `/damage` type no pack defines).
const DAMAGE_TYPE_EXHAUSTION_DEFAULT: f64 = 0.1;

/// `DamageSource.getFoodExhaustion()`: the `exhaustion` field of the source's
/// loaded `damage_type` entry — the same owner `datapack_damage_type` serves, so
/// a pack edit or a pack-added type answers here instead of a pinned copy.
/// `ender_pearl` reads as `fall` through `dt_legacy_id` before lookup.
///
/// The default arm prints once instead of returning the value silently: a
/// server that mounted no `damage_type` data must say so, because the deleted
/// 47-row table is exactly the shape that hid a missing pack behind a copy of
/// the data it was standing in for.
fn damage_type_exhaustion(damage_type: &str) -> f64 {
    let ty = dt_legacy_id(damage_type.trim_start_matches("minecraft:"));
    if let Some(profile) = datapack_damage_type(ty) {
        return profile.exhaustion;
    }
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: damage type `{}`: no loaded `damage_type` entry; charging the {} \
             default — mount `datapacks/vanilla` for authoritative exhaustion",
            ty, DAMAGE_TYPE_EXHAUSTION_DEFAULT
        );
    }
    DAMAGE_TYPE_EXHAUSTION_DEFAULT
}

/// `LivingEntity.actuallyHurt`'s hp write and the `causeFoodExhaustion`
/// charge beside it (`btn.f` offsets 85–97): the post-mitigation `taken`
/// amount first drains the Absorption pool through `hurt_absorb`, and only a
/// nonzero remainder — vanilla's `f2` — reaches `setHealth` and pays the
/// source's `getFoodExhaustion()`. Returns the post-write hp and the
/// exhaustion amount; the caller adds it to *its* FoodData accumulator —
/// `walk_acc` outside the food tick, the in-flight `FoodData` inside it —
/// because `tick_player_food` already holds the `walk_acc` lock.
fn player_hurt_hp_write(
    c: &Client,
    h: &mut f32,
    taken: f32,
    source: &DamageSource<'_>,
) -> (f32, f32) {
    if let Some(attacker) = source.cause.or(source.direct) {
        execute_note_last_attacker(c.eid, attacker);
    }
    let hp_damage = hurt_absorb(c, taken);
    *h = (*h - hp_damage).max(0.0);
    let exhaustion = if hp_damage > 0.0 {
        damage_type_exhaustion(source.damage_type) as f32
    } else {
        0.0
    };
    (*h, exhaustion)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MobDeathMode {
    Kill(MobLootCredit),
    Env { in_lava: bool },
    Defer,
}

/// Broadcast `S2C_SET_ENTITY_DATA (0x58)` index 0 bit `0x01` (`on_fire`) to
/// all viewers and, if `eid` is a player, to the player's own socket.
pub(crate) fn sync_entity_fire_flag(eid: i32, on_fire: bool) {
    let flags = if on_fire { 0x01 } else { 0x00 };
    let pkt = encode_set_entity_data(eid, &[MetaEntry::new(0, MetaValue::Byte(flags))]);
    broadcast_seen_packet(eid, 0x58, &pkt);
    for c in client_snapshot() {
        if c.eid == eid {
            if let Ok(mut sock) = c.sock.lock() {
                let _ = send_packet(&mut sock, 0x58, pkt);
            }
            break;
        }
    }
}

/// Canonical mob damage pipeline: updates `mob.hp` (clamped at 0), records
/// hurt timestamps and loot damage source, broadcasts `S2C_DAMAGE_EVENT (0x1A)`,
/// `0x24` hurt animation, `idx 9` health metadata, optional `0x5A` knockback,
/// hurt sound, and routes lethal hits through `kill_mob_with_credit` / `mob_env_die`.
/// Canonical mitigated mob damage entry point: runs raw damage through the
/// shared `LivingDamagePipeline` (`mob_damage_source_mitigated`) — honoring
/// armor, toughness, Resistance, typed Protection-family EPF, `DamageTypeFlags`,
/// and Witch magic resistance — before applying HP reduction, hurt packets, and
/// death handling via [`apply_mob_damage`].
pub(crate) fn apply_mob_damage_mitigated(
    mob: &Mob,
    raw_damage: f32,
    source: &DamageSource<'_>,
    kb: Option<[f64; 3]>,
    death_mode: MobDeathMode,
) -> Option<f32> {
    let damage = mob_damage_source_mitigated(mob, raw_damage, source, 0);
    apply_mob_damage(mob, damage, source, kb, death_mode)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArmorStandDamage {
    Immune,
    Ignite,
    Damage,
    Kill,
}

/// Vanilla 1.21.1 `ArmorStand.hurt` (`cma.a(brk,F)`): armor stands are immune
/// to fall, drown, cactus, mob melee, and other generic sources. Eligibility is
/// driven by the vanilla `minecraft:damage_type` tags
/// (`bypasses_invulnerability`, `is_explosion`, `always_kills_armor_stands`,
/// `can_break_armor_stand`, `ignites_armor_stands`, `burns_armor_stands`).
fn armor_stand_damage_disposition(source: &DamageSource<'_>) -> ArmorStandDamage {
    let flags = damage_source_flags(source);
    if flags.bypasses_invulnerability || flags.is_explosion {
        return ArmorStandDamage::Kill;
    }
    let ty = dt_legacy_id(source.damage_type.trim_start_matches("minecraft:"));
    let norm_ty = dp_norm_id(ty);
    let dp_loaded = vanilla_datapack_loaded();
    let in_tag = |tag: &str, fallback: &[&str]| -> bool {
        if dp_loaded {
            datapack_tag_contains("damage_type", tag, &norm_ty)
        } else {
            fallback.contains(&ty)
        }
    };
    if in_tag(
        "minecraft:always_kills_armor_stands",
        &["arrow", "trident", "fireball", "wither_skull", "wind_charge"],
    ) {
        return ArmorStandDamage::Kill;
    }
    if in_tag(
        "minecraft:can_break_armor_stand",
        &["player_attack", "player_explosion"],
    ) {
        return ArmorStandDamage::Damage;
    }
    if in_tag("minecraft:ignites_armor_stands", &["in_fire", "campfire"]) {
        return ArmorStandDamage::Ignite;
    }
    if in_tag("minecraft:burns_armor_stands", &["on_fire"]) {
        return ArmorStandDamage::Damage;
    }
    ArmorStandDamage::Immune
}

pub(crate) fn apply_mob_damage(
    mob: &Mob,
    damage: f32,
    source: &DamageSource<'_>,
    kb: Option<[f64; 3]>,
    death_mode: MobDeathMode,
) -> Option<f32> {
    if damage <= 0.0 {
        return None;
    }
    // Vanilla `Entity.isInvulnerableTo`: `Invulnerable:1b` blocks all damage
    // except `#minecraft:bypasses_invulnerability` (e.g. `out_of_world`, `generic_kill`).
    if !damage_source_flags(source).bypasses_invulnerability {
        let invuln = with_entity_key(mob.eid, |key| {
            data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .and_then(|tag| tag.get("Invulnerable"))
                .and_then(data_nbt_f64)
                .is_some_and(|v| v != 0.0)
        });
        if invuln {
            return None;
        }
    }
    let damage = if etype_is(mob.etype, "armor_stand") {
        match armor_stand_damage_disposition(source) {
            ArmorStandDamage::Immune => return None,
            ArmorStandDamage::Ignite => {
                let mut fire = lk(&mob.fire_ticks);
                if *fire <= 0 {
                    *fire = 100; // Vanilla ArmorStand.hurt: igniteForSeconds(5)
                    return None;
                }
                0.15
            }
            ArmorStandDamage::Damage => damage,
            ArmorStandDamage::Kill => (*lk(&mob.hp)).max(damage),
        }
    } else if etype_is(mob.etype, "end_crystal") {
        // Vanilla `EndCrystal.hurt`: any accepted non-zero damage immediately
        // destroys the crystal (and `kill_mob` detonates it at power 6.0).
        (*lk(&mob.hp)).max(damage)
    } else {
        damage
    };
    // Vanilla `LivingEntity.actuallyHurt`: drain absorption pool before touching HP.
    let hp_damage = {
        let mut abs_map = lk(mob_absorption_amounts());
        if let Some(abs) = abs_map.get_mut(&mob.eid) {
            if *abs > 0.0 {
                let absorbed = damage.min(*abs);
                *abs -= absorbed;
                if *abs <= 0.0 {
                    abs_map.remove(&mob.eid);
                }
                (damage - absorbed).max(0.0)
            } else {
                damage
            }
        } else {
            damage
        }
    };
    let next_hp = {
        let mut h = lk(&mob.hp);
        if *h <= 0.0 {
            return None;
        }
        *h = (*h - hp_damage).max(0.0);
        if *h <= 0.0 {
            lk(mob_absorption_amounts()).remove(&mob.eid);
        }
        *h
    };
    *lk(&mob.hurt_at) = Instant::now();
    *lk(&mob.last_hurt_tick) = Some(TICK_IDX.load(Ordering::Relaxed));
    record_mob_loot_damage_source(mob.eid, source);
    if let Some(attacker) = source.cause.or(source.direct) {
        execute_note_last_attacker(mob.eid, attacker);
    }
    note_mob_hurt_advancement_facts(mob, hp_damage, source);
    broadcast_seen(mob.eid, |_| (0x24, hurt_anim(mob.eid)));
    if let Some(body) = damage_event_packet(mob.eid, source) {
        broadcast_seen_packet(mob.eid, 0x1a, &body);
    }
    let health_meta = mob_health_metadata(mob.eid, next_hp.max(0.0));
    broadcast_seen_packet(mob.eid, 0x58, &health_meta);
    if let Some([vx, vy, vz]) = kb {
        let to_i16 = |v: f64| (v * 8000.0).clamp(-32768.0, 32767.0) as i16;
        let pkt = velocity_pkt(mob.eid, to_i16(vx), to_i16(vy), to_i16(vz));
        broadcast_seen(mob.eid, |_| (0x5a, pkt.clone()));
    }
    mob_hurt_sound(mob);
    if next_hp <= 0.0 {
        #[cfg(feature = "neoforge-events")]
        if let Some(runtime) = crate::java_compat::NEOFORGE.get() {
            if let Ok(outcome) = runtime.event(crate::java_compat::S1Event::LivingDeath) {
                if outcome.canceled {
                    *lk(&mob.hp) = 1.0;
                    let health_meta = mob_health_metadata(mob.eid, 1.0);
                    broadcast_seen_packet(mob.eid, 0x58, &health_meta);
                    return Some(1.0);
                }
            }
        }
        match death_mode {
            MobDeathMode::Kill(credit) => {
                let (mx, my, mz, ..) = *lk(&mob.pos);
                kill_mob_with_credit(mob.eid, mob.etype, mx, my, mz, credit);
            }
            MobDeathMode::Env { in_lava } => {
                let (mx, my, mz, ..) = *lk(&mob.pos);
                let burning = in_lava || *lk(&mob.fire_ticks) > 0;
                mob_env_die(mob.eid, mob.etype, mx, my, mz, burning);
            }
            MobDeathMode::Defer => {}
        }
    }
    Some(next_hp)
}

/// The shared tail of a player hurt: the typed source's armor/enchantment
/// mitigation, absorption, the hp write, the source-gated totem check, armor
/// wear, the hurt/health packets to the victim's own socket and the protocol
/// Damage Event to the victim and its trackers. `armor_basis` is the
/// `hurtArmor` amount (`None` skips wear). Returns the post-totem hp.
pub(crate) fn player_hurt_apply(
    c: &Client,
    accepted: f32,
    source: &DamageSource<'_>,
    armor_basis: Option<f32>,
) -> f32 {
    let taken = damage_source_mitigated(c, accepted, source);
    player_hurt_apply_mitigated(c, taken, source, armor_basis)
}

/// Vanilla `ServerPlayer.hurt`: `if (this.spawnInvulnerableTime > 0 &&
/// !source.is(DamageTypeTags.BYPASSES_INVULNERABILITY)) return false;`.
pub(crate) fn player_spawn_invulnerable(c: &Client, flags: DamageTypeFlags) -> bool {
    !flags.bypasses_invulnerability && c.spawn_invulnerable.load(Ordering::Relaxed) > 0
}

/// The registry type `eid` names when it is a live mob, so a trigger that fires
/// *for an entity* answers its `type` criterion from the entity table instead of
/// a guess.
fn live_mob_etype(eid: i32) -> Option<i64> {
    if eid < 0 {
        return None;
    }
    lk(mobs())
        .iter()
        .find(|mob| mob.eid == eid)
        .map(|mob| mob.etype)
}

/// The damage funnel's advancement/statistics tail.
///
/// Vanilla owners: `Stats.DAMAGE_TAKEN` and `CriteriaTriggers.ENTITY_HURT_PLAYER`
/// from `LivingEntity.actuallyHurt`, `CriteriaTriggers.ENTITY_KILLED_PLAYER` from
/// `ServerPlayer.die` (with the damaging entity as the killer), `Stats.DEATHS`
/// from the same place, `KILLED_BY_<entity>` from the killer's registry type, and
/// `CriteriaTriggers.FALL_FROM_HEIGHT` from `Entity.checkFallDamage`. Every
/// counter id resolves through the loaded registry — see `stat_increment_custom`.
fn note_hurt_advancement_facts(
    c: &Client,
    taken: f32,
    hp_after: f32,
    was_alive: bool,
    source: &DamageSource<'_>,
) {
    stat_increment_custom(c, "minecraft:damage_taken", (taken * 10.0).round() as i32);
    if source.damage_type == "fall" {
        adv_event(&c.name, "fall_from_height", None);
    }
    // The Source's own ids name the attacker; an environmental hit carries none,
    // and vanilla fires neither of the entity triggers for it.
    let attacker = source.cause.or(source.direct).and_then(live_mob_etype);
    let Some(etype) = attacker else { return };
    adv_event(&c.name, "entity_hurt_player", Some(etype));
    if was_alive && hp_after <= 0.0 {
        stat_increment_custom(c, "minecraft:deaths", 1);
        stat_increment(c, StatCategory::KilledBy, etype as i32, 1);
        adv_event(&c.name, "entity_killed_player", Some(etype));
    }
}

/// The mob-side twin of [`note_hurt_advancement_facts`]: `Stats.DAMAGE_DEALT` and
/// `CriteriaTriggers.PLAYER_HURT_ENTITY`, both of which vanilla fires from the
/// player's own attack path when the damage source's cause is a player.
fn note_mob_hurt_advancement_facts(mob: &Mob, dealt: f32, source: &DamageSource<'_>) {
    let Some(attacker) = source.cause.or(source.direct) else {
        return;
    };
    let Some(me) = lk(clients())
        .iter()
        .find(|client| client.eid == attacker)
        .cloned()
    else {
        return;
    };
    stat_increment_custom(&me, "minecraft:damage_dealt", (dealt * 10.0).round() as i32);
    adv_event(&me.name, "player_hurt_entity", Some(mob.etype));
}

/// `player_hurt_apply` for callers that already computed post-mitigation
/// `taken` damage (e.g. Breach mace hits).
pub(crate) fn player_hurt_apply_mitigated(
    c: &Client,
    taken: f32,
    source: &DamageSource<'_>,
    armor_basis: Option<f32>,
) -> f32 {
    let flags = damage_source_flags(source);
    if player_spawn_invulnerable(c, flags) {
        return *lk(&c.hp);
    }
    #[cfg(feature = "mod-suite")]
    let taken = if live_mod_gate_active(&LIVE_MOD_TICK_ACTIVE) {
        live_mod_magic_absorb_damage(c.uuid, taken)
    } else {
        taken
    };
    let mut h = lk(&c.hp);
    // `ServerPlayer.die` is what awards `Stats.DEATHS`, so the death has to be
    // recognised as the crossing from a living player to a dead one.
    let was_alive = *h > 0.0;
    let (mut hh, exhaustion) = player_hurt_hp_write(c, &mut h, taken, source);
    if exhaustion > 0.0 {
        // `FoodData.addExhaustion` caps the accumulator at 40.
        let mut acc = lk(&c.walk_acc);
        *acc = (*acc + f64::from(exhaustion)).min(40.0);
    }
    if hh <= 0.0 {
        drop(h);
        let kind = damage_source_totem_kind(c, source);
        let _ = try_trigger_totem_of_undying(c, 0.0, kind);
        h = lk(&c.hp);
        hh = *h;
    }
    drop(h);
    if let Some(raw) = armor_basis {
        if !flags.bypasses_armor {
            damage_armor(c, raw);
        }
    }
    note_hurt_advancement_facts(c, taken, hh, was_alive, source);
    if let Ok(mut w) = c.sock.lock() {
        let _ = send_packet(&mut w, 0x24, hurt_anim(c.eid));
        let _ = send_packet(&mut w, 0x5d, health_pkt_c(hh, c));
    }
    broadcast_damage_event(c, source);
    let hurt_sound = damage_effects_sound(
        damage_type_profile(source.damage_type)
            .as_ref()
            .and_then(|p| p.effects.as_deref()),
    );
    broadcast_entity_sound(c.eid, hurt_sound, 7);
    hh
}

/// `player_hurt_apply` for a caller already holding the `hp` lock — the food
/// tick's starvation arm. Same mitigation, absorption and damage-type
/// exhaustion through the held guard, then the same hurt/health/Damage-Event
/// tail. The totem gate cannot run under the held lock
/// (`try_trigger_totem_of_undying` re-locks `hp`), so a lethal hit leaves
/// `hp` at 0 for the caller's post-tick `totem_check`, which reproduces the
/// `Ordinary` kind `starve` resolves to.
fn player_hurt_apply_locked(
    c: &Client,
    hp: &mut f32,
    accepted: f32,
    source: &DamageSource<'_>,
    armor_basis: Option<f32>,
    food: &mut FoodData,
) -> f32 {
    let taken = damage_source_mitigated(c, accepted, source);
    let flags = damage_source_flags(source);
    if player_spawn_invulnerable(c, flags) {
        return *hp;
    }
    let (hh, exhaustion) = player_hurt_hp_write(c, hp, taken, source);
    // The caller's in-flight `FoodData` is the accumulator vanilla's
    // `causeFoodExhaustion` writes; `walk_acc` is already locked here.
    food.add_exhaustion(exhaustion);
    // `Stats.DAMAGE_TAKEN` is awarded by `LivingEntity.actuallyHurt`, so the
    // starvation arm counts too. The death counters stay with the unlocked
    // funnel: the totem gate runs after this tick, and a death a totem undoes
    // is not a death.
    stat_increment_custom(c, "minecraft:damage_taken", (taken * 10.0).round() as i32);
    if let Some(raw) = armor_basis {
        if !flags.bypasses_armor {
            damage_armor(c, raw);
        }
    }
    if let Ok(mut w) = c.sock.lock() {
        let _ = send_packet(&mut w, 0x24, hurt_anim(c.eid));
        // `health_pkt_c` would re-lock `food`/`sat`, which the caller holds.
        let _ = send_packet(
            &mut w,
            0x5d,
            health_pkt(hh, food.food_level, food.saturation),
        );
    }
    broadcast_damage_event(c, source);
    let hurt_sound = damage_effects_sound(
        damage_type_profile(source.damage_type)
            .as_ref()
            .and_then(|p| p.effects.as_deref()),
    );
    broadcast_entity_sound(c.eid, hurt_sound, 7);
    hh
}

/// `HealOrHarmMobEffect.applyInstantenousEffect`'s player half, shared by
/// instant potions and `/effect give`: a positive amount heals through
/// `LivingEntity.heal` — dead players do not heal and the cap is
/// `getMaxHealth()` with the Health Boost bonus — while a negative amount
/// hurts through `indirect_magic`, so the unified pipeline owns the
/// invulnerability window, Absorption, Resistance/EPF, the totem check and
/// the hurt/health/Damage-Event packets a raw `hp -=` skipped.
pub(crate) fn apply_signed_health_delta(c: &Client, delta: f32) {
    if delta > 0.0 {
        let mh = max_hp_of(&c.name);
        let now = {
            let mut hp = c.hp.lock().unwrap_or_else(|e| e.into_inner());
            if *hp <= 0.0 {
                return;
            }
            *hp = (*hp + delta).min(mh);
            *hp
        };
        let _ = send_packet(
            &mut c.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x5d,
            health_pkt_c(now, c),
        );
    } else {
        live_typed_damage(c, -delta, "indirect_magic");
    }
}

/// The typed `LivingEntity.hurt` pipeline shared by environmental and
/// non-environmental sources (instant potions, typed `/damage`-style hits):
/// the invulnerability window (only `bypasses_cooldown` skips it), then
/// `player_hurt_apply` — armor/enchantment mitigation, absorption, the hp
/// write, the source-gated totem check, hurt + health packets and the Damage
/// Event. Returns the post-totem hp, or `None` when the invulnerability
/// window rejected the hit. Callers must not hold the `hp` lock.
pub(crate) fn live_typed_damage(c: &Client, raw: f32, damage_type: &str) -> Option<f32> {
    let source = DamageSource::new(damage_type);
    let (accepted, _) =
        damage_after_invulnerability_typed(c, raw, damage_type_bypasses_cooldown(damage_type))?;
    Some(player_hurt_apply(c, accepted, &source, Some(raw)))
}

/// Environmental `LivingEntity.baseTick` damage (drowning, lava, standing fire,
/// freezing, void, suffocation and contact hazards): the same typed pipeline
/// as combat — the invulnerability window, armor/enchantment mitigation, the
/// source-gated totem check, hurt + health packets and the Damage Event.
/// Returns the post-totem hp, or `None` when the invulnerability window
/// rejected the hit. Callers must not hold the `hp` lock.
pub(crate) fn live_env_damage(c: &Client, raw: f32, damage_type: &str) -> Option<f32> {
    // `Entity.checkBelowWorld` gates the void arm on the falling entity's own
    // dimension: below `min_y - 64` only. The caller's cheap `y < -64` pre-test
    // is the shared lower bound of the three vanilla dimensions, so the exact
    // floor is applied here.
    if damage_type == "out_of_world" {
        let (_, y, ..) = *lk(&c.pos);
        if y >= void_damage_floor(*lk(&c.dim)) {
            return None;
        }
    }
    live_typed_damage(c, raw, damage_type)
}

// entity attributes: p:<player-name> persistent | e:<eid> transient
fn attrs() -> &'static Mutex<HashMap<String, HashMap<String, f64>>> {
    static R: OnceLock<Mutex<HashMap<String, HashMap<String, f64>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}
/// Attribute registry names (1.21.1), namespaced; the table index is the
/// attribute id `attr_key_id`/`attr_key_name` exchange.
const ATTR_KEY_NAMES: [&str; 31] = [
    "minecraft:generic.armor",
    "minecraft:generic.armor_toughness",
    "minecraft:generic.attack_damage",
    "minecraft:generic.attack_knockback",
    "minecraft:generic.attack_speed",
    "minecraft:player.block_break_speed",
    "minecraft:player.block_interaction_range",
    "minecraft:generic.burning_time",
    "minecraft:generic.explosion_knockback_resistance",
    "minecraft:player.entity_interaction_range",
    "minecraft:generic.fall_damage_multiplier",
    "minecraft:generic.flying_speed",
    "minecraft:generic.follow_range",
    "minecraft:generic.gravity",
    "minecraft:generic.jump_strength",
    "minecraft:generic.knockback_resistance",
    "minecraft:generic.luck",
    "minecraft:generic.max_absorption",
    "minecraft:generic.max_health",
    "minecraft:player.mining_efficiency",
    "minecraft:generic.movement_efficiency",
    "minecraft:generic.movement_speed",
    "minecraft:generic.oxygen_bonus",
    "minecraft:generic.safe_fall_distance",
    "minecraft:generic.scale",
    "minecraft:player.sneaking_speed",
    "minecraft:zombie.spawn_reinforcements",
    "minecraft:generic.step_height",
    "minecraft:player.submerged_mining_speed",
    "minecraft:player.sweeping_damage_ratio",
    "minecraft:generic.water_movement_efficiency",
];

/// One vanilla attribute registry row: `(defaultValue, minValue, maxValue)`
/// exactly as the `Attributes` clinit (`buw`) builds each `RangedAttribute`.
/// Vanilla attributes are code-registered, not datapack data, so the pinned
/// jar table is the authoritative source; the row order mirrors
/// `ATTR_KEY_NAMES` (the registry's own declaration order, fields `a`..`E`).
#[derive(Clone, Copy)]
struct VanillaAttrSpec {
    default: f64,
    min: f64,
    max: f64,
}

/// `buw.<clinit>`: `generic.armor` … `generic.water_movement_efficiency`.
/// `buy.<init>(desc, default, min, max)`; `buy.a(Z)` (`setSyncable`) does not
/// change the value or range. `minecraft:` prefix stripped for lookup.
const VANILLA_ATTR_SPECS: [(&str, f64, f64, f64); 31] = [
    ("generic.armor", 0.0, 0.0, 30.0),
    ("generic.armor_toughness", 0.0, 0.0, 20.0),
    ("generic.attack_damage", 2.0, 0.0, 2048.0),
    ("generic.attack_knockback", 0.0, 0.0, 5.0),
    ("generic.attack_speed", 4.0, 0.0, 1024.0),
    ("player.block_break_speed", 1.0, 0.0, 1024.0),
    ("player.block_interaction_range", 4.5, 0.0, 64.0),
    ("generic.burning_time", 1.0, 0.0, 1024.0),
    ("generic.explosion_knockback_resistance", 0.0, 0.0, 1.0),
    ("player.entity_interaction_range", 3.0, 0.0, 64.0),
    ("generic.fall_damage_multiplier", 1.0, 0.0, 100.0),
    ("generic.flying_speed", 0.4, 0.0, 1024.0),
    ("generic.follow_range", 32.0, 0.0, 2048.0),
    ("generic.gravity", 0.08, -1.0, 1.0),
    ("generic.jump_strength", 0.41999998688697815, 0.0, 32.0),
    ("generic.knockback_resistance", 0.0, 0.0, 1.0),
    ("generic.luck", 0.0, -1024.0, 1024.0),
    ("generic.max_absorption", 0.0, 0.0, 2048.0),
    ("generic.max_health", 20.0, 1.0, 1024.0),
    ("player.mining_efficiency", 0.0, 0.0, 1024.0),
    ("generic.movement_efficiency", 0.0, 0.0, 1.0),
    ("generic.movement_speed", 0.7, 0.0, 1024.0),
    ("generic.oxygen_bonus", 0.0, 0.0, 1024.0),
    ("generic.safe_fall_distance", 3.0, -1024.0, 1024.0),
    ("generic.scale", 1.0, 0.0625, 16.0),
    ("player.sneaking_speed", 0.3, 0.0, 1.0),
    ("zombie.spawn_reinforcements", 0.0, 0.0, 1.0),
    ("generic.step_height", 0.6, 0.0, 10.0),
    ("player.submerged_mining_speed", 0.2, 0.0, 20.0),
    ("player.sweeping_damage_ratio", 0.0, 0.0, 1.0),
    ("generic.water_movement_efficiency", 0.0, 0.0, 1.0),
];

fn vanilla_attr_spec(name: &str) -> Option<VanillaAttrSpec> {
    let n = name.trim_start_matches("minecraft:");
    VANILLA_ATTR_SPECS
        .iter()
        .find(|(key, _, _, _)| *key == n)
        .map(|&(_, default, min, max)| VanillaAttrSpec { default, min, max })
}

/// The first attribute id an extension row takes: the dense table's length, so no vanilla
/// id moves and every extension id is `>=` this one.
const ATTR_DYNAMIC_BASE: i64 = ATTR_KEY_NAMES.len() as i64;

/// How many extension attributes one process may register: the bound that keeps a hostile
/// or broken pack from growing the table without limit.
const MAX_DYNAMIC_ATTRIBUTES: usize = 256;

/// How many distinct extension-attribute names one process may intern.
const MAX_INTERNED_ATTRIBUTE_NAMES: usize = 4096;

/// One registered extension attribute: the default and the clamp range its pack declared,
/// in the units the attribute is stored in.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ModAttributeSpec {
    /// Canonical name, interned so `attr_key_name` can answer it as `&'static str`.
    name: &'static str,
    /// Value an instance reads before anything sets it.
    default_value: f64,
    /// Inclusive lower clamp bound.
    min_value: f64,
    /// Inclusive upper clamp bound.
    max_value: f64,
}

/// Extension attributes, in registration (and therefore id) order: slot `n` is attribute
/// id `ATTR_DYNAMIC_BASE + n`.
#[derive(Default)]
struct DynamicAttributeRegistry {
    specs: Vec<ModAttributeSpec>,
    by_key: HashMap<Box<str>, usize>,
}

static DYNAMIC_ATTRIBUTES: OnceLock<Mutex<DynamicAttributeRegistry>> = OnceLock::new();

/// Interned extension-attribute names, one per registered row.
static DYNAMIC_ATTRIBUTE_NAMES: ExtensionNameCache = OnceLock::new();

/// The seam gate: one relaxed load answers "does anything extend the attribute table?", so
/// an unmodded process resolves every vanilla attribute without touching the lock.
static DYNAMIC_ATTRIBUTE_GATE: ExtGate = ExtGate::new();

fn dynamic_attributes() -> &'static Mutex<DynamicAttributeRegistry> {
    DYNAMIC_ATTRIBUTES.get_or_init(|| Mutex::new(DynamicAttributeRegistry::default()))
}

/// Register an extension attribute and answer the id `attr_key_id`/`attr_key_name`
/// exchange for it (`>= 31`), or the id the name already owns.
///
/// Registration is what makes a modded attribute (`mymod:spell_power`) resolve instead of
/// failing the lookup `/attribute` and an item's `attribute_modifiers` both perform, and
/// `default_value`/`min_value`/`max_value` are what its instances read and clamp to.
///
/// `None` for a name the vanilla table owns (a bare or `minecraft:` name — protocol 767's
/// attribute registry has no slot to spare for one), a malformed name, a non-finite value
/// or range, a default outside the range, or a table already at `MAX_DYNAMIC_ATTRIBUTES`.
/// Re-registering a known name refreshes its declaration and keeps its id.
///
/// The consumer is the mod loader that reads a pack's attribute registry; nothing in this
/// crate calls it on the vanilla path.
const _: fn(&str, f64, f64, f64) -> Option<i64> = register_mod_attribute;
pub(crate) fn register_mod_attribute(
    name: &str,
    default_value: f64,
    min_value: f64,
    max_value: f64,
) -> Option<i64> {
    let key = extension_registry_key(name)?;
    if !default_value.is_finite()
        || !min_value.is_finite()
        || !max_value.is_finite()
        || min_value > max_value
        || default_value < min_value
        || default_value > max_value
    {
        return None;
    }
    // Interned before the table lock: the name cache and the row table are two
    // independent locks, and no caller ever holds both at once.
    let interned =
        intern_extension_name(&DYNAMIC_ATTRIBUTE_NAMES, MAX_INTERNED_ATTRIBUTE_NAMES, &key)?;
    let mut registry = dynamic_attributes()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spec = ModAttributeSpec {
        name: interned,
        default_value,
        min_value,
        max_value,
    };
    let existing = registry.by_key.get(key.as_str()).copied();
    if let Some(slot) = existing {
        registry.specs[slot] = spec;
        return Some(ATTR_DYNAMIC_BASE + slot as i64);
    }
    if registry.specs.len() >= MAX_DYNAMIC_ATTRIBUTES {
        return None;
    }
    let slot = registry.specs.len();
    registry.specs.push(spec);
    registry.by_key.insert(key.into_boxed_str(), slot);
    let id = ATTR_DYNAMIC_BASE + slot as i64;
    DYNAMIC_ATTRIBUTE_GATE.arm();
    Some(id)
}

/// Drop every extension attribute and park the seam gate; answers how many rows went away.
const _: fn() -> usize = clear_mod_attributes;
pub(crate) fn clear_mod_attributes() -> usize {
    let mut registry = dynamic_attributes()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let removed = registry.specs.len();
    registry.specs.clear();
    registry.by_key.clear();
    if removed > 0 {
        // Parked inside the table lock, so a parked gate can only ever mean "no rows".
        let seen = DYNAMIC_ATTRIBUTE_GATE.snapshot();
        DYNAMIC_ATTRIBUTE_GATE.park_if_stable(seen);
    }
    removed
}

/// The extension slot `name` owns, `None` while the seam is unarmed.
fn mod_attribute_slot(name: &str) -> Option<usize> {
    if !DYNAMIC_ATTRIBUTE_GATE.is_armed() {
        return None;
    }
    dynamic_attributes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .by_key
        .get(name.trim())
        .copied()
}

/// The extension row `name` names, under the same gate.
fn mod_attribute_spec(name: &str) -> Option<ModAttributeSpec> {
    if !DYNAMIC_ATTRIBUTE_GATE.is_armed() {
        return None;
    }
    let registry = dynamic_attributes()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let slot = *registry.by_key.get(name.trim())?;
    registry.specs.get(slot).copied()
}

/// The extension row attribute id `id` names, under the same gate.
fn mod_attribute_spec_by_id(id: i64) -> Option<ModAttributeSpec> {
    if !DYNAMIC_ATTRIBUTE_GATE.is_armed() {
        return None;
    }
    let slot = usize::try_from(id.checked_sub(ATTR_DYNAMIC_BASE)?).ok()?;
    dynamic_attributes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .specs
        .get(slot)
        .copied()
}

/// Vanilla clamps an attribute instance to the range its registry row declares on every
/// read (`AttributeInstance.calculateValue` ends in `RangedAttribute.sanitizeValue`,
/// `buy.a(D)D`); every 1.21.1 attribute is ranged, so the vanilla rows clamp too.
/// An extension row carries its own range. A vanilla attribute name is never
/// registered, so the dynamic lookup only ever answers extension names, and the
/// unarmed fast path is one relaxed load.
fn mod_attribute_clamp(name: &str, value: f64) -> f64 {
    if let Some(spec) = vanilla_attr_spec(name) {
        return value.clamp(spec.min, spec.max);
    }
    if !DYNAMIC_ATTRIBUTE_GATE.is_armed() {
        return value;
    }
    match mod_attribute_spec(name) {
        Some(spec) => value.clamp(spec.min_value, spec.max_value),
        None => value,
    }
}

fn attr_key_id(name: &str) -> Option<i64> {
    let n = name.trim_start_matches("minecraft:");
    ATTR_KEY_NAMES
        .iter()
        .position(|k| k.strip_prefix("minecraft:") == Some(n))
        .map(|i| i as i64)
        // An extension attribute keeps its own id above the dense table; one relaxed
        // gate load answers "no" on an unmodded server.
        .or_else(|| mod_attribute_slot(name).map(|slot| ATTR_DYNAMIC_BASE + slot as i64))
}
/// The default a *player* attribute instance starts from: `Player.createAttributes`
/// (`cmx.fM`) over `LivingEntity.createLivingAttributes` (`btn.dV`). The registry
/// `defaultValue` stands everywhere except the two overrides the player builder
/// writes — `generic.attack_damage` 1.0 and `generic.movement_speed` 0.1
/// (`0.10000000149011612`, the f32 0.1 widened to f64 as the jar stores it).
/// `player.block_interaction_range` 4.5 and `player.entity_interaction_range` 3.0
/// are also named there but equal their registry defaults already.
fn attr_default(name: &str) -> f64 {
    match name.trim_start_matches("minecraft:") {
        "generic.attack_damage" => 1.0,
        "generic.movement_speed" => 0.10000000149011612,
        _ => vanilla_attr_spec(name).map_or_else(
            // An extension attribute starts from the default its pack declared.
            || mod_attribute_spec(name).map_or(0.0, |spec| spec.default_value),
            |spec| spec.default,
        ),
    }
}

/// The default an attribute *instance* starts from for `key`: `p:` rows are
/// players (`attr_default` above); every other key is a mob, whose supplier is
/// `btn.dV` — the pure registry `defaultValue` with no overrides.
fn attr_instance_default(key: &str, name: &str) -> f64 {
    if !key.starts_with("p:") {
        if name == "generic.max_health" {
            if let Some(eid) = key
                .strip_prefix("e:")
                .or_else(|| key.strip_prefix("m:"))
                .and_then(|s| s.parse::<i32>().ok())
            {
                if let Some(max_hp) = lk(mobs())
                    .iter()
                    .find(|m| m.eid == eid)
                    .and_then(|m| entity_spec_by_id(m.etype))
                    .map(|spec| f64::from(spec.max_health))
                    .filter(|hp| *hp > 0.0)
                {
                    return max_hp;
                }
            }
        } else if name == "generic.armor" {
            if let Some(eid) = key
                .strip_prefix("e:")
                .or_else(|| key.strip_prefix("m:"))
                .and_then(|s| s.parse::<i32>().ok())
            {
                if let Some(armor) = lk(mobs())
                    .iter()
                    .find(|m| m.eid == eid)
                    .and_then(|m| entity_spec_by_id(m.etype))
                    .and_then(|spec| match spec.name {
                        "minecraft:zombie"
                        | "minecraft:husk"
                        | "minecraft:drowned"
                        | "minecraft:zombie_villager"
                        | "minecraft:zombified_piglin" => Some(2.0),
                        "minecraft:wither" => Some(4.0),
                        _ => None,
                    })
                {
                    return armor;
                }
            }
        } else if name == "generic.knockback_resistance" {
            if let Some(eid) = key
                .strip_prefix("e:")
                .or_else(|| key.strip_prefix("m:"))
                .and_then(|s| s.parse::<i32>().ok())
            {
                if let Some(kb_res) = lk(mobs())
                    .iter()
                    .find(|m| m.eid == eid)
                    .and_then(|m| entity_spec_by_id(m.etype))
                    .and_then(|spec| match spec.name {
                        "minecraft:iron_golem" | "minecraft:warden" => Some(1.0),
                        "minecraft:ravager" => Some(0.75),
                        "minecraft:hoglin" | "minecraft:zoglin" => Some(0.6),
                        _ => None,
                    })
                {
                    return kb_res;
                }
            }
        } else if name == "generic.attack_damage" {
            if let Some(eid) = key
                .strip_prefix("e:")
                .or_else(|| key.strip_prefix("m:"))
                .and_then(|s| s.parse::<i32>().ok())
            {
                if let Some(atk) = lk(mobs())
                    .iter()
                    .find(|m| m.eid == eid)
                    .and_then(|m| entity_spec_by_id(m.etype))
                    .and_then(|spec| match spec.name {
                        "minecraft:zombie"
                        | "minecraft:husk"
                        | "minecraft:drowned"
                        | "minecraft:zombie_villager"
                        | "minecraft:zombified_piglin" => Some(3.0),
                        "minecraft:iron_golem" => Some(15.0),
                        "minecraft:warden" => Some(30.0),
                        "minecraft:ravager" => Some(12.0),
                        "minecraft:hoglin"
                        | "minecraft:zoglin"
                        | "minecraft:polar_bear"
                        | "minecraft:blaze"
                        | "minecraft:panda" => Some(6.0),
                        "minecraft:enderman" | "minecraft:piglin_brute" => Some(7.0),
                        "minecraft:vindicator" | "minecraft:piglin" => Some(5.0),
                        "minecraft:wolf" | "minecraft:wither_skeleton" => Some(4.0),
                        "minecraft:silverfish" => Some(1.0),
                        _ => None,
                    })
                {
                    return atk;
                }
            }
        }
        if let Some(spec) = vanilla_attr_spec(name) {
            return spec.default;
        }
    }
    attr_default(name)
}
/// `attr_key_id`'s inverse for NBT export (`type` names are namespaced).
fn attr_key_name(id: i64) -> Option<&'static str> {
    usize::try_from(id)
        .ok()
        .and_then(|i| ATTR_KEY_NAMES.get(i))
        .copied()
        .or_else(|| mod_attribute_spec_by_id(id).map(|spec| spec.name))
}
/// `AttributeInstance.getBaseValue` for `key`/`name`: the stored base, else the
/// instance default (`attr_instance_default`). Equipment modifiers are never
/// part of it.
fn attr_base_value(key: &str, name: &str) -> f64 {
    lk(attrs())
        .get(key)
        .and_then(|m| m.get(name))
        .copied()
        .unwrap_or_else(|| attr_instance_default(key, name))
}
fn attr_of(key: &str, name: &str) -> f64 {
    let base = attr_base_value(key, name);
    // Vanilla attribute instances resolve equipment modifiers on top of the
    // base. The equipment side is cached (computed without taking locks here:
    // some callers hold the health lock, which orders after inventory).
    let resolved = if let (Some(id), Some(pname)) = (attr_key_id(name), key.strip_prefix("p:")) {
        match lk(equip_attrs())
            .get(pname)
            .and_then(|layer| layer.folded.get(&(id as i32)))
            .copied()
        {
            Some((add, mb, mt)) => (base + add) * (1.0 + mb) * mt,
            None => base,
        }
    } else {
        base
    };
    // The clamp is the last step, so it runs after both guards above are released.
    mod_attribute_clamp(name, resolved)
}
/// The live `generic.max_health` bonus `MobEffects.HEALTH_BOOST` contributes
/// (`+4.0` per effect level, `ADD_VALUE`), republished every effect tick by
/// `effects::tick_effects` so `max_hp_of` sees it everywhere attributes,
/// food healing and respawn reads do.
fn effect_max_health_bonuses() -> &'static Mutex<HashMap<String, f32>> {
    static BONUSES: OnceLock<Mutex<HashMap<String, f32>>> = OnceLock::new();
    BONUSES.get_or_init(Mutex::default)
}

/// Stores the live Health Boost bonus and returns the previous total, so the
/// effect tick only pays the health-lock clamp pass when the bonus shrank.
pub(crate) fn set_effect_max_health_bonus(pname: &str, bonus: f32) -> f32 {
    let mut bonuses = effect_max_health_bonuses()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous = bonuses.get(pname).copied().unwrap_or(0.0);
    if bonus > 0.0 {
        bonuses.insert(pname.to_owned(), bonus);
    } else {
        bonuses.remove(pname);
    }
    previous
}

fn max_hp_of(pname: &str) -> f32 {
    attr_of(&format!("p:{}", pname), "generic.max_health") as f32
        + effect_max_health_bonuses()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pname)
            .copied()
            .unwrap_or(0.0)
}

/// `Player.attack`'s `(float)getAttributeValue(Attributes.SWEEPING_DAMAGE_RATIO)`
/// — the sweep multiplier vanilla reads at attack time.
///
/// The whole resolved instance answers it: the `/attribute` base plus the
/// equipment layer, which carries `sweeping_edge`'s datapack
/// `effects.minecraft:attributes` `add_value` fraction (`level / (level + 1)`)
/// through `refresh_equip_attrs`. Recomputing it from an enchantment level is
/// what kept a modifier from any other source out of sweep damage.
fn player_sweeping_damage_ratio(c: &Client) -> f32 {
    attr_of(&format!("p:{}", c.name), "player.sweeping_damage_ratio") as f32
}
/// `ClientboundUpdateAttributesPacket` body for rows already resolved to dense
/// attribute ids. Vanilla `AttributeSnapshot.STREAM_CODEC` (1.21.1 bytecode,
/// `aga$a.<clinit>`) writes `VarInt attribute id, Double base, VarInt
/// modifier count, modifier[]`, and `AttributeModifier.STREAM_CODEC` (`buu`)
/// writes `ResourceLocation id, Double amount, VarInt operation`.
fn attrs_pkt_rows(eid: i32, rows: &[(i64, f64, Vec<EquipAttributeModifier>)]) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(eid));
    write_varint(&mut p, rows.len() as i64);
    for (id, base, modifiers) in rows {
        write_varint(&mut p, *id);
        p.extend_from_slice(&base.to_be_bytes());
        write_varint(&mut p, modifiers.len() as i64);
        for modifier in modifiers {
            write_varint(&mut p, modifier.id.len() as i64);
            p.extend_from_slice(modifier.id.as_bytes());
            p.extend_from_slice(&modifier.amount.to_be_bytes());
            write_varint(&mut p, modifier.operation as i64);
        }
    }
    p
}

fn attrs_pkt(eid: i32, m: &HashMap<String, f64>) -> Vec<u8> {
    // Only the dense table has protocol ids: protocol 767's attribute registry ends at
    // the vanilla 31, so an extension attribute stays server-side instead of being sent
    // as an id the client cannot decode — and the entry count below has to agree with
    // what is actually written.
    let dense: Vec<(i64, f64, Vec<EquipAttributeModifier>)> = m
        .iter()
        .filter_map(|(k, v)| {
            attr_key_id(k)
                .filter(|id| *id < ATTR_DYNAMIC_BASE)
                .map(|id| (id, *v, Vec::new()))
        })
        .collect();
    attrs_pkt_rows(eid, &dense)
}

/// Rows last pushed per entity, so the per-tick refresh only spends a packet
/// when the enchantment layer really changed. Keyed by eid rather than name: a
/// fresh session starts with no published state, so a re-login always receives
/// its rows even when the previous session's gear was identical.
type SyncedEquipAttrs = HashMap<i32, Vec<(i32, Vec<EquipAttributeModifier>)>>;
static SYNCED_EQUIP_ATTRS: OnceLock<Mutex<SyncedEquipAttrs>> = OnceLock::new();
fn synced_equip_attrs() -> &'static Mutex<SyncedEquipAttrs> {
    SYNCED_EQUIP_ATTRS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Publish the enchantment half of the equipment attribute layer to the client
/// through the same `0x75` `ClientboundUpdateAttributesPacket` the join burst
/// and `/attribute` use. Vanilla syncs a dirty `AttributeInstance` as
/// `(base, modifiers)`; sending the modifiers with their dataset ids (rather
/// than folding them into the base) is what lets the client's own copy of the
/// same enchantment effect replace instead of stack.
///
/// A row whose last modifier went away is re-sent with an empty modifier list
/// (the packet replaces the instance's modifier set), so unequipping clears the
/// effect instead of leaving a stale modifier on the client.
///
/// The two caches are read one after the other, never nested: `attr_of` reads
/// `attrs()` before `equip_attrs()`, and this keeps that order.
fn sync_equip_attribute_rows(c: &Client) {
    let mut current: Vec<(i32, Vec<EquipAttributeModifier>)> = lk(equip_attrs())
        .get(&c.name)
        .map(|l| l.enchantment.iter().map(|(id, m)| (*id, m.clone())).collect())
        .unwrap_or_default();
    if let Some(speed_id) = attr_key_id(ATTR_ATTACK_SPEED_NAME).map(|id| id as i32) {
        let held_slot = *c.held.lock().unwrap_or_else(|e| e.into_inner());
        let held_item = c.inv.lock().unwrap_or_else(|e| e.into_inner())
            .get(&held_player_menu_slot(held_slot)).map(|v| v.0).unwrap_or(0);
        let delta = melee_attack_speed(c, held_item) - BASE_ATTACK_SPEED;
        if delta.abs() > 1e-6 {
            let m = EquipAttributeModifier { id: "minecraft:base_attack_speed".into(), amount: delta, operation: ItemAttrOp::AddValue };
            if let Some((_, mods)) = current.iter_mut().find(|(id, _)| *id == speed_id) { mods.push(m); } else { current.push((speed_id, vec![m])); }
        }
    }
    current.sort_by_key(|(id, _)| *id);
    let previous = {
        let mut published = lk(synced_equip_attrs());
        let prev = published.get(&c.eid).cloned().unwrap_or_default();
        if prev == current { return; }
        published.insert(c.eid, current.clone());
        prev
    };
    let key = format!("p:{}", c.name);
    let mut ids: Vec<i32> = current.iter().chain(previous.iter()).map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    let rows: Vec<(i64, f64, Vec<EquipAttributeModifier>)> = ids.into_iter().filter_map(|id| {
        if i64::from(id) >= ATTR_DYNAMIC_BASE { return None; }
        let name = attr_key_name(i64::from(id))?;
        let base = attr_base_value(&key, name.trim_start_matches("minecraft:"));
        let mods = current.iter().find(|(cid, _)| *cid == id).map(|(_, m)| m.clone()).unwrap_or_default();
        Some((i64::from(id), base, mods))
    }).collect();
    if !rows.is_empty() {
        let packet = attrs_pkt_rows(c.eid, &rows);
        if let Ok(mut sock) = c.sock.lock() { let _ = send_packet(&mut sock, 0x75, packet); }
    }
}

fn send_attrs(c: &Arc<Client>) {
    let mut m = lk(attrs()).get(&format!("p:{}", c.name)).cloned().unwrap_or_default();
    for (k, v) in [("generic.attack_speed", BASE_ATTACK_SPEED), ("generic.movement_speed", 0.1), ("generic.max_health", 20.0), ("generic.armor", 0.0)] {
        m.entry(k.to_string()).or_insert(v);
    }
    let p = attrs_pkt(c.eid, &m);
    if let Ok(mut w) = c.sock.lock() { let _ = send_packet(&mut w, 0x75, p); }
    sync_equip_attribute_rows(c);
}

#[cfg(test)]
mod xp_death_drop_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    #[test]
    fn p1_combat_firework_damage_matches_vanilla_star_scaling() {
        assert_eq!(firework_damage_base(1), 7.0);
        assert_eq!(firework_damage_base(3), 11.0);
        assert_eq!(firework_damage_base(7), 19.0);
    }

    #[test]
    fn combat_death_xp_formula_matches_vanilla() {
        let _guard = crate::world_guard();
        let (mut client, _receiver) = client_pair();
        client.eid = 84_242;
        let eid = client.eid;
        struct SessionCleanup(i32);
        impl std::ops::Drop for SessionCleanup {
            fn drop(&mut self) {
                lk(player_mechanism_sessions())
                    .remove(&self.0);
            }
        }
        let _cleanup = SessionCleanup(eid);
        lk(player_mechanism_sessions())
            .insert(
                eid,
                PlayerMechanismSession {
                    xp_bar: (0, 0.0),
                    food_timer: 0,
                    menus: Arc::new(LiveMenuConnection {
                        active: Mutex::new(None),
                        next_id: std::sync::atomic::AtomicU8::new(4),
                        enchantment_seed: Mutex::new(0),
                    }),
                },
            );

        for (level, progress) in [
            (0, 0.5_f32),
            (1, 0.5),
            (6, 0.25),
            (7, 0.25),
            (8, 0.75),
            (30, 0.75),
        ] {
            {
                let mut sessions = lk(player_mechanism_sessions());
                sessions.get_mut(&eid).unwrap().xp_bar = (level, progress);
            }
            *lk(&client.xp) = 500;
            let actual = take_dropped_experience(&client);
            let expected = (i64::from(level) * 7).min(100);
            assert_eq!(actual, expected, "level {level} progress {progress}");
            assert_eq!(dropped_experience_points(level, progress), expected);
            assert_eq!(*lk(&client.xp), 0);
            assert_eq!(
                lk(player_mechanism_sessions())
                    .get(&eid)
                    .unwrap()
                    .xp_bar,
                (0, 0.0)
            );
        }
    }
}

#[cfg(test)]
mod p1_combat_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    /// Restores the shared tick clock and clears the per-player combat maps the
    /// fixture eid/name can collide on across tests.
    struct CombatGuard {
        time: u64,
    }
    impl CombatGuard {
        fn new() -> Self {
            Self {
                time: TICK_IDX.swap(0, Ordering::Relaxed),
            }
        }
    }
    impl std::ops::Drop for CombatGuard {
        fn drop(&mut self) {
            TICK_IDX.store(self.time, Ordering::Relaxed);
            lk(attack_tickers()).remove(&4242);
            lk(equip_attrs()).remove("totem-test");
            lk(synced_equip_attrs()).remove(&4242);
            lk(mobs()).retain(|m| m.eid != 4242);
            lk(mace_smashes()).remove(&4242);
            lk(clients())
                .retain(|c| c.eid != 4242);
        }
    }

    #[test]
    fn punch_arrow_sends_teleport_to_a_tracking_client() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = crate::world_guard();
        let _cleanup = CombatGuard::new();
        let (client, mut receiver) = client_pair();
        let mob = test_mob_etype(4243, name_to_etype("skeleton").unwrap());
        *lk(&mob.pos) = (9.0, 65.0, 8.5, 90.0, 15.0);
        lk(&client.seen).insert(mob.eid);
        lk(clients()).push(Arc::new(client));

        apply_arrow_punch(&mob, 2.0, 0.0, 2);

        assert_eq!(
            read_packet(&mut receiver, Instant::now() + Duration::from_secs(1)),
            Some((0x70, entity_teleport(mob.eid, 10.2, 65.0, 8.5, 90.0, 15.0, true)))
        );
    }

    pub(crate) fn enchanted_stack(item: &str, ench: &[(i64, i64)]) -> Stack {
        let mut comps = Vec::new();
        comp_set(&mut comps, COMP_ENCHANTMENTS, enchantments_data(ench, true));
        (name_to_item(item).unwrap(), 1, comps)
    }

    fn attr_stack(mods: &[ItemAttributeModifier]) -> Stack {
        let mut comps = Vec::new();
        comp_set(
            &mut comps,
            COMP_ATTRIBUTE_MODIFIERS,
            attr_modifiers_data(&AttributeModifiersComponent {
                modifiers: mods.to_vec(),
                show_in_tooltip: true,
            }),
        );
        (name_to_item("diamond_sword").unwrap(), 1, comps)
    }
    fn attr_mod(attribute_id: i32, amount: f64, op: ItemAttrOp, slot: ItemAttrSlotGroup) -> ItemAttributeModifier {
        ItemAttributeModifier {
            attribute_id,
            modifier_id: "megu:test".to_string(),
            amount,
            operation: op,
            slot,
        }
    }

    pub(crate) fn test_mob_etype(eid: i32, etype: i64) -> Arc<Mob> {
        Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((0.0, 64.0, 0.0, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        })
    }

    #[test]
    fn p1_combat_sharpness_levels_and_crit_enchant_order() {
        assert_eq!(vanilla_sharpness_damage(0), 0.0);
        assert_eq!(vanilla_sharpness_damage(1), 1.0);
        assert_eq!(vanilla_sharpness_damage(5), 3.0);
        // A full-charge diamond-sword crit with Sharpness I is
        // 7*1.5 + 1.0 = 11.5, never (7+1)*1.5 = 12.0.
        assert_eq!(melee_hit_damage(7.0, 1.0, 1.0, true), 11.5);
        // At half charge a 4-point mace smash is added after the charge
        // scale but still receives the crit factor: 7*.4=2.8, +4, *1.5, +0.5.
        assert!((melee_hit_damage_with_bonus(7.0, 1.0, 0.5, true, 4.0) - 10.7).abs() < 1e-5);
        assert!(!is_vanilla_critical_hit(&CritContext {
            attack_charge: 0.5,
            fall_distance: 1.0,
            target_is_living: true,
            ..Default::default()
        }));
    }

    #[test]
    fn p1_combat_resistance_levels_scale_damage_by_twenty_percent() {
        let _guard = crate::world_guard();
        let (client, _rx) = client_pair();
        let source = DamageSource::new("mob_attack");
        for (amp, want) in [
            (0, 16.0),
            (1, 12.0),
            (2, 8.0),
            (3, 4.0),
            (4, 0.0),
        ] {
            *lk(&client.effs) = vec![Eff {
                id: 10,
                amp,
                left: 20,
            }];
            let got = damage_source_mitigated(&client, 20.0, &source);
            assert!((got - want).abs() < 1e-5, "amp {amp}: {got} vs {want}");
        }
        lk(&client.effs).clear();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_explosion_knockback_resistance_reads_blast_protection() {
        let _guard = crate::world_guard();
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false)
            .expect("vanilla loads");
        let (client, _rx) = client_pair();
        assert_eq!(
            attr_key_id("minecraft:generic.explosion_knockback_resistance"),
            Some(8)
        );
        assert_eq!(explosion_knockback_resist_of(&client), 0.0);
        lk(&client.inv).insert(5, enchanted_stack("diamond_helmet", &[(3, 4)]));
        assert!((explosion_knockback_resist_of(&client) - 0.6).abs() < 1e-9);
        lk(&client.inv).insert(6, enchanted_stack("diamond_chestplate", &[(3, 4)]));
        assert_eq!(explosion_knockback_resist_of(&client), 1.0);
    }

    /// `LivingEntity.isBlocking` needs 5 active use ticks; the frontal block
    /// gate then uses that answer.
    #[test]
    fn p1_combat_pvp_shield_blocks_on_the_raising_tick() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (mut attacker, _rxa) = client_pair();
        attacker.eid = 4241;
        let (mut victim, _rxv) = client_pair();
        victim.eid = 4242;
        *lk(&victim.pos) = (0.0, 64.0, 0.0, 0.0, 0.0, true);
        lk(&victim.inv).insert(45, (name_to_item("shield").unwrap(), 1, Vec::new()));
        *lk(&victim.blocking) = true;
        let victim = Arc::new(victim);
        let mut calc = MeleeAttackCalc {
            kind: 3, charge: 1.0, critical: false, base: 9.0,
            enchant_bonus: 0.0, mace_fall: 0.0, smash_bonus: 0.0, sweep_ratio: 0.0,
        };
        TICK_IDX.store(100, Ordering::Relaxed);
        note_item_use_start(&victim);
        *lk(&attacker.pos) = (0.0, 64.0, 1.0, 0.0, 0.0, true);
        assert!(!player_melee_shield_block(&attacker, &victim, &calc, 9.0).blocked);
        TICK_IDX.store(105, Ordering::Relaxed);
        let frontal = player_melee_shield_block(&attacker, &victim, &calc, 9.0);
        assert!(frontal.blocked, "an active shield blocks after five ticks");
        assert_eq!(frontal.durability_attempts, 10);
        assert_eq!(frontal.disable_ticks, Some(100));
        calc.kind = 0;
        assert_eq!(player_melee_shield_block(&attacker, &victim, &calc, 9.0).disable_ticks, None);
        *lk(&attacker.pos) = (0.0, 64.0, -1.0, 0.0, 0.0, true);
        assert!(!player_melee_shield_block(&attacker, &victim, &calc, 9.0).blocked);
    }

    /// Vanilla `Player.attack` sweep damage:
    /// `(1.0 + sweep_ratio * scaled_base + sharpness + typed_bonus) * charge`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_sweep_damage_is_one_plus_ratio_times_the_charge_scaled_base() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        load_datapacks();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        // Sweeping Edge III contributes `sweeping_edge.json`'s `add_value`
        // fraction 3/4 to `player.sweeping_damage_ratio`: the enchantment level
        // is not the input, the resolved attribute is.
        lk(&client.inv)
            .insert(36, enchanted_stack("diamond_sword", &[(36, 3)]));
        refresh_equip_attrs(&client);
        let ratio = player_sweeping_damage_ratio(&client);
        assert!((ratio - 0.75).abs() < 1e-6, "datapack ratio: {ratio}");
        lk(&client.inv).remove(&36);

        let calc = MeleeAttackCalc {
            kind: 0,
            charge: 0.95,
            critical: false,
            base: 7.0,
            enchant_bonus: 1.0,
            mace_fall: 0.0,
            smash_bonus: 0.0,
            sweep_ratio: ratio,
        };
        let held = enchanted_stack("diamond_sword", &[(32, 1), (36, 3)]);
        let target = player_combat_box(0.0, 64.0, 0.0);
        let candidate = player_combat_box(0.8, 64.0, 0.0);
        let env = MeleeSweepEnv {
            calc: &calc, held: &held, attacker_pos: [0.0, 64.0, 0.0],
            on_ground: true, sprinting: false, target_box: target,
            horizontal_delta: 0.0, movement_speed: 0.1,
        };
        let got = melee_sweep_damage(&env, candidate, 0.0).unwrap();
        let scaled_base = 7.0 * (0.2 + 0.8 * 0.95 * 0.95);
        let sharp = vanilla_sharpness_damage(enchant_level(&held.2, 32));
        let want = (1.0 + 0.75 * scaled_base + sharp) * 0.95;
        assert!((got - want as f32).abs() < 1e-4, "{got} vs {want}");
        let sharper = MeleeAttackCalc { enchant_bonus: calc.enchant_bonus + 2.0, ..calc };
        let env2 = MeleeSweepEnv {
            calc: &sharper, held: &held, attacker_pos: [0.0, 64.0, 0.0],
            on_ground: true, sprinting: false, target_box: target,
            horizontal_delta: 0.0, movement_speed: 0.1,
        };
        assert_eq!(melee_sweep_damage(&env2, candidate, 0.0), Some(got));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_attack_speed_table_matches_vanilla_defaults() {
        // `generic.attack_speed` is a float attribute, so the artifact carries the widened
        // `-2.4F` (`-2.4000000953674316`) and `4.0 + delta` is not exactly `1.6`. Vanilla's
        // own `currentItemAttackStrengthDelay` divides that double, so the tolerance is
        // float32 widening, not an approximation of a table.
        let close = |name: &str, want: f64| {
            let item = name_to_item(name).unwrap();
            let got = attack_cooldown(item);
            assert!((got - want).abs() < 1e-6, "{name}: {got} vs {want}");
        };
        close("wooden_axe", 1.25);
        close("stone_axe", 1.25);
        close("golden_axe", 1.0);
        close("iron_axe", 1.0 / 0.9);
        close("diamond_axe", 1.0);
        close("netherite_axe", 1.0);
        close("wooden_hoe", 1.0);
        close("golden_hoe", 1.0);
        close("stone_hoe", 0.5);
        close("iron_hoe", 1.0 / 3.0);
        close("diamond_hoe", 0.25);
        close("netherite_hoe", 0.25);
        close("diamond_pickaxe", 1.0 / 1.2);
        close("diamond_shovel", 1.0);
        close("trident", 1.0 / 1.1);
        close("mace", 1.0 / 0.6);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_attack_cooldown_counts_game_ticks() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let sword = name_to_item("diamond_sword").unwrap();
        lk(&client.inv).insert(36, (sword, 1, Vec::new()));
        TICK_IDX.store(100, Ordering::Relaxed);
        // Never attacked: full charge (vanilla attackStrengthTicker starts ready).
        assert_eq!(melee_charge(&client, sword), 1.0);
        // Diamond sword attack speed 1.6 -> delay 12.5 game ticks; charge
        // (elapsed + 0.5) / delay.
        TICK_IDX.store(103, Ordering::Relaxed);
        let c = f64::from(melee_charge(&client, sword));
        assert!((c - 3.5 / 12.5).abs() < 1e-6, "{c}");
        TICK_IDX.store(112, Ordering::Relaxed);
        let c = f64::from(melee_charge(&client, sword));
        assert!((c - 9.5 / 12.5).abs() < 1e-6, "{c}");
        TICK_IDX.store(300, Ordering::Relaxed);
        assert_eq!(melee_charge(&client, sword), 1.0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_attack_cooldown_ignores_wall_clock() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let sword = name_to_item("diamond_sword").unwrap();
        lk(&client.inv).insert(36, (sword, 1, Vec::new()));
        TICK_IDX.store(100, Ordering::Relaxed);
        assert_eq!(melee_charge(&client, sword), 1.0);
        // Wall time passes but TICK_IDX stands still (as under /tick freeze):
        // the charge must not recharge.
        std::thread::sleep(Duration::from_millis(650));
        let c = f64::from(melee_charge(&client, sword));
        assert!((c - 0.5 / 12.5).abs() < 1e-6, "frozen charge must be ~0.04, got {c}");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_held_item_switch_resets_charge() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let sword = name_to_item("diamond_sword").unwrap();
        lk(&client.inv).insert(36, (sword, 1, Vec::new()));
        lk(&client.inv).insert(37, (sword, 1, Vec::new()));
        TICK_IDX.store(100, Ordering::Relaxed);
        assert_eq!(melee_charge(&client, sword), 1.0);
        TICK_IDX.store(112, Ordering::Relaxed);
        // 12 ticks of charge (0.76) on the old item, then vanilla
        // resetAttackStrengthTicker on the switch: the new item starts at 0.
        *lk(&client.held) = 1;
        let c = f64::from(melee_charge(&client, sword));
        assert!((c - 0.5 / 12.5).abs() < 1e-6, "{c}");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w38_main_hand_item_change_resets_attack_strength_ticker() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let sword = name_to_item("diamond_sword").unwrap();
        TICK_IDX.store(100, Ordering::Relaxed);
        // Empty main hand observed on tick 100 (like a player after `/clear`).
        sync_main_hand_attack_ticker(&client);
        // `/give diamond_sword` into slot 0 without changing `held_slot` resets
        // the attack strength ticker on the next observation (`Player.tick()`).
        lk(&client.inv).insert(36, (sword, 1, Vec::new()));
        TICK_IDX.store(101, Ordering::Relaxed);
        sync_main_hand_attack_ticker(&client);
        // 5 ticks (0.25s) later: same item stays in hand, charge = (5 + 0.5) / 12.5 = 0.44.
        TICK_IDX.store(106, Ordering::Relaxed);
        sync_main_hand_attack_ticker(&client);
        let charge1 = melee_charge(&client, sword);
        assert!(
            (f64::from(charge1) - 5.5 / 12.5).abs() < 1e-6,
            "expected 0.44 charge 5 ticks after weapon equip, got {charge1}"
        );
        let dmg1 = melee_hit_damage(7.0, 0.0, charge1, false);
        // 15 ticks (0.75s) later: full recharge = 1.0 -> 7.0 damage.
        TICK_IDX.store(121, Ordering::Relaxed);
        sync_main_hand_attack_ticker(&client);
        let charge2 = melee_charge(&client, sword);
        assert_eq!(charge2, 1.0);
        let dmg2 = melee_hit_damage(7.0, 0.0, charge2, false);
        assert!(
            dmg1 + dmg2 < 10.0,
            "10 HP pig must survive cooldown-scaled hit 1 ({dmg1}) + full hit 2 ({dmg2})"
        );
    }

    #[test]
    fn p1_combat_mob_hurt_window_runs_on_ticks() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(4242, name_to_etype("skeleton").unwrap());
        lk(mobs()).push(mob.clone());
        TICK_IDX.store(100, Ordering::Relaxed);
        // The melee gate writes only the wall stamp; the tick pass adopts it.
        *lk(&mob.hurt_at) = Instant::now();
        mob_hurt_window_tick();
        assert_eq!(*lk(&mob.last_hurt_tick), Some(100));
        assert!(
            lk(&mob.hurt_at).elapsed() < Duration::from_millis(500),
            "window must be shut ten ticks"
        );
        // Frozen ticks: even after the wall window would have lapsed, the gate
        // stays shut.
        std::thread::sleep(Duration::from_millis(600));
        assert!(lk(&mob.hurt_at).elapsed() < Duration::from_millis(500));
        // Ten game ticks later the window ends and the wall stamp is backed out
        // to the hurt instant (elapsed >= the 500ms gate).
        TICK_IDX.store(110, Ordering::Relaxed);
        mob_hurt_window_tick();
        assert!(lk(&mob.hurt_at).elapsed() >= Duration::from_millis(500));
    }

    #[test]
    fn p1_combat_mob_hurt_window_uses_vanilla_damage_differential() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(4242, name_to_etype("skeleton").unwrap());
        lk(mobs()).push(mob.clone());
        TICK_IDX.store(100, Ordering::Relaxed);
        assert_eq!(mob_melee_hurt_gate(&mob, 7.0), Some(7.0));
        assert_eq!(mob_melee_hurt_gate(&mob, 5.0), None);
        // Mid-window damage override applies only the delta and must not reset
        // last_hurt_tick (vanilla LivingEntity.hurt preserves invulnerableTime).
        TICK_IDX.store(105, Ordering::Relaxed);
        assert_eq!(mob_melee_hurt_gate(&mob, 8.0), Some(1.0));
        assert_eq!(*lk(&mob.last_hurt_tick), Some(100));
        TICK_IDX.store(110, Ordering::Relaxed);
        assert_eq!(mob_melee_hurt_gate(&mob, 4.0), Some(4.0));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_mob_armor_epf_breach_and_resistance_pipeline() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(4242, name_to_etype("skeleton").unwrap());
        lk(mobs()).push(mob.clone());
        let mut equipment = EntityEquipment::default();
        equipment.set(
            EquipmentSlot::Chest,
            enchanted_stack("diamond_chestplate", &[(27, 4)]),
        );
        lk(mob_equipment()).insert(mob.eid, equipment);
        lk(mob_effects()).insert(
            mob.eid,
            vec![Eff {
                id: 10,
                amp: 0,
                left: 20,
            }],
        );
        // At damage 20 the diamond chestplate's vanilla armor formula bottoms
        // out at armor/5 = 1.6 points (a 6.4% reduction); Resistance I leaves
        // 80%, and Protection IV's EPF 4 leaves 84% of that post-armor damage.
        let got = mob_melee_mitigate(&mob, 20.0, 0);
        let want = 20.0 * (1.0 - 1.6 / 25.0) * 0.8 * 0.84;
        assert!((got - want as f32).abs() < 1e-4, "{got} vs {want}");
        // Breach subtracts from the 6.4% armor-effectiveness fraction itself
        // (`0.064 - 0.6` clamps to zero), so four levels erase the chestplate's
        // cut instead of scaling the reduction down to 40% of 6.4%.
        let breached = mob_melee_mitigate(&mob, 20.0, 4);
        let breach_want = 20.0 * 0.8 * 0.84;
        assert!((breached - breach_want as f32).abs() < 1e-4);
        lk(mob_equipment()).remove(&mob.eid);
        lk(mob_effects()).remove(&mob.eid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn v1211_mob_explosion_mitigation_evaluates_blast_protection_epf() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(4243, name_to_etype("skeleton").unwrap());
        lk(mobs()).push(mob.clone());
        let mut equipment = EntityEquipment::default();
        // Blast Protection IV (id 3, level 4) -> EPF 8 (32% off) on explosions only.
        equipment.set(
            EquipmentSlot::Chest,
            enchanted_stack("diamond_chestplate", &[(3, 4)]),
        );
        lk(mob_equipment()).insert(mob.eid, equipment);

        let after_armor = 20.0 * (1.0 - 1.6 / 25.0);
        let melee = mob_melee_mitigate(&mob, 20.0, 0);
        assert!(
            (melee - after_armor as f32).abs() < 1e-4,
            "Blast Protection must not reduce generic melee (got {melee}, want {after_armor})"
        );
        let blast = mob_mitigate_damage(&mob, 20.0, 2, 0);
        let blast_want = after_armor * (1.0 - 0.04 * 8.0);
        assert!(
            (blast - blast_want as f32).abs() < 1e-4,
            "Blast Protection IV must add 8 EPF on mob explosions (got {blast}, want {blast_want})"
        );

        // Full Blast Protection IV across 4 slots totals 32 raw EPF, capped at 20 (80% off).
        let mut full_blast = EntityEquipment::default();
        full_blast.set(
            EquipmentSlot::Head,
            enchanted_stack("diamond_helmet", &[(3, 4)]),
        );
        full_blast.set(
            EquipmentSlot::Chest,
            enchanted_stack("diamond_chestplate", &[(3, 4)]),
        );
        full_blast.set(
            EquipmentSlot::Legs,
            enchanted_stack("diamond_leggings", &[(3, 4)]),
        );
        full_blast.set(
            EquipmentSlot::Feet,
            enchanted_stack("diamond_boots", &[(3, 4)]),
        );
        lk(mob_equipment()).insert(mob.eid, full_blast);
        assert_eq!(mob_enchant_epf(&mob, 2), 20);

        lk(mob_equipment()).remove(&mob.eid);
    }

    #[test]
    fn v1211_breach_over_level_scales_linearly_to_zero_effectiveness() {
        // Full 20 armored points -> base effectiveness 20 / 25 = 0.80.
        assert!((breach_armor_effectiveness(20.0, 0) - 0.80).abs() < 1e-9);
        assert!((breach_armor_effectiveness(20.0, 4) - 0.20).abs() < 1e-9);
        // Over-level Breach V (-0.75) leaves 0.05 effectiveness instead of capping at level 4.
        assert!((breach_armor_effectiveness(20.0, 5) - 0.05).abs() < 1e-9);
        // Breach VI (-0.90) clamps final effectiveness cleanly at 0.0.
        assert!((breach_armor_effectiveness(20.0, 6) - 0.0).abs() < 1e-9);
        // Negative levels never increase armor effectiveness.
        assert!((breach_armor_effectiveness(20.0, -1) - 0.80).abs() < 1e-9);
    }

    #[test]
    fn p1_combat_mob_hurt_window_stamped_paths_hold() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(4242, name_to_etype("skeleton").unwrap());
        lk(mobs()).push(mob.clone());
        TICK_IDX.store(100, Ordering::Relaxed);
        *lk(&mob.last_hurt_tick) = Some(100);
        *lk(&mob.hurt_at) = Instant::now();
        mob_hurt_window_tick();
        TICK_IDX.store(109, Ordering::Relaxed);
        mob_hurt_window_tick();
        assert!(
            lk(&mob.hurt_at).elapsed() < Duration::from_millis(500),
            "still inside the 10-tick window at tick 109"
        );
        TICK_IDX.store(110, Ordering::Relaxed);
        mob_hurt_window_tick();
        assert!(lk(&mob.hurt_at).elapsed() >= Duration::from_millis(500));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_apply_item_attribute_modifiers_vanilla_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let sword = attr_stack(&[
            attr_mod(ATTR_ATTACK_DAMAGE, 2.0, ItemAttrOp::AddValue, ItemAttrSlotGroup::MainHand),
            attr_mod(ATTR_ATTACK_DAMAGE, 0.5, ItemAttrOp::AddMultipliedBase, ItemAttrSlotGroup::Any),
            attr_mod(ATTR_ATTACK_DAMAGE, 0.5, ItemAttrOp::AddMultipliedTotal, ItemAttrSlotGroup::Hand),
            // Declared for feet: must not count while the sword is in hand.
            attr_mod(ATTR_ATTACK_DAMAGE, 100.0, ItemAttrOp::AddValue, ItemAttrSlotGroup::Feet),
        ]);
        let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
            vec![(ItemAttrSlotGroup::MainHand, &sword)];
        // (1 + 2) * (1 + 0.5) * (1 + 0.5) = 6.75
        assert_eq!(
            apply_item_attribute_modifiers(1.0, &pairs, ATTR_ATTACK_DAMAGE),
            6.75
        );
        // The same sword worn on the head sees only the Any modifier.
        let head_pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
            vec![(ItemAttrSlotGroup::Head, &sword)];
        assert_eq!(
            apply_item_attribute_modifiers(1.0, &head_pairs, ATTR_ATTACK_DAMAGE),
            1.5
        );
        // On the feet slot the Feet and Any modifiers both count — the
        // MainHand and Hand ones do not: (1 + 100) * (1 + 0.5) = 151.5.
        let feet_pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
            vec![(ItemAttrSlotGroup::Feet, &sword)];
        assert_eq!(
            apply_item_attribute_modifiers(1.0, &feet_pairs, ATTR_ATTACK_DAMAGE),
            151.5
        );
        // No component: the item's own pinned default answers, which is exactly
        // `ItemStack.applyAttributeModifiers`'s `modifiers().isEmpty()` fallback to
        // `Item.getAttributeModifiers()`. A plain diamond sword therefore pays its
        // `generic.attack_speed` delta of -2.4; the deleted table was this same number.
        let plain: Stack = (name_to_item("diamond_sword").unwrap(), 1, Vec::new());
        let pairs = vec![(ItemAttrSlotGroup::MainHand, &plain)];
        let plain_speed = apply_item_attribute_modifiers(4.0, &pairs, ATTR_ATTACK_SPEED);
        assert!((plain_speed - 1.6).abs() < 1e-6, "{plain_speed}");
        // An item whose facts carry no row for the attribute passes the base through —
        // the fallback is never a zero, which would erase a `/attribute` base.
        let stick: Stack = (name_to_item("stick").unwrap(), 1, Vec::new());
        let pairs = vec![(ItemAttrSlotGroup::MainHand, &stick)];
        assert_eq!(
            apply_item_attribute_modifiers(4.0, &pairs, ATTR_ATTACK_SPEED),
            4.0
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_armor_group_and_piece_defaults() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // A helmet whose modifier is declared for the armor group counts on any
        // armor slot; a piece with an explicit component replaces its vanilla
        // default points entirely.
        let helm = name_to_item("iron_helmet").unwrap();
        let mut inv = HashMap::new();
        inv.insert(5i16, (helm, 1, Vec::new()));
        assert_eq!(armor_pts_of(&inv), 2);
        let boosted = (
            helm,
            1,
            vec![(
                COMP_ATTRIBUTE_MODIFIERS,
                attr_modifiers_data(&AttributeModifiersComponent {
                    modifiers: vec![
                        attr_mod(ATTR_ARMOR, 4.0, ItemAttrOp::AddValue, ItemAttrSlotGroup::Armor),
                        attr_mod(ATTR_ARMOR_TOUGHNESS, 1.0, ItemAttrOp::AddValue, ItemAttrSlotGroup::Head),
                    ],
                    show_in_tooltip: true,
                }),
            )],
        );
        inv.insert(5, boosted);
        // Component replaces the iron helmet's default 2: total is 4.
        assert_eq!(armor_pts_of(&inv), 4);
        let stacks = inv.get(&5).cloned().unwrap();
        let pairs: Vec<(ItemAttrSlotGroup, &Stack)> =
            vec![(ItemAttrSlotGroup::Head, &stacks)];
        assert_eq!(armor_toughness_of(&pairs), 1.0);
    }

    #[test]
    fn p1_combat_live_melee_uses_attribute_components() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let sword = name_to_item("diamond_sword").unwrap();
        // +3 attack damage and a slower attack speed (1.2 < 1.6 table speed).
        lk(&client.inv).insert(
            36,
            attr_stack(&[
                attr_mod(ATTR_ATTACK_DAMAGE, 3.0, ItemAttrOp::AddValue, ItemAttrSlotGroup::MainHand),
                attr_mod(ATTR_ATTACK_SPEED, -2.8, ItemAttrOp::AddValue, ItemAttrSlotGroup::MainHand),
            ]),
        );
        TICK_IDX.store(100, Ordering::Relaxed);
        // First charge seeds the equipment cache the attr path reads.
        assert_eq!(melee_charge(&client, sword), 1.0);
        // Live attack_damage attribute: base 1 + 3.
        assert_eq!(
            attr_of(&format!("p:{}", client.name), "generic.attack_damage"),
            4.0
        );
        // Live attack speed: component replaces the vanilla default, so
        // 4.0 - 2.8 = 1.2 -> delay 16.667 ticks; 3 elapsed -> ~0.21 charge
        // (a plain diamond sword would be 0.28).
        TICK_IDX.store(103, Ordering::Relaxed);
        let c = f64::from(melee_charge(&client, sword));
        assert!((c - 3.5 / (20.0 / 1.2)).abs() < 1e-6, "{c}");
    }

    #[test]
    fn p1_combat_knockback_resistance_from_component() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        assert_eq!(knockback_resist_of(&client), 0.0);
        lk(&client.inv).insert(
            45,
            attr_stack(&[attr_mod(
                ATTR_KNOCKBACK_RESISTANCE,
                0.6,
                ItemAttrOp::AddValue,
                ItemAttrSlotGroup::OffHand,
            )]),
        );
        assert_eq!(knockback_resist_of(&client), 0.6);
    }

    /// `LivingEntity.getArmorValue()` (`btn.eK` offsets 0..10) is
    /// `Mth.floor(getAttributeValue(ARMOR))`, so fractional armor reduces as the
    /// floor: 10.5 points cut like 10. The removed `.round()` made it 11 and
    /// skewed `CombatRules.getDamageAfterAbsorb` by 1/25 of the hit.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_armor_points_floor_instead_of_rounding() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        let mut inv: HashMap<i16, Stack> = HashMap::new();
        // The chestplate's vanilla 8 points come from the table (no component);
        // the helmet's explicit attribute_modifiers component replaces its
        // table row with a fractional 2.5, so the instance resolves to 10.5.
        inv.insert(
            6,
            (name_to_item("diamond_chestplate").unwrap(), 1, Vec::new()),
        );
        inv.insert(
            5,
            attr_stack(&[attr_mod(
                ATTR_ARMOR,
                2.5,
                ItemAttrOp::AddValue,
                ItemAttrSlotGroup::Head,
            )]),
        );
        assert_eq!(armor_pts_of(&inv), 10);
        *lk(&client.inv) = inv;
        *lk(&client.armor_pts) = armor_pts_of(&lk(&client.inv));
        // The mitigation chain follows the floored points: 1 - 10/25, not
        // 1 - 11/25.
        assert!((armor_dmg_factor(&client, 0.0) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn p1_combat_max_health_component_via_attr_cache() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let client = Arc::new(client);
        assert_eq!(max_hp_of(&client.name), 20.0);
        lk(&client.inv).insert(
            5,
            (
                name_to_item("iron_helmet").unwrap(),
                1,
                vec![(
                    COMP_ATTRIBUTE_MODIFIERS,
                    attr_modifiers_data(&AttributeModifiersComponent {
                        modifiers: vec![attr_mod(
                            ATTR_MAX_HEALTH,
                            4.0,
                            ItemAttrOp::AddValue,
                            ItemAttrSlotGroup::Head,
                        )],
                        show_in_tooltip: true,
                    }),
                )],
            ),
        );
        refresh_equip_attrs(&client);
        assert_eq!(max_hp_of(&client.name), 24.0);
    }

    /// Swift Sneak is a datapack enchantment attribute effect, so the only way
    /// the value can move is through `refresh_equip_attrs` reading the loaded
    /// `effects.minecraft:attributes` list. On the old architecture (equipment
    /// folded from item components only) both assertions below see 0.3 and the
    /// attribute sync never fires.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_swift_sneak_leggings_sync_the_sneaking_speed_attribute() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false)
            .expect("vanilla loads");
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, mut receiver) = client_pair();
        let key = format!("p:{}", client.name);
        let swift_sneak = enchant_id("swift_sneak").expect("swift_sneak");
        // A previous test's publish state must not decide this one's first diff.
        lk(synced_equip_attrs()).remove(&client.eid);
        refresh_equip_attrs(&client);
        sync_equip_attribute_rows(&client);
        assert_eq!(attr_of(&key, "player.sneaking_speed"), 0.3);
        // Level III is `0.3 + 3 * 0.15`.
        lk(&client.inv).insert(7, enchanted_stack("iron_leggings", &[(swift_sneak, 3)]));
        refresh_equip_attrs(&client);
        sync_equip_attribute_rows(&client);
        assert_eq!(attr_of(&key, "player.sneaking_speed"), 0.75);
        // The sync carries the enchantment's own modifier id rather than a
        // pre-folded base, so a client that already derived the same effect
        // replaces it instead of stacking a second copy.
        let (id, packet) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
            .expect("attribute sync packet");
        assert_eq!(id, 0x75);
        let modifier = "minecraft:enchantment.swift_sneak";
        let mut expected = Vec::new();
        write_varint(&mut expected, i64::from(client.eid));
        write_varint(&mut expected, 1);
        write_varint(
            &mut expected,
            attr_key_id("player.sneaking_speed").expect("dense attribute id"),
        );
        expected.extend_from_slice(&0.3f64.to_be_bytes());
        write_varint(&mut expected, 1);
        write_varint(&mut expected, modifier.len() as i64);
        expected.extend_from_slice(modifier.as_bytes());
        // `swift_sneak.json` uses `LevelBasedValue.Linear`: `0.15 + 0.15 * (level - 1)`.
        expected.extend_from_slice(&(0.15f64 + 0.15 * 2.0).to_be_bytes());
        write_varint(&mut expected, 0); // add_value
        assert_eq!(packet, expected);
        // An unchanged layer spends no packet (vanilla only syncs a dirty
        // attribute instance).
        sync_equip_attribute_rows(&client);
        assert!(
            read_packet(&mut receiver, Instant::now() + Duration::from_millis(50)).is_none(),
            "an unchanged equipment layer must not re-sync"
        );
        // Unequipping restores the base value and clears the modifier on the
        // client (the packet replaces the instance's modifier set).
        lk(&client.inv).remove(&7);
        refresh_equip_attrs(&client);
        sync_equip_attribute_rows(&client);
        assert_eq!(attr_of(&key, "player.sneaking_speed"), 0.3);
        let (id, packet) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
            .expect("attribute clear packet");
        assert_eq!(id, 0x75);
        let mut expected = Vec::new();
        write_varint(&mut expected, i64::from(client.eid));
        write_varint(&mut expected, 1);
        write_varint(
            &mut expected,
            attr_key_id("player.sneaking_speed").expect("dense attribute id"),
        );
        expected.extend_from_slice(&0.3f64.to_be_bytes());
        write_varint(&mut expected, 0); // no modifiers
        assert_eq!(packet, expected);
    }

    #[test]
    fn p1_combat_density_is_hit_time_damage() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        let mace = enchanted_stack("mace", &[(6, 2)]);
        *lk(&client.pos) =
            (0.0, 63.5, 0.0, 0.0, 0.0, false);
        *lk(&client.fall_from) = 70.0;
        lk(&client.inv).insert(36, mace.clone());
        refresh_equip_attrs(&client);
        assert_eq!(attr_of(&format!("p:{}", client.name), "generic.attack_damage"), 1.0);
        let bonus = |item| mace_smash_damage_bonus(
            mace_attack_fall(&client, item), enchant_level(&mace.2, 6) as i32,
        );
        assert_eq!(bonus(mace.0), 25.5);
        assert_eq!(bonus(name_to_item("diamond_sword").unwrap()), 0.0);
        lk(&client.pos).5 = true;
        assert_eq!(bonus(mace.0), 0.0);
        *lk(&client.pos) =
            (0.0, 69.0, 0.0, 0.0, 0.0, false);
        assert_eq!(bonus(mace.0), 0.0);
    }

    #[test]
    fn p1_combat_wind_burst_smash_bounces_resets_fall_and_pulses() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, mut rx) = client_pair();
        // Airborne 4 blocks into a fall, Wind Burst I mace in hand.
        {
            let mut p = lk(&client.pos);
            *p = (0.0, 66.0, 0.0, 0.0, 0.0, false);
        }
        *lk(&client.fall_from) = 70.0;
        lk(&client.inv)
            .insert(36, enchanted_stack("mace", &[(41, 1)]));
        let client = Arc::new(client);
        lk(clients())
            .push(client.clone());
        let mob = test_mob_etype(4243, name_to_etype("skeleton").unwrap());
        *lk(&mob.pos) = (0.4, 66.4, 0.0, 0.0, 0.0);
        lk(mobs()).push(mob.clone());

        let mace = name_to_item("mace").unwrap();
        melee_charge(&client, mace);
        assert!(lk(mace_smashes()).is_empty());
        assert_eq!(*lk(&client.fall_from), 70.0);
        let held = enchanted_stack("mace", &[(41, 1)]);
        let fall = mace_attack_fall(&client, mace);
        queue_mace_smash(&client, &held, fall, 100, [0.0, 66.0, 0.0]);
        assert_eq!(mace_attack_fall(&client, mace), 0.0);
        assert!(
            lk(mace_smashes())
                .contains_key(&4242),
            "a qualifying mace smash queues the wind burst launch"
        );
        combat2_state_tick();
        assert!(
            lk(mace_smashes()).is_empty(),
            "the combat tick drains the queued smash"
        );
        // Fall distance resets to the burst Y so the combo only counts the
        // drop below it.
        assert_eq!(
            *lk(&client.fall_from),
            66.0
        );
        // The wielder gets the level I upward launch (1.2 blocks → vy 9600).
        let packet = read_packet(&mut rx, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(packet.0, 0x28);
        let packet = read_packet(&mut rx, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(packet, (0x5a, velocity_pkt(client.eid, 0, (1.2 * 8000.0) as i16, 0)));
        // The radial pulse knocked the nearby mob away from the burst.
        let mp = *lk(&mob.pos);
        assert!(mp.0 > 0.4, "mace smash pulse pushes mobs away, got {}", mp.0);
        lk(mobs()).retain(|m| m.eid != 4243);
    }

    #[test]
    fn p1_combat_wind_burst_requires_airborne_smash_past_trigger() {
        let _guard = crate::world_guard();
        let (client, _rx) = client_pair();
        let mace = name_to_item("mace").unwrap();
        assert_eq!(mace_attack_fall(&client, mace), 0.0);
        lk(&client.pos).5 = false;
        *lk(&client.fall_fly) = true;
        *lk(&client.fall_from) = 80.0;
        assert_eq!(mace_attack_fall(&client, mace), 0.0);
        *lk(&client.fall_fly) = false;
        lk(&client.pos).1 = 79.0;
        assert_eq!(mace_smash_damage_bonus(mace_attack_fall(&client, mace), 3), 0.0);
        // Levels I–III bounce 1.2 / 2.1 / 3.0 blocks.
        assert!((wind_burst_bounce_velocity(1) - 1.2).abs() < 1e-9);
        assert!((wind_burst_bounce_velocity(2) - 1.75).abs() < 1e-9);
        assert!((wind_burst_bounce_velocity(3) - 2.2).abs() < 1e-9);
        assert_eq!(wind_burst_bounce_velocity(0), 0.0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p1_combat_mace_v1211_tiered_smash_density_breach_and_fall_reset() {
        assert_eq!(mace_smash_bonus_damage(1.4), 5.6);
        assert_eq!(mace_smash_bonus_damage(3.0), 12.0);
        assert_eq!(mace_smash_bonus_damage(8.0), 22.0);
        assert_eq!(mace_smash_bonus_damage(10.0), 24.0);
        assert_eq!(mace_smash_damage_bonus(1.5, 5), 0.0);
        assert!((mace_smash_damage_bonus(6.5, 2) - 25.5).abs() < 1e-6);
        assert!((mace_smash_damage_bonus(6.5, 0) - 19.0).abs() < 1e-6);

        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, _rx) = client_pair();
        lk(&client.inv)
            .insert(6, (name_to_item("diamond_chestplate").unwrap(), 1, Vec::new()));
        *lk(&client.armor_pts) = 20;
        let normal = dmg_after(&client, 20.0, 0);
        assert!((normal - 10.4).abs() < 1e-5, "armor 20 leaves 48%: {normal}");
        // Breach subtracts from the 48% armor-effectiveness fraction: level I
        // leaves 33% armor (13.4 of 20), and level IV's `0.48 - 0.6` clamps to
        // no armor at all. Multiplicatively scaled reduction would give 11.84
        // and 16.16, so these two numbers pin the additive form.
        let breach = dmg_after_breach(&client, 20.0, 0, 4);
        assert!((breach - 20.0).abs() < 1e-5, "breach IV got {breach}");
        assert!((dmg_after_breach(&client, 20.0, 0, 1) - 13.4).abs() < 1e-5);
        assert_eq!(dmg_after_breach(&client, 20.0, 0, 0), normal);

        // A successful level-0 smash still drains on the combat tick and resets
        // fall distance; only the Wind Burst bounce is absent.
        let (plain, _plain_rx) = client_pair();
        let plain = Arc::new(plain);
        lk(clients())
            .push(plain.clone());
        {
            let mut pos = lk(&plain.pos);
            *pos = (0.0, 60.0, 0.0, 0.0, 0.0, false);
        }
        *lk(&plain.fall_from) = 70.0;
        let held = enchanted_stack("mace", &[]);
        queue_mace_smash(&plain, &held, mace_attack_fall(&plain, held.0), 100, [1.0, 60.0, 0.0]);
        assert_eq!(*lk(&plain.fall_from), 60.0);
        combat2_state_tick();
        assert_eq!(*lk(&plain.fall_from), 60.0);
        assert!(lk(mace_smashes()).is_empty());
    }

    #[test]
    fn w9_vanilla_mace_smash_curve_edge_pins() {
        // 1.21.1 `MaceItem.getAttackDamageBonus`: the 1.5-block airborne gate
        // zeroes short falls regardless of Density, and the tier curve is
        // 4/block through 3.0, 2/block through 8.0, then 1/block beyond.
        assert_eq!(mace_smash_damage_bonus(1.0, 0), 0.0);
        assert_eq!(mace_smash_damage_bonus(1.0, 5), 0.0);
        assert_eq!(mace_smash_bonus_damage(12.0), 26.0);
        assert_eq!(mace_smash_damage_bonus(12.0, 0), 26.0);
        // Density adds `0.5 * level * fall` on top of the tier curve: level II
        // at a 12-block fall is 26 + 12 = 38.
        assert_eq!(mace_smash_damage_bonus(12.0, 2), 38.0);
    }

    #[test]
    fn p1_combat_warden_direct_hit_adds_twenty_anger() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let mob = test_mob_etype(9200, 116);
        lk(mobs()).push(mob.clone());
        let mut states = lk(live_mob_states());
        states.insert(9200, LiveMobState::new(116));
        drop(states);
        assert!(live_mob_hit_allowed(&mob, 33, BossHit::Other, MobLootDirect::Attacker));
        let states = lk(live_mob_states());
        let Some(LiveMobState {
            behavior: Some(MobBehaviorState::Warden(warden)),
            ..
        }) = states.get(&9200)
        else {
            panic!("warden behavior missing");
        };
        assert_eq!(warden.anger.entities.get(&33).copied(), Some(20));
    }

    #[test]
    fn wave2_dragon_part_damage_scales_body_vs_head_through_mitigation() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let dragon_id = entity_spec_by_name("ender_dragon").expect("ender_dragon").id;
        let dragon = test_mob_etype(9210, dragon_id);
        // Facing +Z (yaw = 0): attacker at z=+5 is in front of the head; attacker at z=-5 hits the body.
        *lk(&dragon.pos) = (0.0, 80.0, 0.0, 0.0, 0.0);
        let front_attacker = test_mob_etype(9211, entity_spec_by_name("zombie").unwrap().id);
        *lk(&front_attacker.pos) = (0.0, 80.0, 5.0, 0.0, 0.0);
        let rear_attacker = test_mob_etype(9212, entity_spec_by_name("zombie").unwrap().id);
        *lk(&rear_attacker.pos) = (0.0, 80.0, -5.0, 0.0, 0.0);
        lk(mobs()).extend([dragon.clone(), front_attacker.clone(), rear_attacker.clone()]);

        let head_hit = mob_damage_source_mitigated(
            &dragon,
            20.0,
            &DamageSource::new("player_attack").with_cause(front_attacker.eid),
            0,
        );
        let body_hit = mob_damage_source_mitigated(
            &dragon,
            20.0,
            &DamageSource::new("player_attack").with_cause(rear_attacker.eid),
            0,
        );
        assert!((head_hit - 20.0).abs() < 1e-4, "head hit pays full damage: {head_hit}");
        assert!((body_hit - 6.0).abs() < 1e-4, "non-head hit pays 20/4 + 1 = 6: {body_hit}");
    }

    #[test]
    fn wave2_explosion_preserves_nether_star_and_destroys_ordinary_drop() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let star_item = name_to_item("nether_star").expect("nether_star item");
        let dirt_item = name_to_item("dirt").expect("dirt item");
        let pos = [500.5, 180.5, 500.5];
        let star_eid = NEXT_EID.fetch_add(1, Ordering::Relaxed);
        let dirt_eid = NEXT_EID.fetch_add(1, Ordering::Relaxed);
        {
            let mut ds = lk(drops());
            ds.push(Drop {
                eid: star_eid,
                x: pos[0] + 0.5,
                y: pos[1],
                z: pos[2],
                item: star_item,
                cnt: 1,
                comps: Vec::new(),
                age: 10,
                target: None,
                thrower: None,
            });
            ds.push(Drop {
                eid: dirt_eid,
                x: pos[0] - 0.5,
                y: pos[1],
                z: pos[2],
                item: dirt_item,
                cnt: 1,
                comps: Vec::new(),
                age: 10,
                target: None,
                thrower: None,
            });
        }
        set_entity_dim(star_eid, DimId::Overworld);
        set_entity_dim(dirt_eid, DimId::Overworld);
        let spec = ExplosionSpec::new(
            DimId::Overworld,
            pos,
            4.0,
            ExplosionInteraction::Tnt,
            DamageSource::new("explosion"),
        );
        let _ = explosion_hurt_entities(&spec, 4.0);
        let surviving: Vec<i32> = lk(drops()).iter().map(|d| d.eid).collect();
        assert!(surviving.contains(&star_eid), "nether star drop must survive explosions");
        assert!(!surviving.contains(&dirt_eid), "ordinary dirt drop must be destroyed by explosion");
        lk(drops()).retain(|d| d.eid != star_eid && d.eid != dirt_eid);
        clear_entity_dim(star_eid);
        clear_entity_dim(dirt_eid);
    }

    #[test]
    fn wave2_warden_melee_and_darkness_pulse_run_on_live_seams() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        let (client, mut rx) = client_pair();
        let client = Arc::new(client);
        *lk(&client.gm) = 0;
        *lk(&client.pos) = (10.0, 80.0, 10.0, 0.0, 0.0, true);
        *lk(&client.hp) = 20.0;
        let warden_id = entity_spec_by_name("warden").expect("warden").id;
        let warden = test_mob_etype(9220, warden_id);
        *lk(&warden.pos) = (12.0, 80.0, 10.0, 0.0, 0.0);
        lk(live_mob_states()).insert(warden.eid, LiveMobState::new(warden_id));

        // 1. Warden darkness pulse at tick 120 grants darkness inside 20-block sphere.
        let prev_tick = TICK.swap(120, Ordering::Relaxed);
        let live_players = [LiveMobPlayer::new(&client)];
        let ctx = MobBehaviorTickCtx {
            dim: DimId::Overworld,
            pos: [12.0, 80.0, 10.0],
            hp: 500.0,
            max_hp: 500.0,
            in_water: false,
            in_rain: false,
            on_fire: false,
            nearest_target: None,
            rng_u64: 1,
        };
        if let Some(reg) = crate::block_registry::breg() {
            let _ = live_mob_behavior_step(&warden, reg, ctx, None, &[], &live_players);
        }
        TICK.store(prev_tick, Ordering::Relaxed);
        let darkness_id = name_to_effect("darkness").expect("darkness effect");
        if crate::block_registry::breg().is_some() {
            assert!(
                lk(&client.effs).iter().any(|e| e.id == darkness_id && e.left > 0),
                "warden darkness pulse at tick 120 must grant darkness to nearby survival player"
            );
        }
        // Drain any 0x76 packet emitted by the pulse.
        while read_packet(&mut rx, Instant::now() + Duration::from_millis(20)).is_some() {}

        // 2. Warden melee deals difficulty-scaled damage (Easy 16 HP) through live_mob_melee.
        let prev_diff = DIFFICULTY.swap(1, Ordering::Relaxed);
        *lk(&client.hp) = 20.0;
        *lk(&client.invulnerable) = 0;
        live_mob_melee(&warden, &client, [12.0, 80.0, 10.0], 3.0, 0.35);
        DIFFICULTY.store(prev_diff, Ordering::Relaxed);
        let hp_after = *lk(&client.hp);
        assert!(
            (hp_after - 4.0).abs() < 1e-4,
            "warden Easy melee must deal 16.0 HP leaving 4.0 HP, got {hp_after}"
        );
    }

    #[test]
    fn wave2_dragon_and_wither_live_bossbars_emit_add_update_and_remove() {
        let _guard = crate::world_guard();
        let _g = CombatGuard::new();
        live_entity_bossbars().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let (client, mut rx) = client_pair();
        let client = Arc::new(client);
        *lk(&client.pos) = (0.0, 80.0, 0.0, 0.0, 0.0, true);
        let wither_id = entity_spec_by_name("wither").expect("wither").id;
        let wither = test_mob_etype(9230, wither_id);
        *lk(&wither.pos) = (10.0, 80.0, 0.0, 0.0, 0.0);
        // The bar's progress is `hp / Attributes.MAX_HEALTH`, so the two health
        // steps are derived from the registry row the sync itself divides by: a
        // literal 300 would saturate at 1.0 against the clean-room fallback row
        // (every entity 20 HP) and the UpdateHealth step would never fire.
        let max_hp = entity_max_health_1211(wither_id).max(1.0);
        *lk(&wither.hp) = max_hp;
        let players = [LiveMobPlayer::new(&client)];

        // Spawn -> Action 0 (Add) with translate key `entity.minecraft.wither` and PURPLE (5).
        sync_live_entity_bossbars(std::slice::from_ref(&wither), &players);
        let (pid, body) = read_packet(&mut rx, Instant::now() + Duration::from_secs(1))
            .expect("wither bossbar Add packet");
        assert_eq!(pid, 0x0a);
        assert_eq!(body[16], 0, "first bossbar action must be Add (0)");
        assert!(
            body.windows(b"entity.minecraft.wither".len())
                .any(|w| w == b"entity.minecraft.wither"),
            "wither bossbar must carry translate key entity.minecraft.wither"
        );

        // Damage -> Action 2 (UpdateHealth) with 0.5 progress.
        *lk(&wither.hp) = max_hp * 0.5;
        sync_live_entity_bossbars(std::slice::from_ref(&wither), &players);
        let (pid, body) = read_packet(&mut rx, Instant::now() + Duration::from_secs(1))
            .expect("wither bossbar UpdateHealth packet");
        assert_eq!(pid, 0x0a);
        assert_eq!(body[16], 2, "health change must emit UpdateHealth (2)");
        let progress = f32::from_be_bytes(body[17..21].try_into().unwrap());
        assert!((progress - 0.5).abs() < 1e-4, "expected 0.5 progress, got {progress}");

        // Death -> Action 1 (Remove).
        *lk(&wither.hp) = 0.0;
        sync_live_entity_bossbars(&[wither], &players);
        let (pid, body) = read_packet(&mut rx, Instant::now() + Duration::from_secs(1))
            .expect("wither bossbar Remove packet");
        assert_eq!(pid, 0x0a);
        assert_eq!(body[16], 1, "dead boss must emit Remove (1)");
    }
}

/// Combat oracles the parity tests drive: a post-hit rider, a registry predicate,
/// The vanilla gate around `sweepingAttack`: any sword (Sweeping Edge not
/// required), `attackStrengthScale > 0.9`, no crit, not sprinting, on ground,
/// and `walkDist - walkDistO < getSpeed()` (`sweeping_attack_gate_moved`).
fn sweeping_attack_gate(charge: f32, on_ground: bool, sprinting: bool, critical: bool) -> bool {
    charge > 0.9 && on_ground && !sprinting && !critical
}
fn sweeping_movement_ok(horizontal_delta: f64, movement_speed: f64) -> bool {
    horizontal_delta < movement_speed
}
fn sweeping_attack_gate_moved(
    charge: f32, on_ground: bool, sprinting: bool, critical: bool,
    horizontal_delta: f64, movement_speed: f64,
) -> bool {
    sweeping_attack_gate(charge, on_ground, sprinting, critical)
        && sweeping_movement_ok(horizontal_delta, movement_speed)
}

#[cfg(test)]
mod combat_oracle_support {
    use super::*;

    /// Bane of Arthropods' post-hit rider (vanilla `DamageEnchantment.doPostAttack`):
    /// Slowness IV (amplifier 3) for a random `20 + nextInt(10 * level)` ticks,
    /// i.e. the inclusive window `20..=(20 + 10 * level)`.
    pub(super) fn bane_slowness_iv(level: i64) -> Option<(i32, i32, i32)> {
        (level >= 1).then(|| (3, 20, 20 + 10 * level as i32))
    }

    /// `instanceof LivingEntity` for the crit predicate: living registry rows are
    /// the ones with health — boats, item frames, minecarts and projectiles carry
    /// none. Armor stands are LivingEntity in vanilla and read true here.
    pub(super) fn entity_is_living(etype: i64) -> bool {
        entity_spec_by_id(etype).is_some_and(|spec| spec.max_health > 0.0)
    }

    /// Vanilla `Player.attack`'s `target.igniteForSeconds(4 * fireAspectLevel)`:
    /// Fire Aspect I burns 80 game ticks (4s), Fire Aspect II 160 (8s).
    pub(super) fn ignite_mob_fire_aspect(eid: i32, level: i64) {
        if level > 0 {
            ignite_mob(eid, fire_aspect_duration_ticks(level).max(0) as u32);
        }
    }

    // ---------- sword sweeping (issue #80) ----------

    /// Vanilla `Player.attack`'s sweep knockback strength (`knockback(0.4F, ...)`).
    pub(super) const SWEEP_KNOCKBACK: f64 = 0.4;
}

/// The vanilla-data combat oracles: the wind-charge burst fixture, the Riptide
/// spin window reader, the mob-loot fallback counter and the Overworld
/// `explode_at` shim. Their only callers are the catalog-backed parity tests, so
/// they carry that gate in one module rather than one item at a time.
#[cfg(all(test, megu_vanilla_data))]
mod combat_vanilla_oracle_support {
    use super::*;

    /// `Explosion.hurtEntities`' knockback arm: `(1 - dist/(power*2))` falloff,
    /// `seenPercent`, the charge's `knockbackMultiplier` and the target's
    /// knockback resistance, applied along the normalized direction to the
    /// target's eye as an additive delta velocity. Vanilla skips entities at the
    /// exact burst center; non-finite inputs scrub to `None`.
    ///
    /// The live burst now reaches this arithmetic through the blast owner
    /// (`explosion_knockback_impulse` + `spec.knockback_multiplier`), so this
    /// stand-alone form is the fixture oracle for the wind-charge numbers rather
    /// than a second production path.
    pub(super) fn evaluate_wind_charge_burst(
        kind: WindChargeKind,
        impact: [f64; 3],
        target_pos: [f64; 3],
        target_eye_y: f64,
        seen_percent: f64,
        knockback_resist: f64,
    ) -> Option<[f64; 3]> {
        let profile = wind_charge_profile(kind);
        if !impact.iter().all(|v| v.is_finite())
            || !target_pos.iter().all(|v| v.is_finite())
            || !target_eye_y.is_finite()
            || !seen_percent.is_finite()
            || !knockback_resist.is_finite()
        {
            return None;
        }
        let d = [
            target_pos[0] - impact[0],
            target_eye_y - impact[1],
            target_pos[2] - impact[2],
        ];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let reach = profile.radius * 2.0;
        if dist <= 1e-9 || dist / reach > 1.0 || seen_percent <= 0.0 {
            return None;
        }
        let strength = (1.0 - dist / reach)
            * seen_percent.clamp(0.0, 1.0)
            * profile.knockback_multiplier
            * (1.0 - knockback_resist.clamp(0.0, 1.0));
        Some([
            d[0] / dist * strength,
            d[1] / dist * strength,
            d[2] / dist * strength,
        ])
    }

    /// The spin-attack window a Riptide launch armed for `eid`, in game ticks.
    pub(super) fn spin_attack_ticks_left(eid: i32) -> u64 {
        let now = TICK_IDX.load(Ordering::Relaxed);
        lk(riptide_spin())
            .get(&eid)
            .map_or(0, |until| {
                until.saturating_sub(now) * u64::from(GAME_TICKS_PER_TICK)
            })
    }

    /// How many entity rolls had to use the data-less fallback. The fallback fixture
    /// reads it to prove the data-less path stayed reachable; a status surface reads
    /// [`MOB_LOOT_FALLBACKS`] directly.
    pub(crate) fn mob_loot_fallback_count() -> u64 {
        MOB_LOOT_FALLBACKS.load(Ordering::Relaxed)
    }

    /// `explode_at` for callers that predate per-entity dimensions: the blast
    /// lands in the Overworld, the dimension they always assumed.
    pub(super) fn explode_at(ex: f64, ey: f64, ez: f64, power: f64) {
        explode_at_dim(DimId::Overworld, ex, ey, ez, power);
    }

}

#[cfg(test)]
mod p5a_parity_tests {
    use super::combat_oracle_support::*;
    use super::*;

    /// Restores the fire map and tick clock around a test so eids and tick
    /// counts cannot collide between cases.
    struct FireGuard {
        time: u64,
    }
    impl FireGuard {
        fn new() -> Self {
            Self {
                time: TICK_IDX.swap(0, Ordering::Relaxed),
            }
        }
    }
    impl std::ops::Drop for FireGuard {
        fn drop(&mut self) {
            TICK_IDX.store(self.time, Ordering::Relaxed);
            lk(mob_fire_ticks()).clear();
        }
    }

    fn mob(eid: i32, etype: i64) -> Mob {
        Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((0.0, 64.0, 0.0, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        }
    }

    // #78 — Fire Aspect's burn lands on the dedicated map store, never on the
    // creeper's fuse countdown or the sunlight-burn field.
    #[test]
    fn p5a_parity_fire_aspect_never_touches_creeper_fuse() {
        let _guard = crate::world_guard();
        let _g = FireGuard::new();
        let creeper = mob(4243, name_to_etype("creeper").unwrap());
        *lk(&creeper.fuse) = 7;
        ignite_mob_fire_aspect(creeper.eid, 1);
        assert_eq!(
            mob_fire_ticks_of(creeper.eid),
            fire_aspect_duration_ticks(1) as u32
        );
        assert_eq!(
            mob_fire_ticks_of(creeper.eid),
            server_ticks(80) as u32,
            "Fire Aspect I is 4s"
        );
        ignite_mob_fire_aspect(creeper.eid, 2);
        assert_eq!(
            mob_fire_ticks_of(creeper.eid),
            server_ticks(160) as u32,
            "Fire Aspect II is 8s"
        );
        assert_eq!(*lk(&creeper.fuse), 7, "fuse untouched");
        assert_eq!(*lk(&creeper.fire_ticks), 0, "sunlight field untouched");
        ignite_mob_fire_aspect(creeper.eid, 0);
        assert_eq!(
            mob_fire_ticks_of(creeper.eid),
            server_ticks(160) as u32,
            "no Fire Aspect keeps the running burn"
        );
        ignite_mob_fire_aspect(creeper.eid, 1);
        assert_eq!(
            mob_fire_ticks_of(creeper.eid),
            server_ticks(160) as u32,
            "Entity.igniteForTicks never shortens an active longer burn"
        );
    }

    #[test]
    fn v1211_shield_default_durability_is_336() {
        let _guard = crate::world_guard();
        let (c, _r) = crate::effect_tests::client_pair();
        let c = Arc::new(c);
        let sh = name_to_item("shield").unwrap();
        lk(&c.inv).insert(45, (sh, 1, Vec::new()));
        damage_shield_attempts(&c, 335);
        assert_eq!(
            comp_varint(&lk(&c.inv).get(&45).unwrap().2, COMP_DAMAGE),
            Some(335),
            "Items.SHIELD (durability 336) survives 335 durability damage"
        );
        damage_shield_attempts(&c, 1);
        assert!(
            !lk(&c.inv).contains_key(&45),
            "Items.SHIELD breaks at 336 durability damage, not 337"
        );
    }

    #[test]
    fn v1211_explosion_difficulty_scaling_matches_player_hurt() {
        let _guard = crate::world_guard();
        let prev = DIFFICULTY.load(Ordering::Relaxed);
        DIFFICULTY.store(0, Ordering::Relaxed);
        assert_eq!(diff_expl_dmg(10.0), 0.0);
        DIFFICULTY.store(1, Ordering::Relaxed);
        assert_eq!(diff_expl_dmg(10.0), 6.0);
        assert_eq!(diff_expl_dmg(1.0), 1.0);
        DIFFICULTY.store(2, Ordering::Relaxed);
        assert_eq!(diff_expl_dmg(10.0), 10.0);
        DIFFICULTY.store(3, Ordering::Relaxed);
        assert_eq!(diff_expl_dmg(10.0), 15.0);
        DIFFICULTY.store(prev, Ordering::Relaxed);
    }

    // #78 — burn damage pays 1hp every 20 game ticks, skips the fire-immune
    // family, decrements to zero, and water/rain extinguishes.
    #[test]
    fn p5a_parity_mob_fire_ticks_decrement_damage_and_extinguish() {
        let _guard = crate::world_guard();
        let _g = FireGuard::new();
        let eid = 4244;
        // Vanilla `Entity.baseTick` deals 1 HP whenever `remainingFireTicks % 20 == 0`
        // before decrementing: starting at 80 ticks burns on tick 1 (80 -> 79),
        // stays quiet across 79..=61, and burns again at 60 -> 59 (tick 21).
        ignite_mob(eid, server_ticks(80) as u32);
        let burn_interval = server_ticks(MOB_BURN_TICK_GT);
        assert!(tick_mob_fire(eid, 1, false, false), "tick 1 (remaining=80)");
        for tick in 2..=burn_interval {
            assert!(!tick_mob_fire(eid, tick, false, false), "tick {tick}");
        }
        assert_eq!(mob_fire_ticks_of(eid), server_ticks(80) as u32 - burn_interval as u32);
        assert!(tick_mob_fire(eid, burn_interval + 1, false, false), "tick 21 (remaining=60)");
        assert_eq!(
            mob_fire_ticks_of(eid),
            server_ticks(80) as u32 - burn_interval as u32 - 1
        );

        // Fire-immune mobs (blaze, ghast, magma_cube, strider, wither,
        // wither_skeleton, zombified_piglin, warden, ender_dragon...) still
        // burn down on the clock but take no damage.
        ignite_mob(eid, server_ticks(80) as u32);
        assert!(!tick_mob_fire(eid, burn_interval * 2, true, false));
        assert_eq!(mob_fire_ticks_of(eid), server_ticks(80) as u32 - 1);

        // Water (or rain) clears the whole burn before the next decrement.
        assert!(mob_fire_ticks_of(eid) > 0);
        assert!(!tick_mob_fire(eid, burn_interval * 3, false, true));
        assert_eq!(mob_fire_ticks_of(eid), 0);
        extinguish_mob_fire(eid);

        // The burn decrements cleanly to zero and the entry is dropped.
        ignite_mob(eid, 1);
        assert!(!tick_mob_fire(eid, burn_interval * 4 + 1, false, false));
        assert_eq!(mob_fire_ticks_of(eid), 0);
        assert!(lk(mob_fire_ticks()).get(&eid).is_none());
    }

    // #78 — the immune list keeps covering the vanilla fireImmune family.
    #[test]
    fn p5a_parity_fire_immune_family_matches_vanilla() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        for name in [
            "blaze", "ghast", "magma_cube", "strider", "wither", "wither_skeleton",
            "zombified_piglin", "warden", "ender_dragon", "shulker", "vex", "zoglin",
        ] {
            assert!(
                mob_fire_immune(name_to_etype(name).unwrap()),
                "{name} must be fire immune"
            );
        }
        for name in ["creeper", "zombie", "skeleton", "cow", "spider"] {
            assert!(
                !mob_fire_immune(name_to_etype(name).unwrap()),
                "{name} burns"
            );
        }
    }

    // #79 — every gate of the vanilla crit predicate, and a clean falling blow.
    #[test]
    fn p5a_parity_vanilla_critical_hit_all_gates() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        let clean = CritContext {
            attack_charge: 1.0,
            fall_distance: 0.5,
            target_is_living: true,
            ..Default::default()
        };
        assert!(is_vanilla_critical_hit(&clean));
        assert!(!is_vanilla_critical_hit(&CritContext {
            attack_charge: 0.9,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            fall_distance: 0.0,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            on_ground: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            on_climbable: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            in_water: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            has_blindness: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            is_passenger: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            is_sprinting: true,
            ..clean
        }));
        assert!(!is_vanilla_critical_hit(&CritContext {
            target_is_living: false,
            ..clean
        }));
        // Gliding bars nothing: vanilla's predicate never reads `fallFlying`, so
        // an elytra crit is legal. The removed term rejected it.
        assert!(melee_critical_allowed(
            1.0, false, true, true, false, false, false, false
        ));
        // Vanilla's `instanceof LivingEntity` gate: boats, item frames,
        // minecarts and other non-living targets can never be crit; armor
        // stands are LivingEntity in vanilla and *can*.
        for name in ["boat", "item_frame", "glow_item_frame", "chest_minecart", "arrow"] {
            assert!(
                !entity_is_living(name_to_etype(name).unwrap()),
                "{name} is not a living crit target"
            );
        }
        for name in ["zombie", "armor_stand", "wither", "bee"] {
            assert!(
                entity_is_living(name_to_etype(name).unwrap()),
                "{name} is a living crit target"
            );
        }
    }

    fn crit_ctx(charge: f32, grounded: bool, falling: bool) -> bool {
        is_vanilla_critical_hit(&CritContext {
            attack_charge: charge,
            fall_distance: if falling { 0.5 } else { 0.0 },
            on_ground: grounded,
            target_is_living: true,
            ..Default::default()
        })
    }

    // #79 — the ×1.5 lands on the charge-scaled base before the enchant bonus,
    // exactly the order vanilla's `Player.attack` computes f and f1.
    #[test]
    fn p5a_parity_crit_multiplies_scaled_base_only() {
        let base = 7.0f32; // diamond sword
        let sharp = 1.5f32; // sharpness III bonus
        // Full charge crit: (7 * 1.0) * 1.5 + 1.5 = 12.0, not (7 + 1.5) * 1.5.
        assert_eq!(melee_hit_damage(base, sharp, 1.0, true), 12.0);
        // Same blow without crit: 7 + 1.5 = 8.5.
        assert_eq!(melee_hit_damage(base, sharp, 1.0, false), 8.5);
        // Half charge: base pays the 0.2 + 0.8*c^2 scale, the enchant bonus
        // pays a bare charge factor and is never crit-multiplied.
        let dmg = melee_hit_damage(base, sharp, 0.5, true);
        let expected = 7.0 * (0.2 + 0.8 * 0.25) * 1.5 + 1.5 * 0.5;
        assert!((dmg - expected).abs() < 1e-5, "{dmg} vs {expected}");
        assert!(crit_ctx(1.0, false, true));
        assert!(!crit_ctx(1.0, true, true));
    }

    // #80 — the unenchanted sword still sweeps for 1.0, and levels I..III use
    // the exact `1 + base * lvl/(lvl+1)` vanilla formula.
    #[test]
    fn p5a_parity_sweeping_edge_formula() {
        for (base, expected) in [(1.0f32, [1.0, 1.5, 1.666_666_7, 1.75]),
                                (7.0f32, [1.0, 4.5, 5.666_666_5, 6.25]),
                                (10.0f32, [1.0, 6.0, 7.666_666_5, 8.5])]
        {
            for (level, want) in expected.iter().enumerate() {
                let got = sweeping_edge_damage(level as i32, base);
                assert!(
                    (got - want).abs() < 1e-5,
                    "level {level} base {base}: {got} vs {want}"
                );
            }
        }
        assert_eq!(sweeping_edge_damage(0, 7.0), 1.0);
    }

    // #80 — sweep requires a charged, grounded, non-crit, non-sprint sword hit
    // plus the walking-speed cap and the 0.4 knockback constant.
    #[test]
    fn p5a_parity_sweeping_gate_speed_and_knockback() {
        assert!(sweeping_attack_gate(0.95, true, false, false));
        assert!(!sweeping_attack_gate(0.9, true, false, false));
        assert!(!sweeping_attack_gate(0.95, false, false, false));
        assert!(!sweeping_attack_gate(0.95, true, true, false));
        assert!(!sweeping_attack_gate(0.95, true, false, true));
        assert!(sweeping_movement_ok(0.05, 0.1));
        assert!(!sweeping_movement_ok(0.1, 0.1));
        assert!(!sweeping_movement_ok(0.2, 0.1));
        assert_eq!(SWEEP_KNOCKBACK, 0.4);
        // Geometry through the live `sweeping_attack`: a neighbour inside the
        // 1.0/0.25 inflated target box *and* within `sqrt(9)` of the attacker takes the
        // hit. `Player.attack` measures each candidate from the attacker, so the
        // candidate's own center is what has to be close — not the primary target's.
        let target = PlayerAabb {
            min: [3.0, 64.0, 3.0],
            max: [4.0, 65.0, 4.0],
        };
        let near = PlayerAabb {
            min: [2.2, 64.0, 2.2],
            max: [2.8, 65.0, 2.8],
        };
        let far = PlayerAabb {
            min: [8.0, 64.0, 3.0],
            max: [9.0, 65.0, 4.0],
        };
        let sweep = sweeping_attack(
            0.95, true, false, false,
            [2.0, 64.0, 1.0], target, near, 7.0, 0,
        );
        assert!(sweep.eligible);
        assert_eq!(sweep.damage, 1.0, "unenchanted sweep pays exactly 1.0");
        // A candidate outside the inflated target box is never swept.
        assert!(!sweeping_attack(
            0.95, true, false, false,
            [2.0, 64.0, 1.0], target, far, 7.0, 0,
        )
        .eligible);
        // An attacker farther than sqrt(9.0) from the candidate never sweeps.
        assert!(!sweeping_attack(
            0.95, true, false, false,
            [3.5, 64.0, -1.5], target, near, 7.0, 0,
        )
        .eligible);
        // A crit blocks the sweep; so does sprinting or a short charge.
        for (sprint, crit, charge) in [(true, false, 0.95), (false, true, 0.95), (false, false, 0.85)] {
            assert!(!sweeping_attack(
                charge, true, sprint, crit,
                [2.0, 64.0, 1.0], target, near, 7.0, 3,
            )
            .eligible);
        }
    }

    // #81 — Smite's undead family: every tag member pays +2.5/level.
    #[test]
    fn p5a_parity_smite_covers_full_undead_family() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut smite_v = Vec::new();
        comp_set(
            &mut smite_v,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(ENCHANT_SMITE, 5)], true),
        );
        for name in [
            "zombie", "zombie_villager", "husk", "drowned", "zombified_piglin",
            "zoglin", "skeleton", "stray", "bogged", "wither_skeleton",
            "skeleton_horse", "zombie_horse", "phantom", "wither",
        ] {
            let etype = name_to_etype(name).unwrap();
            assert!(enchantment_targets_undead(etype), "{name}");
            assert_eq!(typed_damage_bonus(&smite_v, etype), 12.5, "{name} smite V");
        }
        for name in ["spider", "creeper", "zoglin_piglin_unknown", "cow", "piglin"] {
            let Some(etype) = name_to_etype(name) else { continue };
            assert!(!enchantment_targets_undead(etype), "{name}");
            assert_eq!(typed_damage_bonus(&smite_v, etype), 0.0, "{name}");
        }
        // The live path's own enchant_level id for smite is 34.
        assert_eq!(enchant_id("minecraft:smite"), Some(34));
    }

    // #81 — Bane's arthropod family plus the Slowness IV rider.
    #[test]
    fn p5a_parity_bane_covers_arthropods_and_slowness_iv() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut bane_iii = Vec::new();
        comp_set(
            &mut bane_iii,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(ENCHANT_BANE_OF_ARTHROPODS, 3)], true),
        );
        for name in ["spider", "cave_spider", "silverfish", "endermite", "bee"] {
            let etype = name_to_etype(name).unwrap();
            assert!(enchantment_targets_arthropod(etype), "{name}");
            assert_eq!(typed_damage_bonus(&bane_iii, etype), 7.5, "{name} bane III");
        }
        assert!(!enchantment_targets_arthropod(name_to_etype("zombie").unwrap()));
        assert_eq!(bane_slowness_iv(0), None);
        assert_eq!(bane_slowness_iv(1), Some((3, 20, 30)));
        assert_eq!(bane_slowness_iv(2), Some((3, 20, 40)));
        assert_eq!(bane_slowness_iv(5), Some((3, 20, 70)));
        // Amplifier 3 is vanilla's Slowness IV on the internal wire too.
        assert_eq!(name_to_effect("slowness"), Some(1));
        assert_eq!(enchant_id("minecraft:bane_of_arthropods"), Some(1));
    }

    // #81 — Impaling's aquatic family (vanilla `#minecraft:sensitive_to_impaling`).
    #[test]
    fn p5a_parity_impaling_covers_full_aquatic_family() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut impaling_ii = Vec::new();
        comp_set(
            &mut impaling_ii,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(ENCHANT_IMPALING, 2)], true),
        );
        for name in [
            "cod", "salmon", "pufferfish", "tropical_fish", "squid", "glow_squid",
            "dolphin", "turtle", "guardian", "elder_guardian", "axolotl", "tadpole",
        ] {
            let etype = name_to_etype(name).unwrap();
            assert!(enchantment_targets_aquatic(etype), "{name}");
            assert_eq!(typed_damage_bonus(&impaling_ii, etype), 5.0, "{name} impaling II");
        }
        for name in ["drowned", "frog", "guardian_z"] {
            let Some(etype) = name_to_etype(name) else { continue };
            assert!(!enchantment_targets_aquatic(etype), "{name}");
        }
        // The live formula is type-gated: an Impaling II trident pays nothing
        // against a target outside `#minecraft:sensitive_to_impaling`.
        let cow = name_to_etype("cow").unwrap();
        assert_eq!(typed_damage_bonus(&impaling_ii, cow), 0.0, "impaling is aquatic-only");
        // Drowned is undead (Smite), not aquatic — the families stay disjoint.
        let drowned = name_to_etype("drowned").unwrap();
        assert!(!enchantment_targets_aquatic(drowned));
        assert!(enchantment_targets_undead(drowned));
        assert_eq!(enchant_id("minecraft:impaling"), Some(15));
    }

    // #78 + #81 — a sword-level Fire Aspect hit on a fire-immune mob records
    // the burn but pays no damage, matching the melee gate.
    #[test]
    fn p5a_parity_fire_aspect_immune_mob_records_no_damage() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        let _guard = crate::world_guard();
        let _g = FireGuard::new();
        let blaze = name_to_etype("blaze").unwrap();
        ignite_mob_fire_aspect(4245, 1);
        assert_eq!(mob_fire_ticks_of(4245), server_ticks(80) as u32);
        assert!(mob_fire_immune(blaze));
        for tick in 1..=server_ticks(40) {
            assert!(!tick_mob_fire(4245, tick, mob_fire_immune(blaze), false));
        }
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod vanilla_combat2_tests {
    use super::effect_tests::client_pair;
    use super::*;
    use super::combat_vanilla_oracle_support::*;

    /// Restores every global a test in this lane can touch.
    struct LaneGuard {
        tick: u64,
        raining: u64,
        thundering: u64,
        blocks: Vec<(DimId, i32, i32, i32, u32)>,
    }
    impl LaneGuard {
        fn new() -> Self {
            Self {
                tick: TICK_IDX.load(Ordering::Relaxed),
                raining: RAINING.load(Ordering::Relaxed),
                thundering: THUNDERING.load(Ordering::Relaxed),
                blocks: Vec::new(),
            }
        }
        fn set_block(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            if self
                .blocks
                .iter()
                .all(|b| !(b.0 == dim && b.1 == x && b.2 == y && b.3 == z))
            {
                self.blocks.push((dim, x, y, z, block_at_dim(dim, x, y, z)));
            }
            set_block_dim(dim, x, y, z, st);
        }
    }
    impl std::ops::Drop for LaneGuard {
        fn drop(&mut self) {
            TICK_IDX.store(self.tick, Ordering::Relaxed);
            RAINING.store(self.raining, Ordering::Relaxed);
            THUNDERING.store(self.thundering, Ordering::Relaxed);
            for (dim, x, y, z, st) in self.blocks.drain(..) {
                set_block_dim(dim, x, y, z, st);
            }
            lk(clients())
                .retain(|c| c.eid != 4242);
            lk(arrows())
                .retain(|a| a.eid != 99901);
            lk(drops())
                .retain(|d| d.item != 9999);
            lk(riptide_spin()).remove(&4242);
            lk(trident_returning())
                .remove(&99901);
            lk(trident_seen())
                .remove(&99901);
        }
    }

    fn shield_ctx() -> ShieldAttackCtx {
        ShieldAttackCtx {
            cooldown_active: false,
            unblockable: false,
            look: [0.0, 1.0],
            to_attacker: [0.0, 1.0],
            attacker_can_disable: false,
            damage: 5.0,
        }
    }

    // ---------- Wind Charge ----------

    #[test]
    fn vanilla_combat2_wind_charge_profiles() {
        let p = wind_charge_profile(WindChargeKind::Player);
        assert_eq!(p.radius, 1.2);
        assert_eq!(p.knockback_multiplier, 1.22);
        assert_eq!(p.direct_hit_damage, 1.0);
        let b = wind_charge_profile(WindChargeKind::Breeze);
        assert_eq!(b.radius, 3.0);
        assert_eq!(b.knockback_multiplier, 1.0);
        assert_eq!(b.direct_hit_damage, 1.0);
    }

    #[test]
    fn vanilla_combat2_wind_charge_launch_math() {
        // Impact at origin, target eye 1m up => dir (0,1,0), dist 1.
        // strength = (1 - 1/2.4) * 1.0 * 1.22 = 0.711666...
        let dv = evaluate_wind_charge_burst(
            WindChargeKind::Player,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            1.0,
            1.0,
            0.0,
        )
        .unwrap();
        let want = (1.0 - 1.0 / 2.4) * 1.22;
        assert!((dv[1] - want).abs() < 1e-9, "{:?} vs {want}", dv);
        assert!(dv[0].abs() < 1e-9 && dv[2].abs() < 1e-9);
        // Breeze: same geometry, reach 6.0, mult 1.0.
        let dv = evaluate_wind_charge_burst(
            WindChargeKind::Breeze,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            1.0,
            1.0,
            0.0,
        )
        .unwrap();
        let want = 1.0 - 1.0 / 6.0;
        assert!((dv[1] - want).abs() < 1e-9);
        // seen-percent and knockback resistance both scale the launch.
        let half_seen = evaluate_wind_charge_burst(
            WindChargeKind::Player,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            1.0,
            0.5,
            0.0,
        )
        .unwrap();
        let player_want = (1.0 - 1.0 / 2.4) * 1.22 * 0.5;
        assert!((half_seen[1] - player_want).abs() < 1e-9);
        let resisted = evaluate_wind_charge_burst(
            WindChargeKind::Player,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            1.0,
            1.0,
            1.0,
        )
        .unwrap();
        assert_eq!(resisted, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn vanilla_combat2_wind_charge_edges_scrub_nonfinite() {
        // Exact center: vanilla skips.
        assert_eq!(
            evaluate_wind_charge_burst(
                WindChargeKind::Player,
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                1.0,
                1.0,
                0.0,
            ),
            None
        );
        // Out of reach (dist > radius*2).
        assert_eq!(
            evaluate_wind_charge_burst(
                WindChargeKind::Player,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                2.5,
                1.0,
                0.0,
            ),
            None
        );
        // Exactly at the reach boundary the falloff hits zero.
        assert_eq!(
            evaluate_wind_charge_burst(
                WindChargeKind::Player,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                2.4,
                1.0,
                0.0,
            ),
            Some([0.0, 0.0, 0.0])
        );
        // Zero visibility.
        assert_eq!(
            evaluate_wind_charge_burst(
                WindChargeKind::Player,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                1.0,
                0.0,
                0.0,
            ),
            None
        );
        // Non-finite inputs are scrubbed, never propagated.
        for (impact, pos, eye, seen, kbr) in [
            ([f64::NAN, 0.0, 0.0], [0.0; 3], 1.0, 1.0, 0.0),
            ([0.0; 3], [f64::INFINITY, 0.0, 0.0], 1.0, 1.0, 0.0),
            ([0.0; 3], [0.0; 3], f64::NAN, 1.0, 0.0),
            ([0.0; 3], [0.0; 3], 1.0, f64::NAN, 0.0),
            ([0.0; 3], [0.0; 3], 1.0, 1.0, f64::NEG_INFINITY),
        ] {
            assert_eq!(
                evaluate_wind_charge_burst(
                    WindChargeKind::Player,
                    impact,
                    pos,
                    eye,
                    seen,
                    kbr
                ),
                None
            );
        }
    }

    #[test]
    fn vanilla_combat2_wind_charge_fall_reset() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        *lk(&c.fall_from) = 120.0;
        wind_charge_reset_fall(&c, 64.5);
        assert_eq!(*lk(&c.fall_from), 64.5);
        // Non-finite burst heights never corrupt the fall baseline.
        wind_charge_reset_fall(&c, f64::NAN);
        assert_eq!(*lk(&c.fall_from), 64.5);
    }

    #[test]
    fn vanilla_combat2_wind_charge_redstone_triggers() {
        let _guard = crate::world_guard();
        let mut g = LaneGuard::new();
        let d = DimId::Overworld;
        // Toggleable: lever, button, bell, wooden door, trapdoor, fence gate.
        for (i, name) in [
            "lever",
            "stone_button",
            "bell",
            "oak_door",
            "oak_trapdoor",
            "oak_fence_gate",
        ]
        .iter()
        .enumerate()
        {
            let Some(st) = name_to_state(name) else { continue };
            let (x, y, z) = (9400 + i as i32 * 4, 200, 0);
            g.set_block(d, x, y, z, st);
            assert!(
                wind_charge_trigger_at(d, x, y, z),
                "{name} should trigger"
            );
            if *name == "bell" {
                let shaking = bell_block_entities()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(d, x, y, z))
                    .is_some_and(|b| b.shaking);
                assert!(shaking, "bell should have rung (shaking=true)");
            } else {
                assert_ne!(
                    block_at_dim(d, x, y, z),
                    st,
                    "{name} state should have flipped"
                );
            }
        }
        // Iron variants: never move.
        for (i, name) in ["iron_door", "iron_trapdoor"].iter().enumerate() {
            let Some(st) = name_to_state(name) else { continue };
            let (x, y, z) = (9500 + i as i32 * 4, 200, 0);
            g.set_block(d, x, y, z, st);
            assert!(
                !wind_charge_trigger_at(d, x, y, z),
                "{name} must not trigger"
            );
            assert_eq!(block_at_dim(d, x, y, z), st);
        }
        // A redstone-held oak door never moves either, and the hold comes from
        // a real signal: `DoorBlock.neighborChanged` owns `POWERED` through the
        // live pass, and the door's wind-charge arm bails on that latch. A
        // poked `powered=true` would be reconciled away before the burst.
        if let (Some(st), Some(power)) = (
            name_to_state("oak_door"),
            name_to_state("redstone_block"),
        ) {
            let reg = breg().unwrap();
            g.set_block(d, 9508, 200, 0, reg.with_prop(st, "half", "lower"));
            g.set_block(d, 9509, 200, 0, power);
            let latched = block_at_dim(d, 9508, 200, 0);
            assert_eq!(
                reg.get_prop(latched, "powered").as_deref(),
                Some("true"),
                "the live pass latches POWERED from the adjacent redstone block"
            );
            assert!(
                !wind_charge_trigger_at(d, 9508, 200, 0),
                "oak_door must not trigger"
            );
            assert_eq!(block_at_dim(d, 9508, 200, 0), latched);
        }
        // The lever is itself the power source — a burst still pulls it off.
        if let Some(st) = name_to_state("lever") {
            let st = breg().unwrap().with_prop(st, "powered", "true");
            g.set_block(d, 9600, 200, 0, st);
            assert!(wind_charge_trigger_at(d, 9600, 200, 0));
            let st2 = block_at_dim(d, 9600, 200, 0);
            assert_eq!(
                breg().unwrap().get_prop(st2, "powered").as_deref(),
                Some("false")
            );
        }
    }

    #[test]
    fn vanilla_combat2_wind_charge_door_flips_both_halves() {
        let _guard = crate::world_guard();
        let mut g = LaneGuard::new();
        let d = DimId::Overworld;
        let Some(lower) = name_to_state("oak_door") else { return };
        let reg = breg().unwrap();
        let lower = reg.with_prop(lower, "half", "lower");
        let upper = reg.with_prop(lower, "half", "upper");
        g.set_block(d, 9600, 200, 0, lower);
        g.set_block(d, 9600, 201, 0, upper);
        assert!(wind_charge_trigger_at(d, 9600, 200, 0));
        // Both halves carry `open=true` after one burst.
        for y in [200, 201] {
            let st = block_at_dim(d, 9600, y, 0);
            assert_eq!(reg.get_prop(st, "open").as_deref(), Some("true"), "half at y={y}");
        }
    }

    #[test]
    fn vanilla_combat2_wind_charge_burst_launches_and_resets() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, mut r) = client_pair();
        *lk(&c.fall_from) = 200.0;
        {
            let mut p = lk(&c.pos);
            p.0 = 0.0;
            p.1 = 70.0;
            p.2 = 1.5; // 1.5 blocks north of the burst
        }
        let c = Arc::new(c);
        lk(clients())
            .push(c.clone());
        wind_charge_burst(DimId::Overworld, WindChargeKind::Player, [0.0, 70.0, 0.0], 4242);
        // Thrower fall baseline snapped to the burst Y.
        assert_eq!(
            *lk(&c.fall_from),
            70.0
        );
        // The launch rides in this viewer's `ClientboundExplodePacket` as an
        // additive impulse, not as a velocity-replacing 0x5a packet.
        let dl = Instant::now() + Duration::from_secs(1);
        let mut saw_burst = false;
        while let Some((id, body)) = read_packet(&mut r, dl) {
            if id == 0x20 {
                let mut cursor = &body[28..];
                assert_eq!(read_varint(&mut cursor), Some(0), "no cells break");
                assert!(cursor.len() >= 12, "motion vector is present");
                let vy = f32::from_be_bytes(cursor[4..8].try_into().unwrap());
                let vz = f32::from_be_bytes(cursor[8..12].try_into().unwrap());
                assert!(vz > 0.0, "burst pushes away from impact, vz={vz}");
                assert_ne!(vy, 0.0);
                saw_burst = true;
                break;
            }
        }
        assert!(saw_burst, "expected a 0x20 explosion packet");
    }

    // ---------- shield ----------

    #[test]
    fn vanilla_combat2_shield_arc_front_180() {
        // Look = +Z. Sweep the attacker around the full circle in 15° steps.
        for deg in (0..360).step_by(15) {
            if deg == 90 || deg == 270 {
                continue; // exact flank covered below with exact vectors
            }
            let rad = (deg as f64).to_radians();
            let mut ctx = shield_ctx();
            ctx.to_attacker = [rad.sin(), rad.cos()];
            let blocked = evaluate_shield_block(&ctx).blocked;
            let ang = (deg as f64).min(360.0 - deg as f64);
            // dot(look, to) = cos(angle from +Z); strictly > 0 inside the
            // open 180° front hemisphere (|angle| < 90).
            assert_eq!(blocked, ang < 90.0, "deg={deg}");
        }
        // Exactly at the 90° flank: dot == 0, not blocked (strict inequality).
        let mut ctx = shield_ctx();
        ctx.to_attacker = [1.0, 0.0];
        assert!(!evaluate_shield_block(&ctx).blocked);
        ctx.to_attacker = [-1.0, 0.0];
        assert!(!evaluate_shield_block(&ctx).blocked);
        // Directly behind: dot < 0.
        ctx.to_attacker = [0.0, -1.0];
        assert!(!evaluate_shield_block(&ctx).blocked);
    }

    /// `LivingEntity.isDamageSourceBlocked` (`btn.f` offsets 0..126) has no
    /// raise-time input at all: a shield that is `isBlocking()` blocks on its
    /// first tick. The removed five-tick warmup rejected that hit.
    #[test]
    fn vanilla_combat2_shield_blocks_without_a_raise_warmup() {
        let ctx = shield_ctx();
        assert!(evaluate_shield_block(&ctx).blocked);
    }

    #[test]
    fn vanilla_combat2_shield_cooldown_and_unblockable() {
        let mut ctx = shield_ctx();
        ctx.cooldown_active = true;
        assert!(!evaluate_shield_block(&ctx).blocked);
        ctx.cooldown_active = false;
        ctx.unblockable = true;
        assert!(!evaluate_shield_block(&ctx).blocked);
    }

    #[test]
    fn vanilla_combat2_shield_axe_disable_100_ticks() {
        let _guard = crate::world_guard();
        // `ItemTags.AXES` / `ItemTags.SWORDS` come from the enabled packs, so the class
        // membership the melee caller reads has to be mounted here.
        load_datapacks();
        // `LivingEntity.canDisableShield` is `getMainHandItem().getItem()
        // instanceof AxeItem`; the melee caller derives it from the held tool
        // kind (`TOOL_KIND_AXE`).
        assert_eq!(
            vanilla_tool_kind(name_to_item("diamond_axe").unwrap()),
            TOOL_KIND_AXE
        );
        assert_eq!(
            vanilla_tool_kind(name_to_item("diamond_sword").unwrap()),
            TOOL_KIND_SWORD
        );
        assert_eq!(vanilla_tool_kind(name_to_item("stick").unwrap()), TOOL_KIND_NONE);
        // `Player.blockedByShield` calls `disableShield` outright: every blocked
        // main-hand-axe hit arms the full 100-tick cooldown, with no roll.
        let mut ctx = shield_ctx();
        ctx.attacker_can_disable = true;
        for _ in 0..64 {
            assert_eq!(evaluate_shield_block(&ctx).disable_ticks, Some(100));
        }
        // No axe in the main hand: the block never disables.
        let ctx = shield_ctx();
        assert_eq!(evaluate_shield_block(&ctx).disable_ticks, None);
        // A hit the shield does not block arms nothing.
        let mut ctx = shield_ctx();
        ctx.attacker_can_disable = true;
        ctx.to_attacker = [0.0, -1.0];
        let eval = evaluate_shield_block(&ctx);
        assert!(!eval.blocked);
        assert_eq!(eval.disable_ticks, None);
    }

    /// Puts a mob's main-hand stack in the live equipment map the melee caller
    /// reads, so the shield-disable answer follows the loadout and not the type.
    fn seat_mob_main_hand(mob: &Mob, item: &str) {
        let mut equipment = EntityEquipment::default();
        if let Some(id) = name_to_item(item) {
            equipment.set(EquipmentSlot::MainHand, (id, 1u8, Vec::new()));
        }
        lk(mob_equipment()).insert(mob.eid, equipment);
    }

    /// An empty main hand: an `EntityEquipment` with no main-hand stack.
    fn clear_mob_main_hand(mob: &Mob) {
        lk(mob_equipment()).insert(mob.eid, EntityEquipment::default());
    }

    /// `LivingEntity.canDisableShield` (`btn.fK`) is
    /// `getMainHandItem().getItem() instanceof AxeItem`, so an axe in the main
    /// hand disables and anything else does not — regardless of the mob type.
    /// `Warden.canDisableShield` (`cmb.fK`) is the jar's only override and
    /// returns `true` with an empty hand.
    #[test]
    fn vanilla_combat2_shield_disable_follows_the_main_hand_axe() {
        let _guard = crate::world_guard();
        // The axe class comes from `#minecraft:axes`, so the packs must be mounted.
        load_datapacks();
        let piglin = p1_combat_tests::test_mob_etype(9101, name_to_etype("piglin").unwrap());
        let vindicator = p1_combat_tests::test_mob_etype(9102, name_to_etype("vindicator").unwrap());
        let warden = p1_combat_tests::test_mob_etype(9103, name_to_etype("warden").unwrap());
        let unseated = p1_combat_tests::test_mob_etype(9104, name_to_etype("vindicator").unwrap());
        for mob in [&piglin, &vindicator, &warden, &unseated] {
            lk(mobs()).push(Arc::clone(mob));
        }
        // A piglin holding an axe disables the shield for the full 100 ticks.
        for axe in ["iron_axe", "golden_axe"] {
            seat_mob_main_hand(&piglin, axe);
            assert!(mob_can_disable_shield(&piglin), "piglin with {axe}");
            let mut ctx = shield_ctx();
            ctx.attacker_can_disable = mob_can_disable_shield(&piglin);
            assert_eq!(evaluate_shield_block(&ctx).disable_ticks, Some(100));
        }
        // A vindicator holding a stick does not, and neither does one holding a
        // sword: the old type list answered `true` for every vindicator,
        // including these two.
        for held in ["stick", "diamond_sword"] {
            seat_mob_main_hand(&vindicator, held);
            assert!(!mob_can_disable_shield(&vindicator), "vindicator with {held}");
            let mut ctx = shield_ctx();
            ctx.attacker_can_disable = mob_can_disable_shield(&vindicator);
            assert_eq!(evaluate_shield_block(&ctx).disable_ticks, None);
        }
        clear_mob_main_hand(&vindicator);
        assert!(!mob_can_disable_shield(&vindicator), "empty main hand");
        // A vindicator holding an iron axe does disable the shield.
        seat_mob_main_hand(&vindicator, "iron_axe");
        assert!(mob_can_disable_shield(&vindicator));
        let mut ctx = shield_ctx();
        ctx.attacker_can_disable = mob_can_disable_shield(&vindicator);
        assert_eq!(evaluate_shield_block(&ctx).disable_ticks, Some(100));
        // `Warden.canDisableShield` returns `true` for an empty hand.
        clear_mob_main_hand(&warden);
        assert!(
            mob_can_disable_shield(&warden),
            "the warden's canDisableShield override ignores the held item"
        );
        // A mob whose loadout was never announced reads as an empty main hand.
        lk(mob_equipment()).remove(&unseated.eid);
        assert!(lk(mob_equipment()).get(&unseated.eid).is_none());
        assert!(!mob_can_disable_shield(&unseated));
        for mob in [&piglin, &vindicator, &warden] {
            lk(mob_equipment()).remove(&mob.eid);
        }
    }

    #[test]
    fn vanilla_combat2_shield_durability_math() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // hurtCurrentlyUsedShield: nothing under 3 damage, else 1 + floor.
        assert_eq!(vanilla_shield_attempts(0.0), 0);
        assert_eq!(vanilla_shield_attempts(2.9), 0);
        assert_eq!(vanilla_shield_attempts(3.0), 4);
        assert_eq!(vanilla_shield_attempts(3.5), 4);
        assert_eq!(vanilla_shield_attempts(7.9), 8);
        let mut ctx = shield_ctx();
        ctx.damage = 2.9;
        assert_eq!(evaluate_shield_block(&ctx).durability_attempts, 0);
        ctx.damage = 7.9;
        assert_eq!(evaluate_shield_block(&ctx).durability_attempts, 8);

        let (c, _r) = client_pair();
        let c = Arc::new(c);
        let sh = name_to_item("shield").unwrap();
        let mut comps = Vec::new();
        comp_set_varint(&mut comps, COMP_MAX_DAMAGE, 337);
        lk(&c.inv)
            .insert(45, (sh, 1, comps));
        damage_shield_attempts(&c, 5);
        let dmg = comp_varint(
            &lk(&c.inv).get(&45).unwrap().2,
            COMP_DAMAGE,
        );
        assert_eq!(dmg, Some(5));
    }

    #[test]
    fn vanilla_combat2_shield_unbreaking_rolls_per_attempt() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (c, _r) = client_pair();
        let c = Arc::new(c);
        let sh = name_to_item("shield").unwrap();
        // No Unbreaking: every attempt lands — 10 attempts is exactly 10 damage.
        let mut comps = Vec::new();
        comp_set_varint(&mut comps, COMP_MAX_DAMAGE, 337);
        lk(&c.inv)
            .insert(45, (sh, 1, comps));
        damage_shield_attempts(&c, 10);
        assert_eq!(
            comp_varint(
                &lk(&c.inv).get(&45).unwrap().2,
                COMP_DAMAGE
            ),
            Some(10)
        );
        // Unbreaking III: each attempt lands with p=1/4; 400 attempts must end
        // below the unmodified count (the all-fail path is (3/4)^400 ~ 0).
        let mut comps = Vec::new();
        comp_set_varint(&mut comps, COMP_MAX_DAMAGE, 337);
        comp_set(
            &mut comps,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(39, 3)], true),
        );
        lk(&c.inv)
            .insert(45, (sh, 1, comps));
        damage_shield_attempts(&c, 400);
        let dmg = comp_varint(
            &lk(&c.inv).get(&45).unwrap().2,
            COMP_DAMAGE,
        )
        .unwrap();
        assert!(dmg < 400, "unbreaking must skip attempts, dmg={dmg}");
        // Unbreakable shields take no durability at all.
        let mut comps = Vec::new();
        comp_set_varint(&mut comps, COMP_MAX_DAMAGE, 337);
        comp_set(&mut comps, COMP_UNBREAKABLE, vec![]);
        lk(&c.inv)
            .insert(45, (sh, 1, comps));
        damage_shield_attempts(&c, 20);
        assert_eq!(
            comp_varint(
                &lk(&c.inv).get(&45).unwrap().2,
                COMP_DAMAGE
            ),
            None
        );
    }

    #[test]
    fn vanilla_combat2_shield_state_tick_and_block_gate() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        let c = Arc::new(c);
        lk(clients())
            .push(c.clone());
        TICK_IDX.store(100, Ordering::Relaxed);
        combat2_state_tick();
        *lk(&c.blocking) = true;
        note_item_use_start(&c);
        assert!(!evaluate_shield_block(&shield_hit_ctx(&c, [0.0, 0.0, 5.0], 5.0)).blocked);
        lk(&c.inv).insert(45, (name_to_item("shield").unwrap(), 1, Vec::new()));
        assert!(!evaluate_shield_block(&shield_hit_ctx(&c, [0.0, 0.0, 5.0], 5.0)).blocked);
        TICK_IDX.store(105, Ordering::Relaxed);
        let ctx = shield_hit_ctx(&c, [0.0, 0.0, 5.0], 5.0);
        assert!(!ctx.cooldown_active);
        assert!(evaluate_shield_block(&ctx).blocked);
        // apply_shield_disable drops the shield and arms the wall-clock cd.
        apply_shield_disable(&c);
        assert!(!*lk(&c.blocking));
        let ctx = shield_hit_ctx(&c, [5.0, 0.0, 0.0], 5.0);
        assert!(ctx.cooldown_active);
        assert!(!evaluate_shield_block(&ctx).blocked);
    }

    // ---------- totem of undying ----------

    #[test]
    fn vanilla_combat2_totem_offhand_pop_effects_status35() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, mut r) = client_pair();
        let totem = name_to_item("totem_of_undying").unwrap();
        lk(&c.inv)
            .insert(45, (totem, 2, Vec::new()));
        lk(&c.effs).push(Eff {
            id: name_to_effect("poison").unwrap_or(19),
            amp: 2,
            left: 80,
        });
        *lk(&c.hp) = 0.0;
        assert!(try_trigger_totem_of_undying(&c, 0.0, TotemDamageKind::Ordinary));
        // Totem consumed (one of two), hp = 1.
        assert_eq!(
            lk(&c.inv).get(&45),
            Some(&(totem, 1, Vec::new()))
        );
        assert_eq!(*lk(&c.hp), 1.0);
        // Negative effect cleared; exact vanilla grant.
        let effs: Vec<(i32, i32, i32)> = lk(&c.effs)
            .iter()
            .map(|e| (e.id, e.amp, e.left))
            .collect();
        assert_eq!(effs.len(), 3);
        let regen = name_to_effect("regeneration").unwrap();
        let absorb = name_to_effect("absorption").unwrap();
        let fire = name_to_effect("fire_resistance").unwrap();
        for (id, amp, left) in [
            (regen, 1, server_ticks(900) as i32),
            (absorb, 1, server_ticks(100) as i32),
            (fire, 0, server_ticks(800) as i32),
        ] {
            assert!(
                effs.iter().any(|e| e.0 == id && e.1 == amp && e.2 == left),
                "missing effect id={id} amp={amp} left={left} in {effs:?}"
            );
        }
        assert_eq!(*lk(&c.absorb), 8.0);
        // Entity status 35 on the wire: i32 eid + i8 status.
        let dl = Instant::now() + Duration::from_secs(1);
        let mut saw = false;
        while let Some((id, body)) = read_packet(&mut r, dl) {
            if id == 0x1f && body.len() == 5 && body[4] == 35 {
                assert_eq!(i32::from_be_bytes([body[0], body[1], body[2], body[3]]), 4242);
                saw = true;
                break;
            }
        }
        assert!(saw, "expected entity status 35 for totem pop");
    }

    #[test]
    fn vanilla_combat2_totem_mainhand_pop() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        let totem = name_to_item("totem_of_undying").unwrap();
        *lk(&c.held) = 3;
        lk(&c.inv)
            .insert(39, (totem, 1, Vec::new())); // main hand = 36 + held
        *lk(&c.hp) = -4.0;
        assert!(try_trigger_totem_of_undying(
            &c,
            -4.0,
            TotemDamageKind::Ordinary
        ));
        assert!(!lk(&c.inv).contains_key(&39));
        assert_eq!(*lk(&c.hp), 1.0);
    }

    #[test]
    fn vanilla_combat2_totem_void_and_kill_bypass() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        for kind in [TotemDamageKind::Void, TotemDamageKind::Kill] {
            let (c, _r) = client_pair();
            let totem = name_to_item("totem_of_undying").unwrap();
            lk(&c.inv)
                .insert(45, (totem, 1, Vec::new()));
            *lk(&c.hp) = 0.0;
            assert!(
                !try_trigger_totem_of_undying(&c, 0.0, kind),
                "{kind:?} must bypass totem protection"
            );
            assert_eq!(
                lk(&c.inv).get(&45),
                Some(&(totem, 1, Vec::new()))
            );
            assert_eq!(*lk(&c.hp), 0.0);
        }
    }

    #[test]
    fn vanilla_combat2_totem_check_void_zone_no_pop() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        let totem = name_to_item("totem_of_undying").unwrap();
        lk(&c.inv)
            .insert(45, (totem, 1, Vec::new()));
        // Below the overworld floor: fellOutOfWorld bypasses protection.
        {
            let mut p = lk(&c.pos);
            p.1 = f64::from(DimId::Overworld.min_y()) - 65.0;
        }
        *lk(&c.hp) = 0.0;
        totem_check(&c);
        assert_eq!(*lk(&c.hp), 0.0);
        assert_eq!(
            lk(&c.inv).get(&45),
            Some(&(totem, 1, Vec::new()))
        );
        // Back inside the world the same lethal check pops the totem.
        {
            let mut p = lk(&c.pos);
            p.1 = 70.0;
        }
        totem_check(&c);
        assert_eq!(*lk(&c.hp), 1.0);
    }

    #[test]
    fn vanilla_combat2_totem_check_generic_kill_bypasses_until_respawn_reset() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        let totem = name_to_item("totem_of_undying").unwrap();
        lk(&c.inv)
            .insert(45, (totem, 1, Vec::new()));
        c.generic_kill_pending.store(true, Ordering::SeqCst);
        *lk(&c.hp) = 0.0;
        totem_check(&c);
        totem_check(&c);
        assert_eq!(*lk(&c.hp), 0.0);
        assert_eq!(
            lk(&c.inv).get(&45),
            Some(&(totem, 1, Vec::new()))
        );
        assert!(c.generic_kill_pending.load(Ordering::SeqCst));
        reset_player_food(&c);
        assert!(!c.generic_kill_pending.load(Ordering::SeqCst));
    }

    #[test]
    fn vanilla_combat2_totem_nonlethal_and_empty_hand() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        let totem = name_to_item("totem_of_undying").unwrap();
        lk(&c.inv)
            .insert(45, (totem, 1, Vec::new()));
        // Survived hit: hp still positive -> no pop.
        assert!(!try_trigger_totem_of_undying(&c, 0.5, TotemDamageKind::Ordinary));
        assert_eq!(
            lk(&c.inv).get(&45),
            Some(&(totem, 1, Vec::new()))
        );
        // Lethal but no totem anywhere: still no pop.
        lk(&c.inv).clear();
        assert!(!try_trigger_totem_of_undying(&c, 0.0, TotemDamageKind::Ordinary));
    }

    // ---------- trident specials ----------

    fn trident_ctx() -> TridentSpecialCtx {
        TridentSpecialCtx {
            loyalty: 0,
            riptide: 0,
            channeling: 0,
            wet: false,
            on_ground: false,
            look: [0.0, 0.0, 1.0],
            trident: [0.0, 0.0, 0.0],
            owner: [0.0, 0.0, 10.0],
            thundering: false,
            open_sky: true,
            too_damaged: false,
        }
    }

    #[test]
    fn vanilla_combat2_trident_loyalty_levels_return() {
        for level in 1..=3i64 {
            let mut ctx = trident_ctx();
            ctx.loyalty = level;
            ctx.trident = [0.0, 0.0, 0.0];
            ctx.owner = [0.0, 0.0, 10.0];
            let ret = evaluate_trident_special(&ctx)
                .loyalty_return
                .expect("loyalty must return");
            let want = 0.05 * level as f64;
            assert!(
                (ret[2] - want).abs() < 1e-9,
                "level {level}: {ret:?} vs z={want}"
            );
            assert!(ret[0].abs() < 1e-9 && ret[1].abs() < 1e-9);
        }
        // Out-of-range or absent loyalty never returns.
        for level in [0, 4, -1] {
            let mut ctx = trident_ctx();
            ctx.loyalty = level;
            assert_eq!(
                evaluate_trident_special(&ctx).loyalty_return,
                None,
                "level {level}"
            );
        }
    }

    #[test]
    fn vanilla_combat2_trident_loyalty_returns_from_void() {
        // Below min_y the return impulse still points at the owner's eye.
        let mut ctx = trident_ctx();
        ctx.loyalty = 2;
        ctx.trident = [3.0, f64::from(DimId::Overworld.min_y()) - 100.0, 0.0];
        ctx.owner = [0.0, 64.0, 0.0];
        let ret = evaluate_trident_special(&ctx)
            .loyalty_return
            .expect("void must not gate loyalty return");
        let mag = (ret[0] * ret[0] + ret[1] * ret[1] + ret[2] * ret[2]).sqrt();
        assert!((mag - 0.10).abs() < 1e-9, "speed 0.05*2, got {mag}");
        assert!(ret[1] > 0.0, "impulse points up toward the owner");
    }

    #[test]
    fn vanilla_combat2_trident_riptide_speed_spin_gates() {
        // Levels 1..=3, wet: velocity = look * (0.75 + 0.75*level), spin 20.
        for level in 1..=3i64 {
            let mut ctx = trident_ctx();
            ctx.riptide = level;
            ctx.wet = true;
            ctx.look = [0.0, 0.0, 1.0];
            let RiptideOutcome::Launch(l) = evaluate_trident_special(&ctx).riptide else {
                panic!("level {level} wet must launch");
            };
            let want = 0.75 + 0.75 * level as f64;
            assert!(
                (l.velocity[2] - want).abs() < 1e-9,
                "level {level}: {:?} vs {want}",
                l.velocity
            );
            assert_eq!(l.spin_ticks, 20);
            assert_eq!(l.ground_boost, 0.0);
        }
        // Non-unit look vectors normalize, launch stays along the look dir.
        let mut ctx = trident_ctx();
        ctx.riptide = 1;
        ctx.wet = true;
        ctx.look = [0.0, 3.0, 4.0];
        let RiptideOutcome::Launch(l) = evaluate_trident_special(&ctx).riptide else {
            panic!()
        };
        let mag =
            (l.velocity[0].powi(2) + l.velocity[1].powi(2) + l.velocity[2].powi(2)).sqrt();
        assert!((mag - 1.5).abs() < 1e-9);
        assert!(l.velocity[1] > 0.0 && l.velocity[2] > 0.0);
        // Ground release adds the vanilla 1.2 boost.
        ctx.on_ground = true;
        let RiptideOutcome::Launch(l) = evaluate_trident_special(&ctx).riptide else {
            panic!()
        };
        assert_eq!(l.ground_boost, 1.2);
    }

    #[test]
    fn vanilla_combat2_trident_riptide_dry_refused() {
        for level in 1..=3i64 {
            let mut ctx = trident_ctx();
            ctx.riptide = level;
            ctx.wet = false;
            assert_eq!(
                evaluate_trident_special(&ctx).riptide,
                RiptideOutcome::Refused,
                "dry riptide {level} must refuse"
            );
        }
        let mut ctx = trident_ctx();
        ctx.riptide = 0;
        ctx.wet = true;
        assert_eq!(
            evaluate_trident_special(&ctx).riptide,
            RiptideOutcome::NotRiptide
        );
        // A non-finite look vector refuses rather than NaN-ing the velocity.
        let mut ctx = trident_ctx();
        ctx.riptide = 1;
        ctx.wet = true;
        ctx.look = [f64::NAN, 0.0, 0.0];
        assert_eq!(
            evaluate_trident_special(&ctx).riptide,
            RiptideOutcome::Refused
        );
    }

    #[test]
    fn vanilla_combat2_trident_channeling_thunder_and_sky() {
        let mut ctx = trident_ctx();
        ctx.channeling = 1;
        ctx.thundering = true;
        ctx.open_sky = true;
        assert!(evaluate_trident_special(&ctx).channeling_lightning);
        // Rain without a thunderstorm: no lightning.
        ctx.thundering = false;
        assert!(!evaluate_trident_special(&ctx).channeling_lightning);
        // Covered sky during thunder: no lightning.
        ctx.thundering = true;
        ctx.open_sky = false;
        assert!(!evaluate_trident_special(&ctx).channeling_lightning);
        // No channeling on the trident: never.
        let mut ctx = trident_ctx();
        ctx.thundering = true;
        ctx.open_sky = true;
        assert!(!evaluate_trident_special(&ctx).channeling_lightning);
    }

    #[test]
    fn vanilla_combat2_trident_loyalty_return_tick() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        {
            let mut p = lk(&c.pos);
            p.0 = 16.0;
            p.1 = 70.0;
            p.2 = 10.0;
        }
        let c = Arc::new(c);
        lk(clients())
            .push(c.clone());
        lk(region())
            .hot
            .insert((1, 0));
        let mut comps = Vec::new();
        comp_set(
            &mut comps,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(19, 2)], true),
        );
        lk(arrows()).push(Arrow {
            eid: 99901,
            owner: 4242,
            x: 22.0,
            y: 70.9,
            z: 10.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 8.0,
            fire: 0,
            punch: 0,
            kind: 1,
            loy: 2,
            ret_item: 9999,
            ret_comps: comps,
            pierce: 0,
            last_hit: -1,
            stuck: false,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
        });
        lk(trident_returning())
            .insert(99901);
        let before = {
            let ar = lk(arrows());
            let a = ar.iter().find(|a| a.eid == 99901).unwrap();
            ((a.x - 16.0).powi(2) + (a.y - 70.9).powi(2)).sqrt()
        };
        arrow_tick();
        let after = {
            let ar = lk(arrows());
            let a = ar.iter().find(|a| a.eid == 99901).unwrap();
            ((a.x - 16.0).powi(2) + (a.y - 70.9).powi(2)).sqrt()
        };
        assert!(
            after < before,
            "loyalty trident must close on its owner ({before} -> {after})"
        );
        // Drop it on the owner's eye: next tick lands it as a pickup there.
        {
            let mut ar = lk(arrows());
            let a = ar.iter_mut().find(|a| a.eid == 99901).unwrap();
            a.x = 16.0;
            a.y = 70.9;
            a.z = 10.0;
        }
        arrow_tick();
        assert!(lk(arrows())
            .iter()
            .all(|a| a.eid != 99901));
        let drop_at_owner = lk(drops())
            .iter()
            .any(|d| d.item == 9999 && (d.x - 16.0).abs() < 1.0);
        assert!(drop_at_owner, "returned trident lands at the owner's feet");
        lk(region())
            .hot
            .remove(&(1, 0));
    }

    #[test]
    fn vanilla_combat2_riptide_spin_state() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        TICK_IDX.store(1000, Ordering::Relaxed);
        lk(riptide_spin())
            .insert(4242, 1000 + server_ticks(20));
        assert_eq!(spin_attack_ticks_left(4242), 20);
        TICK_IDX.store(1019, Ordering::Relaxed);
        assert_eq!(spin_attack_ticks_left(4242), 1);
        TICK_IDX.store(1020, Ordering::Relaxed);
        assert_eq!(spin_attack_ticks_left(4242), 0);
    }

    #[test]
    fn parity_live_wire_wind_totem_trident() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let mut lane = LaneGuard::new();
        let reg = crate::block_registry::breg().unwrap();

        // Wind charge: a charge entity contacting a solid block bursts
        // through the live `combat2_state_tick` — the same tick `arrow_tick`
        // runs every arrow pass.
        let charge_type = name_to_etype("wind_charge").expect("wind_charge etype");
        let charge = new_live_mob(
            charge_type,
            DimId::Overworld,
            (33_000.5, 81.0, 33_000.5, 0.0, 0.0),
            1.0,
            None,
        );
        lk(mobs()).push(charge.clone());
        lane.set_block(DimId::Overworld, 33_000, 81, 33_000,
            reg.state_of("minecraft:stone", None));
        combat2_state_tick();
        assert_eq!(*lk(&charge.hp), 0.0,
            "solid contact bursts the charge through wind_charge_burst");
        lk(mobs())
            .retain(|m| m.eid != charge.eid);

        // Cauldron extinguish: a burning mob standing in a water cauldron is
        // quenched and the level drops — `mob_hurt_window_tick` runs this
        // every live arrow tick before the arrow sweep.
        let zombie = name_to_etype("zombie").expect("zombie etype");
        let mob = new_live_mob(
            zombie,
            DimId::Overworld,
            (33_010.5, 81.0, 33_000.5, 0.0, 0.0),
            20.0,
            None,
        );
        lk(mobs()).push(mob.clone());
        *lk(&mob.fire_ticks) = 80;
        let cauldron = reg.with_prop(
            reg.state_of("minecraft:water_cauldron", None), "level", "2");
        lane.set_block(DimId::Overworld, 33_010, 81, 33_000, cauldron);
        mob_hurt_window_tick();
        assert_eq!(*lk(&mob.fire_ticks), 0,
            "water cauldron quenches a burning entity");
        assert_eq!(
            reg.get_prop(block_at_dim(DimId::Overworld, 33_010, 81, 33_000), "level").as_deref(),
            Some("1"),
            "extinguishing drops one cauldron level",
        );
        lk(mobs()).retain(|m| m.eid != mob.eid);

        // Totem: the live damage path's totem check keeps the holder alive.
        let (client, _rx) = client_pair();
        lk(&client.inv)
            .insert(45, (1163, 1, Vec::new()));
        assert!(try_trigger_totem_of_undying(&client, -1.0, TotemDamageKind::Ordinary));
        assert_eq!(*lk(&client.hp), 1.0);

        // Trident: a returning loyalty trident closes on its owner through
        // `arrow_tick`'s live `trident_returning` pass.
        let (owner, _r2) = client_pair();
        {
            let mut p = lk(&owner.pos);
            p.0 = 16.0;
            p.1 = 70.0;
            p.2 = 10.0;
        }
        lk(clients()).push(Arc::new(owner));
        lk(region()).hot.insert((1, 0));
        let mut comps = Vec::new();
        comp_set(&mut comps, COMP_ENCHANTMENTS, enchantments_data(&[(19, 2)], true));
        lk(arrows()).push(Arrow {
            eid: 99901,
            owner: 4242,
            x: 22.0,
            y: 70.9,
            z: 10.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 8.0,
            fire: 0,
            punch: 0,
            kind: 1,
            loy: 2,
            ret_item: 9999,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
            ret_comps: comps,
            pierce: 0,
            last_hit: -1,
            stuck: false,
        });
        lk(trident_returning()).insert(99901);
        let before = {
            let ar = lk(arrows());
            let a = ar.iter().find(|a| a.eid == 99901).unwrap();
            ((a.x - 16.0).powi(2) + (a.y - 70.9).powi(2)).sqrt()
        };
        arrow_tick();
        let after = {
            let ar = lk(arrows());
            let a = ar.iter().find(|a| a.eid == 99901).unwrap();
            ((a.x - 16.0).powi(2) + (a.y - 70.9).powi(2)).sqrt()
        };
        assert!(after < before, "loyalty trident returns through arrow_tick");
    }

    fn bare_arrow(eid: i32) -> Arrow {
        Arrow {
            eid,
            owner: -1,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 0.0,
            fire: 0,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
        }
    }

    #[test]
    fn vanilla_arrow_speed_damage_formula() {
        let _guard = crate::world_guard();
        // `AbstractArrow.a(LivingEntity)`: ceil(clamp(speed * baseDamage)).
        assert_eq!(arrow_speed_damage(1.5, 2.0, false), 3.0);
        assert_eq!(arrow_speed_damage(0.4, 2.0, false), 1.0);
        // The upper clamp is Integer.MAX_VALUE before ceil.
        assert_eq!(
            arrow_speed_damage(1.0e10, 2.0, false),
            2_147_483_647.0
        );
        // crit adds nextInt(dmg / 2 + 2): the bonus stays inside [0, bound).
        for _ in 0..64 {
            let d = arrow_speed_damage(1.0, 2.0, true);
            assert!((2.0..=4.0).contains(&d), "crit damage out of range: {d}");
        }
        // A zero-speed hit deals nothing and never rolls the crit bonus.
        assert_eq!(arrow_speed_damage(0.0, 2.0, true), 0.0);
    }

    #[test]
    fn vanilla_arrow_impact_damage_owner() {
        let _guard = crate::world_guard();
        let mut a = bare_arrow(1);
        // `dmg_base == 0` rows (pre-field saves, legacy tests) keep the
        // baked `dmg` fallback.
        a.dmg = 6.0;
        assert_eq!(arrow_impact_damage(&a, 3.0, None), 6.0);
        // Bow-launched rows carry baseDamage 2.0 + power bonus and scale
        // by the impact speed the sweep travelled with.
        a.dmg_base = 2.0;
        a.dmg = 6.0;
        assert_eq!(arrow_impact_damage(&a, 1.5, None), 3.0);
        // `ThrownTrident.a(Lewz;)` passes a flat enchant-adjusted 8.0 to
        // `hurt` — the speed term never applies, whatever `dmg_base` says.
        a.kind = 1;
        a.dmg = 8.0;
        a.dmg_base = 2.0;
        assert_eq!(arrow_impact_damage(&a, 0.01, Some(0)), 8.0);
        assert_eq!(arrow_impact_damage(&a, 50.0, Some(0)), 8.0);
    }

    #[test]
    fn vanilla_projectile_launch_velocity_spread() {
        let _guard = crate::world_guard();
        // Inaccuracy 0 collapses the triangular spread term: the result is
        // exactly aim * velocity (`Projectile.shoot`'s per-axis sum).
        let v = projectile_launch_velocity([0.0, 1.0, 0.0], 2.5, 0.0);
        assert!((v[0]).abs() < 1e-9 && (v[1] - 2.5).abs() < 1e-9 && (v[2]).abs() < 1e-9);
        // A normalized aim keeps its direction; spread only perturbs it.
        let aim = [3.0, 4.0, 0.0];
        let v = projectile_launch_velocity(aim, 1.0, 1.0);
        let dot = (v[0] * 0.6 + v[1] * 0.8) / (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        assert!(dot > 0.99, "launch velocity must stay near the aim: {v:?}");
        // The triangular term is bounded by 0.0172275 * inaccuracy per axis.
        for _ in 0..256 {
            let v = projectile_launch_velocity([1.0, 0.0, 0.0], 1.0, 1.0);
            for axis in v {
                assert!(axis > -0.02 && axis < 1.02, "spread out of bounds: {axis}");
            }
        }
        // A zero aim vector contributes no direction, but positive inaccuracy
        // still adds the bounded triangular spread; zero inaccuracy collapses
        // the whole launch to zero.
        assert_eq!(projectile_launch_velocity([0.0; 3], 1.0, 0.0), [0.0; 3]);
        for axis in projectile_launch_velocity([0.0; 3], 1.0, 1.0) {
            assert!(axis.abs() <= 0.0172275, "spread-only launch out of bounds: {axis}");
        }
    }

    #[test]
    fn vanilla_arrow_stuck_pickup_rules() {
        let _guard = crate::world_guard();
        let _g = LaneGuard::new();
        let (c, _r) = client_pair();
        {
            let mut p = lk(&c.pos);
            p.0 = 16.0;
            p.1 = 70.0;
            p.2 = 10.0;
        }
        *lk(&c.gm) = 0;
        *lk(&c.hp) = 20.0;
        let c = Arc::new(c);
        lk(clients()).push(c.clone());
        let mut dead = Vec::new();

        // shakeTime gate: `b_(cmx)` refuses contact while shake > 0 — the
        // counter decrements but no pickup happens on the first ticks.
        let mut a = bare_arrow(5001);
        a.x = 16.0;
        a.y = 70.9;
        a.z = 10.0;
        a.shake = 3;
        a.ttl = 100;
        arrow_stuck_step(&mut a, 5001, DimId::Overworld, &mut dead);
        assert_eq!(a.shake, 2);
        assert!(dead.is_empty() && lk(&c.inv).is_empty());

        // ALLOWED pickup: contact within the bounding-box reach merges the
        // arrow item (802) into the first free inventory slot.
        a.shake = 0;
        arrow_stuck_step(&mut a, 5001, DimId::Overworld, &mut dead);
        assert!(dead.contains(&5001), "stuck arrow must be picked up");
        assert!(lk(&c.inv).values().any(|(i, n, _)| *i == 802 && *n == 1));

        // DISALLOWED (`Pickup` 0, e.g. dispenser arrows in creative-only
        // contexts): the same contact never picks up.
        let (c2, _r2) = client_pair();
        {
            let mut p = lk(&c2.pos);
            p.0 = 30.0;
            p.1 = 70.0;
            p.2 = 10.0;
        }
        *lk(&c2.gm) = 0;
        *lk(&c2.hp) = 20.0;
        let c2 = Arc::new(c2);
        lk(clients()).push(c2.clone());
        let mut a2 = bare_arrow(5002);
        a2.x = 30.0;
        a2.y = 70.9;
        a2.z = 10.0;
        a2.pickup = 0;
        a2.ttl = 100;
        let mut dead2 = Vec::new();
        arrow_stuck_step(&mut a2, 5002, DimId::Overworld, &mut dead2);
        assert!(dead2.is_empty() && lk(&c2.inv).is_empty());

        // CREATIVE_ONLY (`intangible_projectile` ammo / creative trident):
        // survival refuses, creative lifts.
        let (c3, _r3) = client_pair();
        {
            let mut p = lk(&c3.pos);
            p.0 = 40.0;
            p.1 = 70.0;
            p.2 = 10.0;
        }
        *lk(&c3.gm) = 0;
        *lk(&c3.hp) = 20.0;
        let c3 = Arc::new(c3);
        lk(clients()).push(c3.clone());
        let mut a3 = bare_arrow(5003);
        a3.x = 40.0;
        a3.y = 70.9;
        a3.z = 10.0;
        a3.pickup = 2;
        a3.ttl = 100;
        let mut dead3 = Vec::new();
        arrow_stuck_step(&mut a3, 5003, DimId::Overworld, &mut dead3);
        assert!(dead3.is_empty() && lk(&c3.inv).is_empty());
        *lk(&c3.gm) = 1;
        arrow_stuck_step(&mut a3, 5003, DimId::Overworld, &mut dead3);
        assert!(dead3.contains(&5003), "creative player lifts CREATIVE_ONLY");
    }
}

/// MEGA-SCALE T1 + T3 fixtures: a large power-aware blast slices into bounded
/// per-tick rings, invalid input fails closed without a mutation, and a
/// 2,000-strong primed-TNT wave ticks in one pass.
#[cfg(all(test, megu_vanilla_data))]
mod mega_scale_t1t3_tests {
    use super::*;
    use super::combat_vanilla_oracle_support::*;

    /// Save/restore for every shared store the blast and primed-TNT fixtures
    /// touch. Restored on `Drop`, so a failed assertion still leaves the next
    /// test a clean world.
    struct MegaWorld {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        primed: Vec<Primed>,
        drops: Vec<Drop>,
        drop_pending: HashSet<i32>,
        xps: Vec<Xp>,
        queue: std::collections::VecDeque<MegaBlastJob>,
        clients: Vec<Arc<Client>>,
        forced: HashSet<(i32, i32)>,
        region: RegionSets,
        rng: u64,
        tile_drops: u8,
        scheduled: scheduled_ticks::ScheduledTicks,
    }

    impl MegaWorld {
        pub(super) fn take() -> Self {
            // One store per statement: every guard is released before the next
            // store is locked, so the fixture never nests global locks.
            let tile_drops = GR_DO_TILE_DROPS.swap(1, Ordering::Relaxed);
            let world = world().take_all();
            let primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
            let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
            let drop_pending = std::mem::take(&mut *drop_pending().lock().unwrap_or_else(|e| e.into_inner()));
            let xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
            let queue = std::mem::take(&mut *mega_blast_queue().lock().unwrap_or_else(|e| e.into_inner()));
            let clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
            let forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
            let region = test_region();
            let rng = world_rng::saved_state();
            let scheduled = std::mem::replace(
                &mut *lk(block_ticks()),
                scheduled_ticks::ScheduledTicks::new(),
            );
            Self {
                world,
                primed,
                drops,
                drop_pending,
                xps,
                queue,
                clients,
                forced,
                region,
                rng,
                tile_drops,
                scheduled,
            }
        }
    }

    impl std::ops::Drop for MegaWorld {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *lk(primed()) = std::mem::take(&mut self.primed);
            *lk(drops()) = std::mem::take(&mut self.drops);
            *lk(drop_pending()) =
                std::mem::take(&mut self.drop_pending);
            *lk(xps()) = std::mem::take(&mut self.xps);
            *lk(mega_blast_queue()) =
                std::mem::take(&mut self.queue);
            *lk(clients()) = std::mem::take(&mut self.clients);
            *lk(forceloaded()) =
                std::mem::take(&mut self.forced);
            set_test_region(self.region.0.clone(), self.region.1.clone());
            world_rng::restore(self.rng);
            GR_DO_TILE_DROPS.store(self.tile_drops, Ordering::Relaxed);
            *lk(block_ticks()) = std::mem::replace(
                &mut self.scheduled,
                scheduled_ticks::ScheduledTicks::new(),
            );
        }
    }

    /// Write `st` into every cell of the `(2*half+1)^3` cube centred on `at`,
    /// bypassing `set_block` so explicit entries — including air — stay in the
    /// overlay and `block_at` never evaluates worldgen inside the blast bounds.
    fn fill_cube(at: (i32, i32, i32), half: i32, st: u32) {
        let mut w = world().write_all();
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                let c = w.entry((DimId::Overworld, x >> 4, z >> 4)).or_default();
                for y in at.1 - half..=at.1 + half {
                    c.insert(local_idx(x, y, z), st);
                }
            }
        }
    }

    /// Count cells still holding `st` inside the same cube, reading the overlay
    /// under one lock (a destroyed cell reads `Some(0)` or no entry at all).
    fn count_in_cube(at: (i32, i32, i32), half: i32, st: u32) -> usize {
        let w = world().read_all();
        let mut n = 0usize;
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                let Some(c) = w.get(&(DimId::Overworld, x >> 4, z >> 4)) else {
                    continue;
                };
                for y in at.1 - half..=at.1 + half {
                    if c.get(&local_idx(x, y, z)) == Some(&st) {
                        n += 1;
                    }
                }
            }
        }
        n
    }

    /// A power-24 blast over a resistance-0 field destroys more than one
    /// `MEGA_BLAST_MAX_PER_TICK` slice can carry: the job queues, each tick
    /// removes a bounded ring, bedrock survives, and the coalesced drops
    /// conserve every item in stacks no larger than 64.
    #[test]
    fn mega_scale_t1_mega_blast_slices_across_ticks_and_coalesces_drops() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = MegaWorld::take();
        // Deterministic ray rolls: the per-ray power factors draw from the
        // world stream, so seeding pins the whole destroyed set.
        world_rng::seed(0x5eed_b1a57);
        let reg = breg().unwrap();
        // red_mushroom: blast resistance 0.0 (rays reach their full ~16-30
        // block envelope at power 24), drops exactly one of itself, emits no
        // light and is neither fluid nor leaf — the cleanest mass fill.
        let mushroom = reg.state_of("minecraft:red_mushroom", None);
        let bedrock = reg.state_of("minecraft:bedrock", None);
        let drop_item = reg.block_drop(mushroom).unwrap();
        let at = (500_032, 100, -500_032);
        // The kernel snapshots origin ±(power*1.75 + 2); fill that whole box so
        // `block_at` only ever reads the overlay.
        let half = (24.0f64 * 1.75).ceil() as i32 + 2;
        fill_cube(at, half, mushroom);
        let bedrock_cells = [
            (at.0 + 1, at.1, at.2),
            (at.0 - 2, at.1 + 1, at.2),
            (at.0, at.1 - 1, at.2 + 3),
            (at.0 + 4, at.1 + 4, at.2 - 4),
        ];
        for &(x, y, z) in &bedrock_cells {
            set_block(x, y, z, bedrock);
        }
        let before = count_in_cube(at, half, mushroom);
        explode_at(at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5, 24.0);
        let mut prev = count_in_cube(at, half, mushroom);
        let mut deltas = vec![before - prev];
        // The queue must still hold the continuation rings after the call.
        assert!(
            !lk(mega_blast_queue())
                .is_empty(),
            "a >{MEGA_BLAST_MAX_PER_TICK}-cell blast must leave queued rings"
        );
        for _ in 0..128 {
            if lk(mega_blast_queue())
                .is_empty()
            {
                break;
            }
            // The production drain point: one bounded ring per primed_tick.
            primed_tick();
            let cur = count_in_cube(at, half, mushroom);
            deltas.push(prev - cur);
            prev = cur;
        }
        assert!(
            lk(mega_blast_queue())
                .is_empty(),
            "the ring queue must drain to completion across ticks"
        );
        let destroyed = before - prev;
        assert!(
            destroyed > MEGA_BLAST_MAX_PER_TICK,
            "power 24 over resistance-0 blocks must destroy more than one \
             tick slice ({destroyed} cells)"
        );
        assert!(
            deltas.iter().all(|&d| d <= MEGA_BLAST_MAX_PER_TICK),
            "no tick may remove more than {MEGA_BLAST_MAX_PER_TICK} cells: {deltas:?}"
        );
        for &(x, y, z) in &bedrock_cells {
            assert_eq!(block_at(x, y, z), bedrock, "bedrock at {x},{y},{z} was destroyed");
        }
        // Every destroyed cell dropped exactly one item, coalesced into full
        // stacks: total conserved, every stack <= 64.
        let dp = lk(drops());
        let blast_drops: Vec<&Drop> = dp.iter().filter(|d| d.item == drop_item).collect();
        assert!(!blast_drops.is_empty(), "the blast produced no drops");
        assert!(
            blast_drops.iter().all(|d| d.cnt <= MEGA_BLAST_STACK as u8),
            "a coalesced stack exceeds {MEGA_BLAST_STACK}"
        );
        let total: u64 = blast_drops.iter().map(|d| u64::from(d.cnt)).sum();
        assert_eq!(total, destroyed as u64, "dropped items must equal destroyed cells");
        assert!(
            dp.iter().all(|d| d.item == drop_item),
            "mushroom field must not produce foreign drops"
        );
    }

    /// NaN, infinite, zero and negative power — and non-finite origins — are
    /// inert: no cell mutates, nothing queues, no drop spawns.
    #[test]
    fn mega_scale_t1_nan_and_negative_power_fail_closed() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = MegaWorld::take();
        let reg = breg().unwrap();
        let mushroom = reg.state_of("minecraft:red_mushroom", None);
        let at = (600_032, 100, 600_032);
        let (half, cells) = (6, 13 * 13 * 13);
        fill_cube(at, half, mushroom);
        let assert_inert = |label: &str| {
            assert_eq!(
                count_in_cube(at, half, mushroom),
                cells,
                "{label} mutated cells"
            );
            assert!(
                lk(mega_blast_queue())
                    .is_empty(),
                "{label} queued a ring plan"
            );
            assert!(
                lk(drops())
                    .is_empty(),
                "{label} spawned drops"
            );
        };
        let (ox, oy, oz) = (at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -4.0] {
            explode_at(ox, oy, oz, bad);
            assert_inert(&format!("power {bad}"));
        }
        for (x, y, z) in [
            (f64::NAN, oy, oz),
            (ox, f64::INFINITY, oz),
            (ox, oy, f64::NEG_INFINITY),
        ] {
            explode_at(x, y, z, 4.0);
            assert_inert(&format!("origin ({x}, {y}, {z})"));
        }
        // Sanity that the path is armed at all: a finite positive power must
        // actually remove cells.
        explode_at(ox, oy, oz, 4.0);
        assert!(
            count_in_cube(at, half, mushroom) < cells,
            "a valid power-4 blast removed nothing"
        );
    }

    /// 2,000 primed TNTs share one fuse clock: every `primed_tick` decrements
    /// each survivor exactly once, and the detonation pass removes all 2,000
    /// in a single stable partition — no quadratic `Vec::remove` shifting.
    /// TNT blocks caught in the blasts prime with the vanilla 0.5-1.5s chain
    /// fuse, proving chains still work through the new path.
    #[test]
    fn mega_scale_t3_primed_tnt_2000_chain_ticks_linear_without_quadratic_stall() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = MegaWorld::take();
        let reg = breg().unwrap();
        let tnt = reg.state_of("minecraft:tnt", None);
        let at = (700_000, 100, -700_000);
        // Explicit air: each power-4 blast snapshots a 19^3 box of overlay
        // cells instead of evaluating worldgen per cell.
        fill_cube(at, 12, 0);
        // Live TNT blocks inside the blast envelope chain-prime once each.
        let tnt_cells = [
            (at.0 + 1, at.1, at.2),
            (at.0 - 2, at.1, at.2),
            (at.0, at.1, at.2 + 1),
        ];
        for &(x, y, z) in &tnt_cells {
            set_block(x, y, z, tnt);
        }
        let chunk = (at.0 >> 4, at.2 >> 4);
        set_test_region(HashSet::from([chunk]), HashSet::from([chunk]));
        const N: i32 = 2000;
        {
            let mut pl = lk(primed());
            for i in 0..N {
                pl.push(Primed {
                    eid: 7_000_000 + i,
                    x: at.0 as f64 + 0.5,
                    y: at.1 as f64,
                    z: at.2 as f64 + 0.5,
                    left: 3,
                });
            }
        }
        for expected in [2, 1] {
            primed_tick();
            let pl = lk(primed());
            assert_eq!(pl.len(), N as usize, "a fuse of {expected} must not detonate early");
            assert!(
                pl.iter().all(|p| p.left == expected),
                "every fuse must decrement exactly once per tick"
            );
        }
        primed_tick();
        let pl = lk(primed());
        // Only the chain-primed TNTs survive the wave; each destroyed TNT
        // block produced exactly one.
        let chained = tnt_cells
            .iter()
            .filter(|&&(x, y, z)| block_at(x, y, z) == 0)
            .count();
        assert!(chained >= 1, "at least one TNT block must chain-prime");
        assert_eq!(
            pl.len(),
            chained,
            "every destroyed TNT block primes exactly once"
        );
        let (lo, hi) = (server_ticks(10) as i32, server_ticks(30) as i32);
        assert!(
            pl.iter().all(|p| (lo..=hi).contains(&p.left)),
            "chain fuses must stay inside the vanilla 0.5-1.5s window"
        );
    }
}

// ---------- per-entity dimension tests (H1) ----------
// The entity-dim side table, the dim-scoped XP/merge paths and the
// dim-threaded blast/arrow/firework ticks. Pure side-table and merge tests
// need no registry; world-touching ones snapshot the stores they use.
#[cfg(all(test, megu_vanilla_data))]
mod dim_entity_tests {
    use super::effect_tests::client_pair;
    use super::*;
    use super::combat_vanilla_oracle_support::*;

    /// Save/restore every shared store a dim-scoped entity test can touch.
    /// Restored on `Drop`, so a failed assertion still leaves the next test a
    /// clean world.
    pub(super) struct DimWorld {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        mobs: Vec<Arc<Mob>>,
        live_mob_states: EntityIntMap<LiveMobState>,
        arrows: Vec<Arrow>,
        primed: Vec<Primed>,
        fireworks: Vec<Firework>,
        drops: Vec<Drop>,
        drop_pending: HashSet<i32>,
        xps: Vec<Xp>,
        entity_dims: HashMap<i32, DimId>,
        queue: std::collections::VecDeque<MegaBlastJob>,
        clients: Vec<Arc<Client>>,
        forced: HashSet<(i32, i32)>,
        region: RegionSets,
        rng: u64,
        tile_drops: u8,
        mob_loot: u8,
        scheduled: scheduled_ticks::ScheduledTicks,
        fire_ticks: EntityIntMap<u32>,
        sheared: EntityIntSet,
        loot_hits: HashMap<i32, MobLootHit>,
        tick: u64,
        thundering: u64,
    }

    impl DimWorld {
        pub(super) fn take() -> Self {
            // One store per statement: every guard is released before the next
            // store is locked, so the fixture never nests global locks.
            let tile_drops = GR_DO_TILE_DROPS.swap(1, Ordering::Relaxed);
            let mob_loot = GR_MOB_LOOT.swap(1, Ordering::Relaxed);
            let world = world().take_all();
            let mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
            let live_mob_states = std::mem::take(&mut *live_mob_states().lock().unwrap_or_else(|e| e.into_inner()));
            let arrows = std::mem::take(&mut *arrows().lock().unwrap_or_else(|e| e.into_inner()));
            let primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
            let fireworks = std::mem::take(&mut *fireworks().lock().unwrap_or_else(|e| e.into_inner()));
            let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
            let drop_pending = std::mem::take(&mut *drop_pending().lock().unwrap_or_else(|e| e.into_inner()));
            let xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
            let entity_dims = std::mem::take(&mut *entity_dims().write().unwrap_or_else(|e| e.into_inner()));
            let queue = std::mem::take(&mut *mega_blast_queue().lock().unwrap_or_else(|e| e.into_inner()));
            let clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
            let forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
            let region = test_region();
            let rng = world_rng::saved_state();
            let scheduled = std::mem::replace(
                &mut *lk(block_ticks()),
                scheduled_ticks::ScheduledTicks::new(),
            );
            let fire_ticks = std::mem::take(&mut *mob_fire_ticks().lock().unwrap_or_else(|e| e.into_inner()));
            let sheared = std::mem::take(&mut *sheared().lock().unwrap_or_else(|e| e.into_inner()));
            let loot_hits = std::mem::take(&mut *mob_loot_hits().lock().unwrap_or_else(|e| e.into_inner()));
            let tick = TICK_IDX.swap(0, Ordering::Relaxed);
            let thundering = THUNDERING.swap(0, Ordering::Relaxed);
            Self {
                world,
                mobs,
                live_mob_states,
                arrows,
                primed,
                fireworks,
                drops,
                drop_pending,
                xps,
                entity_dims,
                queue,
                clients,
                forced,
                region,
                rng,
                tile_drops,
                mob_loot,
                scheduled,
                fire_ticks,
                sheared,
                loot_hits,
                tick,
                thundering,
            }
        }
    }

    impl std::ops::Drop for DimWorld {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *lk(mobs()) = std::mem::take(&mut self.mobs);
            *lk(live_mob_states()) =
                std::mem::take(&mut self.live_mob_states);
            *lk(arrows()) = std::mem::take(&mut self.arrows);
            *lk(primed()) = std::mem::take(&mut self.primed);
            *lk(fireworks()) =
                std::mem::take(&mut self.fireworks);
            *lk(drops()) = std::mem::take(&mut self.drops);
            *lk(drop_pending()) =
                std::mem::take(&mut self.drop_pending);
            *lk(xps()) = std::mem::take(&mut self.xps);
            *wr(entity_dims()) =
                std::mem::take(&mut self.entity_dims);
            *lk(mega_blast_queue()) =
                std::mem::take(&mut self.queue);
            *lk(clients()) = std::mem::take(&mut self.clients);
            *lk(forceloaded()) =
                std::mem::take(&mut self.forced);
            set_test_region(self.region.0.clone(), self.region.1.clone());
            world_rng::restore(self.rng);
            GR_DO_TILE_DROPS.store(self.tile_drops, Ordering::Relaxed);
            GR_MOB_LOOT.store(self.mob_loot, Ordering::Relaxed);
            *lk(block_ticks()) = std::mem::replace(
                &mut self.scheduled,
                scheduled_ticks::ScheduledTicks::new(),
            );
            *lk(mob_fire_ticks()) =
                std::mem::take(&mut self.fire_ticks);
            *lk(sheared()) = std::mem::take(&mut self.sheared);
            *lk(mob_loot_hits()) = std::mem::take(&mut self.loot_hits);
            TICK_IDX.store(self.tick, Ordering::Relaxed);
            THUNDERING.store(self.thundering, Ordering::Relaxed);
        }
    }

    fn mob_in(eid: i32, pos: (f64, f64, f64), dim: DimId, name: &str) -> Arc<Mob> {
        let past = Instant::now() - Duration::from_secs(10);
        Arc::new(Mob {
            dim,
            eid,
            uuid: [0; 16],
            etype: name_to_etype(name).unwrap(),
            pos: Mutex::new((pos.0, pos.1, pos.2, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(past),
            hurt_at: Mutex::new(past),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        })
    }

    fn arrow_at(eid: i32, x: f64, y: f64, z: f64, dx: f64) -> Arrow {
        Arrow {
            eid,
            owner: 7,
            x,
            y,
            z,
            dx,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 5.0,
            fire: 0,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
        }
    }

    /// `fill_cube` over one dimension's overlay: `block_at_dim` inside the box
    /// reads only the explicit states, never generated terrain.
    fn fill_cube_dim(dim: DimId, at: (i32, i32, i32), half: i32, st: u32) {
        let mut w = world().write_all();
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                let c = w.entry((dim, x >> 4, z >> 4)).or_default();
                for y in at.1 - half..=at.1 + half {
                    c.insert(local_idx(x, y, z), st);
                }
            }
        }
    }

    fn count_in_cube_dim(dim: DimId, at: (i32, i32, i32), half: i32, st: u32) -> usize {
        let w = world().read_all();
        let mut n = 0usize;
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                let Some(c) = w.get(&(dim, x >> 4, z >> 4)) else {
                    continue;
                };
                for y in at.1 - half..=at.1 + half {
                    if c.get(&local_idx(x, y, z)) == Some(&st) {
                        n += 1;
                    }
                }
            }
        }
        n
    }

    #[test]
    fn kill_mob_spawns_xp_in_the_mobs_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let etype = name_to_etype("zombie").unwrap();
        let mob = mob_in(88_001, (8.0, 40.0, 8.0), DimId::Nether, "zombie");
        lk(mobs()).push(mob);
        kill_mob(88_001, etype, 8.0, 40.0, 8.0);
        let xs = lk(xps());
        // `ExperienceOrb.award` pays 5 XP as the vanilla 3+1+1 threshold split,
        // not one orb.
        assert_eq!(xs.len(), 3, "5 XP pays out as three threshold orbs");
        for orb in xs.iter() {
            assert_eq!(
                entity_dim_of(orb.eid),
                DimId::Nether,
                "every orb must land in the mob's dimension, not the Overworld"
            );
        }
        assert_eq!(
            xs.iter().map(|orb| i32::from(orb.val)).sum::<i32>(),
            i32::from(mob_xp(etype)),
            "the orbs must add up to the mob's XP total"
        );
    }

    #[test]
    fn mob_env_die_drops_in_the_mobs_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let etype = name_to_etype("cow").unwrap();
        lk(mobs()).push(mob_in(
            88_002,
            (8.0, 40.0, 8.0),
            DimId::from_raw(3),
            "cow",
        ));
        mob_env_die(88_002, etype, 8.0, 40.0, 8.0, false);
        // Environmental death: drops but no XP.
        assert!(lk(xps()).is_empty());
        // A cow's vanilla table always rolls 1..=3 beef (its leather pool and
        // the set_count draw can be smaller, the beef pool cannot be empty),
        // so this test stays deterministic across loot streams.
        let dl = lk(drops());
        assert!(!dl.is_empty(), "mob loot still drops in a custom dimension");
        for d in dl.iter() {
            assert!(
                (d.x - 8.0).abs() < 2.0 && (d.y - 40.0).abs() < 2.0 && (d.z - 8.0).abs() < 2.0,
                "scatter in the entity's own dimension stays near the death point, got ({},{},{})",
                d.x,
                d.y,
                d.z
            );
        }
    }

    /// Install `json` as the datapack body for `table` — the same
    /// `raw_loot_tables` channel a pack override uses — and bump
    /// `CONTENT_REVISION` so the parsed-table cache re-reads it. Restores the
    /// previous body afterwards, so a vanilla mount is what remains.
    fn with_entity_loot_table<T>(table: &str, json: &str, f: impl FnOnce() -> T) -> T {
        let key = table.to_string();
        let previous = crate::raw_loot_tables()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), json.to_string());
        crate::CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        let out = f();
        crate::CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        {
            let mut tables = crate::raw_loot_tables()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match previous {
                Some(body) => tables.insert(key, body),
                None => tables.remove(&key),
            };
        }
        crate::CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        out
    }

    fn roll_mob_loot(eid: i32, etype: i64, facts: MobLootFacts) -> Vec<Stack> {
        mob_loot_roll(
            Some(eid),
            DimId::Overworld,
            etype,
            [8.0, 40.0, 8.0],
            facts,
            MobLootCredit::KillingHit,
        )
    }

    #[test]
    fn mob_death_rolls_the_mounted_entity_table_not_the_fallback() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let etype = name_to_etype("zombie").expect("zombie");
        let diamond = name_to_item("diamond").expect("diamond");
        let body = r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
        let before = mob_loot_fallback_count();
        let drops = with_entity_loot_table("minecraft:entities/zombie", body, || {
            roll_mob_loot(910_100, etype, MobLootFacts::default())
        });
        assert_eq!(
            mob_loot_fallback_count(),
            before,
            "a mounted table is the normal path, never the data-less fallback"
        );
        assert_eq!(drops.len(), 1, "one roll of the override pool: {drops:?}");
        assert_eq!(drops[0].0, diamond, "the datapack body is what rolled");
        assert_eq!(drops[0].1, 1);
        // The body was injected, not copied: once restored, the same roll reads
        // whatever the install mounts instead.
        if crate::chest_loot::loot_table_available("minecraft:entities/zombie") {
            let restored = roll_mob_loot(910_101, etype, MobLootFacts::default());
            assert!(
                !restored.iter().any(|stack| stack.0 == diamond),
                "the override must not survive the restore: {restored:?}"
            );
        }
    }

    /// `/loot ... kill <target>` must be the same evaluator roll as a death,
    /// with the command source entity supplying the vanilla "genericKill"
    /// attacker facts: `LAST_DAMAGE_PLAYER` for a player source (that is what
    /// `killed_by_player` tests), `ATTACKING_ENTITY` for the enchantment bonus,
    /// and no `TOOL` (so `match_tool` stays closed).
    #[test]
    fn command_kill_rolls_with_the_command_source_attacker_facts() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let zombie = name_to_etype("zombie").expect("zombie");
        let diamond = name_to_item("diamond").expect("diamond");
        let emerald = name_to_item("emerald").expect("emerald");
        let obsidian = name_to_item("obsidian").expect("obsidian");
        // One pool per context fact, each impossible without that fact.
        let body = r#"{"pools":[
            {"rolls":1.0,"conditions":[{"condition":"minecraft:killed_by_player"}],"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]},
            {"rolls":1.0,"conditions":[{"condition":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.0}}],"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]},
            {"rolls":1.0,"conditions":[{"condition":"minecraft:match_tool","predicate":{"items":"minecraft:diamond_sword"}}],"entries":[{"type":"minecraft:item","name":"minecraft:obsidian"}]}
        ]}"#;
        let (mut client, _rx) = client_pair();
        client.eid = 930_806;
        let client = Arc::new(client);
        {
            let mut inventory = lk(&client.inv);
            inventory.insert(
                held_player_menu_slot(*lk(&client.held)),
                crate::p1_combat_tests::enchanted_stack(
                    "diamond_sword",
                    &[(enchant_id("minecraft:looting").expect("looting id"), 3)],
                ),
            );
        }
        // The attacker facts resolve through the live client registry, exactly as
        // a real command source does.
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        with_entity_loot_table("minecraft:entities/zombie", body, || {
            let from_player = mob_loot_from_command(
                DimId::Overworld,
                zombie,
                [8.0, 40.0, 8.0],
                MobLootFacts::default(),
                Some(client.eid),
            );
            assert!(
                from_player.iter().any(|stack| stack.0 == diamond),
                "a player-run command kill earns killed_by_player loot: {from_player:?}"
            );
            assert!(
                from_player.iter().any(|stack| stack.0 == emerald),
                "the command source is ATTACKING_ENTITY, so its looting counts: {from_player:?}"
            );
            assert!(
                !from_player.iter().any(|stack| stack.0 == obsidian),
                "vanilla does not put the attacker's mainhand in TOOL: {from_player:?}"
            );
            let from_console = mob_loot_from_command(
                DimId::Overworld,
                zombie,
                [8.0, 40.0, 8.0],
                MobLootFacts::default(),
                None,
            );
            assert!(
                !from_console.iter().any(|stack| stack.0 == diamond),
                "a console kill has no LAST_DAMAGE_PLAYER: {from_console:?}"
            );
        });
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|registered| registered.eid != client.eid);
    }

    #[test]
    fn creeper_music_disc_needs_a_skeleton_attacker() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let creeper = name_to_etype("creeper").expect("creeper");
        let body = r##"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:gunpowder"}]},{"rolls":1.0,"conditions":[{"condition":"minecraft:entity_properties","entity":"attacker","predicate":{"type":"#minecraft:skeletons"}}],"entries":[{"type":"minecraft:tag","expand":true,"name":"minecraft:creeper_drop_music_discs"}]}]}"##;
        with_entity_loot_table("minecraft:entities/creeper", body, || {
            lk(mobs()).push(mob_in(
                920_001,
                (8.0, 40.0, 8.0),
                DimId::Overworld,
                "skeleton",
            ));
            lk(mobs()).push(mob_in(
                920_002,
                (8.0, 40.0, 8.0),
                DimId::Overworld,
                "zombie",
            ));
            let discs_after = |attacker: i32| {
                record_mob_loot_attacker(920_010, attacker, MobLootDirect::Attacker);
                roll_mob_loot(920_010, creeper, MobLootFacts::default())
                    .into_iter()
                    .filter(|stack| {
                        item_to_name(stack.0).is_some_and(|name| name.starts_with("music_disc_"))
                    })
                    .count()
            };
            assert_eq!(
                discs_after(920_001),
                1,
                "a skeleton's kill satisfies the vanilla attacker predicate"
            );
            assert_eq!(
                discs_after(920_002),
                0,
                "a zombie attacker must leave the disc pool closed"
            );
        });
    }

    #[test]
    fn the_mounted_vanilla_creeper_table_gates_the_disc_on_a_skeleton_attacker() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        if crate::chest_loot::vanilla_loot_table_json("minecraft:entities/creeper").is_none() {
            // This checkout mounts no vanilla data; the injected-body test above
            // pins the same vanilla predicate shape through the datapack channel.
            return;
        }
        let creeper = name_to_etype("creeper").expect("creeper");
        lk(mobs()).push(mob_in(
            920_101,
            (8.0, 40.0, 8.0),
            DimId::Overworld,
            "skeleton",
        ));
        lk(mobs()).push(mob_in(
            920_102,
            (8.0, 40.0, 8.0),
            DimId::Overworld,
            "zombie",
        ));
        let discs_after = |attacker: i32, seed: u64| {
            world_rng::seed(seed);
            record_mob_loot_attacker(920_110, attacker, MobLootDirect::Attacker);
            roll_mob_loot(920_110, creeper, MobLootFacts::default())
                .into_iter()
                .filter(|stack| {
                    item_to_name(stack.0).is_some_and(|name| name.starts_with("music_disc_"))
                })
                .count()
        };
        let mut skeleton_discs = 0usize;
        let mut zombie_discs = 0usize;
        for seed in 0..32u64 {
            skeleton_discs += discs_after(920_101, seed);
            zombie_discs += discs_after(920_102, seed);
        }
        assert!(
            skeleton_discs > 0,
            "the mounted vanilla creeper table must drop a disc for a skeleton kill"
        );
        assert_eq!(
            zombie_discs, 0,
            "the mounted vanilla creeper table must keep the disc pool closed for other killers"
        );
    }

    #[test]
    fn looting_context_drives_the_bonus_loot_roll() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let zombie = name_to_etype("zombie").expect("zombie");
        let iron = name_to_item("iron_ingot").expect("iron_ingot");
        let body = r#"{"pools":[{"rolls":1.0,"conditions":[{"condition":"minecraft:killed_by_player"},{"condition":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.0}}],"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot"}]}]}"#;
        with_entity_loot_table("minecraft:entities/zombie", body, || {
            let iron_with = |looting: i32| {
                remember_mob_loot_hit(930_001, |hit| {
                    hit.attacker_is_player = true;
                    hit.attacker_type = Some("minecraft:player".to_string());
                    hit.enchantments.clear();
                    if looting > 0 {
                        hit.enchantments
                            .insert("minecraft:looting".to_string(), looting);
                    }
                });
                roll_mob_loot(930_001, zombie, MobLootFacts::default())
                    .into_iter()
                    .filter(|stack| stack.0 == iron)
                    .count()
            };
            assert_eq!(iron_with(0), 0, "unenchanted_chance 0.0 must never fire");
            assert_eq!(iron_with(3), 1, "looting 3 must satisfy the enchanted chance");
        });
    }

    #[test]
    fn burning_context_drives_furnace_smelt() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let zombie = name_to_etype("zombie").expect("zombie");
        let potato = name_to_item("potato").expect("potato");
        let baked = name_to_item("baked_potato").expect("baked_potato");
        let body = r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:potato","functions":[{"function":"minecraft:furnace_smelt","conditions":[{"condition":"minecraft:entity_properties","entity":"this","predicate":{"flags":{"is_on_fire":true}}}]}]}]}]}"#;
        with_entity_loot_table("minecraft:entities/zombie", body, || {
            let cool = roll_mob_loot(940_001, zombie, MobLootFacts::default());
            assert_eq!(cool.len(), 1);
            assert_eq!(cool[0].0, potato, "a mob that died unlit drops the raw item");
            let burning = roll_mob_loot(
                940_002,
                zombie,
                MobLootFacts {
                    burning: true,
                    ..Default::default()
                },
            );
            assert_eq!(burning.len(), 1);
            assert_eq!(
                burning[0].0, baked,
                "`furnace_smelt` reads the on-fire context, not a parallel cooked table"
            );
        });
    }

    #[test]
    fn slime_size_context_gates_the_slimeball_drop() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let slime = name_to_etype("slime").expect("slime");
        let slime_ball = name_to_item("slime_ball").expect("slime_ball");
        let body = r#"{"pools":[{"rolls":1.0,"conditions":[{"condition":"minecraft:entity_properties","entity":"this","predicate":{"type_specific":{"type":"minecraft:slime","size":1}}}],"entries":[{"type":"minecraft:item","name":"minecraft:slime_ball"}]}]}"#;
        with_entity_loot_table("minecraft:entities/slime", body, || {
            let small = roll_mob_loot(
                945_001,
                slime,
                MobLootFacts {
                    size: Some(1),
                    ..Default::default()
                },
            );
            assert_eq!(small.len(), 1);
            assert_eq!(small[0].0, slime_ball, "a size-1 slime drops slimeballs");
            let large = roll_mob_loot(945_002, slime, MobLootFacts::default());
            assert!(
                large.is_empty(),
                "a slime whose size context is absent fails the predicate closed: {large:?}"
            );
        });
    }

    #[test]
    fn equipment_enchantments_fold_into_the_loot_context() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let looting = enchant_id("looting").expect("looting");
        let sword = name_to_item("diamond_sword").expect("diamond_sword");
        let main = vec![(
            COMP_ENCHANTMENTS,
            enchantments_data(&[(looting, 3)], true),
        )];
        let off = vec![(
            COMP_ENCHANTMENTS,
            enchantments_data(&[(looting, 2)], true),
        )];
        let mut levels = std::collections::BTreeMap::new();
        loot_enchantment_levels(&[(sword, 1, main), (sword, 1, off)], &mut levels);
        assert_eq!(
            levels.get("minecraft:looting"),
            Some(&3),
            "`getEnchantmentLevel` is the max across equipped stacks"
        );
    }

    #[test]
    fn a_players_equipment_enchantments_reach_the_hit_record() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let _guard = world_guard();
        let _w = DimWorld::take();
        let looting = enchant_id("looting").expect("looting");
        let sword = name_to_item("diamond_sword").expect("diamond_sword");
        let (client, _socket) = crate::effect_tests::client_pair_with_eid(990_001);
        *lk(&client.held) = 0;
        lk(&client.inv).insert(
            36,
            (
                sword,
                1,
                vec![(
                    COMP_ENCHANTMENTS,
                    enchantments_data(&[(looting, 3)], true),
                )],
            ),
        );
        let client = Arc::new(client);
        lk(&client.effs).push(Eff {
            id: name_to_effect("luck").expect("luck"),
            amp: 1,
            left: 100,
        });
        lk(clients()).push(client);
        lk(mobs()).push(mob_in(
            990_002,
            (8.0, 40.0, 8.0),
            DimId::Overworld,
            "zombie",
        ));
        record_mob_loot_attacker(990_002, 990_001, MobLootDirect::Attacker);
        let hit = take_mob_loot_hit(990_002).expect("the accepted hit leaves a context");
        assert!(hit.attacker_is_player, "a client is a player attacker");
        assert_eq!(hit.attacker_type.as_deref(), Some("minecraft:player"));
        assert_eq!(
            hit.enchantments.get("minecraft:looting"),
            Some(&3),
            "the mainhand's looting level reaches the roll"
        );
        assert_eq!(hit.tool_item.as_deref(), Some("diamond_sword"));
        assert_eq!(
            hit.luck, 2.0,
            "Luck amplifier 1 is `generic.luck` 2.0 for bonus_rolls/quality"
        );
    }

    /// `direct_attacker` equipment is the *direct* entity's. A melee hit's
    /// direct entity is the attacker (Fire Aspect cooks), a projectile's is the
    /// arrow/trident (not a living entity, so it never cooks even though the
    /// shooter's mainhand has Fire Aspect).
    #[test]
    fn projectile_kills_do_not_cook_meat_with_the_shooters_fire_aspect() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        if crate::chest_loot::vanilla_loot_table_json("minecraft:entities/cow").is_none() {
            return;
        }
        let cow = name_to_etype("cow").expect("cow");
        let beef = name_to_item("beef").expect("beef");
        let cooked = name_to_item("cooked_beef").expect("cooked_beef");
        let fire_aspect = enchant_id("fire_aspect").expect("fire_aspect");
        let sword = name_to_item("diamond_sword").expect("diamond_sword");
        let (client, _socket) = crate::effect_tests::client_pair_with_eid(991_001);
        *lk(&client.held) = 0;
        lk(&client.inv).insert(
            held_player_menu_slot(0),
            (
                sword,
                1,
                vec![(
                    COMP_ENCHANTMENTS,
                    enchantments_data(&[(fire_aspect, 2)], true),
                )],
            ),
        );
        lk(clients()).push(Arc::new(client));
        let roll = |direct: MobLootDirect, eid: i32, seed: u64| {
            world_rng::seed(seed);
            record_mob_loot_attacker(eid, 991_001, direct);
            roll_mob_loot(eid, cow, MobLootFacts::default())
        };
        let mut melee_cooked = false;
        for seed in 0..16u64 {
            let drops = roll(MobLootDirect::Attacker, 991_100, seed);
            assert!(
                !drops.iter().any(|stack| stack.0 == beef),
                "a melee kill with Fire Aspect smelts every beef roll: {drops:?}"
            );
            melee_cooked |= drops.iter().any(|stack| stack.0 == cooked);
        }
        assert!(melee_cooked, "the melee lane must cook at least one beef roll");
        for seed in 0..16u64 {
            let drops = roll(MobLootDirect::Projectile, 991_200, seed);
            assert!(
                !drops.iter().any(|stack| stack.0 == cooked),
                "an arrow/trident kill must not cook off the shooter's Fire Aspect: {drops:?}"
            );
        }
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|registered| registered.eid != 991_001);
    }

    /// `/kill`, `/damage`, `/execute kill`, conduit and instant-damage magic all
    /// name no attacking entity: the death roll keeps the `lastHurtByPlayer`
    /// memory (`killed_by_player`) but must not apply Looting or equipment.
    #[test]
    fn admin_deaths_keep_the_memory_credit_but_lose_attacker_credit() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let zombie = name_to_etype("zombie").expect("zombie");
        let diamond = name_to_item("diamond").expect("diamond");
        let emerald = name_to_item("emerald").expect("emerald");
        let body = r#"{"pools":[
            {"rolls":1.0,"conditions":[{"condition":"minecraft:killed_by_player"}],"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]},
            {"rolls":1.0,"conditions":[{"condition":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.0}}],"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}
        ]}"#;
        with_entity_loot_table("minecraft:entities/zombie", body, || {
            let record_looting_hit = |eid: i32| {
                lk(mobs()).push(mob_in(
                    eid,
                    (8.0, 40.0, 8.0),
                    DimId::Overworld,
                    "zombie",
                ));
                remember_mob_loot_hit(eid, |hit| {
                    hit.attacker_is_player = true;
                    hit.attacker_type = Some("minecraft:player".to_string());
                    hit.enchantments
                        .insert("minecraft:looting".to_string(), 3);
                    hit.source_is_killing = false;
                });
            };
            record_looting_hit(931_001);
            kill_mob_memory_credit(931_001, zombie, 8.0, 40.0, 8.0);
            let admin: Vec<i64> = lk(drops()).iter().map(|drop| drop.item).collect();
            assert!(
                admin.contains(&diamond),
                "a recent player hit still earns killed_by_player loot: {admin:?}"
            );
            assert!(
                !admin.contains(&emerald),
                "`genericKill` names no ATTACKING_ENTITY, so Looting must not fire: {admin:?}"
            );
            lk(drops()).clear();
            record_looting_hit(931_002);
            kill_mob(931_002, zombie, 8.0, 40.0, 8.0);
            let combat: Vec<i64> = lk(drops()).iter().map(|drop| drop.item).collect();
            assert!(
                combat.contains(&emerald),
                "the killing-hit lane keeps its Looting credit: {combat:?}"
            );
        });
    }

    #[test]
    fn a_missing_entity_table_is_an_observable_last_resort() {
        let _guard = world_guard();
        let _w = DimWorld::take();
        let before = mob_loot_fallback_count();
        let drops = roll_mob_loot(950_001, 9_999, MobLootFacts::default());
        assert!(drops.is_empty(), "no table, no invented drop: {drops:?}");
        assert_eq!(
            mob_loot_fallback_count(),
            before + 1,
            "the data-less path is counted instead of passing for a vanilla roll"
        );
    }

    #[test]
    fn explode_at_dim_destroys_only_its_own_dimensions_blocks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        world_rng::seed(0x05ee_dd1e);
        let reg = breg().unwrap();
        let mushroom = reg.state_of("minecraft:red_mushroom", None);
        let at = (500_032, 100, -500_032);
        let half = (4.0f64 * 1.75).ceil() as i32 + 2;
        // Identical fill in both dimensions; the blast must clear exactly one.
        fill_cube_dim(DimId::Nether, at, half, mushroom);
        fill_cube_dim(DimId::Overworld, at, half, mushroom);
        let ow_before = count_in_cube_dim(DimId::Overworld, at, half, mushroom);
        let nether_before = count_in_cube_dim(DimId::Nether, at, half, mushroom);
        explode_at_dim(DimId::Nether, at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5, 4.0);
        for _ in 0..64 {
            if lk(mega_blast_queue())
                .is_empty()
            {
                break;
            }
            mega_blast_tick_drain();
        }
        let nether_after = count_in_cube_dim(DimId::Nether, at, half, mushroom);
        assert!(
            nether_after < nether_before,
            "the Nether blast must destroy Nether cells ({nether_before} -> {nether_after})"
        );
        assert_eq!(
            count_in_cube_dim(DimId::Overworld, at, half, mushroom),
            ow_before,
            "the Overworld cells at the same coordinates are untouched"
        );
    }

    #[test]
    fn primed_tnt_detonates_in_its_registered_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        world_rng::seed(0x05ee_d7a7);
        let reg = breg().unwrap();
        let mushroom = reg.state_of("minecraft:red_mushroom", None);
        let at = (8, 60, 8);
        let half = (4.0f64 * 1.75).ceil() as i32 + 2;
        fill_cube_dim(DimId::Nether, at, half, mushroom);
        fill_cube_dim(DimId::Overworld, at, half, mushroom);
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        lk(primed()).push(Primed {
            eid: 88_010,
            x: 8.5,
            y: 60.5,
            z: 8.5,
            left: 1,
        });
        set_entity_dim(88_010, DimId::Nether);
        let ow_before = count_in_cube_dim(DimId::Overworld, at, half, mushroom);
        let nether_before = count_in_cube_dim(DimId::Nether, at, half, mushroom);
        primed_tick();
        assert!(lk(primed()).is_empty());
        assert!(
            count_in_cube_dim(DimId::Nether, at, half, mushroom) < nether_before,
            "the fuse must detonate in the primed entity's own dimension"
        );
        assert_eq!(
            count_in_cube_dim(DimId::Overworld, at, half, mushroom),
            ow_before
        );
        assert_eq!(
            entity_dim_of(88_010),
            DimId::Overworld,
            "the detonated entity's dim entry is retired"
        );
    }

    #[test]
    fn projectile_nearest_player_and_loyalty_mob_are_resolved_before_wall() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let dim = DimId::Overworld;
        let reg = breg().unwrap();
        for (x, name) in [(1, "water"), (2, "short_grass"), (8, "stone")] {
            set_block_dim(
                dim,
                x,
                200,
                0,
                reg.state_of(&format!("minecraft:{name}"), None),
            );
        }
        let mob = mob_in(890_001, (6., 200., 0.5), dim, "zombie");
        lk(mobs()).push(mob.clone());
        let (player, _rx) = client_pair();
        let player = Arc::new(player);
        *lk(&player.pos) = (4., 200., 0.5, 0., 0., true);
        lk(clients()).push(player.clone());
        lk(arrows()).push(arrow_at(890_002, 0.5, 200.5, 0.5, 8.));
        arrow_tick();
        assert_eq!(*lk(&mob.hp), 20.);
        let hp = *lk(&player.hp);
        assert!(hp < 20.);
        *lk(&player.invulnerable) = 0;
        *lk(&player.pos) = (7.5, 200., 0.5, 0., 0., true);
        let mut trident = arrow_at(890_003, 0.5, 200.5, 0.5, 8.);
        trident.kind = 1;
        trident.loy = 1;
        lk(arrows()).push(trident);
        arrow_tick();
        assert_eq!(*lk(&mob.hp), 15.);
        assert_eq!(*lk(&player.hp), hp);
        assert!(lk(trident_returning()).remove(&890_003));
        lk(trident_seen()).remove(&890_003);
    }

    #[test]
    fn arrow_sticks_into_blocks_in_its_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        // Nether stone where both arrows pass: only the Nether arrow sticks.
        {
            let mut w = world().write_all();
            w.entry((DimId::Nether, 0, 0))
                .or_default()
                .insert(local_idx(8, 100, 8), stone);
        }
        lk(arrows()).extend([
            arrow_at(88_020, 8.5, 100.5, 8.5, 0.0),
            arrow_at(88_021, 8.5, 100.5, 8.5, 0.0),
        ]);
        set_entity_dim(88_020, DimId::Nether);
        arrow_tick();
        let ar = lk(arrows());
        let nether_arrow = ar.iter().find(|a| a.eid == 88_020).unwrap();
        let ow_arrow = ar.iter().find(|a| a.eid == 88_021).unwrap();
        assert!(nether_arrow.stuck, "a Nether arrow sticks into a Nether block");
        assert!(
            !ow_arrow.stuck,
            "a Nether block must not stop an Overworld arrow"
        );
        drop(ar);
        assert_eq!(entity_dim_of(88_021), DimId::Overworld);
    }

    #[test]
    fn arrow_hits_only_mobs_in_its_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        // The Overworld mob is listed first so the skip is observed, then the
        // Nether mob stands in the same spot and takes the hit.
        let om = mob_in(88_030, (9.0, 100.0, 8.5), DimId::Overworld, "zombie");
        let nm = mob_in(88_031, (9.0, 100.0, 8.5), DimId::Nether, "zombie");
        lk(mobs()).extend([om, nm]);
        lk(arrows())
            .push(arrow_at(88_022, 8.0, 100.0, 8.5, 2.0));
        set_entity_dim(88_022, DimId::Nether);
        arrow_tick();
        let ml = lk(mobs());
        let ow_hp = *lk(&ml.iter().find(|m| m.eid == 88_030).unwrap().hp);
        let nether_hp = *lk(&ml.iter().find(|m| m.eid == 88_031).unwrap().hp);
        assert_eq!(ow_hp, 20.0, "a Nether arrow passes through an Overworld mob");
        assert!(nether_hp < 20.0, "a Nether arrow damages a Nether mob");
    }

    #[test]
    fn firework_blast_damages_only_its_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        let om = mob_in(88_040, (9.0, 100.0, 8.5), DimId::Overworld, "zombie");
        let nm = mob_in(88_041, (9.0, 100.0, 8.5), DimId::Nether, "zombie");
        lk(mobs()).extend([om, nm]);
        firework_explode(DimId::Nether, 9.0, 100.5, 8.5, 2, -1);
        let ml = lk(mobs());
        let ow_hp = *lk(&ml.iter().find(|m| m.eid == 88_040).unwrap().hp);
        let nether_hp = *lk(&ml.iter().find(|m| m.eid == 88_041).unwrap().hp);
        assert_eq!(ow_hp, 20.0);
        assert!(nether_hp < 20.0, "the burst must hit same-dimension mobs");
        drop(ml);
        // The tick path resolves the dim off the side table and retires it.
        lk(fireworks())
            .push(Firework {
                eid: 88_042,
                owner: 7,
                x: 9.0,
                y: 100.5,
                z: 8.5,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                ttl: 1,
                explosions: 0,
            });
        set_entity_dim(88_042, DimId::from_raw(3));
        fireworks_step();
        assert!(lk(fireworks()).is_empty());
        assert_eq!(entity_dim_of(88_042), DimId::Overworld);
    }

    #[test]
    fn explosion_packets_reach_only_same_dimension_clients() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        // Two clients at the same spot, one in the Nether one in the
        // Overworld: only the Nether client takes blast damage.
        let (mut nether_client, _rx1) = client_pair();
        nether_client.eid = 4242;
        *lk(&nether_client.dim) = DimId::Nether;
        *lk(&nether_client.pos) =
            (9.0, 100.0, 8.5, 0.0, 0.0, true);
        let (mut ow_client, _rx2) = client_pair();
        ow_client.eid = 4343;
        *lk(&ow_client.pos) =
            (9.0, 100.0, 8.5, 0.0, 0.0, true);
        let nether_client = Arc::new(nether_client);
        let ow_client = Arc::new(ow_client);
        lk(clients())
            .extend([nether_client.clone(), ow_client.clone()]);
        explode_at_dim(DimId::Nether, 9.0, 100.5, 8.5, 4.0);
        let nether_hp = *lk(&nether_client.hp);
        let ow_hp = *lk(&ow_client.hp);
        assert!(nether_hp < 20.0, "a Nether blast hurts a Nether player");
        assert_eq!(ow_hp, 20.0, "a Nether blast cannot hurt an Overworld player");
    }
}

// ---------- explosion parity regressions ----------
#[cfg(test)]
mod explosion_parity_tests {
    #[cfg(megu_vanilla_data)]
    use super::dim_entity_tests::DimWorld;
    use super::*;

    #[test]
    fn explosion_damage_point_blank_tnt_is_vanilla_57() {
        assert_eq!(explosion_damage_value(4.0, 0.0, 1.0), 57.0);
        assert_eq!(explosion_damage_value(4.0, 0.0, 0.0), 0.0);
    }

    /// `Explosion.explode`'s `hitPlayers` predicate: a creative player and a
    /// spectator are exempt from the blast impulse, a survival or adventure
    /// player is not. The old gate was `gm != 1`, so `gm == 3` still received an
    /// impulse entry here.
    #[test]
    fn explosion_knockback_is_exempt_for_creative_and_spectator() {
        assert!(explosion_knockback_exempt(1), "creative");
        assert!(explosion_knockback_exempt(3), "spectator");
        assert!(!explosion_knockback_exempt(0), "survival");
        assert!(!explosion_knockback_exempt(2), "adventure");
    }

    #[test]
    fn explosion_knockback_is_reduced_by_resistance_attribute() {
        let unarmored = explosion_knockback_strength(0.5, 1.0, 0.0);
        let blast_protection_iv = explosion_knockback_strength(0.5, 1.0, 0.6);
        assert!((unarmored - 0.5).abs() < 1e-9);
        assert!((blast_protection_iv - 0.2).abs() < 1e-9);
        assert_eq!(explosion_knockback_strength(0.5, 1.0, 1.0), 0.0);
    }

    /// `Explosion.explode` records a player in `hitPlayers` only outside
    /// `isSpectator() || (isCreative() && abilities.invulnerable)`, and
    /// `finalizeExplosion` sends `Vec3.ZERO` to a player missing from it. A
    /// spectator standing in the same blast as a survival player must therefore
    /// take neither the impulse nor the damage, while the survival player takes
    /// both. The old gate was `gm != 1`, so the spectator at `gm == 3` still got
    /// an impulse entry.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn explosion_spectator_is_exempt_from_knockback_but_survival_is_not() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let survival = crate::effect_tests::client_pair_with_eid(990_311).0;
        *lk(&survival.gm) = 0;
        *lk(&survival.pos) = (1.0, 100.0, 0.5, 0.0, 0.0, true);
        let spectator = crate::effect_tests::client_pair_with_eid(990_312).0;
        *lk(&spectator.gm) = 3;
        *lk(&spectator.pos) = (1.0, 100.0, 0.5, 0.0, 0.0, true);
        let survival = Arc::new(survival);
        let spectator = Arc::new(spectator);
        lk(clients()).extend([survival.clone(), spectator.clone()]);

        let spec = ExplosionSpec::new(
            DimId::Overworld,
            [0.5, 100.5, 0.5],
            4.0,
            ExplosionInteraction::Mob,
            DamageSource::new("explosion"),
        );
        let impulses = explosion_hurt_entities(&spec, 4.0);
        let survival_impulse = impulses
            .get(&990_311)
            .copied()
            .expect("a survival player takes the explosion impulse");
        assert!(
            survival_impulse.iter().any(|component| *component != 0.0),
            "the survival impulse is not zero: {survival_impulse:?}"
        );
        assert!(
            !impulses.contains_key(&990_312),
            "a spectator is missing from hitPlayers, so its packet impulse is Vec3.ZERO"
        );
        assert!(
            *lk(&survival.hp) < 20.0,
            "the blast hurts the survival player"
        );
        assert_eq!(
            *lk(&spectator.hp),
            20.0,
            "the blast cannot hurt a spectator"
        );
        // Leave the shared client list as the rest of the suite expects it.
        lk(clients()).retain(|client| ![990_311, 990_312].contains(&client.eid));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn explosion_seen_percent_open_air_one_and_solid_wall_zero() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let center = [0.5, 200.5, 0.5];
        let target = player_explosion_aabb(5.5, 200.0, 0.5);
        assert_eq!(seen_percent(center, target, DimId::Overworld), 1.0);
        for y in 198..=202 {
            for z in -2..=3 {
                set_block_dim(DimId::Overworld, 3, y, z, stone);
            }
        }
        assert_eq!(seen_percent(center, target, DimId::Overworld), 0.0);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn explosion_live_mob_blast_never_breaks_obsidian_or_ancient_debris() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = DimWorld::take();
        world_rng::seed(0x0b5e_1a57);
        let reg = breg().unwrap();
        let obsidian = reg.state_of("minecraft:obsidian", None);
        let debris = reg.state_of("minecraft:ancient_debris", None);
        let frame = reg.state_of("minecraft:end_portal_frame", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        let at = (1000, 100, 1000);
        set_block_dim(DimId::Overworld, at.0, at.1, at.2, dirt);
        set_block_dim(DimId::Overworld, at.0 + 1, at.1, at.2, obsidian);
        set_block_dim(DimId::Overworld, at.0 - 1, at.1, at.2, debris);
        set_block_dim(DimId::Overworld, at.0, at.1, at.2 + 1, frame);
        GR_MOB_GRIEFING.store(1, Ordering::Relaxed);
        live_mob_explosion(
            DimId::Overworld,
            [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5],
            4.0,
            &[],
        );
        assert_eq!(block_at_dim(DimId::Overworld, at.0, at.1, at.2), 0);
        assert_eq!(block_at_dim(DimId::Overworld, at.0 + 1, at.1, at.2), obsidian);
        assert_eq!(block_at_dim(DimId::Overworld, at.0 - 1, at.1, at.2), debris);
        assert_eq!(block_at_dim(DimId::Overworld, at.0, at.1, at.2 + 1), frame);
        // `mobGriefing=false` suppresses block removal entirely while the
        // same raycast explosion still emits and applies entity effects.
        set_block_dim(DimId::Overworld, at.0, at.1, at.2, dirt);
        GR_MOB_GRIEFING.store(0, Ordering::Relaxed);
        live_mob_explosion(
            DimId::Overworld,
            [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5],
            4.0,
            &[],
        );
        assert_eq!(block_at_dim(DimId::Overworld, at.0, at.1, at.2), dirt);
        GR_MOB_GRIEFING.store(1, Ordering::Relaxed);
    }
}

// ---------- per-entity dimension tests, no-registry lane (H1) ----------
// The side table, the award's ladder split and the model tick's dimension
// partition run without the vanilla fixture set, so these tests also run on
// strict-public exports that gate the `megu_vanilla_data` modules out.
#[cfg(test)]
mod dim_entity_pure_tests {
    use super::*;

    /// Save/restore the orb rows, the model table and the eid->DimId table so
    /// each test starts from empty stores even after a failed assertion.
    struct OrbStores {
        xps: Vec<Xp>,
        model: HashMap<i32, xp_orbs::XpOrb>,
        entity_dims: HashMap<i32, DimId>,
    }

    impl OrbStores {
        fn take() -> Self {
            Self {
                xps: std::mem::take(&mut *lk(xps())),
                model: std::mem::take(
                    &mut *lk(xp_orb_model()),
                ),
                entity_dims: std::mem::take(
                    &mut *wr(entity_dims()),
                ),
            }
        }
    }

    impl std::ops::Drop for OrbStores {
        fn drop(&mut self) {
            *lk(xps()) = std::mem::take(&mut self.xps);
            *lk(xp_orb_model()) =
                std::mem::take(&mut self.model);
            *wr(entity_dims()) =
                std::mem::take(&mut self.entity_dims);
        }
    }

    #[test]
    fn entity_dim_side_table_defaults_sets_and_clears() {
        let _guard = world_guard();
        let _s = OrbStores::take();
        assert_eq!(entity_dim_of(9_999_001), DimId::Overworld);
        set_entity_dim(9_999_001, DimId::Nether);
        assert_eq!(entity_dim_of(9_999_001), DimId::Nether);
        set_entity_dim(9_999_001, DimId::from_raw(3));
        assert_eq!(entity_dim_of(9_999_001), DimId::from_raw(3));
        clear_entity_dim(9_999_001);
        assert_eq!(entity_dim_of(9_999_001), DimId::Overworld);
        // Registering the Overworld stores no row — it is already the default.
        set_entity_dim(9_999_002, DimId::Nether);
        set_entity_dim(9_999_002, DimId::Overworld);
        assert!(rd(entity_dims())
            .get(&9_999_002)
            .is_none());
    }

    #[test]
    fn xp_spawn_dim_tags_the_orbs_dimension() {
        let _guard = world_guard();
        let _s = OrbStores::take();
        let eid = xp_spawn_dim(DimId::Nether, 1.0, 60.0, 1.0, 7);
        assert_eq!(entity_dim_of(eid), DimId::Nether);
        let eid = xp_spawn_dim(DimId::from_raw(3), 1.0, 60.0, 1.0, 7);
        assert_eq!(entity_dim_of(eid), DimId::from_raw(3));
        // The compatibility wrapper keeps landing orbs in the Overworld.
        let eid = xp_spawn(1.0, 60.0, 1.0, 7);
        assert_eq!(entity_dim_of(eid), DimId::Overworld);
        assert!(rd(entity_dims())
            .get(&eid)
            .is_none());
    }

    #[test]
    fn xp_award_splits_a_total_at_the_vanilla_ladder() {
        let _guard = world_guard();
        let _s = OrbStores::take();
        xp_award_dim(DimId::Overworld, 4.0, 60.0, 4.0, 100, None);
        // 100 pays out as 73 + 17 + 7 + 3, not as one entity of 100.
        let mut values: Vec<i16> = lk(xps()).iter().map(|x| x.val).collect();
        values.sort_unstable();
        assert_eq!(values, vec![3, 7, 17, 73]);
        // The award total is conserved and every unit is one entity.
        assert_eq!(lk(xps()).iter().map(|x| i64::from(x.val)).sum::<i64>(), 100);
        assert!(lk(xp_orb_model())
            .values()
            .all(|orb| orb.count == 1));
    }

    #[test]
    fn xp_model_tick_merges_only_within_one_dimension() {
        let _guard = world_guard();
        let _s = OrbStores::take();
        *lk(xps()) = vec![
            Xp { eid: 1, x: 4.0, y: 60.0, z: 4.0, val: 10, age: 0 },
            // Same value and the same id group (1 and 41 are one residue
            // class), one dimension apart from the first.
            Xp { eid: 41, x: 4.0, y: 60.0, z: 4.0, val: 10, age: 0 },
        ];
        set_entity_dim(41, DimId::Nether);
        assert!(
            xp_orb_tick(|_| true).is_empty(),
            "coincident orbs in different dimensions must not merge"
        );
        assert_eq!(lk(xps()).len(), 2);
        // Same dimension: the first scan of the first tick takes the later orb.
        *lk(xps()) = vec![
            Xp { eid: 1, x: 4.0, y: 60.0, z: 4.0, val: 10, age: 0 },
            Xp { eid: 41, x: 4.0, y: 60.0, z: 4.0, val: 10, age: 0 },
        ];
        xp_orb_model()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        set_entity_dim(41, DimId::Overworld);
        assert_eq!(xp_orb_tick(|_| true), vec![41]);
        assert_eq!(lk(xps()).len(), 1);
        // Two units of ten points: the row keeps the total, the model the count.
        assert_eq!(lk(xps())[0].val, 20);
        assert_eq!(lk(xp_orb_model()).get(&1).map(|orb| orb.count), Some(2));
    }
}

#[cfg(test)]
mod audit1_mace_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    fn audit_mob(eid: i32, etype: i64, x: f64) -> Arc<Mob> {
        Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((x, 66.0, 0.0, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        })
    }

    #[test]
    fn audit_mace_smash_impulses_mobs_and_nearby_players() {
        let _guard = crate::world_guard();
        let (attacker, _attacker_rx) = client_pair();
        let (mut bystander, mut bystander_rx) = client_pair();
        bystander.eid = 4244;
        bystander.uuid = [44; 16];
        *lk(&bystander.pos) = (1.0, 66.0, 0.0, 0.0, 0.0, false);
        let attacker = Arc::new(attacker);
        let bystander = Arc::new(bystander);
        lk(clients()).extend([attacker.clone(), bystander.clone()]);
        let mob = audit_mob(4300, 124, 1.0);
        let armor_stand = audit_mob(4301, 3, -1.0);
        lk(mobs()).extend([mob.clone(), armor_stand.clone()]);

        wind_burst_apply(&attacker, MaceSmash {
            dim: DimId::Overworld,
            target: 9999,
            center: [0.0, 66.0, 0.0],
            origin: [0.0, 66.0, 0.0],
            level: 1,
            fall: 4.0,
        });

        let vel = *lk(&mob.vel);
        assert!(vel[0] > 1.0, "mob deltaMovement records the radial impulse: {vel:?}");
        assert!(vel[1] > 0.7, "mob impulse adds the Wind Burst launch on top of the smash pulse: {vel:?}");
        let pos = *lk(&mob.pos);
        assert!(pos.0 > 1.0, "mob movement uses the collision sweep instead of a raw teleport: {pos:?}");
        // Vanilla exempts only *marker* armor stands; ours are never markers,
        // so the smash pulse pushes them like any other living entity.
        let stand_vel = *lk(&armor_stand.vel);
        assert!(stand_vel[0] < -1.0, "non-marker armor stand takes the smash impulse: {stand_vel:?}");
        assert!(lk(&armor_stand.pos).0 < -1.0);

        let packet = read_packet(&mut bystander_rx, Instant::now() + Duration::from_secs(1))
            .expect("nearby player receives a velocity impulse packet");
        assert_eq!(packet.0, 0x5a);
        assert_eq!(packet.1, velocity_pkt(4244, 14000, 5600, 0));
        // Smash broadcasts the 0x28 (2013) level event before the Wind Burst pass.
        let smash_event = read_packet(&mut bystander_rx, Instant::now() + Duration::from_secs(1))
            .expect("nearby player receives the mace smash level event");
        assert_eq!(smash_event.0, 0x28);
        // The Wind Burst burst is attacker-centered and includes everyone in
        // range, so the bystander gets a second, explosion-falloff impulse.
        let burst = read_packet(&mut bystander_rx, Instant::now() + Duration::from_secs(1))
            .expect("nearby player receives the Wind Burst knockback packet");
        assert_eq!(burst.0, 0x5a);
        assert_ne!(burst.1, packet.1);

        lk(mobs()).retain(|mob| ![4300, 4301].contains(&mob.eid));
        lk(clients()).retain(|client| ![4242, 4244].contains(&client.eid));
    }

    #[test]
    fn armor_stand_damage_filter_and_fall_immunity_follow_vanilla_tags() {
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("fall")),
            ArmorStandDamage::Immune
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("mob_attack")),
            ArmorStandDamage::Immune
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("drown")),
            ArmorStandDamage::Immune
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("arrow")),
            ArmorStandDamage::Kill
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("out_of_world")),
            ArmorStandDamage::Kill
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("player_attack")),
            ArmorStandDamage::Damage
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("in_fire")),
            ArmorStandDamage::Ignite
        );
        assert_eq!(
            armor_stand_damage_disposition(&DamageSource::new("on_fire")),
            ArmorStandDamage::Damage
        );

        let stand = audit_mob(99101, 3, 0.0);
        // Fall damage must leave armor stand untouched.
        assert_eq!(
            apply_mob_damage(
                &stand,
                50.0,
                &DamageSource::new("fall"),
                None,
                MobDeathMode::Defer,
            ),
            None
        );
        assert_eq!(*lk(&stand.hp), 20.0);
        // in_fire ignites for 5s without instant kill.
        assert_eq!(
            apply_mob_damage(
                &stand,
                1.0,
                &DamageSource::new("in_fire"),
                None,
                MobDeathMode::Defer,
            ),
            None
        );
        assert_eq!(*lk(&stand.fire_ticks), 100);
        // Arrow kills in one hit.
        assert_eq!(
            apply_mob_damage(
                &stand,
                2.0,
                &DamageSource::new("arrow"),
                None,
                MobDeathMode::Defer,
            ),
            Some(0.0)
        );
    }

    #[test]
    fn mace_smash_impulse_scales_horizontal_by_knockback_resistance() {
        let center = [0.0, 66.0, 0.0];
        // Vanilla `getKnockbackPower`: (3.5 - dist) * 0.7 * heavy *
        // (1 - resistance); the constant 0.7 vertical is never scaled.
        let near = |resistance, heavy| {
            mace_smash_impulse(center, [1.0, 66.0, 0.0], heavy, resistance)
        };
        let impulse = near(0.0, 1.0).unwrap();
        assert!((impulse[0] - 1.75).abs() < 1e-9 && impulse[1] == 0.7 && impulse[2] == 0.0);
        let impulse = near(0.5, 1.0).unwrap();
        assert!((impulse[0] - 0.875).abs() < 1e-9 && impulse[1] == 0.7);
        let impulse = near(0.0, 2.0).unwrap();
        assert!((impulse[0] - 3.5).abs() < 1e-9);
        assert!(near(1.0, 1.0).is_none());
        assert!(mace_smash_impulse(center, [4.0, 66.0, 0.0], 1.0, 0.0).is_none());
    }

    #[test]
    fn wind_burst_explosion_impulse_uses_radius_falloff_and_level_multiplier() {
        let center = [0.0, 66.0, 0.0];
        // The attacker at the exact center pushes straight up through the
        // eye offset with the full level multiplier.
        let launch =
            wind_burst_explosion_impulse(center, [0.0, 66.0, 0.0], 67.62, 1.2, 0.0).unwrap();
        assert_eq!(launch[0], 0.0);
        assert_eq!(launch[2], 0.0);
        assert!((launch[1] - 1.2).abs() < 1e-9);
        // Inclusion is gated on feet distance <= 3.5.
        assert!(wind_burst_explosion_impulse(center, [3.5, 66.0, 0.0], 66.0, 1.2, 0.0).is_some());
        assert!(wind_burst_explosion_impulse(center, [3.51, 66.0, 0.0], 66.0, 1.2, 0.0).is_none());
        // (1 - d/3.5) falloff, scaled by level and explosion knockback resist.
        let mid = wind_burst_explosion_impulse(center, [1.75, 66.0, 0.0], 66.0, 1.2, 0.0).unwrap();
        assert!((mid[0] - 0.6).abs() < 1e-9);
        let resisted =
            wind_burst_explosion_impulse(center, [1.75, 66.0, 0.0], 66.0, 1.2, 0.5).unwrap();
        assert!((resisted[0] - 0.3).abs() < 1e-9);
    }

    #[test]
    fn sonic_boom_velocity_pushes_target_away_from_the_warden() {
        let _guard = crate::world_guard();
        let (player, _rx) = client_pair();
        let player = Arc::new(player);
        // Warden feet 10 blocks below the player: the push is pure vertical
        // 0.5 * (1 - knockback_resistance) along the eye direction.
        let packet = sonic_boom_velocity(&player, [0.0, 60.0, 0.0], None, 0.0).unwrap();
        assert_eq!(packet, velocity_pkt(player.eid, 0, 4000, 0));
        // Full knockback resistance zeroes the push.
        let resisted = sonic_boom_velocity(&player, [0.0, 60.0, 0.0], None, 1.0).unwrap();
        assert_eq!(resisted, velocity_pkt(player.eid, 0, 0, 0));
    }
}

#[cfg(test)]
mod damage_source_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    #[test]
    fn damage_source_flags_follow_vanilla_tag_sets() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let drown = damage_source_flags(&DamageSource::new("drown"));
        assert!(drown.bypasses_armor && drown.bypasses_shield);
        assert!(!drown.is_fire && !drown.is_projectile);

        let fall = damage_source_flags(&DamageSource::new("fall"));
        assert!(fall.is_fall && fall.bypasses_armor);

        let fire = damage_source_flags(&DamageSource::new("in_fire"));
        assert!(fire.is_fire && !fire.bypasses_shield && !fire.bypasses_armor);

        let on_fire = damage_source_flags(&DamageSource::new("on_fire"));
        assert!(on_fire.is_fire && on_fire.bypasses_armor && on_fire.bypasses_shield);

        let anvil = damage_source_flags(&DamageSource::new("falling_anvil"));
        assert!(anvil.bypasses_shield && !anvil.bypasses_armor);

        let melee = damage_source_flags(&DamageSource::new("mob_attack"));
        assert!(!melee.bypasses_armor && !melee.bypasses_shield && !melee.is_projectile);

        let kill = damage_source_flags(&DamageSource::new("generic_kill"));
        assert!(kill.bypasses_invulnerability && kill.bypasses_armor);
        assert!(kill.bypasses_resistance && !kill.bypasses_effects && !kill.bypasses_enchantments);

        // The three `getDamageAfterMagicAbsorb` tags are distinct sets in
        // 1.21.1: `starve` is the whole stage, the void/kill pair is Resistance
        // alone, and `sonic_boom` is the protection-family EPF alone.
        let starve = damage_source_flags(&DamageSource::new("starve"));
        assert!(starve.bypasses_armor && starve.bypasses_effects);
        assert!(!starve.bypasses_resistance && !starve.bypasses_enchantments);

        let sonic = damage_source_flags(&DamageSource::new("sonic_boom"));
        assert!(sonic.bypasses_armor && sonic.bypasses_enchantments);
        assert!(!sonic.bypasses_effects && !sonic.bypasses_resistance);

        let void = damage_source_flags(&DamageSource::new("out_of_world"));
        assert!(void.bypasses_resistance && void.bypasses_armor);
        assert!(!void.bypasses_effects && !void.bypasses_enchantments);
    }

    #[test]
    fn damage_source_totem_kind_gates_only_void_and_kill_sources() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _receiver) = client_pair();
        assert_eq!(
            damage_source_totem_kind(&client, &DamageSource::new("mob_attack")),
            TotemDamageKind::Ordinary
        );
        assert_eq!(
            damage_source_totem_kind(&client, &DamageSource::new("out_of_world")),
            TotemDamageKind::Void
        );
        assert_eq!(
            damage_source_totem_kind(&client, &DamageSource::new("generic_kill")),
            TotemDamageKind::Kill
        );
        client
            .generic_kill_pending
            .store(true, Ordering::SeqCst);
        assert_eq!(
            damage_source_totem_kind(&client, &DamageSource::new("generic")),
            TotemDamageKind::Kill
        );
    }

    #[test]
    fn damage_source_mitigated_skips_armor_only_for_bypassing_sources() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _receiver) = client_pair();
        *lk(&client.armor_pts) = 20;
        let client = Arc::new(client);
        assert_eq!(
            damage_source_mitigated(&client, 10.0, &DamageSource::new("drown")),
            10.0
        );
        let reduced = damage_source_mitigated(&client, 10.0, &DamageSource::new("player_attack"));
        assert!(reduced < 10.0, "armored player_attack must be mitigated: {reduced}");
    }

    /// `getDamageAfterMagicAbsorb`'s stage order with all three bypass tags
    /// live: armor 20 leaves 48% of the hit, Resistance III leaves 40% of that,
    /// and Protection IV's EPF 4 leaves 84% of the rest.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn damage_source_magic_absorb_applies_resistance_then_epf_unless_bypassed() {
        let _guard = crate::world_guard();
        let (client, _receiver) = client_pair();
        *lk(&client.armor_pts) = 20;
        let mut comps = Vec::new();
        comp_set(
            &mut comps,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(27, 4)], true),
        );
        lk(&client.inv).insert(6, (name_to_item("diamond_chestplate").unwrap(), 1, comps));
        *lk(&client.effs) = vec![Eff {
            id: 10,
            amp: 2,
            left: 20,
        }];
        let client = Arc::new(client);

        let mitigated = damage_source_mitigated(&client, 20.0, &DamageSource::new("player_attack"));
        let want = 20.0 * (1.0 - 12.0 / 25.0) * 0.4 * 0.84;
        assert!(
            (mitigated - want as f32).abs() < 1e-4,
            "{mitigated} vs {want}"
        );

        // `#bypasses_effects`: the post-armor amount returns before Resistance
        // and before EPF, so `starve` lands whole.
        assert_eq!(
            damage_source_mitigated(&client, 20.0, &DamageSource::new("starve")),
            20.0
        );
        // `#bypasses_enchantments`: `sonic_boom` also bypasses armor, keeps
        // Resistance (20 * 0.4) and drops the EPF term.
        let sonic = damage_source_mitigated(&client, 20.0, &DamageSource::new("sonic_boom"));
        assert!((sonic - 8.0).abs() < 1e-4, "sonic_boom got {sonic}");
        // `#bypasses_resistance`: the void/kill pair skips Resistance alone, so
        // protection EPF still cuts the post-armor amount.
        let void = damage_source_mitigated(&client, 20.0, &DamageSource::new("out_of_world"));
        assert!((void - 20.0 * 0.84).abs() < 1e-4, "out_of_world got {void}");
        lk(&client.effs).clear();
    }

    #[test]
    fn damage_type_wire_table_maps_registry_names_to_wire_ids() {
        fn registry(entries: &[&str]) -> (i64, Vec<u8>) {
            let mut packet = vec![0x07];
            write_str(&mut packet, "minecraft:damage_type");
            write_varint(&mut packet, entries.len() as i64);
            for entry in entries {
                write_str(&mut packet, entry);
                packet.extend_from_slice(&[1, 10, 0]);
            }
            (0x07, packet)
        }
        let ids = damage_type_wire_ids_from_config(&[registry(&[
            "minecraft:drown",
            "minecraft:player_attack",
            "minecraft:mob_attack",
        ])]);
        assert_eq!(ids.get("minecraft:drown"), Some(&0));
        assert_eq!(ids.get("minecraft:player_attack"), Some(&1));
        assert_eq!(ids.get("minecraft:mob_attack"), Some(&2));
    }
}

// ---------- FIX-P0 trident / riptide / impaling / explosion / void ----------
//
// Every constant in this module was read out of the pinned 1.21.1 client jar:
// `TridentItem.releaseUsing` (the 10-tick draw gate, the wet gate, the
// `isTooDamagedToUse` guard, the look-vector impulse and
// `startAutoSpinAttack(20, 8.0F, stack)`), `ThrownTrident.tick`/`onHitEntity`
// (0.95 damping plus `0.05 * loyalty`, the typed damage terms, the
// `isAcceptibleReturnOwner` drop), `LivingEntity.checkAutoSpinAttack`,
// `ClientboundExplodePacket.write` and `Entity.checkBelowWorld`.
#[cfg(test)]
mod fix_p0_trident_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    fn trident_arrow(eid: i32, owner: i32, dim: DimId, dmg: f32, loy: i64, comps: Comps) -> Arrow {
        let a = Arrow {
            eid,
            owner,
            x: 22.0,
            y: 70.9,
            z: 10.0,
            dx: 0.0,
            dy: 0.0,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
            dz: 0.0,
            ttl: 100,
            dmg,
            fire: 0,
            punch: 0,
            kind: 1,
            loy,
            ret_item: 9999,
            ret_comps: comps,
            pierce: 0,
            last_hit: -1,
            stuck: false,
        };
        set_entity_dim(eid, dim);
        a
    }

    fn spin_mob(eid: i32, etype: i64) -> Mob {
        Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((1.0, 64.0, 0.5, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        }
    }

    /// `data/minecraft/enchantment/riptide.json`'s
    /// `trident_spin_attack_strength`: `add`/`linear` with base 1.5 and 0.75 per
    /// level above the first, i.e. `3.0 * (1 + level) / 4.0`.
    #[test]
    fn riptide_strength_matches_the_enchantment_data() {
        assert_eq!(riptide_strength(1), 1.5);
        assert_eq!(riptide_strength(2), 2.25);
        assert_eq!(riptide_strength(3), 3.0);
    }

    /// `TridentItem.releaseUsing`: a dry thrower is refused outright, a wet one
    /// is launched along its unit look vector at the enchantment strength and
    /// arms the 20-tick spin; a spent trident is refused even when wet.
    #[test]
    fn riptide_launch_needs_water_or_rain_and_an_usable_trident() {
        let look = [-1.0_f64, 0.0, 0.0];
        let wet = TridentSpecialCtx {
            riptide: 3,
            wet: true,
            look,
            ..Default::default()
        };
        let RiptideOutcome::Launch(launch) = evaluate_trident_special(&wet).riptide else {
            panic!("a wet thrower with Riptide III must launch");
        };
        assert!((launch.velocity[0] + 3.0).abs() < 1e-9, "{:?}", launch.velocity);
        assert_eq!(launch.velocity[1], 0.0);
        assert_eq!(launch.velocity[2], 0.0);
        assert_eq!(launch.spin_ticks, TRIDENT_SPIN_TICKS);
        assert_eq!(launch.spin_ticks, 20);
        assert_eq!(launch.ground_boost, 0.0);

        let dry = TridentSpecialCtx {
            riptide: 3,
            wet: false,
            look,
            ..Default::default()
        };
        assert_eq!(evaluate_trident_special(&dry).riptide, RiptideOutcome::Refused);

        let spent = TridentSpecialCtx {
            riptide: 3,
            wet: true,
            too_damaged: true,
            look,
            ..Default::default()
        };
        assert_eq!(
            evaluate_trident_special(&spent).riptide,
            RiptideOutcome::Refused,
            "isTooDamagedToUse refuses the release"
        );

        let plain = TridentSpecialCtx {
            riptide: 0,
            wet: true,
            look,
            ..Default::default()
        };
        assert_eq!(evaluate_trident_special(&plain).riptide, RiptideOutcome::NotRiptide);

        // The on-ground release adds vanilla's `move(SELF, 0..1.2..0)`.
        let grounded = TridentSpecialCtx {
            riptide: 1,
            wet: true,
            on_ground: true,
            look: [0.0, 0.0, 1.0],
            ..Default::default()
        };
        let RiptideOutcome::Launch(launch) = evaluate_trident_special(&grounded).riptide else {
            panic!("Riptide I must launch");
        };
        assert!((launch.velocity[2] - 1.5).abs() < 1e-9);
        assert!((launch.ground_boost - 1.2).abs() < 1e-9);
    }

    /// `TridentItem.isTooDamagedToUse` — `damage >= MAX_DAMAGE - 1`, so 249 of
    /// 250 is spent.
    #[test]
    fn trident_is_too_damaged_at_249_of_250() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        assert_eq!(TRIDENT_MAX_DAMAGE, 250);
        let mut comps = Vec::new();
        for (damage, spent) in [(0_i64, false), (248, false), (249, true), (250, true)] {
            comp_set_varint(&mut comps, COMP_DAMAGE, damage);
            assert_eq!(trident_too_damaged(&comps), spent, "damage {damage}");
        }
    }

    /// The Impaling promotion: a thrown trident's own enchantments, gated on
    /// `#minecraft:sensitive_to_impaling`, decide the live damage.
    #[test]
    fn thrown_trident_impaling_is_tag_gated() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let cod = name_to_etype("cod").unwrap();
        let cow = name_to_etype("cow").unwrap();

        // Impaling III: `play_protocol` bakes `8.0 + 7.5` into the projectile.
        let mut enchanted = Vec::new();
        comp_set(
            &mut enchanted,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(ENCHANT_IMPALING, 3)], true),
        );
        let a = trident_arrow(910_001, 42, DimId::Overworld, 15.5, 0, enchanted);
        assert_eq!(thrown_trident_base_damage(&a), 8.0);
        assert_eq!(thrown_trident_hit_damage(&a, Some(cod)), 15.5, "aquatic victim");
        assert_eq!(
            thrown_trident_hit_damage(&a, Some(cow)),
            8.0,
            "a cow is outside sensitive_to_impaling"
        );
        assert_eq!(thrown_trident_hit_damage(&a, None), 8.0, "players are never aquatic");

        // A plain trident keeps the flat base everywhere.
        let plain = trident_arrow(910_002, 42, DimId::Overworld, 8.0, 0, Vec::new());
        assert_eq!(thrown_trident_hit_damage(&plain, Some(cod)), 8.0);
        assert_eq!(thrown_trident_hit_damage(&plain, Some(cow)), 8.0);
        clear_entity_dim(910_001);
        clear_entity_dim(910_002);
    }

    /// `ThrownTrident.tick`'s return impulse: `dir.normalize() * 0.05 * loyalty`
    /// toward the owner's eye, never gated by the world floor.
    #[test]
    fn loyalty_impulse_is_five_percent_per_level_toward_the_owner() {
        let eval = evaluate_trident_special(&TridentSpecialCtx {
            loyalty: 3,
            trident: [0.0, f64::from(DimId::Overworld.min_y()) - 100.0, 0.0],
            owner: [0.0, 64.0, 0.0],
            ..Default::default()
        });
        let imp = eval.loyalty_return.expect("loyalty 3 must push home");
        // Straight up, 0.05 * 3.
        assert!((imp[1] - 0.15).abs() < 1e-9, "{imp:?}");
        assert_eq!(imp[0], 0.0);
        assert_eq!(imp[2], 0.0);
        // Loyalty 0 has no return impulse at all.
        let none = evaluate_trident_special(&TridentSpecialCtx {
            loyalty: 0,
            trident: [0.0, 40.0, 0.0],
            owner: [0.0, 64.0, 0.0],
            ..Default::default()
        });
        assert!(none.loyalty_return.is_none());
    }

    /// An owner who is gone never deletes the trident: `arrow_tick` lands it as
    /// an item entity in the trident's own dimension.
    #[test]
    fn loyalty_return_with_a_missing_owner_drops_the_trident_in_its_dim() {
        let _guard = crate::world_guard();
        TICK_IDX.store(4_242, Ordering::Relaxed);
        let eid = 910_010;
        let a = trident_arrow(eid, 910_011, DimId::Nether, 8.0, 2, Vec::new());
        lk(arrows()).push(a);
        lk(trident_returning()).insert(eid);
        lk(trident_seen()).insert(eid);
        lk(region()).hot.insert((1, 0));
        arrow_tick();
        lk(region()).hot.remove(&(1, 0));
        assert!(
            lk(arrows()).iter().all(|a| a.eid != eid),
            "a trident with no live owner leaves the flight list"
        );
        let landed = lk(drops())
            .iter()
            .find(|d| d.item == 9999)
            .map(|d| d.eid);
        assert!(
            landed.is_some(),
            "a trident with no live owner must land as an item, not vanish"
        );
        assert_eq!(
            drop_dim_of(landed.unwrap()),
            DimId::Nether,
            "the drop keeps the trident's dimension"
        );
        lk(drops()).retain(|d| d.item != 9999);
        clear_entity_dim(eid);
    }

    fn read_varint_at(bytes: &[u8], at: usize) -> (i64, usize) {
        let mut value = 0i64;
        let mut shift = 0;
        let mut i = at;
        loop {
            let byte = bytes[i];
            value |= i64::from(byte & 0x7f) << shift;
            i += 1;
            if byte & 0x80 == 0 {
                return (value, i);
            }
            shift += 7;
        }
    }

    type ExplosionPacketFields = (
        f64,
        f64,
        f64,
        f32,
        Vec<(u8, u8, u8)>,
        [f32; 3],
        i64,
        i64,
        i64,
        i64,
        usize,
    );

    fn explosion_packet_fields(
        block_interaction: ExplosionBlockInteraction,
        knockback: [f32; 3],
    ) -> ExplosionPacketFields {
        let records = [(1i8, -2i8, 3i8)];
        let bytes = explosion_pkt(
            1.5,
            64.25,
            -2.5,
            4.0,
            &records,
            block_interaction,
            EXPLOSION_PRESENTATION_DEFAULT,
            knockback,
        );
        let x = f64::from_be_bytes(bytes[0..8].try_into().unwrap());
        let y = f64::from_be_bytes(bytes[8..16].try_into().unwrap());
        let z = f64::from_be_bytes(bytes[16..24].try_into().unwrap());
        let power = f32::from_be_bytes(bytes[24..28].try_into().unwrap());
        let (count, mut at) = read_varint_at(&bytes, 28);
        let mut cells = Vec::new();
        for _ in 0..count {
            cells.push((bytes[at], bytes[at + 1], bytes[at + 2]));
            at += 3;
        }
        let motion = [
            f32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()),
            f32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()),
            f32::from_be_bytes(bytes[at + 8..at + 12].try_into().unwrap()),
        ];
        at += 12;
        let (interaction, at) = read_varint_at(&bytes, at);
        let (small, at) = read_varint_at(&bytes, at);
        let (large, at) = read_varint_at(&bytes, at);
        let (sound, end) = read_varint_at(&bytes, at);
        (
            x,
            y,
            z,
            power,
            cells,
            motion,
            interaction,
            small,
            large,
            sound,
            end,
        )
    }

    /// `ClientboundExplodePacket.write`: `DDDF`, the cell list, three knockback
    /// floats, then the block-interaction ordinal, the small/large particle ids
    /// and the `Holder<SoundEvent>` value.
    #[test]
    fn explosion_packet_matches_the_1_21_1_wire() {
        for (interaction, wire) in [
            (ExplosionBlockInteraction::Keep, 0),
            (ExplosionBlockInteraction::Destroy, 1),
            (ExplosionBlockInteraction::DestroyWithDecay, 2),
            (ExplosionBlockInteraction::TriggerBlock, 3),
        ] {
            let (x, y, z, power, cells, motion, got, small, large, sound, end) =
                explosion_packet_fields(interaction, [0.0; 3]);
            assert_eq!(x, 1.5);
            assert_eq!(y, 64.25);
            assert_eq!(z, -2.5);
            assert_eq!(power, 4.0);
            assert_eq!(cells, vec![(1, 0xfe, 3)]);
            assert_eq!(motion, [0.0; 3]);
            assert_eq!(got, wire);
            assert_eq!(small, PARTICLE_EXPLOSION);
            assert_eq!(small, 22);
            assert_eq!(large, PARTICLE_EXPLOSION_EMITTER);
            assert_eq!(large, 21);
            let total = explosion_pkt(
                1.5,
                64.25,
                -2.5,
                4.0,
                &[(1, -2, 3)],
                interaction,
                EXPLOSION_PRESENTATION_DEFAULT,
                [0.0; 3],
            )
            .len();
            if let Some(expected_id) = sound_event_id_by_name("entity.generic.explode") {
                assert_eq!(sound, i64::from(expected_id) + 1);
                assert_eq!(sound, 577);
                assert_eq!(end, total, "no trailing bytes after the sound holder");
            } else {
                // Clean-room checkout without sound_facts falls back to Holder.Direct (0).
                assert_eq!(sound, 0);
            }
        }
        // Wind-charge and breeze/wind-charged gusts resolve distinct vanilla sound holders.
        if let (Some(wc_id), Some(breeze_id)) = (
            sound_event_id_by_name("entity.wind_charge.wind_burst"),
            sound_event_id_by_name("entity.breeze.wind_burst"),
        ) {
            for (pres, expected) in [
                (EXPLOSION_PRESENTATION_WIND_CHARGE, i64::from(wc_id) + 1),
                (EXPLOSION_PRESENTATION_BREEZE_GUST, i64::from(breeze_id) + 1),
            ] {
                let bytes = explosion_pkt(
                    0.0,
                    0.0,
                    0.0,
                    1.2,
                    &[],
                    ExplosionBlockInteraction::TriggerBlock,
                    pres,
                    [0.0; 3],
                );
                let (_, at) = read_varint_at(&bytes, 28);
                let (_, at) = read_varint_at(&bytes, at + 12);
                let (small, at) = read_varint_at(&bytes, at);
                let (large, at) = read_varint_at(&bytes, at);
                let (sound, end) = read_varint_at(&bytes, at);
                assert_eq!(small, PARTICLE_GUST_EMITTER_SMALL);
                assert_eq!(large, PARTICLE_GUST_EMITTER_LARGE);
                assert_eq!(sound, expected);
                assert_eq!(end, bytes.len());
            }
            assert_ne!(wc_id, breeze_id);
        }
        // KEEP (0) is vanilla's "nothing was removed"; the ordinal is not 1.
        assert_ne!(ExplosionBlockInteraction::Keep.wire(), 1);
        // The per-viewer knockback impulse is embedded in the packet, so the
        // client adds it to delta movement instead of receiving a velocity
        // replacement.
        let (_, _, _, _, _, motion, _, _, _, _, _) =
            explosion_packet_fields(ExplosionBlockInteraction::Destroy, [0.5, 0.25, -0.125]);
        assert_eq!(motion, [0.5, 0.25, -0.125]);
        // The wind-charge/wind-burst wrapper writes the TRIGGER interaction.
        let trigger = explosion_pkt_with_power(0.0, 0.0, 0.0, 1.2, &[]);
        let (_, at) = read_varint_at(&trigger, 28);
        // Skip the 3x f32 player knockback vector (12 bytes) before the interaction VarInt.
        let (interaction, _) = read_varint_at(&trigger, at + 12);
        assert_eq!(interaction, ExplosionBlockInteraction::TriggerBlock.wire());
    }

    /// `Entity.checkBelowWorld`: the void arm starts at `min_y - 64`, so the
    /// Overworld floor is -128 while the Nether and End share -64.
    #[test]
    fn void_damage_floor_follows_the_dimension_min_y() {
        assert_eq!(void_damage_floor(DimId::Overworld), -128.0);
        assert_eq!(void_damage_floor(DimId::Nether), -64.0);
        assert_eq!(void_damage_floor(DimId::End), -64.0);
        assert_eq!(void_damage_floor(DimId::Overworld), f64::from(DimId::Overworld.min_y()) - 64.0);
    }

    #[test]
    fn void_damage_only_applies_below_the_dimension_floor() {
        let _guard = crate::world_guard();
        let (mut client, _sock) = client_pair();
        client.eid = 910_020;
        let client = Arc::new(client);
        let set_y = |y: f64| {
            let mut p = lk(&client.pos);
            p.1 = y;
        };
        *lk(&client.dim) = DimId::Overworld;
        set_y(-100.0);
        assert!(
            live_env_damage(&client, 4.0, "out_of_world").is_none(),
            "the Overworld void starts at -128, not -64"
        );
        set_y(-129.0);
        assert!(live_env_damage(&client, 4.0, "out_of_world").is_some());
        *lk(&client.dim) = DimId::Nether;
        set_y(-63.0);
        *lk(&client.invulnerable) = 0;
        assert!(
            live_env_damage(&client, 4.0, "out_of_world").is_none(),
            "the Nether floor is -64"
        );
        set_y(-65.0);
        *lk(&client.invulnerable) = 0;
        assert!(live_env_damage(&client, 4.0, "out_of_world").is_some());
        // A non-void source is untouched by the floor.
        *lk(&client.dim) = DimId::Overworld;
        set_y(64.0);
        *lk(&client.invulnerable) = 0;
        assert!(live_env_damage(&client, 1.0, "freeze").is_some());
    }

    /// Both per-mob side tables have a hard ceiling; the eviction helpers trim
    /// an over-full map back to it.
    #[test]
    fn mob_combat_side_tables_stay_bounded() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut hurt_amount: EntityIntMap<f32> = EntityIntMap::default();
        for eid in 0..(MAX_MOB_LAST_HURT_ENTRIES as i32 + 8) {
            hurt_amount.insert(eid, 1.0);
        }
        bound_mob_last_hurt_amount(&mut hurt_amount);
        assert_eq!(hurt_amount.len(), MAX_MOB_LAST_HURT_ENTRIES);

        let mut effects: EntityIntMap<Vec<Eff>> = EntityIntMap::default();
        for eid in 0..(MAX_MOB_EFFECTS_ENTRIES as i32 + 4) {
            effects.insert(
                eid,
                vec![Eff {
                    id: 10,
                    amp: 0,
                    left: 20,
                }],
            );
        }
        bound_mob_effects(&mut effects);
        assert_eq!(effects.len(), MAX_MOB_EFFECTS_ENTRIES);

        // A map at or under the ceiling is untouched.
        hurt_amount.remove(&0);
        let under_cap = hurt_amount.len();
        bound_mob_last_hurt_amount(&mut hurt_amount);
        assert_eq!(hurt_amount.len(), under_cap);
        const { assert!(MAX_MOB_LAST_HURT_ENTRIES >= MOB_CAP); };
    }

    /// `LivingEntity.checkAutoSpinAttack` + `Player.attack`: the first living
    /// mob inside the swept box takes `autoSpinAttackDmg` and ends the spin.
    #[test]
    fn spin_attack_pays_eight_and_ends_on_the_first_hit() {
        let _guard = crate::world_guard();
        TICK_IDX.store(9_000, Ordering::Relaxed);
        let (mut me, _sock) = client_pair();
        me.eid = 910_030;
        {
            let mut p = lk(&me.pos);
            p.0 = 0.5;
            p.1 = 64.0;
            p.2 = 0.5;
            p.3 = 0.0;
            p.4 = 0.0;
            p.5 = false;
        }
        let me = Arc::new(me);
        *lk(&me.lastp) = (0.5, 64.0, 0.5);
        lk(clients()).push(me.clone());
        // Use skeleton (0 natural armor) so the test measures raw 8.0 spin damage
        // without Zombie's 2 natural armor points reducing it to 7.872.
        let mob = Arc::new(spin_mob(910_031, name_to_etype("skeleton").unwrap()));
        lk(mobs()).push(mob.clone());
        lk(riptide_spin()).insert(me.eid, TICK_IDX.load(Ordering::Relaxed) + server_ticks(20));
        spin_attack_step();
        let hp = *lk(&mob.hp);
        assert!(
            (hp - 12.0).abs() < 1e-3,
            "the spin pays autoSpinAttackDmg 8.0 (hp {hp})"
        );
        assert!(
            !lk(riptide_spin()).contains_key(&me.eid),
            "the spin ends on the first hit"
        );
        // Nothing left to hit: a second pass cannot re-damage.
        spin_attack_step();
        assert!((*lk(&mob.hp) - hp).abs() < 1e-6);
        lk(mobs()).clear();
        lk(clients()).clear();
        lk(mob_last_hurt_amount()).remove(&910_031);
        lk(mob_effects()).remove(&910_031);
        clear_entity_dim(910_031);
    }

    /// The channeling gate reads the *victim's* position: a dimension without
    /// sky light can never answer true.
    #[test]
    fn channeling_needs_sky_at_the_victim() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let a = Arrow {
            eid: 910_040,
            owner: 42,
            x: 0.0,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
            y: 64.0,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 8.0,
            fire: 0,
            punch: 1,
            kind: 1,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
        };
        THUNDERING.store(200, Ordering::Relaxed);
        assert!(
            !arrow_channeling_hit(&a, 0.0, 64.0, 0.0, DimId::Nether),
            "the Nether has no sky light"
        );
        THUNDERING.store(0, Ordering::Relaxed);
        assert!(
            !arrow_channeling_hit(&a, 0.0, 64.0, 0.0, DimId::Overworld),
            "no thunder, no bolt"
        );
        // A non-trident projectile never channels.
        THUNDERING.store(200, Ordering::Relaxed);
        let mut plain = a;
        plain.kind = 0;
        assert!(!arrow_channeling_hit(&plain, 0.0, 64.0, 0.0, DimId::Overworld));
        THUNDERING.store(0, Ordering::Relaxed);
    }
}

/// The mod-extension seams `combat_and_health` exposes (weapon rows, attribute rows and
/// the entity loot path). Every test below pins the vanilla fast path first: an unarmed
/// gate answers from the dense table, which is what an unmodded server runs.
#[cfg(test)]
mod mod_extension_registry_tests {
    use super::*;

    /// The vanilla 1.21.1 rows a weapon registration must never shadow: total melee
    /// damage and `generic.attack_speed` in attacks per second.
    #[cfg(megu_vanilla_data)]
    const VANILLA_WEAPON_ROWS: [(&str, f32, f64); 25] = [
        ("wooden_sword", 4.0, 1.6),
        ("stone_sword", 5.0, 1.6),
        ("golden_sword", 4.0, 1.6),
        ("iron_sword", 6.0, 1.6),
        ("diamond_sword", 7.0, 1.6),
        ("netherite_sword", 8.0, 1.6),
        ("wooden_shovel", 2.5, 1.0),
        ("diamond_shovel", 5.5, 1.0),
        ("netherite_shovel", 6.5, 1.0),
        ("wooden_pickaxe", 2.0, 1.2),
        ("diamond_pickaxe", 5.0, 1.2),
        ("netherite_pickaxe", 6.0, 1.2),
        ("wooden_axe", 7.0, 0.8),
        ("stone_axe", 9.0, 0.8),
        ("golden_axe", 7.0, 1.0),
        ("iron_axe", 9.0, 0.9),
        ("diamond_axe", 9.0, 1.0),
        ("netherite_axe", 10.0, 1.0),
        ("wooden_hoe", 1.0, 1.0),
        ("stone_hoe", 1.0, 2.0),
        ("iron_hoe", 1.0, 3.0),
        ("diamond_hoe", 1.0, 4.0),
        ("netherite_hoe", 1.0, 4.0),
        ("mace", 6.0, 0.6),
        ("trident", 9.0, 1.1),
    ];

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mod_weapon_rows_leave_every_vanilla_tool_row_untouched() {
        let _guard = crate::world_guard();
        // Unarmed: every vanilla row answers from the dense table and the extension
        // table holds nothing.
        assert_eq!(clear_mod_weapon_specs(), 0);
        assert!(!MOD_WEAPON_SPEC_GATE.is_armed());
        for (name, damage, speed) in VANILLA_WEAPON_ROWS {
            let item = name_to_item(name).unwrap_or_else(|| panic!("{name} is a vanilla item"));
            assert_eq!(vanilla_weapon_attack_damage(item), damage, "{name} damage");
            let cooldown = attack_cooldown(item);
            assert!(
                (cooldown - 1.0 / speed).abs() < 1e-6,
                "{name}: {cooldown} vs {}",
                1.0 / speed
            );
            // A vanilla row cannot be shadowed: the table already prices it.
            assert_eq!(
                register_mod_weapon_spec(name, 1.0, 1.0, 0),
                None,
                "{name} keeps its vanilla row"
            );
            assert_eq!(mod_weapon_attack_profile(name), None, "{name}");
            assert_eq!(vanilla_weapon_attack_damage(item), damage, "{name} unchanged");
        }
        // Everything the table does not price keeps the bare-hand fallback.
        let stick = name_to_item("stick").expect("stick");
        assert_eq!(attack_cooldown(stick), 0.25);
        assert_eq!(vanilla_weapon_attack_damage(stick), 1.0);
        assert!(!MOD_WEAPON_SPEC_GATE.is_armed());
    }

    #[test]
    fn mod_weapon_rows_answer_the_item_path_instead_of_the_bare_hand_fallback() {
        let _guard = crate::world_guard();
        assert_eq!(clear_mod_weapon_specs(), 0);
        // A modded greatsword keeps the row its pack declares.
        assert_eq!(
            register_mod_weapon_spec("mymod:ruby_greatsword", 12.5, 1.1, 3),
            Some("mymod:ruby_greatsword")
        );
        assert!(MOD_WEAPON_SPEC_GATE.is_armed());
        assert_eq!(
            mod_weapon_attack_profile("mymod:ruby_greatsword"),
            Some((12.5, 1.1, 3))
        );
        assert_eq!(
            mod_weapon_attack_profile("minecraft:mymod:ruby_greatsword"),
            Some((12.5, 1.1, 3)),
            "the `minecraft:` spelling of a namespaced name is the same row"
        );
        // An item id resolves its row through the item registry, so the modded row
        // answers 12.5 damage and 1.1 attacks per second instead of `1.0` and `0.25`.
        // Only a dense item name resolves an id in a default build, so the item path is
        // exercised on an item the vanilla tool table does not cover; a modded item id
        // reaches the same branch through `item_to_name` once a loader has named it.
        let carrot = name_to_item("carrot").expect("carrot");
        assert_eq!(attack_cooldown(carrot), 0.25);
        assert_eq!(vanilla_weapon_attack_damage(carrot), 1.0);
        assert_eq!(register_mod_weapon_spec("carrot", 5.5, 2.5, 0), Some("carrot"));
        assert!((attack_cooldown(carrot) - 1.0 / 2.5).abs() < 1e-9);
        assert_eq!(vanilla_weapon_attack_damage(carrot), 5.5);
        // Re-registration replaces the row instead of taking a second slot.
        assert_eq!(
            register_mod_weapon_spec("mymod:ruby_greatsword", 13.0, 1.2, 4),
            Some("mymod:ruby_greatsword")
        );
        assert_eq!(
            mod_weapon_attack_profile("mymod:ruby_greatsword"),
            Some((13.0, 1.2, 4))
        );
        // A row nothing can use is refused instead of pinning a broken number.
        for (name, damage, speed, tier) in [
            ("", 1.0, 1.0, 0),
            ("mymod:bad", f32::NAN, 1.0, 0),
            ("mymod:bad", 1.0, 0.0, 0),
            ("mymod:bad", 1.0, f64::INFINITY, 0),
            ("mymod:bad", 1.0, 1.0, -1),
        ] {
            assert_eq!(
                register_mod_weapon_spec(name, damage, speed, tier),
                None,
                "{name} {speed} {tier}"
            );
        }
        // Clearing parks the gate, and every lookup returns to the vanilla answer.
        assert_eq!(clear_mod_weapon_specs(), 2);
        assert!(!MOD_WEAPON_SPEC_GATE.is_armed());
        assert_eq!(attack_cooldown(carrot), 0.25);
        assert_eq!(vanilla_weapon_attack_damage(carrot), 1.0);
        assert_eq!(mod_weapon_attack_profile("mymod:ruby_greatsword"), None);
    }

    #[test]
    fn mod_attribute_rows_resolve_defaults_and_clamp_to_their_declared_range() {
        let _guard = crate::world_guard();
        assert_eq!(clear_mod_attributes(), 0);
        assert!(!DYNAMIC_ATTRIBUTE_GATE.is_armed());
        // The vanilla 31 keep their ids, names and defaults.
        assert_eq!(ATTR_DYNAMIC_BASE, ATTR_KEY_NAMES.len() as i64);
        assert_eq!(attr_key_id("minecraft:generic.max_health"), Some(18));
        assert_eq!(attr_key_id("generic.attack_damage"), Some(2));
        assert_eq!(attr_key_name(18), Some("minecraft:generic.max_health"));
        assert_eq!(attr_default("generic.max_health"), 20.0);
        // A modded attribute used to fail the lookup outright.
        assert_eq!(attr_key_id("mymod:spell_power"), None);
        assert_eq!(attr_key_name(ATTR_DYNAMIC_BASE), None);
        assert_eq!(attr_default("mymod:spell_power"), 0.0);
        let id = register_mod_attribute("mymod:spell_power", 4.0, 0.0, 10.0)
            .expect("a namespaced attribute registers");
        assert_eq!(id, ATTR_DYNAMIC_BASE);
        assert!(DYNAMIC_ATTRIBUTE_GATE.is_armed());
        assert_eq!(attr_key_id("mymod:spell_power"), Some(id));
        assert_eq!(attr_key_name(id), Some("mymod:spell_power"));
        assert_eq!(attr_default("mymod:spell_power"), 4.0);
        // The declared range is what an instance reads: unset reads the default, a value
        // past either bound clamps to it, exactly as a vanilla `AttributeInstance` does.
        let key = "p:mod-attribute-fixture";
        lk(attrs()).remove(key);
        assert_eq!(attr_of(key, "mymod:spell_power"), 4.0);
        for (stored, expected) in [(250.0, 10.0), (-3.0, 0.0), (7.5, 7.5)] {
            lk(attrs())
                .entry(key.to_owned())
                .or_default()
                .insert("mymod:spell_power".into(), stored);
            assert_eq!(attr_of(key, "mymod:spell_power"), expected, "stored {stored}");
        }
        // A vanilla attribute is untouched by the clamp.
        assert_eq!(attr_of(key, "generic.max_health"), 20.0);
        // A modded attribute has no protocol id, so the attribute packet carries the
        // dense rows only — and its entry count agrees with what it writes.
        let mut packet_rows = HashMap::new();
        packet_rows.insert("mymod:spell_power".to_string(), 7.5);
        assert_eq!(attrs_pkt(7, &packet_rows), vec![7, 0]);
        packet_rows.insert("generic.max_health".to_string(), 20.0);
        assert_eq!(
            attrs_pkt(7, &packet_rows),
            vec![7, 1, 18]
                .into_iter()
                .chain(20f64.to_be_bytes())
                .chain([0u8])
                .collect::<Vec<u8>>()
        );
        // Re-registration refreshes the row and keeps the id.
        assert_eq!(
            register_mod_attribute("mymod:spell_power", 2.0, 0.0, 5.0),
            Some(id)
        );
        assert_eq!(attr_default("mymod:spell_power"), 2.0);
        // The dense namespace owns `minecraft:`, so a duplicate, a bare name, an
        // inverted range and a default outside it all fail closed.
        for (name, default, min, max) in [
            ("generic.max_health", 20.0, 0.0, 20.0),
            ("minecraft:generic.max_health", 20.0, 0.0, 20.0),
            ("mana_max", 1.0, 0.0, 2.0),
            ("", 1.0, 0.0, 2.0),
            ("mymod:inverted", 1.0, 5.0, 0.0),
            ("mymod:outside", 9.0, 0.0, 5.0),
            ("mymod:nan", f64::NAN, 0.0, 5.0),
        ] {
            assert_eq!(
                register_mod_attribute(name, default, min, max),
                None,
                "{name} {default} [{min}, {max}]"
            );
        }
        assert_eq!(clear_mod_attributes(), 1);
        assert!(!DYNAMIC_ATTRIBUTE_GATE.is_armed());
        assert_eq!(attr_key_id("mymod:spell_power"), None);
        assert_eq!(attr_key_name(id), None);
        assert_eq!(attr_default("mymod:spell_power"), 0.0);
        lk(attrs()).remove(key);
    }

    #[test]
    fn mob_loot_table_ids_carry_the_entity_namespace() {
        assert_eq!(entity_loot_table_id("zombie"), "minecraft:entities/zombie");
        assert_eq!(
            entity_loot_table_id("mymod:shadow_knight"),
            "mymod:entities/shadow_knight"
        );
        // A bare name is `minecraft`'s, exactly as a resource location defaults it.
        assert_eq!(
            entity_loot_table_id(" minecraft:creeper "),
            "minecraft:entities/creeper"
        );
        // The death path resolves a vanilla mob to the canonical path rather than to a
        // `minecraft:entities/minecraft:<mob>` key no loot modifier can match.
        let zombie = name_to_etype("zombie").expect("zombie");
        assert_eq!(mob_loot_table_id(zombie), "minecraft:entities/zombie");
        // An id no entity row names still reports a table id instead of panicking.
        assert_eq!(
            mob_loot_table_id(i64::from(entity_registry_1211().len() as i32 + 7)),
            "minecraft:entities/137"
        );
    }
}

#[cfg(test)]
mod fishing_open_water_tests {
    use super::*;

    fn bobber() -> Bobber {
        Bobber {
            eid: 1,
            owner: 1,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            age: 0,
            bit: false,
            dip: 0,
            open_water: true,
            out_of_water_time: 0,
        }
    }

    /// Classify cells by absolute `y` layer for a bobber at `(0, 0, 0)`:
    /// `types[0]` covers `dy = -1`, `types[3]` covers `dy = 2`.
    fn layered(types: &[OpenWaterType; 4]) -> impl FnMut(i32, i32, i32) -> OpenWaterType {
        let types = *types;
        move |_x, y, _z| types[(y + 1) as usize]
    }

    #[test]
    fn calculate_open_water_accepts_water_below_air_above() {
        // The canonical bobber: two wet layers under it, two dry above.
        let types = [
            OpenWaterType::InsideWater,
            OpenWaterType::InsideWater,
            OpenWaterType::AboveWater,
            OpenWaterType::AboveWater,
        ];
        assert!(calculate_open_water_with((0, 0, 0), layered(&types)));
        // Deep water: every layer wet still proves open water.
        let deep = [OpenWaterType::InsideWater; 4];
        assert!(calculate_open_water_with((0, 0, 0), layered(&deep)));
    }

    #[test]
    fn calculate_open_water_rejects_air_below_and_bad_layers() {
        // `dy = -1` already AboveWater: state is still Invalid, so vanilla
        // returns false on the first layer.
        let bottom_air = [
            OpenWaterType::AboveWater,
            OpenWaterType::InsideWater,
            OpenWaterType::InsideWater,
            OpenWaterType::AboveWater,
        ];
        assert!(!calculate_open_water_with((0, 0, 0), layered(&bottom_air)));
        // InsideWater after AboveWater fails the state machine.
        let dipped = [
            OpenWaterType::InsideWater,
            OpenWaterType::AboveWater,
            OpenWaterType::InsideWater,
            OpenWaterType::AboveWater,
        ];
        assert!(!calculate_open_water_with((0, 0, 0), layered(&dipped)));
        // Any Invalid layer fails the scan outright.
        let solid = [
            OpenWaterType::InsideWater,
            OpenWaterType::Invalid,
            OpenWaterType::AboveWater,
            OpenWaterType::AboveWater,
        ];
        assert!(!calculate_open_water_with((0, 0, 0), layered(&solid)));
    }

    #[test]
    fn calculate_open_water_mixed_layer_is_invalid() {
        // One non-water cell inside an otherwise uniform wet layer collapses
        // the whole 5x5 to Invalid (`cnl.a(jd,jd)` reduce).
        let pos = (3, 7, -2);
        let mixed = |x: i32, y: i32, z: i32| {
            if y == pos.1 - 1 && x == pos.0 + 2 && z == pos.2 - 2 {
                OpenWaterType::Invalid
            } else if y <= pos.1 {
                OpenWaterType::InsideWater
            } else {
                OpenWaterType::AboveWater
            }
        };
        assert!(!calculate_open_water_with(pos, mixed));
    }

    #[test]
    fn out_of_water_time_climbs_out_of_water_and_decays_in_water() {
        let mut b = bobber();
        for _ in 0..25 {
            tick_bobber_open_water(&mut b, false, false, || true);
        }
        assert_eq!(b.out_of_water_time, MAX_OUT_OF_WATER_TIME);
        for _ in 0..4 {
            tick_bobber_open_water(&mut b, true, false, || true);
        }
        assert_eq!(b.out_of_water_time, MAX_OUT_OF_WATER_TIME - 4);
        for _ in 0..40 {
            tick_bobber_open_water(&mut b, true, false, || true);
        }
        assert_eq!(b.out_of_water_time, 0);
    }

    #[test]
    fn open_water_caches_only_while_a_bite_is_pending() {
        let mut b = bobber();
        // Outside the bite window the flag resets to true every tick.
        tick_bobber_open_water(&mut b, false, false, || false);
        assert!(b.open_water);
        // Pending bite + dry bobber cell + failing scan: cached flag drops.
        tick_bobber_open_water(&mut b, false, true, || false);
        assert!(!b.open_water);
        // A later passing scan cannot resurrect the sticky flag.
        tick_bobber_open_water(&mut b, true, true, || true);
        assert!(!b.open_water);
        // Back outside the window it resets again.
        tick_bobber_open_water(&mut b, true, false, || false);
        assert!(b.open_water);
    }

    #[test]
    fn open_water_requires_ten_wet_ticks_before_scanning() {
        let mut b = bobber();
        b.out_of_water_time = MAX_OUT_OF_WATER_TIME;
        // `outOfWaterTime < 10` fails, so the scan never runs and the flag
        // drops even though the volume would pass.
        tick_bobber_open_water(&mut b, true, true, || {
            panic!("scan must be short-circuited")
        });
        assert!(!b.open_water);
        assert_eq!(b.out_of_water_time, MAX_OUT_OF_WATER_TIME - 1);
    }
}

/// W3 player-mechanics parity pins: magic/wither/instant damage through the
/// unified `hurt` pipeline (absorption, invulnerability, totem, damage-type
/// exhaustion), the movement-exhaustion arms of
/// `Player.checkMovementStatistics`, and the vanilla attribute spec table.
#[cfg(test)]
mod player_mechanics_parity_tests {
    use super::*;
    use crate::effect_tests::client_pair;

    fn hp_of(c: &Client) -> f32 {
        *c.hp.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn absorb_of(c: &Client) -> f32 {
        *c.absorb.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fresh_hurt_window(c: &Client) {
        *c.invulnerable.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *c.last_hurt.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
    }

    /// `magic`/`indirect_magic` are `#minecraft:bypasses_armor` but not
    /// `bypasses_invulnerability`: the hit drains Absorption before health,
    /// pays the type's exhaustion (`magic.json` 0.0), and the second in-window
    /// hit is rejected by `invulnerableTime`.
    #[test]
    fn typed_magic_damage_drains_absorption_and_respects_invulnerability() {
        let _guard = crate::world_guard();
        load_datapacks();
        let (client, _receiver) = client_pair();
        let client = Arc::new(client);
        *lk(&client.hp) = 20.0;
        *lk(&client.absorb) = 10.0;
        *lk(&client.armor_pts) = 20;
        let out = live_typed_damage(&client, 4.0, "magic").expect("first hit applies");
        assert_eq!(out, 20.0, "absorption absorbs the whole hit");
        assert_eq!(absorb_of(&client), 6.0, "the pool drains before hp");
        assert_eq!(hp_of(&client), 20.0);
        assert_eq!(
            *lk(&client.walk_acc),
            0.0,
            "magic's DamageType.exhaustion is 0.0"
        );
        assert!(
            live_typed_damage(&client, 4.0, "magic").is_none(),
            "the invulnerability window rejects an equal in-window hit"
        );
        fresh_hurt_window(&client);
        live_typed_damage(&client, 4.0, "indirect_magic").expect("window cleared");
        assert_eq!(absorb_of(&client), 2.0);
        assert_eq!(hp_of(&client), 20.0);
    }

    #[test]
    fn void_and_generic_kill_respect_hurt_cooldown() {
        let _guard = crate::world_guard();
        let (client, _receiver) = client_pair();
        *lk(&client.invulnerable) = 20;
        *lk(&client.last_hurt) = 4.0;
        assert!(!damage_type_bypasses_cooldown("out_of_world"));
        assert!(!damage_type_bypasses_cooldown("generic_kill"));
        assert!(damage_after_invulnerability_typed(&client, 4.0, false).is_none());
        assert!(damage_after_invulnerability_typed(&client, 3.0, false).is_none());
        assert_eq!(damage_after_invulnerability_typed(&client, 10.0, false), Some((6.0, false)));
    }

    /// A lethal magic hit reaches `checkTotemDeathProtection` like any other
    /// `Ordinary` source: the totem pops, hp resets to 1 and Absorption II
    /// lands — the raw `hp -=` the potion path used to do skipped all of it.
    #[test]
    fn typed_magic_damage_triggers_totem_of_undying() {
        let _guard = crate::world_guard();
        let (client, _receiver) = client_pair();
        let client = Arc::new(client);
        let totem = name_to_item("totem_of_undying").expect("totem_of_undying");
        lk(&client.inv).insert(45, (totem, 1, Vec::new()));
        *lk(&client.hp) = 3.0;
        let out = live_typed_damage(&client, 10.0, "wither").expect("wither applies");
        assert_eq!(out, 1.0, "the totem keeps the player at 1 hp");
        assert_eq!(hp_of(&client), 1.0);
        assert_eq!(absorb_of(&client), 8.0, "totem grants Absorption I");
        assert!(
            lk(&client.inv).get(&45).is_none_or(|s| s.1 == 0),
            "the totem is consumed"
        );
    }

    /// `DamageSource.getFoodExhaustion` reads the damage type's `exhaustion`
    /// field out of the loaded `damage_type` registry: `mob_attack` charges 0.1
    /// onto `walk_acc`, `magic`/`starve` 0.0 — and only the post-Absorption
    /// remainder pays it. The pack has to be mounted: the deleted 47-row table
    /// is what used to answer these numbers without one.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn damage_type_exhaustion_charges_only_the_hp_remainder() {
        let _guard = crate::world_guard();
        load_datapacks();
        let (client, _receiver) = client_pair();
        let client = Arc::new(client);
        *lk(&client.hp) = 20.0;
        *lk(&client.absorb) = 0.5;
        *lk(&client.walk_acc) = 0.0;
        // 1.0 mob_attack: 0.5 drains absorption, 0.5 hits hp → +0.1 exhaustion.
        live_typed_damage(&client, 1.0, "mob_attack").expect("mob_attack applies");
        assert!(
            (*lk(&client.walk_acc) - 0.1).abs() < 1e-6,
            "walk_acc = {}",
            *lk(&client.walk_acc)
        );
        // Fully absorbed hit pays no exhaustion.
        fresh_hurt_window(&client);
        *lk(&client.absorb) = 10.0;
        live_typed_damage(&client, 2.0, "mob_attack").expect("absorbed hit applies");
        assert!(
            (*lk(&client.walk_acc) - 0.1).abs() < 1e-6,
            "absorption-covered damage pays no exhaustion"
        );
        // Magic family and starve carry exhaustion 0.0 in the 1.21.1 registry.
        for ty in ["magic", "indirect_magic", "wither", "starve"] {
            fresh_hurt_window(&client);
            *lk(&client.absorb) = 0.0;
            *lk(&client.hp) = 20.0;
            live_typed_damage(&client, 1.0, ty).expect("{ty} applies");
            assert!(
                (*lk(&client.walk_acc) - 0.1).abs() < 1e-6,
                "{ty} must not add exhaustion"
            );
        }
    }

    /// `DamageType.exhaustion` is the loaded pack entry's field, not a code
    /// table: the 0.1 rows and the 0.0 rows both have to come from
    /// `datapacks/vanilla/data/minecraft/damage_type/*.json`, which is what the
    /// deleted 47-row `VANILLA_DAMAGE_TYPE_EXHAUSTION` table was standing in
    /// for. A source no loaded entry names reports the documented default
    /// instead, so the fallback cannot pass for data.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn damage_type_exhaustion_reads_the_loaded_damage_type_entries() {
        let _guard = crate::world_guard();
        load_datapacks();
        // `cactus.json` / `fireball.json` carry 0.1 ...
        assert!((damage_type_exhaustion("cactus") - 0.1).abs() < 1e-12);
        assert!((damage_type_exhaustion("minecraft:fireball") - 0.1).abs() < 1e-12);
        // ... `cramming.json` / `freeze.json` / `magic.json` carry 0.0, so a
        // default-answering implementation reads 0.1 for all three.
        for ty in ["cramming", "freeze", "magic", "drown", "out_of_world"] {
            assert_eq!(damage_type_exhaustion(ty), 0.0, "{ty}.json is 0.0");
        }
        // The pre-1.21 alias reads the `fall` entry, which is 0.0.
        assert_eq!(damage_type_exhaustion("ender_pearl"), 0.0);
        // No loaded entry: the documented default, not a silent zero.
        assert_eq!(
            damage_type_exhaustion("test:not_a_loaded_damage_type"),
            DAMAGE_TYPE_EXHAUSTION_DEFAULT
        );
    }

    /// `Player.checkMovementStatistics` (`aqv.b(DDD)`): sneak and walk charge
    /// literally `0.0 * cm * 0.01`, sprint on the ground charges
    /// `0.1 * cm * 0.01`, climbing/fall-flying/flight charge nothing, and a
    /// passenger or an all-zero delta returns before any arm.
    #[test]
    fn movement_exhaustion_sneak_and_walk_are_free_sprint_charges() {
        let _guard = crate::world_guard();
        let (client, _receiver) = client_pair();
        let client = Arc::new(client);
        *lk(&client.lastp) = (0.0, 200.0, 0.0);
        *lk(&client.effs) = Vec::new();
        // 0.2 blocks of horizontal travel → cm2 = round(0.2 * 100) = 20.
        *lk(&client.sneaking) = true;
        *lk(&client.sprinting) = false;
        assert_eq!(
            player_movement_exhaustion(&client, (0.2, 200.0, 0.0)),
            0.0,
            "sneaking charges no exhaustion"
        );
        *lk(&client.sneaking) = false;
        assert_eq!(
            player_movement_exhaustion(&client, (0.4, 200.0, 0.0)),
            0.0,
            "walking charges no exhaustion"
        );
        *lk(&client.lastp) = (0.4, 200.0, 0.0);
        *lk(&client.sprinting) = true;
        let sprint = player_movement_exhaustion(&client, (0.6, 200.0, 0.0));
        assert!(
            (sprint - 0.02).abs() < 1e-6,
            "sprint ground arm: 0.1 * 20 * 0.01 = {sprint}"
        );
        // Not on the ground: the sprint arm needs `onGround`.
        *lk(&client.lastp) = (0.6, 200.0, 0.0);
        {
            let mut p = lk(&client.pos);
            p.5 = false;
        }
        assert_eq!(
            player_movement_exhaustion(&client, (0.8, 200.0, 0.0)),
            0.0,
            "airborne sprinting charges nothing"
        );
        {
            let mut p = lk(&client.pos);
            p.5 = true;
        }
        *lk(&client.sprinting) = false;
        *lk(&client.lastp) = (0.8, 200.0, 0.0);
        assert_eq!(
            player_movement_exhaustion(&client, (0.8, 200.0, 0.0)),
            0.0,
            "a zero delta returns before any arm"
        );
    }

    /// The water arms share `round(dist * 100)` on the 3-D distance for
    /// `isSwimming`/`isEyeInFluid(WATER)` and the horizontal distance for
    /// `isInWater`: 0.2 blocks → `0.01 * 20 * 0.01 = 0.002`.
    #[cfg(all(test, megu_vanilla_data))]
    #[test]
    fn movement_exhaustion_swim_charges_per_block() {
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().expect("block registry");
        let water = reg.state_of("minecraft:water", None);
        let (client, _receiver) = client_pair();
        let client = Arc::new(client);
        let mut lane_blocks = Vec::new();
        // Water at the feet only (y=64): the eye at y≈65.6 stays in air, so
        // `isEyeInFluid` fails and the horizontal-only `isInWater`/`cm2` arm
        // answers instead of the 3-D swim arm.
        lane_blocks.push((0, 64, 0, crate::block_at_dim(DimId::Overworld, 0, 64, 0)));
        crate::set_block_dim(DimId::Overworld, 0, 64, 0, water);
        *lk(&client.pos) = (0.5, 64.0, 0.5, 0.0, 0.0, true);
        *lk(&client.lastp) = (0.5, 64.0, 0.5);
        *lk(&client.effs) = Vec::new();
        *lk(&client.sprinting) = false;
        *lk(&client.sneaking) = false;
        let swim = player_movement_exhaustion(&client, (0.7, 64.0, 0.5));
        assert!(
            (swim - 0.002).abs() < 1e-6,
            "isInWater arm: 0.01 * 20 * 0.01 = {swim}"
        );
        // Sprinting while in the water flips `isSwimming`: same 3-D arm.
        *lk(&client.lastp) = (0.7, 64.0, 0.5);
        *lk(&client.sprinting) = true;
        let sprint_swim = player_movement_exhaustion(&client, (0.9, 64.0, 0.5));
        assert!(
            (sprint_swim - 0.002).abs() < 1e-6,
            "isSwimming arm: 0.01 * 20 * 0.01 = {sprint_swim}"
        );
        *lk(&client.sprinting) = false;
        for (x, y, z, st) in lane_blocks.drain(..) {
            crate::set_block_dim(DimId::Overworld, x, y, z, st);
        }
    }

    /// `Entity.bn` -> `bo`: the dry→wet edge emits `entity.player.splash`
    /// (speed metric under 0.25) or `entity.player.splash.high_speed` at the
    /// PLAYERS source; vanilla's `an` first-tick flag and the still-wet ticks
    /// stay silent. The volume rides the stored per-tick position delta —
    /// `min(speed * 0.2, 1)` unmounted.
    #[cfg(all(test, megu_vanilla_data))]
    #[test]
    fn water_entry_edge_plays_the_player_splash() {
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().expect("block registry");
        let water = reg.state_of("minecraft:water", None);
        let (client, mut receiver) = crate::effect_tests::client_pair_with_eid(997_001);
        let client = Arc::new(client);
        *lk(&client.pos) = (8.5, 64.0, 8.5, 0.0, 0.0, true);
        *lk(&client.effs) = Vec::new();
        *lk(&client.gm) = 0;
        *lk(&client.sneaking) = false;
        *lk(&client.fall_fly) = false;
        *lk(&client.sprinting) = false;
        lk(clients()).push(client.clone());
        let prior = crate::block_at_dim(DimId::Overworld, 8, 64, 8);
        crate::set_block_dim(DimId::Overworld, 8, 64, 8, water);
        // Drain every queued frame and keep only the sound packets: unrelated
        // traffic must not mask or impersonate a 0x68.
        let drain_sounds = |receiver: &mut TcpStream| -> Vec<Vec<u8>> {
            let mut sounds = Vec::new();
            let deadline = Instant::now() + Duration::from_millis(250);
            while let Some((id, body)) = read_packet(receiver, deadline) {
                if id == 0x68 {
                    sounds.push(body);
                }
            }
            sounds
        };
        let decode_splash = |body: &[u8]| {
            let mut s = body;
            assert_eq!(read_varint(&mut s), Some(0), "inline holder form");
            let n = usize::try_from(read_varint(&mut s).expect("name length")).unwrap();
            let name = std::str::from_utf8(&s[..n]).unwrap().to_owned();
            s = &s[n..];
            assert_eq!(s[0], 0, "no fixed audible range");
            s = &s[1..];
            let source = read_varint(&mut s).expect("source");
            let px = i32::from_be_bytes(s[0..4].try_into().unwrap());
            let py = i32::from_be_bytes(s[4..8].try_into().unwrap());
            let pz = i32::from_be_bytes(s[8..12].try_into().unwrap());
            s = &s[12..];
            let volume = f32::from_be_bytes(s[0..4].try_into().unwrap());
            let pitch = f32::from_be_bytes(s[4..8].try_into().unwrap());
            (name, source, px, py, pz, volume, pitch)
        };
        let at = |client: &Arc<Client>, x: f64, y: f64, z: f64| {
            *lk(&client.pos) = (x, y, z, 0.0, 0.0, true);
            player_water_splash_tick(client);
        };

        // First wet tick: `an` suppresses the edge, so no packet leaves.
        at(&client, 8.5, 64.0, 8.5);
        assert!(
            drain_sounds(&mut receiver).is_empty(),
            "first wet tick stays silent"
        );
        // Still wet on the next tick: no repeat splash.
        at(&client, 8.5, 64.0, 8.5);
        assert!(
            drain_sounds(&mut receiver).is_empty(),
            "a wet tick does not re-fire"
        );
        // Dry feet again (x = 9.4 clears the water cell's [8, 9) span): the
        // edge state resets silently.
        at(&client, 9.4, 64.0, 8.5);
        assert!(
            drain_sounds(&mut receiver).is_empty(),
            "leaving the water is silent"
        );

        // Gentle re-entry: dx = -0.5 gives speed sqrt(0.25*0.2) ≈ 0.224, so
        // the volume is ≈ 0.045 — the plain `entity.player.splash` arm.
        at(&client, 8.9, 64.0, 8.5);
        let sounds = drain_sounds(&mut receiver);
        assert_eq!(sounds.len(), 1, "the entry edge emits one sound packet");
        let (name, source, px, py, pz, volume, pitch) = decode_splash(&sounds[0]);
        assert_eq!(name, "minecraft:entity.player.splash");
        assert_eq!(source, 7, "PLAYERS source");
        assert_eq!((px, py, pz), (71, 512, 68), "fixed-point x8 position");
        let expected = ((0.5f64 * 0.5f64 * 0.2f64).sqrt() as f32 * 0.2).min(1.0);
        assert!(
            (volume - expected).abs() < 1e-6,
            "volume {volume} vs {expected}"
        );
        assert!((0.6..=1.4).contains(&pitch), "pitch jitter band: {pitch}");

        // A fast re-entry crosses the 0.25 volume gate into the high-speed
        // variant at the clamped volume of 1.0.
        at(&client, 8.5, 70.0, 8.5);
        assert!(drain_sounds(&mut receiver).is_empty());
        at(&client, 8.5, 64.0, 8.5);
        let sounds = drain_sounds(&mut receiver);
        assert_eq!(sounds.len(), 1, "the fast entry edge emits one packet");
        let (name, source, _, _, _, volume, pitch) = decode_splash(&sounds[0]);
        assert_eq!(name, "minecraft:entity.player.splash.high_speed");
        assert_eq!(source, 7);
        assert_eq!(volume, 1.0, "speed 6 clamps the mounted volume");
        assert!((0.6..=1.4).contains(&pitch));

        crate::set_block_dim(DimId::Overworld, 8, 64, 8, prior);
        lk(clients()).retain(|c| c.eid != 997_001);
        water_touch_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&997_001);
    }

    /// The `Attributes` clinit rows: `attr_default` answers the player
    /// overrides (`Player.createAttributes`), `attr_instance_default` the pure
    /// registry default for mob keys, and `mod_attribute_clamp` enforces the
    /// declared `[min, max]` on every read.
    #[test]
    fn vanilla_attribute_defaults_and_clamps_match_the_registry() {
        let _guard = crate::world_guard();
        assert_eq!(attr_default("generic.max_health"), 20.0);
        assert_eq!(attr_default("generic.attack_damage"), 1.0);
        assert_eq!(
            attr_default("generic.movement_speed"),
            0.10000000149011612
        );
        assert_eq!(attr_default("generic.gravity"), 0.08);
        assert_eq!(attr_default("generic.step_height"), 0.6);
        assert_eq!(attr_default("player.block_interaction_range"), 4.5);
        assert_eq!(attr_default("player.entity_interaction_range"), 3.0);
        // Mob instances read the pure registry default — no player override.
        assert_eq!(attr_instance_default("e:1", "generic.attack_damage"), 2.0);
        assert_eq!(
            attr_instance_default("e:1", "generic.movement_speed"),
            0.7
        );
        assert_eq!(attr_instance_default("p:x", "generic.attack_damage"), 1.0);
        // RangedAttribute.sanitizeValue clamps on read.
        assert_eq!(mod_attribute_clamp("generic.max_health", 0.0), 1.0);
        assert_eq!(mod_attribute_clamp("generic.max_health", 5000.0), 1024.0);
        assert_eq!(mod_attribute_clamp("generic.scale", 0.01), 0.0625);
        assert_eq!(mod_attribute_clamp("generic.luck", 5000.0), 1024.0);
        assert_eq!(mod_attribute_clamp("generic.gravity", 5.0), 1.0);
        assert_eq!(mod_attribute_clamp("not-an-attribute", 42.0), 42.0);
        // The clamp rides `attr_of`, the read `/attribute get` reports through.
        lk(attrs())
            .entry("p:attr-clamp-test".to_owned())
            .or_default()
            .insert("generic.max_health".to_owned(), 9999.0);
        assert_eq!(attr_of("p:attr-clamp-test", "generic.max_health"), 1024.0);
        lk(attrs()).remove("p:attr-clamp-test");
    }
}

/// GP-FIX-4: the four tables this file used to carry (the `818..=847` weapon band,
/// `ARMOR_PIECES`, the food-effect list and the mace/trident special cases) are
/// `assets/item_facts_1211.json` rows now. Each test below drives the production entry
/// point, so a re-introduced table, an unmounted artifact or a re-derived heuristic
/// changes an assertion instead of silently standing in for the data path.
#[cfg(test)]
mod gp_fix4_item_facts_tests {
    use super::*;

    /// `Item.getAttributeModifiers()` folded onto the registry bases — `1.0` for
    /// `generic.attack_damage`, `4.0` for `generic.attack_speed` — is the whole weapon row.
    /// The expected values are read back through the loader accessor, so the test pins the
    /// *contract* (damage is base + amount, cooldown is `1 / attack speed`), while the
    /// concrete numbers are pinned by `mod_weapon_rows_leave_every_vanilla_tool_row_untouched`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_weapon_rows_are_the_item_facts_rows() {
        let _guard = crate::world_guard();
        assert_eq!(clear_mod_weapon_specs(), 0);
        for name in [
            "wooden_sword",
            "stone_sword",
            "golden_sword",
            "iron_sword",
            "diamond_sword",
            "netherite_sword",
            "wooden_shovel",
            "diamond_shovel",
            "netherite_shovel",
            "wooden_pickaxe",
            "diamond_pickaxe",
            "netherite_pickaxe",
            "wooden_axe",
            "golden_axe",
            "iron_axe",
            "diamond_axe",
            "netherite_axe",
            "wooden_hoe",
            "stone_hoe",
            "iron_hoe",
            "diamond_hoe",
            "netherite_hoe",
            "mace",
            "trident",
        ] {
            let facts = item_attribute_modifiers(name).unwrap_or_else(|| panic!("{name} facts"));
            let amount = |attribute: &str| {
                facts
                    .iter()
                    .find(|row| row.attribute == attribute && row.operation == ItemAttrOp::AddValue)
                    .map(|row| row.amount)
                    .unwrap_or_else(|| panic!("{name} carries no {attribute} row"))
            };
            let item = name_to_item(name).unwrap_or_else(|| panic!("{name} item id"));
            let damage = f64::from(BARE_HAND_ATTACK_DAMAGE) + amount(ATTR_ATTACK_DAMAGE_NAME);
            assert_eq!(
                vanilla_weapon_attack_damage(item),
                damage as f32,
                "{name} attack damage"
            );
            let want = 1.0 / (BASE_ATTACK_SPEED + amount(ATTR_ATTACK_SPEED_NAME));
            let cooldown = attack_cooldown(item);
            assert!((cooldown - want).abs() < 1e-12, "{name}: {cooldown} vs {want}");
        }
        // An item the facts do not price keeps the bare-hand numbers. The deleted band
        // would have answered the same here, which is why the row below matters: `shears`
        // (item 983) is a vanilla tool *outside* `818..=847` that carries a
        // `minecraft:tool` component and no attack-damage row, so the facts price it and a
        // mod registration cannot shadow it — the old gate accepted that registration.
        let stick = name_to_item("stick").expect("stick item id");
        assert_eq!(vanilla_weapon_attack_damage(stick), 1.0);
        assert_eq!(attack_cooldown(stick), 0.25);
        assert!(item_attribute_modifiers("shears").is_none());
        assert!(item_tool_spec("shears").is_some());
        assert_eq!(register_mod_weapon_spec("shears", 4.0, 1.6, 0), None);
        assert!(!MOD_WEAPON_SPEC_GATE.is_armed());
    }

    /// Armour answers the same three attributes from the artifact. Body-slot armour (horse
    /// and wolf) is present there and was absent from the deleted piece table, and the
    /// netherite knockback row is the widened `0.1F` — an exact `0.1` total would be a
    /// table answer, not the artifact's.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_armor_rows_are_the_item_facts_rows() {
        let _guard = crate::world_guard();
        let piece = |name: &str| {
            (
                name_to_item(name).unwrap_or_else(|| panic!("{name} item id")),
                1,
                Vec::new(),
            )
        };
        let helm = piece("netherite_helmet");
        let chest = piece("netherite_chestplate");
        let legs = piece("netherite_leggings");
        let boots = piece("netherite_boots");
        let mut inv: HashMap<i16, Stack> = HashMap::new();
        inv.insert(5, helm.clone());
        inv.insert(6, chest.clone());
        inv.insert(7, legs.clone());
        inv.insert(8, boots.clone());
        assert_eq!(armor_pts_of(&inv), 20);
        let pairs: Vec<(ItemAttrSlotGroup, &Stack)> = vec![
            (ItemAttrSlotGroup::Head, &helm),
            (ItemAttrSlotGroup::Chest, &chest),
            (ItemAttrSlotGroup::Legs, &legs),
            (ItemAttrSlotGroup::Feet, &boots),
        ];
        assert!((armor_toughness_of(&pairs) - 12.0).abs() < 1e-6);
        let (client, _rx) = crate::effect_tests::client_pair();
        {
            let mut client_inv = lk(&client.inv);
            client_inv.insert(5, helm);
            client_inv.insert(6, chest);
            client_inv.insert(7, legs);
            client_inv.insert(8, boots);
        }
        let resist = knockback_resist_of(&client);
        assert!((resist - 0.4).abs() < 1e-6, "{resist}");
        assert_ne!(resist, 0.4, "the artifact carries the widened 0.1F");
        // Body-slot armour reaches the same fold; the deleted table had no horse/wolf row.
        let body = piece("diamond_horse_armor");
        let body_pairs = vec![(ItemAttrSlotGroup::Body, &body)];
        assert_eq!(
            apply_item_attribute_modifiers(0.0, &body_pairs, ATTR_ARMOR),
            11.0
        );
        // An elytra carries no armour row at all: the chest slot stays at zero.
        let mut elytra_inv: HashMap<i16, Stack> = HashMap::new();
        elytra_inv.insert(6, piece("elytra"));
        assert_eq!(armor_pts_of(&elytra_inv), 0);
    }

    /// `FoodProperties.effects()` in list order, with each effect name resolved back to the
    /// registry row the eat path stores. The deleted table had the pufferfish amplifiers and
    /// durations transposed and omitted the poisonous potato entirely, so these rows are the
    /// ones the data path fixed.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_food_effects_are_the_item_food_component_rows() {
        let _guard = crate::world_guard();
        let rows = |item: &str| -> Vec<(String, i32, i32, u64)> {
            let id = name_to_item(item).unwrap_or_else(|| panic!("{item} item id"));
            food_effects(id)
                .iter()
                .map(|&(chance, internal, amplifier, ticks)| {
                    let name = crate::effects::effect_registry_id_of_internal(internal)
                        .and_then(crate::effects::effect_registry_name)
                        .unwrap_or("<unmapped>")
                        .to_owned();
                    (name, amplifier, ticks, chance)
                })
                .collect()
        };
        assert_eq!(
            rows("golden_apple"),
            vec![
                ("regeneration".to_owned(), 1, server_ticks(100) as i32, 100),
                ("absorption".to_owned(), 0, server_ticks(2400) as i32, 100),
            ]
        );
        // The hunger rider is a roll (80%) and stores the `HUNGER_EFFECT` sentinel.
        assert_eq!(
            rows("rotten_flesh"),
            vec![("hunger".to_owned(), 0, server_ticks(600) as i32, 80)]
        );
        // Chicken is the 30% case, and the pufferfish rows keep vanilla's own order.
        assert_eq!(
            rows("chicken"),
            vec![("hunger".to_owned(), 0, server_ticks(600) as i32, 30)]
        );
        assert_eq!(
            rows("pufferfish"),
            vec![
                ("poison".to_owned(), 1, server_ticks(1200) as i32, 100),
                ("hunger".to_owned(), 2, server_ticks(300) as i32, 100),
                ("nausea".to_owned(), 0, server_ticks(300) as i32, 100),
            ]
        );
        // The poisonous potato was missing from the deleted table.
        assert_eq!(
            rows("poisonous_potato"),
            vec![("poison".to_owned(), 0, server_ticks(100) as i32, 60)]
        );
        // A food whose component carries no effects answers an empty row set, not a guess.
        assert!(rows("apple").is_empty());
    }

    /// `Player.updatePlayerPose`'s crouch predicate is `isShiftKeyDown() &&
    /// !abilities.flying`, and the server's authority for that bit is the flying flag
    /// `ServerboundPlayerAbilitiesPacket` last set on the connection. The projectile target
    /// list therefore keeps the 1.8 standing box for a sneaking *flying* player, while the
    /// same player on foot shrinks to 1.5.
    #[test]
    fn projectile_hitbox_keeps_the_standing_box_while_abilities_flying() {
        let _guard = crate::world_guard();
        let eid = 990_101;
        let set_flying = |flying: bool| {
            let mut flags = client_abilities_flying()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if flying {
                flags.insert(eid, true);
            } else {
                flags.remove(&eid);
            }
        };
        set_flying(false);
        let (client, _rx) = crate::effect_tests::client_pair_with_eid(eid);
        // Well above the world, so no collision shape can force the pose cascade.
        *lk(&client.pos) = (0.0, 200.0, 0.0, 0.0, 0.0, true);
        *lk(&client.sneaking) = true;
        let client = Arc::new(client);
        let height = |targets: &[(DimId, i32, ProjectileBounds)]| {
            targets
                .iter()
                .find(|(_, id, _)| *id == eid)
                .map(|(_, _, (low, high))| high[1] - low[1])
                .expect("the client is a projectile target")
        };
        let on_foot = height(&projectile_targets(std::slice::from_ref(&client)));
        assert!((on_foot - 1.5).abs() < 1e-9, "crouching on foot: {on_foot}");
        set_flying(true);
        let flying = height(&projectile_targets(std::slice::from_ref(&client)));
        assert!(
            (flying - f64::from(1.8f32)).abs() < 1e-9,
            "flying with shift held: {flying}"
        );
        set_flying(false);
    }
}

#[cfg(test)]
mod water_sensitivity_tests {
    use super::*;

    /// `LivingEntity.isSensitiveToWater` (`fl`) — the pinned 1.21.1 jar answers
    /// `iconst_1; ireturn` for exactly four mob kinds: `Blaze` (`cjm`),
    /// `EnderMan` (`cjt`), `SnowGolem` (`cgc`) and `Strider` (`ckq`). The set
    /// carries entity-type ids because `living_water_sensitivity_tick` filters
    /// `Mob.etype` on it — every other `fl` body in the jar returns false.
    #[test]
    fn water_sensitive_etypes_are_the_four_vanilla_classes() {
        let by_name = |name: &str| name_to_etype(name).unwrap_or_else(|| panic!("{name} etype"));
        assert_eq!(
            WATER_SENSITIVE_ETYPES,
            [
                by_name("blaze"),
                by_name("enderman"),
                by_name("snow_golem"),
                by_name("strider")
            ],
            "the water-damage set drifts — re-check `fl` in the pinned jar"
        );
    }

    /// `ai_enderman_water_hazard_damage` — `isInWaterRainOrBubble` is water OR
    /// rain (or a bubble-column cell, which reads as water): a dry mob out of
    /// the rain takes nothing; either wet condition takes the 1.0 `drown` hit.
    #[test]
    fn the_water_hazard_amount_is_one_while_wet() {
        assert_eq!(ai_enderman_water_hazard_damage(false, false), 0.0);
        assert_eq!(ai_enderman_water_hazard_damage(true, false), 1.0);
        assert_eq!(ai_enderman_water_hazard_damage(false, true), 1.0);
        assert_eq!(ai_enderman_water_hazard_damage(true, true), 1.0);
    }
}

#[cfg(test)]
mod w41_gameplay_p2_combat_tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn tnt_explosion_destroys_adjacent_dirt_and_queues_block_update() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let (bx, by, bz) = (26_400, 150, 26_400);
        let dirt = reg.state_of("minecraft:dirt", None);
        let obsidian = reg.state_of("minecraft:obsidian", None);
        let mut saved = Vec::new();
        for dx in -4..=4 {
            for dy in -4..=4 {
                for dz in -4..=4 {
                    let pos = (bx + dx, by + dy, bz + dz);
                    saved.push((pos, block_at(pos.0, pos.1, pos.2)));
                    set_block(pos.0, pos.1, pos.2, 0);
                }
            }
        }
        set_block(bx, by, bz + 1, dirt);
        set_block(bx, by, bz - 1, obsidian);
        pending_blocks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        explode_tnt(
            DimId::Overworld,
            [f64::from(bx) + 0.5, f64::from(by), f64::from(bz) + 0.5],
            4.0,
        );

        let dirt_after = block_at(bx, by, bz + 1);
        let obsidian_after = block_at(bx, by, bz - 1);
        let section_key = (
            DimId::Overworld,
            bx.div_euclid(16),
            by.div_euclid(16),
            (bz + 1).div_euclid(16),
        );
        let cell_key = (((bx & 15) << 8) | (((bz + 1) & 15) << 4) | (by & 15)) as u16;
        let queued_dirt = pending_blocks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&section_key)
            .and_then(|m| m.get(&cell_key).copied());

        for ((x, y, z), st) in saved {
            set_block(x, y, z, st);
        }
        assert_eq!(dirt_after, 0, "adjacent dirt must be destroyed by TNT");
        assert_eq!(
            queued_dirt,
            Some(0),
            "destroyed dirt cell must queue a block update to air"
        );
        assert_eq!(obsidian_after, obsidian, "adjacent obsidian must survive TNT");
    }

    #[test]
    fn raised_shield_blocks_tnt_explosion_damage_when_facing_blast() {
        let _guard = world_guard();
        let Some(shield_id) = name_to_item("shield") else {
            return;
        };
        let (bx, by, bz) = (26_500, 150, 26_500);
        let mut saved = Vec::new();
        for dx in -4..=4 {
            for dy in -4..=4 {
                for dz in -4..=4 {
                    let pos = (bx + dx, by + dy, bz + dz);
                    saved.push((pos, block_at(pos.0, pos.1, pos.2)));
                    set_block(pos.0, pos.1, pos.2, 0);
                }
            }
        }
        let eid = 941_001;
        let (cl, _rx) = crate::effect_tests::client_pair_with_eid(eid);
        *lk(&cl.pos) = (
            f64::from(bx) + 0.5,
            f64::from(by),
            f64::from(bz) + 2.5,
            180.0,
            0.0,
            true,
        );
        *lk(&cl.gm) = 0;
        *lk(&cl.hp) = 20.0;
        *lk(&cl.held) = 0;
        lk(&cl.inv).insert(36, (shield_id, 1, Vec::new()));
        *lk(&cl.blocking) = true;
        let saved_tick = TICK_IDX.swap(100, Ordering::Relaxed);
        note_item_use_start(&cl);
        TICK_IDX.store(105, Ordering::Relaxed);
        let cl = Arc::new(cl);
        lk(clients()).push(cl.clone());

        explode_tnt(
            DimId::Overworld,
            [f64::from(bx) + 0.5, f64::from(by), f64::from(bz) + 0.5],
            4.0,
        );
        let hp_shielded = *lk(&cl.hp);

        lk(clients()).retain(|c| c.eid != eid);
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
        for ((x, y, z), st) in saved {
            set_block(x, y, z, st);
        }
        assert_eq!(hp_shielded, 20.0, "raised shield facing TNT must block explosion damage");
    }

    #[test]
    fn arrow_strike_mob_emits_knockback_velocity_packet() {
        let _guard = world_guard();
        let viewer_eid = 941_002;
        let mob_eid = 941_003;
        let cow_etype = name_to_etype("cow").unwrap_or(21);
        let (viewer, mut rx) = crate::effect_tests::client_pair_with_eid(viewer_eid);
        lk(&viewer.seen).insert(mob_eid);
        let viewer = Arc::new(viewer);
        lk(clients()).push(viewer.clone());

        let mob = Mob {
            dim: DimId::Overworld,
            eid: mob_eid,
            uuid: [0x41; 16],
            etype: cow_etype,
            pos: Mutex::new((10.5, 64.0, 14.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        };
        let arrow = Arrow {
            eid: 941_004,
            owner: viewer_eid,
            x: 10.5,
            y: 65.0,
            z: 14.0,
            dx: 0.0,
            dy: 0.0,
            dz: 2.0,
            ttl: 200,
            dmg: 4.0,
            dmg_base: 2.0,
            fire: 0,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
            crit: false,
            shake: 0,
            pickup: 1,
        };
        let mut dead = Vec::new();
        let strike = arrow_strike_mob(&arrow, &mob, &mut dead);
        lk(clients()).retain(|c| c.eid != viewer_eid);

        assert_eq!(strike, ArrowStrike::Hit);
        let mut saw_motion = false;
        let _ = rx.set_read_timeout(Some(Duration::from_millis(200)));
        let mut all = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = rx.read(&mut chunk) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&chunk[..n]);
        }
        let mut slice = all.as_slice();
        while !slice.is_empty() {
            let Some(len) = read_varint(&mut slice) else {
                break;
            };
            let len = len as usize;
            if slice.len() < len {
                break;
            }
            let (mut frame, rest) = slice.split_at(len);
            slice = rest;
            if let Some(pid) = read_varint(&mut frame) {
                if pid == 0x5a && read_varint(&mut frame) == Some(i64::from(mob_eid)) {
                    saw_motion = true;
                    break;
                }
            }
        }
        assert!(
            saw_motion,
            "arrow hitting a mob must emit S2C_SET_ENTITY_MOTION (0x5a) knockback"
        );
    }
}

/// W2-A: the advancement triggers and statistics the combat funnel owns.
#[cfg(test)]
mod combat_advancement_trigger_tests {
    use super::*;

    /// Loads one vanilla advancement into the live store, exactly as the
    /// datapack loader would. `false` in a checkout with no vanilla data tree.
    fn install_vanilla_advancement(rel: &str, id: &str) -> bool {
        let Some(dir) = crate::vanilla_advancement_dir() else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join(rel)) else {
            return false;
        };
        let Ok(body) = String::from_utf8(bytes) else {
            return false;
        };
        let mut content = DatapackContent::default();
        content.read_advancement(id.to_string(), rel, &body);
        let Some(advancement) = content.advancements.remove(id) else {
            return false;
        };
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), advancement);
        let extras = content.advancement_extras.remove(id).unwrap_or_default();
        advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), extras);
        true
    }

    fn uninstall_vanilla_advancement(id: &str) {
        advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn granted(id: &str, pname: &str) -> bool {
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pname)
            .is_some_and(|done| done.contains(id))
    }

    #[test]
    fn a_popped_totem_fires_the_used_totem_trigger() {
        let _guard = crate::world_guard();
        let id = "minecraft:adventure/totem_of_undying";
        if !install_vanilla_advancement("adventure/totem_of_undying.json", id) {
            eprintln!("skipping used_totem: no vanilla advancement data pack here");
            return;
        }
        let (client, _rx) = crate::effect_tests::client_pair_with_eid(4330);
        let me = Arc::new(client);
        let pname = me.name.clone();
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        lk(&me.inv).insert(45, (name_to_item("totem_of_undying").unwrap_or(0), 1, Vec::new()));
        *lk(&me.hp) = 0.0;
        assert!(try_trigger_totem_of_undying(
            &me,
            0.0,
            TotemDamageKind::Ordinary
        ));
        assert!(
            granted(id, &pname),
            "a popped totem fires used_totem with the totem stack"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != 4330);
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        uninstall_vanilla_advancement(id);
    }

    #[test]
    fn a_mob_kill_of_the_player_fires_entity_killed_player_and_counts_it() {
        let _guard = crate::world_guard();
        let id = "minecraft:adventure/root";
        if !install_vanilla_advancement("adventure/root.json", id) {
            eprintln!("skipping entity_killed_player: no vanilla advancement data pack here");
            return;
        }
        let (mut client, _rx) = crate::effect_tests::client_pair_with_eid(4331);
        // A dedicated uuid keeps the statistics assertions off every other
        // fixture's counters.
        client.uuid = [9; 16];
        let me = Arc::new(client);
        let pname = me.name.clone();
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        let zombie = name_to_etype("zombie").expect("the entity registry names zombie");
        let killer = crate::p1_combat_tests::test_mob_etype(7001, zombie);
        lk(mobs()).push(killer);
        player_stats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.uuid);
        let source = DamageSource::new("mob").with_cause(7001);
        note_hurt_advancement_facts(&me, 20.0, 0.0, true, &source);
        assert!(
            granted(id, &pname),
            "dying to a mob fires entity_killed_player, which the adventure root accepts"
        );
        let killed_by = player_stats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&me.uuid)
            .map(|stats| stats.get(StatCategory::KilledBy, zombie as i32));
        assert_eq!(killed_by, Some(1), "the killer's registry type counts the kill");
        lk(mobs()).retain(|mob| mob.eid != 7001);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != 4331);
        player_stats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.uuid);
        adv_done()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pname);
        uninstall_vanilla_advancement(id);
    }
}
