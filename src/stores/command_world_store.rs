/// Single world-scoped owner for command, scoreboard, team, gamerule, border,
/// tag, attribute, `/data`, and advancement progress state.
///
/// Replaces 26 scattered `OnceLock<Mutex<...>>` statics with one cohesive root
/// organized into five domain sub-locks:
/// - `rules`: `/schedule`, `/forceload`, `/gamerule`, `/worldborder`, `/random`
/// - `scoreboard`: `ScoreboardEngine`
/// - `scoreboard_meta`: objective/entry display metadata, `/team`, `/bossbar`
/// - `entity_data`: `/tag`, `/data`, `/attribute`, equipment/effect caches
/// - `advancements`: `adv_done`, `AdvancementTracker`, criteria progress
///
/// `clear_all()` replaces every sub-store with `Default::default()` so no field
/// can ever leak across world reloads (gamerules automatically restore Vanilla
/// 1.21.1 defaults from `megu_core::gamerules::GameruleId::ALL`).
use super::*;
pub(crate) struct CommandWorldStore {
    rules: Mutex<CommandRulesState>,
    scoreboard: Mutex<ScoreboardEngine>,
    scoreboard_meta: Mutex<ScoreboardMetaState>,
    bossbars: Mutex<HashMap<String, Bossbar>>,
    entity_data: Mutex<EntityCommandDataState>,
    advancements: Mutex<AdvancementProgressState>,
}
pub(crate) struct CommandRulesState {
    pub(crate) sched_fns: Vec<(String, u64)>,
    pub(crate) forceloaded: HashSet<(i32, i32)>,
    pub(crate) gamerules: HashMap<&'static str, i32>,
    pub(crate) world_border: WorldBorderState,
    pub(crate) random_sequences: RandomSequenceStore,
}

fn default_command_gamerules() -> HashMap<&'static str, i32> {
    megu_core::gamerules::GameruleId::ALL
        .iter()
        .map(|&id| {
            let default = match id.default_value() {
                megu_core::gamerules::GameruleValue::Bool(b) => i32::from(b),
                megu_core::gamerules::GameruleValue::Int(v) => v,
            };
            (id.name(), default)
        })
        .collect()
}

impl Default for CommandRulesState {
    fn default() -> Self {
        Self {
            sched_fns: Vec::new(),
            forceloaded: HashSet::new(),
            gamerules: default_command_gamerules(),
            world_border: WorldBorderState::default(),
            random_sequences: RandomSequenceStore::default(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ScoreboardMetaState {
    pub(crate) objective_auto_update: HashMap<String, bool>,
    pub(crate) objective_number_formats: HashMap<String, ObjectiveNumberFormat>,
    pub(crate) entry_display_names: ScoreboardEntryDisplayMap,
    pub(crate) entry_number_formats: HashMap<(String, String), ObjectiveNumberFormat>,
    pub(crate) teams: TeamRegistry,
    pub(crate) team_death_message_visibilities: HashMap<String, String>,
}

#[derive(Default)]
pub(crate) struct EntityCommandDataState {
    pub(crate) tags: EntityKeyMap<HashSet<String>>,
    pub(crate) tag_orders: EntityKeyMap<Vec<String>>,
    pub(crate) data_block_overrides: HashMap<DimBlockPos, ExecTag>,
    pub(crate) data_entity_extras: EntityKeyMap<ExecTag>,
    pub(crate) attrs: EntityKeyMap<HashMap<String, f64>>,
    pub(crate) attr_modifiers: AttributeModifiers,
    pub(crate) equip_attrs: EquippedAttributes,
    pub(crate) synced_equip_attrs: SyncedEquipAttrs,
    pub(crate) effect_hidden_particles: HashSet<(i32, i32)>,
    pub(crate) effect_max_health_bonuses: HashMap<String, f32>,
}

#[derive(Default)]
pub(crate) struct AdvancementProgressState {
    pub(crate) done: HashMap<String, HashSet<String>>,
    pub(crate) tracker: AdvancementTracker,
    pub(crate) prog: Advancements,
}

impl Default for CommandWorldStore {
    fn default() -> Self {
        Self {
            rules: Mutex::new(CommandRulesState::default()),
            scoreboard: Mutex::new(ScoreboardEngine::default()),
            scoreboard_meta: Mutex::new(ScoreboardMetaState::default()),
            bossbars: Mutex::new(HashMap::new()),
            entity_data: Mutex::new(EntityCommandDataState::default()),
            advancements: Mutex::new(AdvancementProgressState::default()),
        }
    }
}

impl CommandWorldStore {
    /// Exhaustively reset all 26 command/world-rule/scoreboard/entity-data/advancement
    /// tables to Vanilla defaults on full world load.
    pub(crate) fn clear_all(&self) {
        *self.rules.lock_unpoison() = CommandRulesState::default();
        *self.scoreboard.lock_unpoison() = ScoreboardEngine::default();
        *self.scoreboard_meta.lock_unpoison() = ScoreboardMetaState::default();
        self.bossbars.lock_unpoison().clear();
        *self.entity_data.lock_unpoison() = EntityCommandDataState::default();
        *self.advancements.lock_unpoison() = AdvancementProgressState::default();
    }
}

pub(crate) fn command_world() -> &'static CommandWorldStore {
    static STORE: OnceLock<CommandWorldStore> = OnceLock::new();
    STORE.get_or_init(CommandWorldStore::default)
}

#[inline]
fn lock_command_rules() -> std::sync::MutexGuard<'static, CommandRulesState> {
    command_world().rules.lock_unpoison()
}

#[inline]
pub(crate) fn scoreboard() -> std::sync::MutexGuard<'static, ScoreboardEngine> {
    command_world().scoreboard.lock_unpoison()
}

#[inline]
pub(crate) fn lock_scoreboard_meta() -> std::sync::MutexGuard<'static, ScoreboardMetaState> {
    command_world().scoreboard_meta.lock_unpoison()
}

