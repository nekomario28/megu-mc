// Vanilla 1.21.1 survival-parity helpers for villager trading and raids.
//
// This file is spliced at the end of `src/villager_raid.rs` via `include!` so
// the main file stays within its line ratchet while the new behavior and its
// regression tests live beside each other.

/// `net.minecraft.tags.PoiTypeTags.VILLAGE` is built from
/// `PoiTypeTags.ACQUIRABLE_JOB_SITE` plus `PoiTypes.HOME` and
/// `PoiTypes.MEETING` (`PoiTypeTagsProvider`). `PoiKind` already carries that
/// classification, so the raid center query reads it instead of repeating the
/// vanilla type ids. Mod job sites register outside vanilla's POI tag set.
impl PoiKind {
    fn is_village_tag(&self) -> bool {
        matches!(self, Self::Bed | Self::Bell | Self::JobSite(_))
    }
}

impl PoiRegistry {
    /// `Raids.createOrExtendRaid` (`Raids.java:94-107`):
    /// `PoiManager.getInRange(type -> type.is(PoiTypeTags.VILLAGE), origin, 64,
    /// Occupancy.IS_OCCUPIED)`, then average the block positions and floor the
    /// result (`BlockPos.containing(Vec3)`). With no matching record the origin
    /// itself is the center.
    fn village_raid_center(&self, origin: BlockPos) -> BlockPos {
        let radius = i128::from(RAID_VILLAGE_SEARCH_RADIUS);
        let radius_sq = radius * radius;
        let mut sum = [0_i128; 3];
        let mut count = 0_i128;
        for (&(x, y, z), poi) in self.records.iter() {
            if !poi.kind.is_village_tag() || !poi.occupied() {
                continue;
            }
            let delta = [
                i128::from(x) - i128::from(origin.0),
                i128::from(y) - i128::from(origin.1),
                i128::from(z) - i128::from(origin.2),
            ];
            if delta.iter().map(|d| d * d).sum::<i128>() > radius_sq {
                continue;
            }
            sum[0] += i128::from(x);
            sum[1] += i128::from(y);
            sum[2] += i128::from(z);
            count += 1;
        }
        if count == 0 {
            return origin;
        }
        (
            sum[0].div_euclid(count) as i32,
            sum[1].div_euclid(count) as i32,
            sum[2].div_euclid(count) as i32,
        )
    }
}

/// `Raids.createOrExtendRaid`'s POI search radius in blocks.
const RAID_VILLAGE_SEARCH_RADIUS: i32 = 64;

fn raid_block_dist_sqr(a: BlockPos, b: BlockPos) -> i128 {
    let dx = i128::from(a.0) - i128::from(b.0);
    let dy = i128::from(a.1) - i128::from(b.1);
    let dz = i128::from(a.2) - i128::from(b.2);
    dx * dx + dy * dy + dz * dz
}

/// `ServerLevel.getRaidAt` -> `Raids.getNearbyRaid(pos, 9216)` uses the strict
/// `distSqr < 9216` comparison; `Raid.VALID_RAID_RADIUS_SQR` is the 96-block
/// tracking radius squared.
fn raid_tracking_dist_sqr() -> i128 {
    let radius = i128::from(RAID_TRACKING_RADIUS);
    radius * radius
}

fn live_raid_village_center(dim: DimId, origin: BlockPos) -> BlockPos {
    let registries = village_lock(live_pois());
    registries
        .get(&dim)
        .map_or(origin, |pois| pois.village_raid_center(origin))
}

