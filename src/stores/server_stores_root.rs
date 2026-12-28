// SPDX-License-Identifier: LGPL-3.0-or-later
// Canonical root consolidating independent pure-initialized server store mutexes
// and the shared one-shot diagnostic notice tracker into ONE OnceLock root.
// Every domain field owns its own independent Mutex, preserving exact lock-order
// independence while giving world/server state a single inspectable ownership root.
use super::*;
pub(crate) struct ServerStoresRoot {
    diag_once: Mutex<megu_core::hash::FastHashMap<&'static str, Vec<String>>>,
    pub(crate) ac_lag_comp: Mutex<LagCompensationState>,
    pub(crate) anvil_poi_chunks: Mutex<HashSet<DimChunkKey>>,
    pub(crate) mega_blast_queue: Mutex<std::collections::VecDeque<MegaBlastJob>>,
    pub(crate) pack_format_verdicts: Mutex<std::collections::BTreeMap<String, PackFormatVerdict>>,
    pub(crate) mod_entity_interact_registry: Mutex<ModEntityInteractRegistry>,
    pub(crate) mod_block_lifecycle_registry: Mutex<ModBlockLifecycleRegistry>,
    pub(crate) mod_respawn_registry: Mutex<ModRespawnRegistry>,
    pub(crate) lod_v1_shared: Mutex<LodV1Shared>,
    pub(crate) client_megu_channels: Mutex<ClientMeguChannels>,
    pub(crate) end_dragon_fight: Mutex<Option<LiveDragonFight>>,
    pub(crate) generated_content: Mutex<generated_content::Content>,
    pub(crate) shared_section_revs: Mutex<megu_core::section_rev::SharedSectionRevTable>,
    pub(crate) live_dwal: Mutex<Option<DeltaWalJournal>>,
    pub(crate) declared_mod_menus: Mutex<std::collections::BTreeMap<String, DeclaredModMenu>>,
    pub(crate) map_holders: Mutex<HashMap<(i32, i64), MapHolder>>,
    pub(crate) live_block_audit: Mutex<std::collections::VecDeque<LiveBlockAuditEntry>>,
    pub(crate) live_rollback_log: Mutex<std::collections::VecDeque<LiveRollbackSummary>>,
    pub(crate) menu_state_ids: Mutex<HashMap<(i32, u8), i32>>,
    pub(crate) dim_type_entry_ids: Mutex<HashMap<&'static str, i32>>,
    pub(crate) client_cookies: Mutex<ClientCookies>,
    pub(crate) seen_advancement_state: Mutex<SeenAdvancementState>,
    pub(crate) jigsaw_generate_requests: Mutex<HashMap<DimBlockPos, (i64, bool)>>,
    pub(crate) chunk_stall_marks: Mutex<HashMap<(i32, i32, i32), ChunkStallMark>>,
    pub(crate) live_admission: Mutex<Option<LiveAdmission>>,
    pub(crate) mounts: Mutex<LiveMounts>,
    pub(crate) recipe_books: Mutex<HashMap<[u8; 16], PlayerRecipeBook>>,
    pub(crate) player_stats: Mutex<HashMap<[u8; 16], PlayerStats>>,
    pub(crate) player_move_samples: Mutex<PlayerMoveSampleMap>,
    pub(crate) end_dragon_fight_controller: Mutex<Option<EndDragonFightController>>,
    pub(crate) enchantment_effect_memos: Mutex<HashMap<i64, EnchantmentEffectMemo>>,
    pub(crate) end_dragon_fight_slot: Mutex<Option<EndDragonFightSave>>,
    pub(crate) rbs_recipe_unlock_index: Mutex<RecipeUnlockIndexCache>,
    pub(crate) live_piston_marks: Mutex<LivePistonMarks>,
    pub(crate) anvil_incremental_saves: Mutex<IncrementalSaveQueue>,
    pub(crate) online_auth_slot: Mutex<Option<Arc<dyn OnlineAuth>>>,
    pub(crate) mod_villager_registry: Mutex<ModVillagerRegistry>,
    pub(crate) special_spawn_state: Mutex<SpecialSpawnState>,
    pub(crate) villager_merchant_states: Mutex<HashMap<VillageUuid, VillagerMerchantState>>,
    pub(crate) live_pending_trade_orbs: Mutex<Vec<(VillageUuid, i32)>>,
    pub(crate) be_dim_counts: Mutex<HashMap<DimId, Arc<BeDimCounts>>>,
    pub(crate) be_tick_positions: Mutex<HashMap<DimId, BeTickPositions>>,
    pub(crate) quiescent_scheduler: Mutex<megu_core::quiescent::QuiescentChunkScheduler>,
    pub(crate) quiescent_random_snapshot_store: Mutex<Vec<DimChunkKey>>,
    pub(crate) block_overlay_store: Mutex<block_overlay::BlockOverlayStore>,
    pub(crate) weather_sunlight_rule: Mutex<Option<(f32, f32)>>,
    pub(crate) anvil_level_preserved: Mutex<std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>>,
    pub(crate) anvil_dragon_fight_extras: Mutex<Option<AnvilDragonFightExtras>>,
    pub(crate) anvil_raids_owned: Mutex<HashSet<DimId>>,
    pub(crate) anvil_raids_extras: Mutex<AnvilRaidExtras>,
    pub(crate) mod_weapon_specs: Mutex<HashMap<Box<str>, ModWeaponSpec>>,
    pub(crate) dynamic_attributes: Mutex<DynamicAttributeRegistry>,
    pub(crate) weather_state: Mutex<megu_core::world_cycle::VanillaWeatherState>,
    pub(crate) actors: Mutex<HashMap<String, Arc<Actor>>>,
    pub(crate) region: Mutex<Region>,
    pub(crate) block_ticks: Mutex<scheduled_ticks::ScheduledTicks>,
    pub(crate) plugin_backoff: Mutex<HashMap<CellKey, (u64, u8)>>,
    pub(crate) live_balancer: Mutex<AutoLoadBalancer>,
    pub(crate) modules_config_cell: RwLock<ModulesConfig>,
    pub(crate) skin_cache: Mutex<HashMap<String, SkinEntry>>,
    pub(crate) portal_links: RwLock<Vec<PortalLinkRule>>,
    pub(crate) eyes: Mutex<Vec<EnderEye>>,
    pub(crate) inv_store: Mutex<HashMap<String, SlotMap>>,
    pub(crate) voice_bridge_cell: Mutex<Option<VoiceServerBridge>>,
    pub(crate) clients: Mutex<ClientStore>,
    pub(crate) socket_wire: std::sync::RwLock<HashMap<u64, Arc<Mutex<SocketWireState>>>>,
    pub(crate) creative_drop_state: Mutex<HashMap<i32, (i32, u64)>>,
    pub(crate) interest_snapshot: Mutex<Option<Arc<InterestSnapshot>>>,
    pub(crate) update_recipes_cache: Mutex<(u64, Vec<u8>)>,
    pub(crate) placeable_recipes_cache: Mutex<(u64, HashMap<String, PlaceableRecipe>)>,
    pub(crate) food_effects_cache: Mutex<HashMap<i64, &'static [FoodEffectRow]>>,
    pub(crate) flights_arrows: Mutex<ProjectileFlights>,
    pub(crate) flights_bobbers: Mutex<ProjectileFlights>,
    pub(crate) flights_pearls: Mutex<ProjectileFlights>,
    pub(crate) flights_snowballs: Mutex<ProjectileFlights>,
    pub(crate) time_notify_at: Mutex<Option<Instant>>,
    pub(crate) size_log_at: Mutex<Option<Instant>>,
    pub(crate) anvil_autosave_at: Mutex<Option<Instant>>,
    pub(crate) mob_ticks_frozen: Mutex<EntityIntMap<u32>>,
    pub(crate) monster_light_rules: Mutex<HashMap<u32, Option<MonsterLightRules>>>,
    pub(crate) ticked_chunks_cache: Mutex<(Vec<(i32, i32)>, Vec<(i32, i32)>, Vec<(i32, i32)>)>,
    pub(crate) tui_saved_stty: Mutex<Option<String>>,
    pub(crate) dim_fluid_owners: Mutex<HashMap<DimId, GeneratedFluidOwner>>,
    pub(crate) plugin_cells: Mutex<HashMap<DimChunkKey, Vec<PluginCell>>>,
    #[cfg(feature = "create-offload")]
    aeronautics_bridge: Mutex<AeronauticsRuntimeBridge>,
    #[cfg(feature = "create-offload")]
    dimension_mod_bridge: Mutex<DimensionModRuntimeBridge>,
    pub(crate) chunk_packet_cache: Mutex<connection_limits::ChunkPacketCache>,
    pub(crate) live_banner_pattern_order: Mutex<(u64, Arc<[String]>)>,
}