#[inline]
pub(crate) fn bossbars() -> std::sync::MutexGuard<'static, HashMap<String, Bossbar>> {
    command_world().bossbars.lock_unpoison()
}

#[inline]
fn lock_entity_command_data() -> std::sync::MutexGuard<'static, EntityCommandDataState> {
    command_world().entity_data.lock_unpoison()
}

#[inline]
pub(crate) fn lock_advancement_progress() -> std::sync::MutexGuard<'static, AdvancementProgressState> {
    command_world().advancements.lock_unpoison()
}

store_accessors! {
    CommandRulesState, lock_command_rules;
    pub(crate) fn sched_fns -> sched_fns: Vec<(String, u64)>;
    pub(crate) fn forceloaded -> forceloaded: HashSet<(i32, i32)>;
    pub(crate) fn command_gamerules -> gamerules: HashMap<&'static str, i32>;
    pub(crate) fn world_border -> world_border: WorldBorderState;
    pub(crate) fn random_sequences -> random_sequences: RandomSequenceStore;
}

store_accessors! {
    ScoreboardMetaState, lock_scoreboard_meta;
    pub(crate) fn scoreboard_objective_auto_update -> objective_auto_update: HashMap<String, bool>;
    pub(crate) fn scoreboard_objective_number_formats -> objective_number_formats: HashMap<String, ObjectiveNumberFormat>;
    pub(crate) fn scoreboard_entry_display_names -> entry_display_names: ScoreboardEntryDisplayMap;
    pub(crate) fn scoreboard_entry_number_formats -> entry_number_formats: HashMap<(String, String), ObjectiveNumberFormat>;
    pub(crate) fn teams -> teams: TeamRegistry;
    pub(crate) fn team_death_message_visibilities -> team_death_message_visibilities: HashMap<String, String>;
}

store_accessors! {
    EntityCommandDataState, lock_entity_command_data;
    pub(crate) fn tags -> tags: EntityKeyMap<HashSet<String>>;
    pub(crate) fn tag_orders -> tag_orders: EntityKeyMap<Vec<String>>;
    pub(crate) fn data_block_overrides -> data_block_overrides: HashMap<DimBlockPos, ExecTag>;
    pub(crate) fn data_entity_extras -> data_entity_extras: EntityKeyMap<ExecTag>;
    pub(crate) fn attrs -> attrs: EntityKeyMap<HashMap<String, f64>>;
    pub(crate) fn attr_modifiers -> attr_modifiers: AttributeModifiers;
    pub(crate) fn equip_attrs -> equip_attrs: EquippedAttributes;
    pub(crate) fn synced_equip_attrs -> synced_equip_attrs: SyncedEquipAttrs;
    pub(crate) fn effect_hidden_particles -> effect_hidden_particles: HashSet<(i32, i32)>;
    pub(crate) fn effect_max_health_bonuses -> effect_max_health_bonuses: HashMap<String, f32>;
}

store_accessors! {
    AdvancementProgressState, lock_advancement_progress;
    pub(crate) fn adv_done -> done: HashMap<String, HashSet<String>>;
    pub(crate) fn player_advancements -> tracker: AdvancementTracker;
    pub(crate) fn adv_prog -> prog: Advancements;
}

#[cfg(test)]
mod command_world_store_tests {
    use super::*;

    #[test]
    fn clear_all_resets_rules_scoreboard_entity_data_and_advancements() {
        let store = CommandWorldStore::default();
        {
            let mut rules = store.rules.lock_unpoison();
            rules.sched_fns.push(("test:fn".to_owned(), 10));
            rules.forceloaded.insert((1, 2));
            rules.gamerules.insert("maxCommandChainLength", 7);
        }
        {
            let mut meta = store.scoreboard_meta.lock_unpoison();
            meta.objective_auto_update.insert("obj".to_owned(), true);
            meta.team_death_message_visibilities
                .insert("red".to_owned(), "never".to_owned());
        }
        {
            let mut ed = store.entity_data.lock_unpoison();
            ed.tags.entry_entity_or_default(42).insert("tag".to_owned());
            ed.effect_hidden_particles.insert((42, 1));
        }
        {
            let mut adv = store.advancements.lock_unpoison();
            adv.done
                .entry("steve".to_owned())
                .or_default()
                .insert("minecraft:story/root".to_owned());
        }

        store.clear_all();

        let rules = store.rules.lock_unpoison();
        assert!(rules.sched_fns.is_empty());
        assert!(rules.forceloaded.is_empty());
        assert_eq!(rules.gamerules.get("maxCommandChainLength"), Some(&65536));
        drop(rules);
        assert!(store
            .scoreboard_meta
            .lock_unpoison()
            .objective_auto_update
            .is_empty());
        assert!(store
            .scoreboard_meta
            .lock_unpoison()
            .team_death_message_visibilities
            .is_empty());
        assert!(store.entity_data.lock_unpoison().tags.is_empty());
        assert!(store
            .entity_data
            .lock_unpoison()
            .effect_hidden_particles
            .is_empty());
        assert!(store.advancements.lock_unpoison().done.is_empty());
    }
}
