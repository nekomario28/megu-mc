// SPDX-License-Identifier: LGPL-3.0-or-later
// Unified per-player session side-table store (`PlayerSessionStore`).
//
// Replaces 37 scattered per-player `OnceLock<Mutex<HashMap<i32, ...>>>` /
// `HashSet<i32>` globals with one authoritative store behind a single lock.
// `disconnect(eid)` uses exhaustive struct destructuring (`let Self { .. } = self;`)
// and runs automatically from `ClientInformationLease`'s `Drop`, making it a
// compile error to add a per-player session table without cleaning it on
// disconnect, panic unwind, or world reload.
use super::*;
/// Authoritative per-player inventory and carried cursor stack behind one lock.
/// Eliminates `inv <-> cursor` AB-BA deadlocks and half-moved item duplication.
#[derive(Default)]
pub(crate) struct ClientInventory {
    pub(crate) inv: SlotMap,
    pub(crate) cursor: Stack,
}

/// Cohesive player vital statistics (`hp`, `absorb`, `xp`, `hurt`, `hunger`)
/// behind one lock. Collapses 5 mutexes into 1 and makes damage, absorption,
/// invulnerability, and food/starvation updates atomic.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClientVitals {
    pub(crate) hp: f32,
    pub(crate) absorb: f32,
    pub(crate) xp: i64,
    pub(crate) hurt: ClientHurt,
    pub(crate) hunger: ClientHunger,
}

impl ClientVitals {
    #[inline]
    pub(crate) fn health_pkt(&self) -> Vec<u8> {
        health_pkt(self.hp, self.hunger.food, self.hunger.sat)
    }
}

/// Cohesive hunger state (`FoodData` fields) protected by one lock so
/// `food`, `sat` (`<= food`), and `walk_acc` can never tear across threads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClientHunger {
    pub(crate) food: i32,
    pub(crate) sat: f32,
    pub(crate) walk_acc: f64,
}

/// Vanilla 10-tick damage-override window (`invulnerableTime` + `lastHurt`)
/// under one lock, eliminating AB-BA lock ordering between the two fields.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClientHurt {
    pub(crate) invulnerable: i32,
    pub(crate) last_hurt: f32,
}

/// Player respawn anchor (`dim` + optional bed/anchor point) under one lock so
/// cross-dimension respawn updates are atomic.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClientRespawn {
    pub(crate) dim: DimId,
    pub(crate) pt: Option<(f64, f64, f64, f32)>,
}

/// Low-contention per-player interaction timers and in-flight action states
/// collapsed from 8 separate mutexes into one coherent sub-struct.
pub(crate) struct ClientActions {
    pub(crate) bow_draw: Option<Instant>,
    pub(crate) dig: Option<PendingDig>,
    pub(crate) eat_start: Option<Instant>,
    pub(crate) last_melee: Instant,
    pub(crate) shield_cd: Instant,
    pub(crate) pearl_cd: Instant,
    pub(crate) portal_at: Option<Instant>,
    pub(crate) sleeping: Option<Sleeping>,
}

/// Authoritative per-player spatial transform (`dim`, `pos`, `fall_from`, `lastp`)
/// behind one lock (locked after `seen -> chunk_ack`, before `chunks_state`).
/// Eliminates cross-dimension coordinate tearing and `dim <-> pos` lock-order inversions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClientTransform {
    pub(crate) dim: DimId,
    pub(crate) pos: (f64, f64, f64, f32, f32, bool),
    pub(crate) fall_from: f64,
    pub(crate) lastp: (f64, f64, f64),
}

/// Per-player chunk residency, generated light-emitter tracking, and warm-pass
/// tickets behind one lock (locked after `seen -> chunk_ack -> dim`).
#[derive(Default)]
pub(crate) struct ClientChunks {
    pub(crate) chunks: HashSet<(i32, i32)>,
    pub(crate) gen_sources: GenSources,
    pub(crate) chunk_warm: HashMap<(i32, i32), ChunkWarmEntry>,
}

