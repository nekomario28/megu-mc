// Experience-orb state and the vanilla rules that decide when one orb becomes
// two, when two become one, and who may take one.
//
// Read from the pinned 1.21.1 server's `ExperienceOrb` (`btc`, every private
// member resolved through Mojang's official mappings) and `Player#tick`
// (`cmx.ci` `takeXpDelay`) with `tools/bytecode_probe.sh`:
//   LIFETIME 6000, ENTITY_SCAN_PERIOD 20, MAX_FOLLOW_DIST 8,
//   ORB_GROUPS_PER_AREA 40, ORB_MERGE_DISTANCE 0.5, health 5, count 1,
//   `takeXpDelay = 2` on a pickup, `AABB#intersects` strict on both sides.
//
// A pool holds one dimension's orbs in entity tick order. This file owns the
// model only: movement, chunk loading, add/destroy packets and the NBT write
// belong to the lanes that call it.

/// `ExperienceOrb.LIFETIME`: the age that discards the orb.
pub(crate) const LIFETIME: i32 = 6000;

/// `ExperienceOrb.ENTITY_SCAN_PERIOD`: `scanForEntities` runs on
/// `tickCount % 20 == 1`, because `Entity#baseTick` counts the tick before the
/// orb body reads it.
pub(crate) const ENTITY_SCAN_PERIOD: i32 = 20;

/// `ExperienceOrb.MAX_FOLLOW_DIST`, in blocks: the `distanceToSqr > 64` refresh
/// threshold and the `getNearestPlayer` radius.
pub(crate) const MAX_FOLLOW_DIST: i32 = 8;

/// `ExperienceOrb.ORB_GROUPS_PER_AREA`: an orb only merges with ids in its own
/// residue group, which spreads a farm over 40 orbs instead of one.
pub(crate) const ORB_GROUPS_PER_AREA: i32 = 40;

/// `ExperienceOrb.ORB_MERGE_DISTANCE`: the inflate on the merge query box.
pub(crate) const ORB_MERGE_DISTANCE: f64 = 0.5;

/// The orb hitbox, entity-registry protocol id 38 (0.5 by 0.5).
pub(crate) const ORB_WIDTH: f64 = 0.5;
pub(crate) const ORB_HEIGHT: f64 = 0.5;

/// `ExperienceOrb(EntityType, Level)`: the health every orb starts with.
/// `ExperienceOrb#isAttackable` is false, so nothing damages an orb in normal
/// play and this is carried for the save round trip.
pub(crate) const SPAWN_HEALTH: i32 = 5;

/// `ExperienceOrb.playerTouch` sets `player.takeXpDelay = 2` as it takes, and
/// `Player#tick` burns one per player tick before `Player#aiStep` runs the touch
/// scan, so a take on tick T is followed by the next take on T+2: one orb every
/// two ticks.
pub(crate) const PICKUP_COOLDOWN_TICKS: i32 = 2;

/// The pinned pickup reach, squared: 1.6 blocks around the player's feet.
/// `Player#aiStep` asks its level for the entities inside
/// `getBoundingBox().inflate(1.0, 0.5, 1.0)` and hands each one to
/// `playerTouch`; a 1.6-block sphere is the approximation every touch lane here
/// has used, and this constant names it rather than claiming that box.
pub(crate) const PICKUP_RADIUS_SQ: f64 = 2.56;

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp`: Mending's
/// `minecraft:multiply` factor of 2.0, read back as an `int`. Two durability per
/// point of the take.
pub(crate) const MENDING_DURABILITY_PER_XP: i32 = 2;

/// The standing `Player#getBbHeight`; callers pass the pose-corrected height.
pub(crate) const PLAYER_HEIGHT: f64 = 1.8;

/// The player identity the protocol layer already carries (`Client::uuid`).
pub(crate) type PlayerId = [u8; 16];

/// `ExperienceOrb.getExperienceValue`: the award ladder. Every total is paid out
/// as a sequence of these values, largest first.
pub(crate) fn experience_value(amount: i32) -> i32 {
    const LADDER: [i32; 10] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3];
    LADDER.iter().copied().find(|&v| amount >= v).unwrap_or(1)
}

/// `Util.getRandom(List, RandomSource)`: one index into `len` entries, drawn from
/// `roll`. An empty list has no element to name, so it answers 0 the way the
/// caller's `is_empty` guard expects.
pub(crate) fn pick_index(len: usize, roll: u64) -> usize {
    if len <= 1 {
        return 0;
    }
    (roll % len as u64) as usize
}

/// `ExperienceOrb#repairPlayerItems(Player, int)`: pick one random damaged
/// Mending item, repair `min(2 * amount, damage)` of its durability, charge
/// `repaired / 2` — integer division — and repeat on what is left. The points no
/// item could spend come back to the caller and are the player's.
///
/// `damage` holds each candidate's damage value in a caller-fixed order, so a
/// `HashMap` walk cannot decide which item a given stream repairs, and `pick` is
/// called again on every step because vanilla re-rolls its
/// `getRandomItemWith` per recursion instead of once per take. Returns the points
/// left for `Player#giveExperiencePoints`.
pub(crate) fn mending_repair(
    mut amount: i32,
    damage: &mut [i32],
    mut pick: impl FnMut(usize) -> usize,
) -> i32 {
    loop {
        let damaged: Vec<usize> = (0..damage.len()).filter(|&i| damage[i] > 0).collect();
        if damaged.is_empty() {
            // Nothing damaged to mend: the whole take is the player's points.
            return amount;
        }
        let slot = damaged[pick(damaged.len()) % damaged.len()];
        let repaired = amount
            .saturating_mul(MENDING_DURABILITY_PER_XP)
            .min(damage[slot]);
        if repaired <= 0 {
            // A take worth nothing spends nothing, and vanilla stops here rather
            // than recursing on the same amount.
            return 0;
        }
        // Every step zeroes the damage it picked or spends a point of the take,
        // so the loop cannot run longer than the candidate list is long.
        damage[slot] -= repaired;
        let rest = amount - repaired / MENDING_DURABILITY_PER_XP;
        if rest <= 0 {
            return 0;
        }
        amount = rest;
    }
}