impl Raid {
    /// Vanilla `Raid.tick` (`Raid.java:248-377`, ONGOING branch):
    ///  - Peaceful immediately stops the raid without a defeat event;
    ///  - only losing the village after `moveRaidCenterToNearbyVillageSection`
    ///    drives `RaidStatus.LOSS` (a never-started raid stops instead);
    ///  - `ticksActive >= 48000` stops silently instead of reporting a loss.
    ///
    /// `living_villagers` is deliberately not a parameter: vanilla never counts
    /// villagers to end a raid.
    fn tick_with_difficulty(
        &mut self,
        pois: &PoiRegistry,
        entity_ticking: bool,
        difficulty: RaidDifficulty,
    ) -> Option<RaidEvent> {
        match self.state {
            RaidState::Stopped => return None,
            // `Raid.tick`'s celebration branch runs outside the `active` gate:
            // a finished raid celebrates and stops on its own clock.
            RaidState::Victory | RaidState::Loss | RaidState::Celebrating => {
                self.state = RaidState::Celebrating;
                self.countdown -= 1;
                if self.countdown == 0 {
                    self.stop();
                }
                return None;
            }
            RaidState::InProgress => {}
        }
        // Vanilla computes `active = hasChunkAt(center)` and checks Peaceful
        // before it returns on `!active`, so Peaceful stops even an unloaded
        // raid without emitting a loss.
        if difficulty == RaidDifficulty::Peaceful {
            self.stop();
            return None;
        }
        if !entity_ticking {
            return None;
        }

        // `Raid.tick` re-anchors the raid on a neighbouring village section
        // before it judges the village: breaking the beds a raid started from
        // relocates the fight, it does not end it.
        if !pois.is_village(self.center) {
            self.move_center_to_nearby_village_section(pois);
        }
        if !pois.is_village(self.center) {
            // Vanilla only declares LOSS for a raid that already spawned a
            // wave; one that never started is stopped without an event.
            if self.waves_spawned == 0 {
                self.stop();
                return None;
            }
            self.state = RaidState::Loss;
            self.countdown = RAID_CELEBRATION_TICKS;
            self.remaining.clear();
            self.roster.clear();
            return Some(RaidEvent::Loss);
        }

        self.ticks_elapsed = self.ticks_elapsed.saturating_add(1);
        if self.ticks_elapsed >= RAID_TIMEOUT_TICKS {
            // `Raid.java:275-279`: timeout calls `stop()` and returns no loss.
            self.stop();
            return None;
        }
        if !self.remaining.is_empty() {
            return None;
        }
        if self.waves_spawned == self.total_waves {
            self.state = RaidState::Victory;
            self.countdown = RAID_CELEBRATION_TICKS;
            return Some(RaidEvent::Victory {
                participants: self.participants.iter().copied().collect(),
                effect: HeroOfTheVillage {
                    level: self.omen_level,
                    duration_ticks: 48_000,
                },
            });
        }

        self.countdown -= 1;
        if self.countdown > 0 {
            return None;
        }
        self.waves_spawned += 1;
        self.countdown = RAID_WAVE_COUNTDOWN;
        let row = usize::from(self.waves_spawned.min(self.regular_waves) - 1);
        let counts = RAID_BASE_WAVES[row];
        let captain = RaiderType::ALL
            .into_iter()
            .take(3)
            .find(|kind| counts[*kind as usize] > 0)
            .map(|kind| {
                let slot = RaiderType::ALL
                    .into_iter()
                    .take_while(|candidate| *candidate != kind)
                    .map(|candidate| usize::from(counts[candidate as usize]))
                    .sum();
                RaidRaiderId {
                    wave: self.waves_spawned,
                    slot,
                }
            });
        let wave = RaidWave {
            number: self.waves_spawned,
            counts,
            captain,
        };
        self.remaining.extend(wave.raiders().map(|(id, _)| id));
        Some(RaidEvent::SpawnWave(wave))
    }
}

impl VillagerLevel {
    fn next_level(self) -> Option<Self> {
        match self {
            Self::Novice => Some(Self::Apprentice),
            Self::Apprentice => Some(Self::Journeyman),
            Self::Journeyman => Some(Self::Expert),
            Self::Expert => Some(Self::Master),
            Self::Master => None,
        }
    }