impl ClientChunks {
    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
        self.gen_sources.clear();
        self.chunk_warm.clear();
    }
}

/// Per-player open container/menu, crafting grid, drag-paint, and use-on resend
/// state collapsed from 7 separate mutexes into one coherent sub-struct.
#[derive(Default)]
pub(crate) struct ClientMenus {
    pub(crate) drag: (i32, Vec<i16>),
    pub(crate) open_chest: Option<(ContainerKey, Option<ContainerKey>)>,
    pub(crate) chest_sync: Option<ChestSyncState>,
    pub(crate) open_furnace: Option<DimBlockPos>,
    pub(crate) craft: SlotMap,
    pub(crate) craft9: SlotMap,
    pub(crate) use_on_resend: Option<(DimId, i32, i32, i32, i64)>,
}

impl Client {
    #[inline]
    pub(crate) fn inv_guard(&self) -> StoreGuard<'_, ClientInventory, SlotMap> {
        StoreGuard::new(self.inventory.lock_unpoison(), |s| &s.inv, |s| &mut s.inv)
    }
    #[inline]
    pub(crate) fn cursor_guard(&self) -> StoreGuard<'_, ClientInventory, Stack> {
        StoreGuard::new(self.inventory.lock_unpoison(), |s| &s.cursor, |s| &mut s.cursor)
    }
    #[inline]
    pub(crate) fn hp_guard(&self) -> StoreGuard<'_, ClientVitals, f32> {
        StoreGuard::new(self.vitals.lock_unpoison(), |s| &s.hp, |s| &mut s.hp)
    }
    #[inline]
    pub(crate) fn absorb_guard(&self) -> StoreGuard<'_, ClientVitals, f32> {
        StoreGuard::new(self.vitals.lock_unpoison(), |s| &s.absorb, |s| &mut s.absorb)
    }
    #[inline]
    pub(crate) fn xp_guard(&self) -> StoreGuard<'_, ClientVitals, i64> {
        StoreGuard::new(self.vitals.lock_unpoison(), |s| &s.xp, |s| &mut s.xp)
    }
    #[inline]
    pub(crate) fn hurt_guard(&self) -> StoreGuard<'_, ClientVitals, ClientHurt> {
        StoreGuard::new(self.vitals.lock_unpoison(), |s| &s.hurt, |s| &mut s.hurt)
    }
    #[inline]
    pub(crate) fn hunger_guard(&self) -> StoreGuard<'_, ClientVitals, ClientHunger> {
        StoreGuard::new(self.vitals.lock_unpoison(), |s| &s.hunger, |s| &mut s.hunger)
    }
    #[inline]
    pub(crate) fn health_pkt(&self) -> Vec<u8> {
        self.vitals.lock_unpoison().health_pkt()
    }
    #[inline]
    pub(crate) fn dim_guard(&self) -> StoreGuard<'_, ClientTransform, DimId> {
        StoreGuard::new(self.transform.lock_unpoison(), |s| &s.dim, |s| &mut s.dim)
    }
    #[inline]
    pub(crate) fn pos_guard(
        &self,
    ) -> StoreGuard<'_, ClientTransform, (f64, f64, f64, f32, f32, bool)> {
        StoreGuard::new(self.transform.lock_unpoison(), |s| &s.pos, |s| &mut s.pos)
    }
    #[inline]
    pub(crate) fn fall_from_guard(&self) -> StoreGuard<'_, ClientTransform, f64> {
        StoreGuard::new(
            self.transform.lock_unpoison(),
            |s| &s.fall_from,
            |s| &mut s.fall_from,
        )
    }
    #[inline]
    pub(crate) fn lastp_guard(&self) -> StoreGuard<'_, ClientTransform, (f64, f64, f64)> {
        StoreGuard::new(self.transform.lock_unpoison(), |s| &s.lastp, |s| &mut s.lastp)
    }
    #[inline]
    pub(crate) fn chunks_guard(&self) -> StoreGuard<'_, ClientChunks, HashSet<(i32, i32)>> {
        StoreGuard::new(self.chunks_state.lock_unpoison(), |s| &s.chunks, |s| &mut s.chunks)
    }
    #[inline]
    pub(crate) fn gen_sources_guard(&self) -> StoreGuard<'_, ClientChunks, GenSources> {
        StoreGuard::new(
            self.chunks_state.lock_unpoison(),
            |s| &s.gen_sources,
            |s| &mut s.gen_sources,
        )
    }
    #[inline]
    pub(crate) fn open_chest_guard(
        &self,
    ) -> StoreGuard<'_, ClientMenus, Option<(ContainerKey, Option<ContainerKey>)>> {
        StoreGuard::new(self.menus.lock_unpoison(), |s| &s.open_chest, |s| &mut s.open_chest)
    }
    #[inline]
    pub(crate) fn chest_sync_guard(&self) -> StoreGuard<'_, ClientMenus, Option<ChestSyncState>> {
        StoreGuard::new(self.menus.lock_unpoison(), |s| &s.chest_sync, |s| &mut s.chest_sync)
    }
    #[inline]
    pub(crate) fn craft_guard(&self) -> StoreGuard<'_, ClientMenus, SlotMap> {
        StoreGuard::new(self.menus.lock_unpoison(), |s| &s.craft, |s| &mut s.craft)
    }
    #[inline]
    pub(crate) fn craft9_guard(&self) -> StoreGuard<'_, ClientMenus, SlotMap> {
        StoreGuard::new(self.menus.lock_unpoison(), |s| &s.craft9, |s| &mut s.craft9)
    }
    #[inline]
    pub(crate) fn drag_guard(&self) -> StoreGuard<'_, ClientMenus, (i32, Vec<i16>)> {
        StoreGuard::new(self.menus.lock_unpoison(), |s| &s.drag, |s| &mut s.drag)
    }
}