/// The subset of `net.minecraft.world.phys.AABB` these rules test.
#[derive(Clone, Copy, Debug)]
struct Aabb {
    min: [f64; 3],
    max: [f64; 3],
}

impl Aabb {
    /// `AABB.ofSize(centre, dx, dy, dz)`.
    fn of_size(centre: [f64; 3], edge: [f64; 3]) -> Self {
        Self {
            min: [
                centre[0] - edge[0] / 2.0,
                centre[1] - edge[1] / 2.0,
                centre[2] - edge[2] / 2.0,
            ],
            max: [
                centre[0] + edge[0] / 2.0,
                centre[1] + edge[1] / 2.0,
                centre[2] + edge[2] / 2.0,
            ],
        }
    }

    /// `AABB#inflate(double)`.
    fn inflate(self, amount: f64) -> Self {
        Self {
            min: [
                self.min[0] - amount,
                self.min[1] - amount,
                self.min[2] - amount,
            ],
            max: [
                self.max[0] + amount,
                self.max[1] + amount,
                self.max[2] + amount,
            ],
        }
    }

    /// `AABB#intersects(AABB)`: strict on both sides, so touching boxes do not
    /// meet. The pin reads `minX < other.maxX && maxX > other.minX && ...`, which
    /// is why an orb exactly one block away does not join a merge or an award.
    fn intersects(&self, other: &Self) -> bool {
        self.min[0] < other.max[0]
            && self.max[0] > other.min[0]
            && self.min[1] < other.max[1]
            && self.max[1] > other.min[1]
            && self.min[2] < other.max[2]
            && self.max[2] > other.min[2]
    }
}

/// One `minecraft:experience_orb`. `value` is what one unit pays and what the
/// add-entity packet carries; `count` is how many units merged into the entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct XpOrb {
    /// `Entity#getId`. Merge grouping and award re-use both key on this, so it is
    /// model state rather than an opaque handle.
    pub(crate) id: i32,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
    /// `ExperienceOrb.value`.
    pub(crate) value: i32,
    /// `ExperienceOrb.count`: how many units of `value` this orb holds.
    pub(crate) count: i32,
    /// `ExperienceOrb.age`: orb ticks lived, restarted when an award joins it.
    pub(crate) age: i32,
    /// `ExperienceOrb.health`, `SPAWN_HEALTH` at spawn.
    pub(crate) health: i32,
    /// `Entity.tickCount`, the clock `scanForEntities` runs on. Vanilla does not
    /// persist it, so a restored orb starts at zero.
    pub(crate) tick_count: i32,
    /// `ExperienceOrb.followingPlayer`.
    pub(crate) following: Option<PlayerId>,
    /// The player whose death produced this orb. Vanilla keeps no such field; it
    /// is carried so the death-drop lane can attribute orbs, and nothing in the
    /// merge or pickup rules consults it. Never persisted.
    pub(crate) owner: Option<PlayerId>,
}

impl XpOrb {
    /// The `ExperienceOrb(Level, x, y, z, value)` constructor: one unit, five
    /// health, age zero, nothing followed.
    pub(crate) fn new(id: i32, pos: [f64; 3], value: i32) -> Self {
        Self {
            id,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            value,
            count: 1,
            age: 0,
            health: SPAWN_HEALTH,
            tick_count: 0,
            following: None,
            owner: None,
        }
    }

    /// `readAdditionalSaveData`: `Value`, `Count`, `Age` and `Health` come back
    /// (the pinned NBT writes `Health`, `Age` and `Value` as shorts and `Count` as
    /// an int); `followingPlayer` and `tickCount` do not, because vanilla restarts
    /// both.
    pub(crate) fn from_saved(
        id: i32,
        pos: [f64; 3],
        value: i32,
        count: i32,
        age: i32,
        health: i32,
    ) -> Self {
        Self {
            count,
            age,
            health,
            ..Self::new(id, pos, value)
        }
    }

    /// The points this orb pays out in total. The add-entity packet carries
    /// `value`, not this: a merged orb still reports its original value and pays
    /// it once per unit.
    pub(crate) fn points(&self) -> i32 {
        self.value.saturating_mul(self.count)
    }

    /// `ExperienceOrb.canMerge(ExperienceOrb)`: different entity, same `value`,
    /// entity ids in the same `ORB_GROUPS_PER_AREA` residue class, and hitboxes
    /// that meet after the `ORB_MERGE_DISTANCE` inflate.
    ///
    /// The reach is `ORB_WIDTH + ORB_MERGE_DISTANCE` (one block per axis): both
    /// hitboxes are half a block wide and the query box is inflated by 0.5.
    pub(crate) fn can_merge_with(&self, other: &Self) -> bool {
        other.id != self.id
            && other.value == self.value
            && other
                .id
                .wrapping_sub(self.id)
                .rem_euclid(ORB_GROUPS_PER_AREA)
                == 0
            && self
                .bounds()
                .inflate(ORB_MERGE_DISTANCE)
                .intersects(&other.bounds())
    }