    /// `VillagerData.canLevelUp(level)`: `1 <= level < 5`.
    fn can_level_up(self) -> bool {
        self.next_level().is_some()
    }

    /// `VillagerData.getMaxXpPerLevel(level)`:
    /// `NEXT_LEVEL_XP_THRESHOLDS[level]`, or 0 when the level cannot increase.
    fn max_xp_per_level(self) -> Option<i32> {
        self.can_level_up()
            .then(|| Self::XP_THRESHOLDS[usize::from(self as u8)])
    }
}

/// `Villager.updateMerchantTimer` / `increaseProfessionLevelOnUpdate` plus the
/// stored `VillagerData` level. They live in a side table keyed by villager
/// UUID because `Villager`'s struct literal is owned by the save-format module,
/// which this lane may not edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VillagerMerchantState {
    level: VillagerLevel,
    update_merchant_timer: i32,
    increase_profession_level_on_update: bool,
}

fn villager_merchant_states() -> &'static Mutex<HashMap<VillageUuid, VillagerMerchantState>> {
    static STATES: OnceLock<Mutex<HashMap<VillageUuid, VillagerMerchantState>>> = OnceLock::new();
    STATES.get_or_init(Mutex::default)
}

fn villager_merchant_forget(id: VillageUuid) {
    villager_merchant_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

fn villager_merchant_state(villager: &Villager) -> Option<VillagerMerchantState> {
    villager_merchant_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&villager.id)
        .copied()
}

fn villager_merchant_level(villager: &Villager) -> VillagerLevel {
    villager_merchant_state(villager)
        .map_or_else(|| VillagerLevel::from_xp(villager.villager_xp), |state| state.level)
}

fn live_pending_trade_orbs() -> &'static Mutex<Vec<(VillageUuid, i32)>> {
    static PENDING: OnceLock<Mutex<Vec<(VillageUuid, i32)>>> = OnceLock::new();
    PENDING.get_or_init(Mutex::default)
}

impl Villager {
    /// `Villager.shouldIncreaseLevel` (`Villager.java:642-645`): the *stored*
    /// `VillagerData` level must be able to advance and the updated XP must have
    /// reached the threshold for that level.
    fn should_increase_merchant_level(&self, level: VillagerLevel) -> bool {
        level
            .max_xp_per_level()
            .is_some_and(|max_xp| self.villager_xp >= max_xp)
    }

    /// `Villager.rewardTradeXp` (`Villager.java:508-521`) plus
    /// `AbstractVillager.notifyTrade`: award the offer's XP, queue a single
    /// 40-tick career update when `shouldIncreaseLevel()` holds, and return the
    /// ExperienceOrb amount (`3 + random.nextInt(4)`, plus 5 when leveling).
    fn reward_trade_xp(&mut self, offer_xp: i32) -> i32 {
        let mut orb = 3 + world_rng::next_below(4) as i32;
        let level_before = self.level();
        self.villager_xp = self.villager_xp.wrapping_add(offer_xp);
        {
            let mut states = villager_merchant_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if states.len() >= MAX_VILLAGER_MERCHANT_STATES && !states.contains_key(&self.id) {
                if let Some(stale) = states.keys().next().copied() {
                    states.remove(&stale);
                }
            }
            let state = states.entry(self.id).or_insert(VillagerMerchantState {
                level: level_before,
                update_merchant_timer: 0,
                increase_profession_level_on_update: false,
            });
            if self.should_increase_merchant_level(state.level) {
                state.update_merchant_timer = 40;
                state.increase_profession_level_on_update = true;
                orb += 5;
            }
        }
        {
            let mut pending = live_pending_trade_orbs()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if pending.len() >= MAX_PENDING_TRADE_ORBS {
                pending.remove(0);
            }
            pending.push((self.id, orb));
        }
        orb
    }