#[cfg(test)]
mod client_chunks_test_ext {
    use super::*;

    impl Client {
        #[inline]
        pub(crate) fn chunk_warm_guard(
            &self,
        ) -> StoreGuard<'_, ClientChunks, HashMap<(i32, i32), ChunkWarmEntry>> {
            StoreGuard::new(
                self.chunks_state.lock_unpoison(),
                |s| &s.chunk_warm,
                |s| &mut s.chunk_warm,
            )
        }
    }
}

/// Single authoritative store for all 37 per-player session side tables.
#[derive(Default)]
pub(crate) struct PlayerSessionStore {
    pub(crate) ac_players: HashMap<i32, PlayerAc>,
    pub(crate) ac_rtts: HashMap<i32, u32>,
    pub(crate) ac_rewinds: HashMap<i32, megu_core::anticheat_v2::HitboxRewindBuffer<128>>,
    pub(crate) attack_tickers: HashMap<i32, AttackTicker>,
    pub(crate) authenticated_players: HashSet<i32>,
    pub(crate) beacon_menu_anchors: HashMap<i32, DimBlockPos>,
    pub(crate) chat_ack_offsets: HashMap<i32, i64>,
    pub(crate) chorus_cd: HashMap<i32, Instant>,
    pub(crate) client_abilities_flying: HashMap<i32, bool>,
    pub(crate) client_information: HashMap<i32, ClientInformation>,
    pub(crate) combat_sessions: EntityIntMap<(Instant, Instant)>,
    pub(crate) death_drop_marks: HashSet<i32>,
    pub(crate) debug_sample_subscribers: HashMap<i32, i64>,
    pub(crate) elytra_firework_boosts: HashMap<i32, ElytraFireworkBoost>,
    pub(crate) elytra_glide_ticks: EntityIntMap<u32>,
    pub(crate) elytra_motion_samples: HashMap<i32, ElytraMotionSample>,
    pub(crate) fall_start_y: HashMap<i32, f64>,
    pub(crate) fishing_luck: HashMap<i32, FishingLootWeights>,
    pub(crate) fishing_lure_applied: HashSet<i32>,
    pub(crate) floating_ticks: EntityIntMap<(u32, f64)>,
    pub(crate) gateway_warps: HashMap<i32, u64>,
    pub(crate) item_use_start_ticks: HashMap<i32, u64>,
    pub(crate) last_client_pongs: HashMap<i32, i32>,
    pub(crate) mace_smashes: HashMap<i32, MaceSmash>,
    pub(crate) mining_states: HashMap<i32, MiningProgressState>,
    pub(crate) pending_cookie_requests: HashMap<i32, HashSet<String>>,
    pub(crate) player_bubble_vy: EntityIntMap<f64>,
    pub(crate) player_fire_ticks: EntityIntMap<i32>,
    pub(crate) player_last_xp_levels: HashMap<i32, i32>,
    pub(crate) player_mechanism_sessions: HashMap<i32, PlayerMechanismSession>,
    pub(crate) portal_proximity: HashMap<i32, PortalProximitySession>,
    pub(crate) reconfigure_acked: HashSet<i32>,
    pub(crate) reconfigure_pending: HashSet<i32>,
    pub(crate) riptide_spin: HashMap<i32, u64>,
    pub(crate) spectator_cameras: HashMap<i32, i32>,
    pub(crate) take_xp_delays: HashMap<i32, xp_orbs::PickupCooldown>,
    pub(crate) use_item_hand_store: HashMap<i32, i64>,
}