    /// `ExperienceOrb#hurt`: health drops by the truncated damage and the orb is
    /// discarded at zero. Returns whether the caller must remove it. The
    /// invulnerability and client-side short circuits need a damage source, which
    /// the caller owns.
    pub(crate) fn hurt(&mut self, amount: f32) -> bool {
        self.health = (self.health as f32 - amount) as i32;
        self.health <= 0
    }

    /// `ExperienceOrb#tick`'s steer toward `followingPlayer`: `1.0 - sqrt(d) / 8`
    /// applied along `(player - orb + half the player's height)` at
    /// `speed * speed * 0.1`, and nothing at or beyond `MAX_FOLLOW_DIST`. Returns
    /// the acceleration to add to the orb's motion, not a position.
    pub(crate) fn follow_impulse(&self, player: &OrbPlayer) -> Option<[f64; 3]> {
        let delta = [
            player.x - self.x,
            player.y + player.height / 2.0 - self.y,
            player.z - self.z,
        ];
        let dist_sq = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
        if dist_sq >= follow_limit_sq() {
            return None;
        }
        let speed = 1.0 - dist_sq.sqrt() / f64::from(MAX_FOLLOW_DIST);
        let scale = speed * speed * 0.1;
        Some([delta[0] * scale, delta[1] * scale, delta[2] * scale])
    }

    /// `Entity#getBoundingBox` for the orb's dimensions: an `ORB_WIDTH` square
    /// standing on the position.
    fn bounds(&self) -> Aabb {
        let half = ORB_WIDTH / 2.0;
        Aabb {
            min: [self.x - half, self.y, self.z - half],
            max: [self.x + half, self.y + ORB_HEIGHT, self.z + half],
        }
    }

    /// `ExperienceOrb.scanForEntities` cadence.
    fn scan_due(&self) -> bool {
        self.tick_count % ENTITY_SCAN_PERIOD == 1
    }
}

/// One player as the orb rules see it: a view, not the player store, so a pool
/// never borrows the server's player table. The caller decides which players
/// share the orb's dimension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OrbPlayer {
    pub(crate) id: PlayerId,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
    /// `Player#getBbHeight` for the current pose.
    pub(crate) height: f64,
    pub(crate) spectator: bool,
    pub(crate) removed: bool,
}

/// The two world services `ExperienceOrb.award` needs.
pub(crate) trait OrbWorld {
    /// A fresh entity id, as `ServerLevel#addFreshEntity` assigns.
    fn next_entity_id(&mut self) -> i32;
    /// `RandomSource#nextInt(bound)`: a value in `0..bound`.
    fn next_int(&mut self, bound: i32) -> i32;
}

/// `Player.takeXpDelay`: the per-player gate `playerTouch` honours. Vanilla keeps
/// one per player and burns it down in `Player#tick`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PickupCooldown {
    take_xp_delay: i32,
}

impl PickupCooldown {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// `Player#tick`: `if (takeXpDelay > 0) --takeXpDelay`.
    pub(crate) fn tick(&mut self) {
        if self.take_xp_delay > 0 {
            self.take_xp_delay -= 1;
        }
    }

    /// `ExperienceOrb.playerTouch`'s `player.takeXpDelay = 2`, the arming half of
    /// the gate. `pick_up` arms the counter it is handed; a caller that judged the
    /// gate itself before granting arms the player's counter through this.
    pub(crate) fn arm(&mut self) {
        self.take_xp_delay = PICKUP_COOLDOWN_TICKS;
    }

    /// `ExperienceOrb.playerTouch`'s `player.takeXpDelay == 0`.
    pub(crate) fn ready(&self) -> bool {
        self.take_xp_delay == 0
    }

    pub(crate) fn delay(&self) -> i32 {
        self.take_xp_delay
    }
}

/// What one `playerTouch` did: the points the caller hands to
/// `Player#repairPlayerItems` and `giveExperiencePoints`, and whether the orb
/// entity is now gone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OrbPickup {
    pub(crate) orb_id: i32,
    pub(crate) points: i32,
    pub(crate) orb_gone: bool,
}

/// The orbs of one dimension, in entity tick order.
#[derive(Default)]
pub(crate) struct XpOrbPool {
    orbs: Vec<XpOrb>,
}

impl XpOrbPool {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A pool restored from saved orbs (`save_v2`), in save order.
    pub(crate) fn from_orbs(orbs: Vec<XpOrb>) -> Self {
        Self { orbs }
    }

    pub(crate) fn orbs(&self) -> &[XpOrb] {
        &self.orbs
    }

    /// The motion lane writes the positions physics settles on through this
    /// slice. Spawning, pickup, damage and expiry stay in the methods below, and
    /// ids must stay unique.
    pub(crate) fn orbs_mut(&mut self) -> &mut [XpOrb] {
        &mut self.orbs
    }

    pub(crate) fn get(&self, id: i32) -> Option<&XpOrb> {
        self.orbs.iter().find(|orb| orb.id == id)
    }

    pub(crate) fn len(&self) -> usize {
        self.orbs.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.orbs.is_empty()
    }

