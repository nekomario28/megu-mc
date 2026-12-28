// SPDX-License-Identifier: LGPL-3.0-or-later
// Unified per-player session side-table store (`PlayerSessionStore`).
//
// Replaces 35 scattered per-player `OnceLock<Mutex<HashMap<i32, ...>>>` /
// `HashSet<i32>` globals with one authoritative store behind a single lock.
// `disconnect(eid)` uses exhaustive struct destructuring (`let Self { .. } = self;`)
// and runs automatically from `ClientInformationLease`'s `Drop`, making it a
// compile error to add a per-player session table without cleaning it on
// disconnect, panic unwind, or world reload.

/// Projected mutable guard into one field of [`PlayerSessionStore`].
pub(crate) struct SessionGuard<T: 'static> {
    guard: std::sync::MutexGuard<'static, PlayerSessionStore>,
    get: fn(&PlayerSessionStore) -> &T,
    get_mut: fn(&mut PlayerSessionStore) -> &mut T,
}

impl<T: 'static> SessionGuard<T> {
    #[inline]
    fn new(
        guard: std::sync::MutexGuard<'static, PlayerSessionStore>,
        get: fn(&PlayerSessionStore) -> &T,
        get_mut: fn(&mut PlayerSessionStore) -> &mut T,
    ) -> Self {
        Self {
            guard,
            get,
            get_mut,
        }
    }
}

impl<T: 'static> std::ops::Deref for SessionGuard<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        (self.get)(&self.guard)
    }
}

impl<T: 'static> std::ops::DerefMut for SessionGuard<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        (self.get_mut)(&mut self.guard)
    }
}

/// Single authoritative store for all 35 per-player session side tables.
#[derive(Default)]
pub(crate) struct PlayerSessionStore {
    pub(crate) ac_players: HashMap<i32, PlayerAc>,
    pub(crate) ac_rtts: HashMap<i32, u32>,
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        portal_proximity.remove(&eid);
        reconfigure_acked.remove(&eid);
        reconfigure_pending.remove(&eid);
        riptide_spin.remove(&eid);
        spectator_cameras.remove(&eid);
        take_xp_delays.remove(&eid);
        use_item_hand_store.remove(&eid);
    }
}

macro_rules! player_session_accessors {
    ($( $vis:vis fn $fn_name:ident -> $field:ident : $ty:ty ; )*) => {
        $(
            #[inline]
            $vis fn $fn_name() -> SessionGuard<$ty> {
                SessionGuard::new(player_sessions(), |s| &s.$field, |s| &mut s.$field)
            }
        )*
    };
}

player_session_accessors! {
    pub(crate) fn ac_players -> ac_players: HashMap<i32, PlayerAc>;
    pub(crate) fn ac_rtts -> ac_rtts: HashMap<i32, u32>;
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
        store.reconfigure_acked.insert(eid);
        store.reconfigure_pending.insert(eid);
        store.riptide_spin.insert(eid, 15);
        store.spectator_cameras.insert(eid, 99);
        store.use_item_hand_store.insert(eid, 1);

        // Keep an unrelated player untouched.
        store.player_fire_ticks.insert(eid + 1, 10);

        store.disconnect(eid);
        assert!(!store.ac_rtts.contains_key(&eid));
        assert!(!store.authenticated_players.contains(&eid));
        assert!(!store.beacon_menu_anchors.contains_key(&eid));
        assert!(!store.client_information.contains_key(&eid));
        assert!(!store.elytra_glide_ticks.contains_key(&eid));
        assert!(!store.player_fire_ticks.contains_key(&eid));
        assert!(!store.spectator_cameras.contains_key(&eid));
        assert_eq!(store.player_fire_ticks.get(&(eid + 1)), Some(&10));

        store.clear_all();
        assert!(store.player_fire_ticks.is_empty());
    }
}