static PLAYER_SESSIONS: OnceLock<Mutex<PlayerSessionStore>> = OnceLock::new();

#[inline]
pub(crate) fn player_sessions() -> std::sync::MutexGuard<'static, PlayerSessionStore> {
    PLAYER_SESSIONS
        .get_or_init(Mutex::default)
        .lock_unpoison()
}

impl PlayerSessionStore {
    /// Reset every player session side table on world reload.
    pub(crate) fn clear_all(&mut self) {
        *self = Self::default();
    }

    /// Retire every session-scoped entry owned by player `eid` in one lock
    /// acquisition. Exhaustive struct destructuring makes omitting a newly
    /// added session table from disconnect cleanup a compile error.
    pub(crate) fn disconnect(&mut self, eid: i32) {
        let Self {
            ac_players,
            ac_rtts,
            ac_rewinds,
            attack_tickers,
            authenticated_players,
            beacon_menu_anchors,
            chat_ack_offsets,
            chorus_cd,
            client_abilities_flying,
            client_information,
            combat_sessions,
            death_drop_marks,
            debug_sample_subscribers,
            elytra_firework_boosts,
            elytra_glide_ticks,
            elytra_motion_samples,
            fall_start_y,
            fishing_luck,
            fishing_lure_applied,
            floating_ticks,
            gateway_warps,
            item_use_start_ticks,
            last_client_pongs,
            mace_smashes,
            mining_states,
            pending_cookie_requests,
            player_bubble_vy,
            player_fire_ticks,
            player_last_xp_levels,
            player_mechanism_sessions,
            portal_proximity,
            reconfigure_acked,
            reconfigure_pending,
            riptide_spin,
            spectator_cameras,
            take_xp_delays,
            use_item_hand_store,
        } = self;

        ac_players.remove(&eid);
        ac_rtts.remove(&eid);
        ac_rewinds.remove(&eid);
        attack_tickers.remove(&eid);
        authenticated_players.remove(&eid);
        beacon_menu_anchors.remove(&eid);
        chat_ack_offsets.remove(&eid);
        chorus_cd.remove(&eid);
        client_abilities_flying.remove(&eid);
        client_information.remove(&eid);
        combat_sessions.remove(&eid);
        death_drop_marks.remove(&eid);
        debug_sample_subscribers.remove(&eid);
        elytra_firework_boosts.retain(|_, boost| boost.owner != eid);
        elytra_glide_ticks.remove(&eid);
        elytra_motion_samples.remove(&eid);
        fall_start_y.remove(&eid);
        fishing_luck.remove(&eid);
        fishing_lure_applied.remove(&eid);
        floating_ticks.remove(&eid);
        gateway_warps.remove(&eid);
        item_use_start_ticks.remove(&eid);
        last_client_pongs.remove(&eid);
        mace_smashes.remove(&eid);
        mining_states.remove(&eid);
        pending_cookie_requests.remove(&eid);
        player_bubble_vy.remove(&eid);
        player_fire_ticks.remove(&eid);
        player_last_xp_levels.remove(&eid);
        player_mechanism_sessions.remove(&eid);
        portal_proximity.remove(&eid);
        reconfigure_acked.remove(&eid);
        reconfigure_pending.remove(&eid);
        riptide_spin.remove(&eid);
        spectator_cameras.remove(&eid);
        take_xp_delays.remove(&eid);
        use_item_hand_store.remove(&eid);
    }
}