impl ServerStoresRoot {
    pub(crate) fn new() -> Self {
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

pub(crate) fn server_stores_root() -> &'static ServerStoresRoot {
    static ROOT: OnceLock<ServerStoresRoot> = OnceLock::new();
    ROOT.get_or_init(ServerStoresRoot::new)
}

#[cfg(feature = "mod-suite")]
pub(crate) struct ModSuiteStoresRoot {
    pub(crate) live_cap_bus: Mutex<BlockCapabilityBus>,
    pub(crate) live_cap_state: Mutex<LiveCapState>,
    pub(crate) live_machine_catalog: Mutex<LiveMachineCatalog>,
    pub(crate) live_create_state: Mutex<Option<LiveCreateRuntime>>,
    pub(crate) live_magic_state: Mutex<LiveMagicState>,
    pub(crate) live_auto_optimizer: Mutex<LiveModAutoOptimizer>,
    pub(crate) live_colossal_registry: Mutex<LiveColossalAndForgeRegistry>,
    pub(crate) live_mod_suite: Mutex<LiveModSuite>,
    pub(crate) live_mod_seasonal_weather: Mutex<Option<LiveModSeasonalWeather>>,
    pub(crate) live_server_perf_bridge: Mutex<LiveServerPerfBridge>,
    #[cfg(feature = "create-offload")]
    aeronautics_portal_endpoint_gates: Mutex<HashMap<AeronauticsPortalCellKey, Vec<u64>>>,
}

#[cfg(feature = "mod-suite")]
impl ModSuiteStoresRoot {
    pub(crate) fn new() -> Self {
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
pub(crate) fn mod_suite_stores_root() -> &'static ModSuiteStoresRoot {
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
