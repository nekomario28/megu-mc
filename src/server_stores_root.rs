// SPDX-License-Identifier: LGPL-3.0-or-later
// Canonical root consolidating independent pure-initialized server store mutexes
// and the shared one-shot diagnostic notice tracker into ONE OnceLock root.
// Every domain field owns its own independent Mutex, preserving exact lock-order
// independence while giving world/server state a single inspectable ownership root.

struct ServerStoresRoot {
    diag_once: Mutex<megu_core::hash::FastHashMap<&'static str, Vec<String>>>,
    ac_lag_comp: Mutex<LagCompensationState>,
    anvil_poi_chunks: Mutex<HashSet<(DimId, i32, i32)>>,
    mega_blast_queue: Mutex<std::collections::VecDeque<MegaBlastJob>>,
    pack_format_verdicts: Mutex<std::collections::BTreeMap<String, PackFormatVerdict>>,
    mod_entity_interact_registry: Mutex<ModEntityInteractRegistry>,
    mod_block_lifecycle_registry: Mutex<ModBlockLifecycleRegistry>,
    mod_respawn_registry: Mutex<ModRespawnRegistry>,
    lod_v1_shared: Mutex<LodV1Shared>,
    client_megu_channels: Mutex<ClientMeguChannels>,
    end_dragon_fight: Mutex<Option<LiveDragonFight>>,
    generated_content: Mutex<generated_content::Content>,
    shared_section_revs: Mutex<megu_core::section_rev::SharedSectionRevTable>,
    live_dwal: Mutex<Option<DeltaWalJournal>>,
    declared_mod_menus: Mutex<std::collections::BTreeMap<String, DeclaredModMenu>>,
    map_holders: Mutex<HashMap<(i32, i64), MapHolder>>,
    live_block_audit: Mutex<std::collections::VecDeque<LiveBlockAuditEntry>>,
    live_rollback_log: Mutex<std::collections::VecDeque<LiveRollbackSummary>>,
    menu_state_ids: Mutex<HashMap<(i32, u8), i32>>,
    dim_type_entry_ids: Mutex<HashMap<&'static str, i32>>,
    client_cookies: Mutex<ClientCookies>,
    seen_advancement_state: Mutex<SeenAdvancementState>,
    jigsaw_generate_requests: Mutex<HashMap<DimBlockPos, (i64, bool)>>,
    chunk_stall_marks: Mutex<HashMap<(i32, i32, i32), ChunkStallMark>>,
    live_admission: Mutex<Option<LiveAdmission>>,
    mounts: Mutex<LiveMounts>,
    recipe_books: Mutex<HashMap<[u8; 16], PlayerRecipeBook>>,
    player_stats: Mutex<HashMap<[u8; 16], PlayerStats>>,
    player_move_samples: Mutex<PlayerMoveSampleMap>,
    end_dragon_fight_controller: Mutex<Option<EndDragonFightController>>,
    enchantment_effect_memos: Mutex<HashMap<i64, EnchantmentEffectMemo>>,
    end_dragon_fight_slot: Mutex<Option<EndDragonFightSave>>,
    rbs_recipe_unlock_index: Mutex<RecipeUnlockIndexCache>,
    live_piston_marks: Mutex<LivePistonMarks>,
    anvil_incremental_saves: Mutex<IncrementalSaveQueue>,
    online_auth_slot: Mutex<Option<Arc<dyn OnlineAuth>>>,
    mod_villager_registry: Mutex<ModVillagerRegistry>,
    special_spawn_state: Mutex<SpecialSpawnState>,
    villager_merchant_states: Mutex<HashMap<VillageUuid, VillagerMerchantState>>,
    live_pending_trade_orbs: Mutex<Vec<(VillageUuid, i32)>>,
    be_dim_counts: Mutex<HashMap<DimId, Arc<BeDimCounts>>>,
    be_tick_positions: Mutex<HashMap<DimId, BeTickPositions>>,
    quiescent_scheduler: Mutex<megu_core::quiescent::QuiescentChunkScheduler>,
    quiescent_random_snapshot_store: Mutex<Vec<(DimId, i32, i32)>>,
    block_overlay_store: Mutex<block_overlay::BlockOverlayStore>,
    weather_sunlight_rule: Mutex<Option<(f32, f32)>>,
    anvil_level_preserved: Mutex<std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>>,
    anvil_dragon_fight_extras: Mutex<Option<AnvilDragonFightExtras>>,
    anvil_raids_owned: Mutex<HashSet<DimId>>,
    anvil_raids_extras: Mutex<AnvilRaidExtras>,
    mod_weapon_specs: Mutex<HashMap<Box<str>, ModWeaponSpec>>,
    dynamic_attributes: Mutex<DynamicAttributeRegistry>,
    weather_state: Mutex<megu_core::world_cycle::VanillaWeatherState>,
    actors: Mutex<HashMap<String, Arc<Actor>>>,
    region: Mutex<Region>,
    block_ticks: Mutex<scheduled_ticks::ScheduledTicks>,
    plugin_backoff: Mutex<HashMap<CellKey, (u64, u8)>>,
    live_balancer: Mutex<AutoLoadBalancer>,
    modules_config_cell: RwLock<ModulesConfig>,
    skin_cache: Mutex<HashMap<String, SkinEntry>>,
    portal_links: RwLock<Vec<PortalLinkRule>>,
    eyes: Mutex<Vec<EnderEye>>,
    inv_store: Mutex<HashMap<String, SlotMap>>,
    voice_bridge_cell: Mutex<Option<VoiceServerBridge>>,
    clients: Mutex<ClientStore>,
    socket_wire: std::sync::RwLock<HashMap<u64, Arc<Mutex<SocketWireState>>>>,
    creative_drop_state: Mutex<HashMap<i32, (i32, u64)>>,
    interest_snapshot: Mutex<Option<Arc<InterestSnapshot>>>,
    update_recipes_cache: Mutex<(u64, Vec<u8>)>,
    placeable_recipes_cache: Mutex<(u64, HashMap<String, PlaceableRecipe>)>,
    food_effects_cache: Mutex<HashMap<i64, &'static [FoodEffectRow]>>,
    flights_arrows: Mutex<ProjectileFlights>,
    flights_bobbers: Mutex<ProjectileFlights>,
    flights_pearls: Mutex<ProjectileFlights>,
    flights_snowballs: Mutex<ProjectileFlights>,
    time_notify_at: Mutex<Option<Instant>>,
    size_log_at: Mutex<Option<Instant>>,
    anvil_autosave_at: Mutex<Option<Instant>>,
    mob_ticks_frozen: Mutex<EntityIntMap<u32>>,
    monster_light_rules: Mutex<HashMap<u32, Option<MonsterLightRules>>>,
    ticked_chunks_cache: Mutex<(Vec<(i32, i32)>, Vec<(i32, i32)>, Vec<(i32, i32)>)>,
    tui_saved_stty: Mutex<Option<String>>,
    dim_fluid_owners: Mutex<HashMap<DimId, GeneratedFluidOwner>>,
    plugin_cells: Mutex<HashMap<DimChunkKey, Vec<PluginCell>>>,
    #[cfg(feature = "create-offload")]
    aeronautics_bridge: Mutex<AeronauticsRuntimeBridge>,
    #[cfg(feature = "create-offload")]
    dimension_mod_bridge: Mutex<DimensionModRuntimeBridge>,
    chunk_packet_cache: Mutex<connection_limits::ChunkPacketCache>,
    live_banner_pattern_order: Mutex<(u64, Arc<[String]>)>,
}