store_accessors! {
    PlayerSessionStore, player_sessions;
    pub(crate) fn ac_players -> ac_players: HashMap<i32, PlayerAc>;
    pub(crate) fn ac_rtts -> ac_rtts: HashMap<i32, u32>;
    pub(crate) fn ac_rewinds -> ac_rewinds: HashMap<i32, megu_core::anticheat_v2::HitboxRewindBuffer<128>>;
    pub(crate) fn attack_tickers -> attack_tickers: HashMap<i32, AttackTicker>;
    pub(crate) fn authenticated_players -> authenticated_players: HashSet<i32>;
    pub(crate) fn beacon_menu_anchors -> beacon_menu_anchors: HashMap<i32, DimBlockPos>;
    pub(crate) fn chat_ack_offsets -> chat_ack_offsets: HashMap<i32, i64>;
    pub(crate) fn chorus_cd -> chorus_cd: HashMap<i32, Instant>;
    pub(crate) fn client_abilities_flying -> client_abilities_flying: HashMap<i32, bool>;
    pub(crate) fn client_information_table -> client_information: HashMap<i32, ClientInformation>;
    pub(crate) fn combat_sessions -> combat_sessions: EntityIntMap<(Instant, Instant)>;
    pub(crate) fn death_drop_marks -> death_drop_marks: HashSet<i32>;
    pub(crate) fn debug_sample_subscribers -> debug_sample_subscribers: HashMap<i32, i64>;
    pub(crate) fn elytra_firework_boosts -> elytra_firework_boosts: HashMap<i32, ElytraFireworkBoost>;
    pub(crate) fn elytra_glide_ticks -> elytra_glide_ticks: EntityIntMap<u32>;
    pub(crate) fn elytra_motion_samples -> elytra_motion_samples: HashMap<i32, ElytraMotionSample>;
    pub(crate) fn fall_start_y -> fall_start_y: HashMap<i32, f64>;
    pub(crate) fn fishing_luck -> fishing_luck: HashMap<i32, FishingLootWeights>;
    pub(crate) fn fishing_lure_applied -> fishing_lure_applied: HashSet<i32>;
    pub(crate) fn floating_ticks -> floating_ticks: EntityIntMap<(u32, f64)>;
    pub(crate) fn gateway_warps -> gateway_warps: HashMap<i32, u64>;
    pub(crate) fn item_use_start_ticks -> item_use_start_ticks: HashMap<i32, u64>;
    pub(crate) fn last_client_pongs -> last_client_pongs: HashMap<i32, i32>;
    pub(crate) fn mace_smashes -> mace_smashes: HashMap<i32, MaceSmash>;
    pub(crate) fn mining_states -> mining_states: HashMap<i32, MiningProgressState>;
    pub(crate) fn pending_cookie_requests -> pending_cookie_requests: HashMap<i32, HashSet<String>>;
    pub(crate) fn player_bubble_vy -> player_bubble_vy: EntityIntMap<f64>;
    pub(crate) fn player_fire_ticks -> player_fire_ticks: EntityIntMap<i32>;
    pub(crate) fn player_last_xp_levels -> player_last_xp_levels: HashMap<i32, i32>;
    pub(crate) fn player_mechanism_sessions -> player_mechanism_sessions: HashMap<i32, PlayerMechanismSession>;
    pub(crate) fn portal_proximity -> portal_proximity: HashMap<i32, PortalProximitySession>;
    pub(crate) fn reconfigure_acked -> reconfigure_acked: HashSet<i32>;
    pub(crate) fn reconfigure_pending -> reconfigure_pending: HashSet<i32>;
    pub(crate) fn riptide_spin -> riptide_spin: HashMap<i32, u64>;
    pub(crate) fn spectator_cameras -> spectator_cameras: HashMap<i32, i32>;
    pub(crate) fn take_xp_delays -> take_xp_delays: HashMap<i32, xp_orbs::PickupCooldown>;
    pub(crate) fn use_item_hand_store -> use_item_hand_store: HashMap<i32, i64>;
}