    /// `ExperienceOrb.award`: split the total at the vanilla thresholds and
    /// either join a same-value orb of the drawn id group or add a new entity.
    /// Returns the ids it created, in order. `owner` records the death the drop
    /// came from and is never consulted by the rules.
    pub(crate) fn award(
        &mut self,
        pos: [f64; 3],
        mut amount: i32,
        owner: Option<PlayerId>,
        world: &mut impl OrbWorld,
    ) -> Vec<i32> {
        let mut created = Vec::new();
        while amount > 0 {
            let value = experience_value(amount);
            amount -= value;
            if self.join_existing(pos, value, world) {
                continue;
            }
            let id = world.next_entity_id();
            let mut orb = XpOrb::new(id, pos, value);
            orb.owner = owner;
            self.orbs.push(orb);
            created.push(id);
        }
        created
    }

    /// `ExperienceOrb#tick` for every orb the caller reports as loaded: the
    /// 20-tick scan, the following-player refresh and the age count that ends at
    /// `LIFETIME`. Returns the ids to destroy, in pool order. Vanilla does not
    /// tick entities in unloaded chunks, so an orb outside `loaded` keeps its age
    /// and its entity clock.
    pub(crate) fn tick(
        &mut self,
        players: &[OrbPlayer],
        loaded: impl Fn(&XpOrb) -> bool,
    ) -> Vec<i32> {
        let mut gone = vec![false; self.orbs.len()];
        for index in 0..self.orbs.len() {
            if gone[index] || !loaded(&self.orbs[index]) {
                continue;
            }
            self.orbs[index].tick_count += 1;
            if self.orbs[index].scan_due() {
                self.scan(index, players, &mut gone);
            }
            // A target that left the level or turned spectator is dropped on the
            // tick it is noticed. A player the caller stops offering counts as
            // gone, because a pool only sees one dimension's players.
            if let Some(id) = self.orbs[index].following {
                let stale = players
                    .iter()
                    .find(|player| player.id == id)
                    .is_none_or(|player| player.removed || player.spectator);
                if stale {
                    self.orbs[index].following = None;
                }
            }
            self.orbs[index].age += 1;
            if self.orbs[index].age >= LIFETIME {
                gone[index] = true;
            }
        }
        self.take_gone(&gone)
    }

    /// `ExperienceOrb.playerTouch`: one unit of one orb, gated by the player's
    /// cooldown. `None` means the touch did nothing, either because the gate is
    /// closed or because no such orb exists. The caller decides that the player
    /// actually touched the orb; vanilla reaches this from the collision pass,
    /// which is not this file's. Mending repair happens on the returned points in
    /// the caller, before `giveExperiencePoints`.
    pub(crate) fn pick_up(
        &mut self,
        orb_id: i32,
        cooldown: &mut PickupCooldown,
    ) -> Option<OrbPickup> {
        if !cooldown.ready() {
            return None;
        }
        let index = self.orbs.iter().position(|orb| orb.id == orb_id)?;
        cooldown.arm();
        let points = self.orbs[index].value;
        self.orbs[index].count -= 1;
        let orb_gone = self.orbs[index].count <= 0;
        if orb_gone {
            self.orbs.remove(index);
        }
        Some(OrbPickup {
            orb_id,
            points,
            orb_gone,
        })
    }

    /// `ExperienceOrb.tryMergeToExisting`: draw one id group, then take the first
    /// orb of that group and value whose hitbox meets the 1 by 1 by 1 box at
    /// `pos`. A joined orb gains a unit and restarts its age, which is what keeps
    /// an award-fed orb alive through a farm's drop stream.
    fn join_existing(&mut self, pos: [f64; 3], value: i32, world: &mut impl OrbWorld) -> bool {
        let group = world.next_int(ORB_GROUPS_PER_AREA);
        let cube = Aabb::of_size(pos, [1.0, 1.0, 1.0]);
        let Some(orb) = self.orbs.iter_mut().find(|orb| {
            orb.id.rem_euclid(ORB_GROUPS_PER_AREA) == group
                && orb.value == value
                && orb.bounds().intersects(&cube)
        }) else {
            return false;
        };
        // Java `int` addition wraps; `wrapping_add` keeps that and does not panic
        // in a debug build whose farm outlived the arithmetic.
        orb.count = orb.count.wrapping_add(1);
        orb.age = 0;
        true
    }

    /// `ExperienceOrb.scanForEntities` at one orb: refresh `followingPlayer`, then
    /// merge every neighbour the rules accept. One scan merges all of them, not
    /// just the first, and the kept orb is the earlier one in pool order.
    fn scan(&mut self, index: usize, players: &[OrbPlayer], gone: &mut [bool]) {
        let orb = self.orbs[index];
        let pos = [orb.x, orb.y, orb.z];
        let keep = match orb.following {
            Some(id) => players
                .iter()
                .find(|player| player.id == id)
                .is_some_and(|player| distance_sq(player, pos) <= follow_limit_sq()),
            None => false,
        };
        if !keep {
            self.orbs[index].following = nearest_player(players, pos).map(|player| player.id);
        }
        for (other, dead) in gone.iter_mut().enumerate() {
            if *dead || other == index {
                continue;
            }
            let donor = self.orbs[other];
            if !self.orbs[index].can_merge_with(&donor) {
                continue;
            }
            self.orbs[index].count = self.orbs[index].count.wrapping_add(donor.count);
            self.orbs[index].age = self.orbs[index].age.min(donor.age);
            *dead = true;
        }
    }

    fn take_gone(&mut self, gone: &[bool]) -> Vec<i32> {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.orbs.len());
        for (index, orb) in std::mem::take(&mut self.orbs).into_iter().enumerate() {
            if gone[index] {
                removed.push(orb.id);
            } else {
                kept.push(orb);
            }
        }
        self.orbs = kept;
        removed
    }
}