impl ServerStoresRoot {
    fn new() -> Self {
        Self {
            diag_once: Mutex::new(megu_core::hash::FastHashMap::default()),
            ac_lag_comp: Mutex::new(LagCompensationState::default()),
            anvil_poi_chunks: Mutex::new(HashSet::new()),
            mega_blast_queue: Mutex::new(std::collections::VecDeque::new()),
            pack_format_verdicts: Mutex::new(std::collections::BTreeMap::new()),
            mod_entity_interact_registry: Mutex::new(ModEntityInteractRegistry::default()),
            mod_block_lifecycle_registry: Mutex::new(ModBlockLifecycleRegistry::new()),
            mod_respawn_registry: Mutex::new(ModRespawnRegistry::new()),
            lod_v1_shared: Mutex::new(LodV1Shared::default()),
            client_megu_channels: Mutex::new(ClientMeguChannels::new()),
            end_dragon_fight: Mutex::default(),
            generated_content: Mutex::new(generated_content::Content::default()),
            shared_section_revs: Mutex::new(megu_core::section_rev::SharedSectionRevTable::new()),
            live_dwal: Mutex::new(None),
            declared_mod_menus: Mutex::new(std::collections::BTreeMap::new()),
            map_holders: Mutex::new(HashMap::new()),
            live_block_audit: Mutex::new(std::collections::VecDeque::new()),
            live_rollback_log: Mutex::new(std::collections::VecDeque::new()),
            menu_state_ids: Mutex::new(HashMap::new()),
            dim_type_entry_ids: Mutex::default(),
            client_cookies: Mutex::new(HashMap::new()),
            seen_advancement_state: Mutex::new(HashMap::new()),
            jigsaw_generate_requests: Mutex::new(HashMap::new()),
            chunk_stall_marks: Mutex::default(),
            live_admission: Mutex::new(None),
            mounts: Mutex::default(),
            recipe_books: Mutex::default(),
            player_stats: Mutex::default(),
            player_move_samples: Mutex::default(),
            end_dragon_fight_controller: Mutex::default(),
            enchantment_effect_memos: Mutex::new(HashMap::new()),
            end_dragon_fight_slot: Mutex::default(),
            rbs_recipe_unlock_index: Mutex::new((u64::MAX, HashMap::new())),
            live_piston_marks: Mutex::new(LivePistonMarks::default()),
            anvil_incremental_saves: Mutex::new(IncrementalSaveQueue::new(IncrementalSaveBudget::default())),
            online_auth_slot: Mutex::new(None),
            mod_villager_registry: Mutex::new(ModVillagerRegistry::default()),
            special_spawn_state: Mutex::default(),
            villager_merchant_states: Mutex::default(),
            live_pending_trade_orbs: Mutex::default(),
            be_dim_counts: Mutex::new(HashMap::new()),
            be_tick_positions: Mutex::new(HashMap::new()),
            quiescent_scheduler: Mutex::new(megu_core::quiescent::QuiescentChunkScheduler::new()),
            quiescent_random_snapshot_store: Mutex::new(Vec::new()),
            block_overlay_store: Mutex::new(block_overlay::BlockOverlayStore::new()),
            weather_sunlight_rule: Mutex::new(None),
            anvil_level_preserved: Mutex::new(std::collections::BTreeMap::new()),
            anvil_dragon_fight_extras: Mutex::default(),
            anvil_raids_owned: Mutex::default(),
            anvil_raids_extras: Mutex::default(),
            mod_weapon_specs: Mutex::new(HashMap::new()),
            dynamic_attributes: Mutex::new(DynamicAttributeRegistry::default()),
            weather_state: Mutex::new(megu_core::world_cycle::VanillaWeatherState::new()),
            actors: Mutex::new(HashMap::new()),
            region: Mutex::new(Region::default()),
            block_ticks: Mutex::new(scheduled_ticks::ScheduledTicks::new()),
            plugin_backoff: Mutex::new(HashMap::new()),
            live_balancer: Mutex::new(AutoLoadBalancer::new()),
            modules_config_cell: RwLock::new(ModulesConfig::default()),
            skin_cache: Mutex::new(HashMap::new()),
            portal_links: RwLock::new(Vec::new()),
            eyes: Mutex::new(Vec::new()),
            inv_store: Mutex::new(HashMap::new()),
            voice_bridge_cell: Mutex::new(None),
            clients: Mutex::new(ClientStore::default()),
            socket_wire: std::sync::RwLock::default(),
            creative_drop_state: Mutex::new(HashMap::new()),
            interest_snapshot: Mutex::new(None),
            update_recipes_cache: Mutex::new((u64::MAX, Vec::new())),
            placeable_recipes_cache: Mutex::new((u64::MAX, HashMap::new())),
            food_effects_cache: Mutex::new(HashMap::new()),
            flights_arrows: Mutex::default(),
            flights_bobbers: Mutex::default(),
            flights_pearls: Mutex::default(),
            flights_snowballs: Mutex::default(),
            time_notify_at: Mutex::new(None),
            size_log_at: Mutex::new(None),
            anvil_autosave_at: Mutex::new(None),
            mob_ticks_frozen: Mutex::default(),
            monster_light_rules: Mutex::new(HashMap::new()),
            ticked_chunks_cache: Mutex::new((Vec::new(), Vec::new(), Vec::new())),
            tui_saved_stty: Mutex::new(None),
            dim_fluid_owners: Mutex::new(HashMap::new()),
            plugin_cells: Mutex::new(HashMap::new()),
            #[cfg(feature = "create-offload")]
            aeronautics_bridge: Mutex::new(AeronauticsRuntimeBridge::new()),
            #[cfg(feature = "create-offload")]
            dimension_mod_bridge: Mutex::new(DimensionModRuntimeBridge::new()),
            chunk_packet_cache: Mutex::new(connection_limits::ChunkPacketCache::new()),
            live_banner_pattern_order: Mutex::new((u64::MAX, Arc::default())),
        }
    }
}