#[cfg(test)]
mod player_session_store_tests {
    use super::*;

    #[test]
    fn disconnect_and_clear_retire_all_player_session_state() {
        let mut store = PlayerSessionStore::default();
        let eid = 808_001;
        store.ac_rtts.insert(eid, 42);
        store.ac_rewinds.insert(eid, Default::default());
        store.authenticated_players.insert(eid);
        store.beacon_menu_anchors.insert(eid, (DimId::Overworld, 1, 64, 2));
        store.chat_ack_offsets.insert(eid, 5);
        store.client_abilities_flying.insert(eid, true);
        store.client_information.insert(eid, ClientInformation::unannounced());
        store.death_drop_marks.insert(eid);
        store.debug_sample_subscribers.insert(eid, 10);
        store.elytra_glide_ticks.insert(eid, 20);
        store.fall_start_y.insert(eid, 100.0);
        store.fishing_lure_applied.insert(eid);
        store.floating_ticks.insert(eid, (4, 64.0));
        store.gateway_warps.insert(eid, 12);
        store.item_use_start_ticks.insert(eid, 30);
        store.last_client_pongs.insert(eid, 7);
        store.player_bubble_vy.insert(eid, 0.3);
        store.player_fire_ticks.insert(eid, 40);
        store.player_last_xp_levels.insert(eid, 9);
        store.player_mechanism_sessions.insert(
            eid,
            PlayerMechanismSession {
                xp_bar: (0, 0.0),
                food_timer: 0,
                menus: Arc::new(LiveMenuConnection {
                    active: Mutex::new(None),
                    next_id: std::sync::atomic::AtomicU8::new(1),
                    enchantment_seed: Mutex::new(0),
                }),
            },
        );
        store.reconfigure_acked.insert(eid);
        store.reconfigure_pending.insert(eid);
        store.riptide_spin.insert(eid, 15);
        store.spectator_cameras.insert(eid, 99);
        store.use_item_hand_store.insert(eid, 1);

        store.player_fire_ticks.insert(eid + 1, 10);

        store.disconnect(eid);
        assert!(!store.ac_rtts.contains_key(&eid));
        assert!(!store.ac_rewinds.contains_key(&eid));
        assert!(!store.authenticated_players.contains(&eid));
        assert!(!store.beacon_menu_anchors.contains_key(&eid));
        assert!(!store.client_information.contains_key(&eid));
        assert!(!store.elytra_glide_ticks.contains_key(&eid));
        assert!(!store.player_fire_ticks.contains_key(&eid));
        assert!(!store.player_mechanism_sessions.contains_key(&eid));
        assert!(!store.spectator_cameras.contains_key(&eid));
        assert_eq!(store.player_fire_ticks.get(&(eid + 1)), Some(&10));

        store.clear_all();
        assert!(store.player_fire_ticks.is_empty());
    }
}