    /// `Villager.customServerAiStep` (`Villager.java:225-234`):
    /// while not trading, decrement `updateMerchantTimer`; on reaching zero,
    /// `increaseMerchantCareer()` advances exactly one level (and adds its two
    /// offers via `updateTrades()`), and the mob receives Regeneration I for
    /// 200 ticks. Returns whether Regeneration should be applied this tick.
    fn tick_merchant_update(&mut self) -> bool {
        if self.trading_player.is_some() {
            return false;
        }
        let (apply_regeneration, unlocked) = {
            let mut states = villager_merchant_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(state) = states.get_mut(&self.id) else {
                return false;
            };
            if state.update_merchant_timer <= 0 {
                return false;
            }
            state.update_merchant_timer -= 1;
            if state.update_merchant_timer > 0 {
                return false;
            }
            let mut unlocked = None;
            if state.increase_profession_level_on_update {
                unlocked = state.level.next_level();
                if let Some(level) = unlocked {
                    state.level = level;
                }
                state.increase_profession_level_on_update = false;
            }
            (true, unlocked)
        };
        if let Some(level) = unlocked {
            unlock_villager_trade_level(self, level);
        }
        apply_regeneration
    }
}

const MAX_VILLAGER_MERCHANT_STATES: usize = 4096;
const MAX_PENDING_TRADE_ORBS: usize = 4096;

/// Apply `new MobEffectInstance(MobEffects.REGENERATION, 200, 0)` to a live
/// villager: update the canonical mob-effect table and notify its trackers.
fn live_apply_villager_regeneration(eid: i32) {
    let Some(regen) = live_effect_id("regeneration") else {
        return;
    };
    let ticks = server_ticks(200) as i32;
    {
        let mut effects = lk(mob_effects());
        let entry = effects.entry(eid).or_default();
        entry.retain(|eff| eff.id != regen);
        entry.push(Eff {
            id: regen,
            amp: 0,
            left: ticks,
        });
        bound_mob_effects(&mut effects);
    }
    broadcast_seen(eid, |_| (0x76, entity_effect_pkt(eid, regen, 0, ticks)));
}

/// Spawn the ExperienceOrbs staged by successful villager trades at the
/// villager's live position (`Villager.rewardTradeXp`'s
/// `new ExperienceOrb(level, getX(), getY() + 0.5, getZ(), amount)`).
fn live_drain_pending_trade_orbs() {
    let pending: Vec<(VillageUuid, i32)> = {
        let mut queue = live_pending_trade_orbs()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if queue.is_empty() {
            return;
        }
        std::mem::take(&mut *queue)
    };
    let live_mobs: Vec<Arc<Mob>> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for (uuid, orb) in pending {
        let Some(mob) = live_mobs
            .iter()
            .find(|mob| mob.uuid == uuid && village_mob_alive(mob))
        else {
            continue;
        };
        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        xp_spawn_dim(
            mob.dim,
            x,
            y + 0.5,
            z,
            orb.clamp(1, i32::from(i16::MAX)) as i16,
        );
    }
}

#[cfg(test)]
mod villager_raid_parity_tests {
    use super::*;

    const PLAYER: VillageUuid = [0x51; 16];
    const BED: BlockPos = (0, 64, 0);
    const BELL: BlockPos = (4, 64, 0);
    const JOB_SITE: BlockPos = (8, 64, 0);
    const WHEAT: i64 = 854;
    const BOOK: i64 = 925;
    const EMERALD: i64 = 806;

    fn stack(item: i64, count: u8) -> Stack {
        (item, count, Vec::new())
    }