/// `MAX_FOLLOW_DIST` squared, as the f64 both follow tests compare against.
fn follow_limit_sq() -> f64 {
    f64::from(MAX_FOLLOW_DIST * MAX_FOLLOW_DIST)
}

/// `Entity#distanceToSqr(Entity)`: feet positions, not bounding boxes.
fn distance_sq(player: &OrbPlayer, pos: [f64; 3]) -> f64 {
    let dx = player.x - pos[0];
    let dy = player.y - pos[1];
    let dz = player.z - pos[2];
    dx * dx + dy * dy + dz * dz
}

/// `Level#getNearestPlayer(entity, 8.0)` with `EntitySelector.NO_SPECTATORS`:
/// strictly inside the radius, and a candidate replaces the incumbent only when
/// strictly nearer, so the first one wins a tie.
fn nearest_player(players: &[OrbPlayer], pos: [f64; 3]) -> Option<&OrbPlayer> {
    let mut best: Option<(&OrbPlayer, f64)> = None;
    for player in players {
        if player.spectator || player.removed {
            continue;
        }
        let dist_sq = distance_sq(player, pos);
        if dist_sq >= follow_limit_sq() {
            continue;
        }
        if best.is_none_or(|(_, winner)| dist_sq < winner) {
            best = Some((player, dist_sq));
        }
    }
    best.map(|(player, _)| player)
}

#[cfg(test)]
mod xp_orbs_tests {
    use super::*;
    use std::collections::VecDeque;

    /// Entity ids and `RandomSource#nextInt(40)` draws, scripted per test.
    struct TestWorld {
        next_id: i32,
        groups: VecDeque<i32>,
        drawn: usize,
    }

    impl TestWorld {
        fn new() -> Self {
            Self {
                next_id: 0,
                groups: VecDeque::new(),
                drawn: 0,
            }
        }

        fn with_group(group: i32) -> Self {
            let mut world = Self::new();
            world.groups.push_back(group);
            world
        }
    }

    impl OrbWorld for TestWorld {
        fn next_entity_id(&mut self) -> i32 {
            let id = self.next_id;
            self.next_id += 1;
            id
        }

        fn next_int(&mut self, bound: i32) -> i32 {
            self.drawn += 1;
            // The default draw is the highest group, which no id below 39 is in,
            // so a test that does not script a draw never merges by accident.
            self.groups
                .pop_front()
                .unwrap_or(bound - 1)
                .rem_euclid(bound)
        }
    }

    fn player_byte(id: u8, pos: [f64; 3]) -> OrbPlayer {
        OrbPlayer {
            id: [id; 16],
            x: pos[0],
            y: pos[1],
            z: pos[2],
            height: PLAYER_HEIGHT,
            spectator: false,
            removed: false,
        }
    }

    #[test]
    fn experience_value_uses_the_vanilla_thresholds() {
        for (amount, value) in [
            (2477, 2477),
            (2476, 1237),
            (1237, 1237),
            (1236, 617),
            (617, 617),
            (616, 307),
            (307, 307),
            (306, 149),
            (149, 149),
            (148, 73),
            (73, 73),
            (72, 37),
            (37, 37),
            (36, 17),
            (17, 17),
            (16, 7),
            (7, 7),
            (6, 3),
            (3, 3),
            (2, 1),
            (1, 1),
        ] {
            assert_eq!(experience_value(amount), value, "amount {amount}");
        }
    }

    #[test]
    fn award_splits_a_total_into_threshold_orbs() {
        let mut world = TestWorld::new();
        let mut pool = XpOrbPool::new();
        let created = pool.award([0.0, 0.0, 0.0], 100, None, &mut world);
        let values: Vec<i32> = pool.orbs().iter().map(|orb| orb.value).collect();
        assert_eq!(values, vec![73, 17, 7, 3]);
        assert_eq!(created.len(), 4);
        assert!(pool.orbs().iter().all(|orb| orb.count == 1));
        assert_eq!(pool.orbs().iter().map(|orb| orb.points()).sum::<i32>(), 100);
        // The ids the caller got back are the orbs it must spawn.
        assert_eq!(pool.get(created[0]).map(|orb| orb.value), Some(73));
        assert_eq!(pool.get(created[3]).map(|orb| orb.x), Some(0.0));
    }

    #[test]
    fn award_of_nothing_creates_nothing() {
        let mut world = TestWorld::new();
        let mut pool = XpOrbPool::new();
        assert!(pool.award([0.0, 0.0, 0.0], 0, None, &mut world).is_empty());
        assert!(pool.is_empty());
        assert_eq!(world.drawn, 0);
    }