fn server_stores_root() -> &'static ServerStoresRoot {
    static ROOT: OnceLock<ServerStoresRoot> = OnceLock::new();
    ROOT.get_or_init(ServerStoresRoot::new)
}

#[cfg(feature = "mod-suite")]
struct ModSuiteStoresRoot {
    live_cap_bus: Mutex<BlockCapabilityBus>,
    live_cap_state: Mutex<LiveCapState>,
    live_machine_catalog: Mutex<LiveMachineCatalog>,
    live_create_state: Mutex<Option<LiveCreateRuntime>>,
    live_magic_state: Mutex<LiveMagicState>,
    live_auto_optimizer: Mutex<LiveModAutoOptimizer>,
    live_colossal_registry: Mutex<LiveColossalAndForgeRegistry>,
    live_mod_suite: Mutex<LiveModSuite>,
    live_mod_seasonal_weather: Mutex<Option<LiveModSeasonalWeather>>,
    live_server_perf_bridge: Mutex<LiveServerPerfBridge>,
    #[cfg(feature = "create-offload")]
    aeronautics_portal_endpoint_gates: Mutex<HashMap<AeronauticsPortalCellKey, Vec<u64>>>,
}

#[cfg(feature = "mod-suite")]
impl ModSuiteStoresRoot {
    fn new() -> Self {
        Self {
            live_cap_bus: Mutex::new(BlockCapabilityBus::new()),
            live_cap_state: Mutex::new(LiveCapState::default()),
            live_machine_catalog: Mutex::new(LiveMachineCatalog::default()),
            live_create_state: Mutex::new(None),
            live_magic_state: Mutex::new(LiveMagicState::default()),
            live_auto_optimizer: Mutex::new(LiveModAutoOptimizer::new()),
            live_colossal_registry: Mutex::new(LiveColossalAndForgeRegistry::default()),
            live_mod_suite: Mutex::new(LiveModSuite::new()),
            live_mod_seasonal_weather: Mutex::new(None),
            live_server_perf_bridge: Mutex::new(LiveServerPerfBridge {
                velocity: megu_core::server_perf_governors::VelocityViewGovernor::new(10),
                crowd: megu_core::server_perf_governors::CrowdTickGuard::default(),
            }),
            #[cfg(feature = "create-offload")]
            aeronautics_portal_endpoint_gates: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(feature = "mod-suite")]
fn mod_suite_stores_root() -> &'static ModSuiteStoresRoot {
    static ROOT: OnceLock<ModSuiteStoresRoot> = OnceLock::new();
    ROOT.get_or_init(ModSuiteStoresRoot::new)
}

/// Records `(bucket, key)` once up to `max` entries per bucket in first-seen order.
/// Returns `true` iff `key` was newly recorded (so callers emit a one-time notice).
pub(crate) fn diag_note_once(bucket: &'static str, key: &str, max: usize) -> bool {
    let mut buckets = server_stores_root().diag_once.lock_unpoison();
    let list = buckets.entry(bucket).or_default();
    if list.len() >= max || list.iter().any(|held| held == key) {
        return false;
    }
    list.push(key.to_owned());
    true
}

/// Returns recorded diagnostic entries for `bucket` in first-seen order.
pub(crate) fn diag_note_entries(bucket: &'static str) -> Vec<String> {
    server_stores_root()
        .diag_once
        .lock_unpoison()
        .get(bucket)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod server_stores_root_tests {
    use super::*;

    #[test]
    fn diag_note_once_deduplicates_preserves_order_and_caps() {
        let bucket = "test_diag_note_once_bucket";
        assert!(diag_note_once(bucket, "alpha", 2));
        assert!(!diag_note_once(bucket, "alpha", 2));
        assert!(diag_note_once(bucket, "beta", 2));
        assert!(!diag_note_once(bucket, "gamma", 2));
        assert_eq!(diag_note_entries(bucket), vec!["alpha".to_string(), "beta".to_string()]);
    }
}