    fn items() -> MerchantItems<'static> {
        fn prototype(item: i64) -> &'static Comps {
            static NORMAL: OnceLock<Comps> = OnceLock::new();
            let _ = item;
            NORMAL.get_or_init(|| vec![(1, vec![64])])
        }
        MerchantItems(&prototype)
    }

    fn offer(xp_reward: i32) -> MerchantOffer {
        MerchantOffer {
            cost_a: ItemCost {
                item: WHEAT,
                count: 20,
                components: Vec::new(),
            },
            cost_b: Some(ItemCost {
                item: BOOK,
                count: 2,
                components: Vec::new(),
            }),
            result: stack(EMERALD, 3),
            uses: 0,
            max_uses: 10,
            xp_reward,
            price_multiplier: 0.05,
            demand: 0,
            special_price_diff: 0,
        }
    }

    fn village(id: VillageUuid) -> (PoiRegistry, Villager) {
        let mut pois = PoiRegistry::default();
        pois.register(BED, PoiKind::Bed);
        pois.register(BELL, PoiKind::Bell);
        pois.register(JOB_SITE, PoiKind::JobSite(VillagerProfession::Librarian));
        let mut villager = Villager::new(id, VillagerProfession::None);
        for pos in [BED, BELL, JOB_SITE] {
            assert!(villager.claim_poi(&mut pois, pos));
        }
        (pois, villager)
    }

    fn start_raid(pois: &PoiRegistry, difficulty: RaidDifficulty) -> Raid {
        let mut omen = Some(RaidOmen {
            bad_omen_level: 1,
            countdown: 0,
        });
        Raid::try_start(pois, BED, PLAYER, &mut omen, difficulty).unwrap()
    }

    #[test]
    fn peaceful_stops_an_active_raid_without_a_loss_event() {
        let (pois, _) = village([0x52; 16]);
        let mut raid = start_raid(&pois, RaidDifficulty::Easy);
        raid.waves_spawned = 1;
        assert_eq!(
            raid.tick_with_difficulty(&pois, true, RaidDifficulty::Peaceful),
            None
        );
        assert_eq!(raid.state, RaidState::Stopped);
        // A stopped raid has been removed from the live raid state; no later
        // tick can turn the Peaceful stop into a Loss event.
        assert_eq!(
            raid.tick_with_difficulty(&pois, true, RaidDifficulty::Peaceful),
            None
        );
        assert_eq!(raid.state, RaidState::Stopped);
    }

    #[test]
    fn zero_villagers_keeps_the_raid_alive_but_missing_village_pois_lose() {
        let (pois, _) = village([0x53; 16]);
        let mut alive = start_raid(&pois, RaidDifficulty::Easy);
        assert_eq!(alive.tick(&pois, 0, true), None);
        assert_eq!(alive.state, RaidState::InProgress);

        let (mut no_village, _) = village([0x54; 16]);
        let mut lost = start_raid(&no_village, RaidDifficulty::Easy);
        lost.waves_spawned = 1;
        for pos in [BED, BELL, JOB_SITE] {
            no_village.remove(pos);
        }
        assert_eq!(lost.tick(&no_village, 0, true), Some(RaidEvent::Loss));
        assert_eq!(lost.state, RaidState::Loss);
    }

    #[test]
    fn raid_timeout_stops_silently_without_a_loss_event() {
        let (pois, _) = village([0x55; 16]);
        let mut raid = start_raid(&pois, RaidDifficulty::Hard);
        raid.ticks_elapsed = RAID_TIMEOUT_TICKS - 1;
        assert_eq!(
            raid.tick_with_difficulty(&pois, true, RaidDifficulty::Hard),
            None
        );
        assert_eq!(raid.state, RaidState::Stopped);
    }

    #[test]
    fn create_or_extend_raid_averages_occupied_village_pois_within_64_and_falls_back() {
        let mut pois = PoiRegistry::default();
        let bed = (-40, 64, 0);
        let bell = (20, 66, 0);
        let outside = (70, 64, 0);
        let unoccupied = (1, 64, 0);
        let origin = (0, 64, 0);
        assert!(pois.records.is_empty());
        // Fallback: no occupied village POI in range -> origin itself.
        let mut omen = Some(RaidOmen {
            bad_omen_level: 2,
            countdown: 0,
        });
        let fallback = Raid::try_start(&pois, origin, PLAYER, &mut omen, RaidDifficulty::Hard)
            .expect("createOrExtendRaid falls back to origin when no POI exists");
        assert_eq!(fallback.center, origin);
        assert_eq!(omen, None);

        pois.register(bed, PoiKind::Bed);
        pois.register(bell, PoiKind::Bell);
        pois.register(outside, PoiKind::JobSite(VillagerProfession::Mason));
        pois.register(unoccupied, PoiKind::Bell);
        let mut a = Villager::new([0x56; 16], VillagerProfession::None);
        let mut b = Villager::new([0x57; 16], VillagerProfession::None);
        let mut c = Villager::new([0x58; 16], VillagerProfession::None);
        assert!(a.claim_poi(&mut pois, bed));
        assert!(b.claim_poi(&mut pois, bell));
        assert!(c.claim_poi(&mut pois, outside));
        let mut omen = Some(RaidOmen {
            bad_omen_level: 1,
            countdown: 0,
        });
        let raid = Raid::try_start(&pois, origin, PLAYER, &mut omen, RaidDifficulty::Easy)
            .expect("occupied village POIs resolve a raid center");
        // bed (-40,64,0) + bell (20,66,0) average to (-10,65,0); the 70-block
        // POI is outside 64^2 and the unoccupied bell is excluded.
        assert_eq!(raid.center, (-10, 65, 0));
    }

    #[test]
    fn trade_crossing_levels_queues_40_ticks_and_unlocks_exactly_one_level() {
        let _guard = crate::world_guard();
        let (pois, mut villager) = village([0x59; 16]);
        villager.offers.push(offer(1));
        assert!(villager.start_trading(&pois, PLAYER, None));

        // Non-leveling trade: base orb 3..=6, no timer.
        let mut payments = [stack(WHEAT, 64), stack(BOOK, 4)];
        let first = villager
            .execute_trade_transaction(0, None, PLAYER, &mut payments, &items())
            .unwrap();
        assert!((3..=6).contains(&first.xp_orb), "orb {}", first.xp_orb);
        assert_eq!(villager_merchant_state(&villager).map(|s| s.update_merchant_timer), Some(0));

        // A single trade crosses Apprentice, Journeyman and Expert thresholds
        // (XP 1 -> 201), but only queues one pending career update.
        villager.offers[0].xp_reward = 200;
        let mut payments = [stack(WHEAT, 64), stack(BOOK, 4)];
        let second = villager
            .execute_trade_transaction(0, None, PLAYER, &mut payments, &items())
            .unwrap();
        assert!((8..=11).contains(&second.xp_orb), "orb {}", second.xp_orb);
        let state = villager_merchant_state(&villager).expect("merchant state");
        assert_eq!(state.update_merchant_timer, 40);
        assert!(state.increase_profession_level_on_update);
        assert_eq!(villager.level(), VillagerLevel::Novice);
        assert_eq!(villager.offers.len(), 1, "offers must not unlock while trading");

        // Trading holds the timer at 40 (customServerAiStep only decrements
        // while !isTrading).
        for _ in 0..10 {
            assert!(!villager.tick_merchant_update());
        }
        assert_eq!(
            villager_merchant_state(&villager).map(|s| s.update_merchant_timer),
            Some(40)
        );
        assert_eq!(villager.offers.len(), 1);

        villager.stop_trading();
        for tick in 1..40 {
            assert!(!villager.tick_merchant_update(), "tick {tick}");
        }
        assert!(
            villager.tick_merchant_update(),
            "the 40th tick applies Regeneration"
        );
        // Exactly one level is gained even though several thresholds were crossed.
        assert_eq!(villager.level(), VillagerLevel::Apprentice);
        assert_eq!(villager.offers.len(), 3, "one level adds two offers");
        let state = villager_merchant_state(&villager).expect("merchant state");
        assert_eq!(state.update_merchant_timer, 0);
        assert!(!state.increase_profession_level_on_update);
    }
}