    #[test]
    fn award_joins_a_same_value_orb_of_the_drawn_group_and_restarts_its_age() {
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::from_saved(
            47,
            [0.0, 0.0, 0.0],
            7,
            1,
            42,
            SPAWN_HEALTH,
        )]);
        let mut world = TestWorld::with_group(7);
        let created = pool.award([0.0, 0.0, 0.0], 7, None, &mut world);
        assert!(created.is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.orbs()[0].count, 2);
        assert_eq!(pool.orbs()[0].age, 0);
        assert_eq!(pool.orbs()[0].points(), 14);
    }

    #[test]
    fn award_skips_other_groups_values_and_orbits_outside_the_query_box() {
        // Same value, wrong group.
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(47, [0.0; 3], 7)]);
        let mut world = TestWorld::with_group(8);
        assert_eq!(pool.award([0.0; 3], 7, None, &mut world).len(), 1);

        // Right group, other value (three points, which is one orb of three).
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(47, [0.0; 3], 7)]);
        let mut world = TestWorld::with_group(7);
        assert_eq!(pool.award([0.0; 3], 3, None, &mut world).len(), 1);
        assert_eq!(pool.len(), 2);

        // The query is the 1 by 1 by 1 box at the drop, so an orb 0.75 out on x
        // shares only its edge with it and does not join.
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(47, [0.75, 0.0, 0.0], 7)]);
        let mut world = TestWorld::with_group(7);
        assert_eq!(pool.award([0.0; 3], 7, None, &mut world).len(), 1);

        // At 0.7 the boxes overlap.
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(47, [0.7, 0.0, 0.0], 7)]);
        let mut world = TestWorld::with_group(7);
        assert!(pool.award([0.0; 3], 7, None, &mut world).is_empty());
        assert_eq!(pool.orbs()[0].count, 2);
    }

    #[test]
    fn merge_needs_one_value_and_one_id_group() {
        let keeper = XpOrb::new(100, [0.0; 3], 5);
        assert!(keeper.can_merge_with(&XpOrb::new(140, [0.5, 0.0, 0.0], 5)));
        assert!(!keeper.can_merge_with(&XpOrb::new(141, [0.5, 0.0, 0.0], 5)));
        assert!(!keeper.can_merge_with(&XpOrb::new(140, [0.5, 0.0, 0.0], 7)));
        assert!(!keeper.can_merge_with(&keeper));
    }

    #[test]
    fn merge_reach_is_one_block_per_axis_and_excludes_touching_hitboxes() {
        let keeper = XpOrb::new(0, [0.0; 3], 5);
        assert!(keeper.can_merge_with(&XpOrb::new(40, [0.99, 0.0, 0.0], 5)));
        assert!(keeper.can_merge_with(&XpOrb::new(40, [0.0, 0.99, 0.0], 5)));
        assert!(keeper.can_merge_with(&XpOrb::new(40, [0.0, 0.0, 0.99], 5)));
        assert!(!keeper.can_merge_with(&XpOrb::new(40, [1.0, 0.0, 0.0], 5)));
        assert!(!keeper.can_merge_with(&XpOrb::new(40, [0.0, 1.0, 0.0], 5)));
    }

    #[test]
    fn scan_merges_every_matching_neighbour_into_the_earliest_orb() {
        let mut pool = XpOrbPool::from_orbs(vec![
            XpOrb::new(0, [0.0, 0.0, 0.0], 5),
            XpOrb::new(40, [0.4, 0.0, 0.0], 5),
            XpOrb::new(80, [-0.4, 0.0, 0.0], 5),
            XpOrb::new(81, [-0.4, 0.0, 0.0], 5),
        ]);
        assert_eq!(pool.tick(&[], |_| true), vec![40, 80]);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.orbs()[0].count, 3);
        assert_eq!(pool.orbs()[0].points(), 15);
    }

    #[test]
    fn merge_sums_counts_and_keeps_the_younger_age() {
        let mut pool = XpOrbPool::from_orbs(vec![
            XpOrb::from_saved(0, [0.0; 3], 5, 1, 500, SPAWN_HEALTH),
            XpOrb::from_saved(40, [0.3, 0.0, 0.0], 5, 3, 20, SPAWN_HEALTH),
        ]);
        assert_eq!(pool.tick(&[], |_| true), vec![40]);
        assert_eq!(pool.orbs()[0].count, 4);
        // min(500, 20), then this tick's own age increment.
        assert_eq!(pool.orbs()[0].age, 21);
    }

    #[test]
    fn scan_runs_on_tick_counts_one_past_a_multiple_of_twenty() {
        let mut pool = XpOrbPool::from_orbs(vec![
            XpOrb::new(0, [0.0; 3], 5),
            XpOrb::new(40, [10.0, 0.0, 0.0], 5),
        ]);
        // Tick 1: the scan runs, but the two are ten blocks apart.
        assert!(pool.tick(&[], |_| true).is_empty());
        pool.orbs_mut()[1].x = 0.5;
        // Ticks 2..=20 do not scan.
        for tick in 2..=20 {
            assert!(
                pool.tick(&[], |_| true).is_empty(),
                "tick {tick} scanned early"
            );
        }
        // Tick 21 scans again and takes the neighbour.
        assert_eq!(pool.tick(&[], |_| true), vec![40]);
    }

    #[test]
    fn lifetime_ends_after_six_thousand_ticks() {
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 1)]);
        for _ in 1..LIFETIME {
            assert!(pool.tick(&[], |_| true).is_empty());
        }
        assert_eq!(pool.orbs()[0].age, LIFETIME - 1);
        assert_eq!(pool.tick(&[], |_| true), vec![1]);
        assert!(pool.is_empty());
    }

    #[test]
    fn unloaded_orbs_keep_their_age_and_their_clock() {
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 1)]);
        for _ in 0..10 {
            assert!(pool.tick(&[], |_| false).is_empty());
        }
        assert_eq!(pool.orbs()[0].age, 0);
        assert_eq!(pool.orbs()[0].tick_count, 0);
    }

    #[test]
    fn follow_target_is_the_nearest_visible_player_within_eight_blocks() {
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(3, [0.0; 3], 1)]);
        let near = player_byte(1, [3.0, 0.0, 0.0]);
        let far = player_byte(2, [7.0, 0.0, 0.0]);
        pool.tick(&[near, far], |_| true);
        assert_eq!(pool.orbs()[0].following, Some([1; 16]));

        // A spectator standing closer is not a target, and a pool that sees only
        // the spectator drops the follow on the next tick.
        let mut ghost = player_byte(3, [0.5, 0.0, 0.0]);
        ghost.spectator = true;
        pool.tick(&[ghost], |_| true);
        assert_eq!(pool.orbs()[0].following, None);
    }

    #[test]
    fn follow_acquisition_is_strict_at_the_radius_but_keeping_it_is_not() {
        // `getNearestPlayer` rejects `distanceToSqr == 64`, so an orb eight blocks
        // from the only player acquires nothing.
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 1)]);
        pool.tick(&[player_byte(1, [8.0, 0.0, 0.0])], |_| true);
        assert_eq!(pool.orbs()[0].following, None);

        // A target already followed is kept while `distanceToSqr <= 64`, so the
        // same player stays followed at exactly eight blocks.
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 1)]);
        let mut player = player_byte(1, [2.0, 0.0, 0.0]);
        pool.tick(&[player], |_| true);
        assert_eq!(pool.orbs()[0].following, Some([1; 16]));
        player.x = 8.0;
        for _ in 0..20 {
            pool.tick(&[player], |_| true);
        }
        assert_eq!(pool.orbs()[0].following, Some([1; 16]));
    }

    #[test]
    fn follow_is_refreshed_on_scan_ticks_when_the_target_moves_out_of_range() {
        let mut pool = XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 1)]);
        let mut player = player_byte(1, [2.0, 0.0, 0.0]);
        pool.tick(&[player], |_| true);
        player.x = 20.0;
        // No scan on ticks 2..=20, so the far target is kept.
        for _ in 0..19 {
            pool.tick(&[player], |_| true);
        }
        assert_eq!(pool.orbs()[0].following, Some([1; 16]));
        // Tick 21 scans: 20 blocks is past the refresh threshold and no player is
        // within eight, so the follow is dropped.
        pool.tick(&[player], |_| true);
        assert_eq!(pool.orbs()[0].following, None);
    }

    #[test]
    fn follow_impulse_uses_the_players_mid_height_and_stops_at_the_radius() {
        let orb = XpOrb::new(1, [0.0; 3], 1);
        let mut player = player_byte(1, [4.0, 0.0, 0.0]);
        let impulse = orb.follow_impulse(&player).expect("inside the radius");
        let dist_sq = 16.0 + (PLAYER_HEIGHT / 2.0) * (PLAYER_HEIGHT / 2.0);
        let speed = 1.0 - dist_sq.sqrt() / f64::from(MAX_FOLLOW_DIST);
        let scale = speed * speed * 0.1;
        assert!((impulse[0] - 4.0 * scale).abs() < 1e-12);
        assert!((impulse[1] - PLAYER_HEIGHT / 2.0 * scale).abs() < 1e-12);
        assert_eq!(impulse[2], 0.0);

        // The threshold is on the delta vector, so the mid-height offset counts:
        // at eight blocks on x the pull is already gone.
        player.x = 8.0;
        assert_eq!(orb.follow_impulse(&player), None);
    }

    #[test]
    fn pickup_gate_allows_one_orb_every_two_ticks() {
        let mut pool =
            XpOrbPool::from_orbs(vec![XpOrb::new(1, [0.0; 3], 7), XpOrb::new(2, [0.0; 3], 7)]);
        let mut cooldown = PickupCooldown::new();
        assert_eq!(
            pool.pick_up(1, &mut cooldown),
            Some(OrbPickup {
                orb_id: 1,
                points: 7,
                orb_gone: true,
            })
        );
        assert_eq!(cooldown.delay(), PICKUP_COOLDOWN_TICKS);
        assert!(pool.pick_up(2, &mut cooldown).is_none());
        cooldown.tick();
        assert!(pool.pick_up(2, &mut cooldown).is_none());
        cooldown.tick();
        assert_eq!(
            pool.pick_up(2, &mut cooldown).map(|pickup| pickup.points),
            Some(7)
        );
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn pickup_spends_one_unit_and_pays_the_value_each_time() {
        let mut pool =
            XpOrbPool::from_orbs(vec![XpOrb::from_saved(4, [0.0; 3], 17, 3, 0, SPAWN_HEALTH)]);
        let mut cooldown = PickupCooldown::new();
        for remaining in (0..3).rev() {
            let pickup = pool
                .pick_up(4, &mut cooldown)
                .expect("gate is open after two player ticks");
            assert_eq!(pickup.points, 17);
            assert_eq!(pickup.orb_gone, remaining == 0);
            assert_eq!(pool.len(), usize::from(remaining > 0));
            cooldown.tick();
            cooldown.tick();
        }
        assert!(pool.pick_up(4, &mut cooldown).is_none());
    }

    #[test]
    fn pick_index_is_modulo_the_list_it_is_given() {
        assert_eq!(pick_index(0, 12_345), 0);
        assert_eq!(pick_index(1, 12_345), 0);
        assert_eq!(pick_index(3, 0), 0);
        assert_eq!(pick_index(3, 1), 1);
        assert_eq!(pick_index(3, 10), 1);
        assert_eq!(pick_index(16, 10), 10);
    }

    /// Vanilla's own worked example: 5 XP on a 7-damage item repairs it fully and
    /// charges 3, leaving 2 for the player. The `(repaired + 1) / 2` round-up this
    /// replaces charged 4 and handed the player 1.
    #[test]
    fn mending_charges_the_vanilla_share_not_a_rounded_up_half() {
        let mut damage = [7];
        assert_eq!(mending_repair(5, &mut damage, |_| 0), 2);
        assert_eq!(damage, [0]);
        // 3 XP repairs 6 of the 7 points and is spent doing it.
        let mut damage = [7];
        assert_eq!(mending_repair(3, &mut damage, |_| 0), 0);
        assert_eq!(damage, [1]);
        // Nothing damaged: every point is the player's.
        let mut damage = [0];
        assert_eq!(mending_repair(9, &mut damage, |_| 0), 9);
        // An empty candidate list answers the same way.
        assert_eq!(mending_repair(9, &mut [], |_| 0), 9);
        // A take worth nothing spends nothing.
        let mut damage = [7];
        assert_eq!(mending_repair(0, &mut damage, |_| 0), 0);
        assert_eq!(damage, [7]);
    }

    /// One repair step per item, the pick re-rolled on every step: 2 XP repairs
    /// two 1-damage items — each costs nothing at this amount, by vanilla's own
    /// integer division — and still hands both points to the player.
    #[test]
    fn mending_repairs_one_random_item_per_step_and_carries_the_remainder() {
        let mut damage = [1, 1];
        let mut order: Vec<usize> = Vec::new();
        let left = mending_repair(2, &mut damage, |len| {
            order.push(len);
            len - 1
        });
        assert_eq!(damage, [0, 0], "each step repairs a different item");
        assert_eq!(order, vec![2, 1], "the second step sees only the item left");
        assert_eq!(left, 2, "1-damage repairs cost nothing at 2 XP");
    }

    /// The order a caller hands the candidates in must not decide the outcome:
    /// the same picks over a reversed list repair the same items.
    #[test]
    fn mending_choice_comes_from_the_pick_not_the_candidate_order() {
        let mut forward = [7, 7];
        let forward_left = mending_repair(5, &mut forward, |_| 0);
        let mut backward = [7, 7];
        let backward_left = mending_repair(5, &mut backward, |len| len - 1);
        assert_eq!(forward_left, backward_left);
        forward.sort_unstable();
        backward.sort_unstable();
        assert_eq!(forward, backward);
        // 5 XP repairs 11 of the 14 damage points and is spent doing it.
        assert_eq!(forward, [0, 3]);
    }

    /// The take pays one unit's `value` and spends one `count`, so a merged orb
    /// survives a pickup with its points intact rather than being emptied.
    #[test]
    fn pickup_spends_one_unit_not_the_merged_total() {
        let mut pool =
            XpOrbPool::from_orbs(vec![XpOrb::from_saved(9, [0.0; 3], 17, 3, 0, SPAWN_HEALTH)]);
        let mut cooldown = PickupCooldown::new();
        let pickup = pool.pick_up(9, &mut cooldown).expect("a fresh gate is open");
        assert_eq!(pickup.points, 17, "one unit of `value`, not `points()`");
        assert_eq!(pool.orbs()[0].points(), 34, "two units are still on the orb");
        assert_eq!(cooldown.delay(), PICKUP_COOLDOWN_TICKS);
    }

    #[test]
    fn damage_truncates_health_and_discards_at_zero() {
        let mut orb = XpOrb::new(1, [0.0; 3], 1);
        assert!(!orb.hurt(0.5));
        assert_eq!(orb.health, 4);
        assert!(orb.hurt(3.9));
        assert_eq!(orb.health, 0);
    }

    #[test]
    fn a_restored_orb_keeps_the_saved_fields_and_restarts_the_entity_clock() {
        let orb = XpOrb::from_saved(7, [1.0, 2.0, 3.0], 17, 3, 42, 4);
        assert_eq!((orb.value, orb.count, orb.age, orb.health), (17, 3, 42, 4));
        assert_eq!(orb.points(), 51);
        assert_eq!(orb.tick_count, 0);
        assert_eq!(orb.following, None);
        assert_eq!(orb.owner, None);
    }

    #[test]
    fn death_drop_orbs_carry_the_owner_without_changing_the_rules() {
        let deceased = [9u8; 16];
        let mut world = TestWorld::new();
        let mut pool = XpOrbPool::new();
        pool.award([0.0; 3], 3, Some(deceased), &mut world);
        assert_eq!(pool.orbs()[0].owner, Some(deceased));
        assert_eq!(pool.orbs()[0].following, None);

        // The first tick scans, so a killer standing on the drop is followed at
        // once, and the owner gate does not stop that player taking the orb:
        // vanilla has no ownership rule.
        let killer = player_byte(1, [0.5, 0.0, 0.0]);
        pool.tick(&[killer], |_| true);
        assert_eq!(pool.orbs()[0].following, Some(killer.id));
        let mut cooldown = PickupCooldown::new();
        assert_eq!(
            pool.pick_up(pool.orbs()[0].id, &mut cooldown)
                .map(|pickup| pickup.points),
            Some(3)
        );
        assert!(pool.is_empty());
    }

    #[test]
    fn orbs_from_different_deaths_merge_on_the_value_and_group_rules() {
        let mut pool = XpOrbPool::from_orbs(vec![
            XpOrb {
                owner: Some([1; 16]),
                ..XpOrb::new(0, [0.0; 3], 7)
            },
            XpOrb {
                owner: Some([2; 16]),
                ..XpOrb::new(40, [0.4, 0.0, 0.0], 7)
            },
        ]);
        assert_eq!(pool.tick(&[], |_| true), vec![40]);
        assert_eq!(pool.orbs()[0].count, 2);
        assert_eq!(pool.orbs()[0].owner, Some([1; 16]));
    }
}
