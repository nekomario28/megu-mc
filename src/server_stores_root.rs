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
        }
    }
}

fn server_stores_root() -> &'static ServerStoresRoot {
    static ROOT: OnceLock<ServerStoresRoot> = OnceLock::new();
    ROOT.get_or_init(ServerStoresRoot::new)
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
