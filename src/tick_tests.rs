use super::*;
use effect_tests::client_pair;

/// Fixed light/biome samples let the test exercise the production spawn-at-cell
/// insertion path with real block/fluid placement and deterministic rule draws.
struct P02SpawnQueries {
    y: i32,
    biome: &'static str,
    water: bool,
    clay: bool,
    dark: bool,
}

impl OverworldSpawnQueries for P02SpawnQueries {
    fn is_peaceful(&self) -> bool { false }
    fn spawn_is_spawner(&self) -> bool { false }
    fn ignores_light_requirements(&self) -> bool { false }
    fn is_world_gen(&self) -> bool { false }
    fn biome_id(&self, _: NaturalSpawnPos) -> Option<String> { Some(self.biome.to_owned()) }
    fn block_id(&self, pos: NaturalSpawnPos) -> &str {
        if pos.y == self.y - 1 {
            if self.clay { "minecraft:clay" } else if self.water { "minecraft:water" } else { "minecraft:stone" }
        } else if self.water && (pos.y == self.y || pos.y == self.y + 1) {
            "minecraft:water"
        } else {
            "minecraft:air"
        }
    }
    fn block_in_tag(&self, pos: NaturalSpawnPos, tag: &str) -> bool {
        self.clay && pos.y == self.y - 1 && tag == "minecraft:axolotls_spawnable_on"
    }
    fn fluid_is_water(&self, pos: NaturalSpawnPos) -> bool {
        self.block_id(pos) == "minecraft:water"
    }
    fn is_valid_spawn(&self, pos: NaturalSpawnPos) -> bool {
        !self.water && pos.y == self.y - 1
    }
    fn sky_light(&self, _: NaturalSpawnPos) -> i32 { if self.dark { 0 } else { 15 } }
    fn block_light(&self, _: NaturalSpawnPos) -> i32 { if self.dark { 0 } else { 15 } }
    fn sky_darken(&self) -> i32 { 0 }
    fn thundering(&self) -> bool { false }
    fn moon_brightness(&self) -> f32 { 0.0 }
    fn sea_level(&self) -> i32 { 63 }
    fn is_halloween(&self) -> bool { false }
    fn world_seed(&self) -> u64 { 1 }
}

struct P02ZeroDraws;

impl OverworldSpawnDraws for P02ZeroDraws {
    fn next_int(&mut self, _: i32) -> i32 { 0 }
    fn next_f32(&mut self) -> f32 { 0.0 }
    fn next_bool(&mut self) -> bool { false }
}

struct P02SpawnFlagRestore(u8, u8);

impl P02SpawnFlagRestore {
    fn enable() -> Self {
        Self(
            GR_MOB_SPAWNING.swap(1, Ordering::Relaxed),
            DIFFICULTY.swap(1, Ordering::Relaxed),
        )
    }
}

impl std::ops::Drop for P02SpawnFlagRestore {
    fn drop(&mut self) {
        GR_MOB_SPAWNING.store(self.0, Ordering::Relaxed);
        DIFFICULTY.store(self.1, Ordering::Relaxed);
    }
}

fn p02_biome_row(biome: &str, category: &str, mob: &str) -> feature::SpawnerData {
    let entries = feature::spawners_for(biome, category).expect("pinned Vanilla spawner table");
    let entry = entries.iter().find(|entry| entry.kind == mob)
        .unwrap_or_else(|| panic!("missing {mob} in {biome}/{category}"));
    assert_eq!(choose_nightly_spawner(std::slice::from_ref(entry)).unwrap().kind, mob);
    entry.clone()
}

#[cfg(megu_vanilla_data)]
#[test]
fn p02_end_biome_weighted_enderman_reaches_live_entity_registry() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();
    let _flags = P02SpawnFlagRestore::enable();
    for biome in [
        "minecraft:the_end", "minecraft:end_highlands", "minecraft:end_midlands",
        "minecraft:small_end_islands", "minecraft:end_barrens",
    ] {
        let entry = p02_biome_row(biome, "monster", "minecraft:enderman");
        assert_eq!(OverworldSpawnMob::from_id(&entry.kind), Some(OverworldSpawnMob::Enderman));
    }
    let (x, y, z) = (80_000, 100, 80_010);
    set_block_dim(DimId::End, x, y - 1, z, name_to_state("end_stone").unwrap());
    set_block_dim(DimId::End, x, y, z, name_to_state("air").unwrap());
    set_block_dim(DimId::End, x, y + 1, z, name_to_state("air").unwrap());
    assert!(live_end_spawn_attempt(x, y, z, 7, usize::MAX));
    assert!(mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|mob| {
        mob.dim == DimId::End && mob.etype == entity_spec_by_name("enderman").unwrap().id
    }));
}

#[cfg(megu_vanilla_data)]
#[test]
fn p02_water_biome_rows_spawn_in_water_and_reject_dry_cells() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();
    let _flags = P02SpawnFlagRestore::enable();
    let water = name_to_state("water").unwrap();
    let air = name_to_state("air").unwrap();
    for (i, (biome, category, mob, cap_category)) in [
        ("minecraft:cold_ocean", "water_ambient", "minecraft:cod", MobCategory::WaterAmbient),
        ("minecraft:river", "water_ambient", "minecraft:salmon", MobCategory::WaterAmbient),
        ("minecraft:ocean", "water_creature", "minecraft:dolphin", MobCategory::WaterCreature),
        ("minecraft:ocean", "water_creature", "minecraft:squid", MobCategory::WaterCreature),
        ("minecraft:warm_ocean", "water_ambient", "minecraft:pufferfish", MobCategory::WaterAmbient),
        ("minecraft:warm_ocean", "water_ambient", "minecraft:tropical_fish", MobCategory::WaterAmbient),
    ].into_iter().enumerate() {
        let entry = p02_biome_row(biome, category, mob);
        let pos = NaturalSpawnPos { x: 80_100 + i as i32 * 4, y: 55, z: 80_010 };
        for y in (pos.y - 1)..=(pos.y + 1) {
            set_block_dim(DimId::Overworld, pos.x, y, pos.z, water);
        }
        let queries = P02SpawnQueries { y: pos.y, biome, water: true, clay: false, dark: true };
        assert!(live_underground_spawn_attempt(cap_category, &entry, pos, usize::MAX, &queries, &mut P02ZeroDraws),
                "{mob} should spawn in submerged {biome}");
        set_block_dim(DimId::Overworld, pos.x, pos.y, pos.z, air);
        assert!(!live_underground_spawn_attempt(cap_category, &entry, pos, usize::MAX, &queries, &mut P02ZeroDraws),
                "{mob} must reject dry spawn cells");
        assert!(mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|entity| {
            entity.dim == DimId::Overworld && entity.etype == entity_spec_by_name(mob).unwrap().id
        }));
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn p02_underground_bat_glow_squid_and_lush_axolotl_require_valid_sites() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();
    let _flags = P02SpawnFlagRestore::enable();
    let water = name_to_state("water").unwrap();
    let air = name_to_state("air").unwrap();
    let clay = name_to_state("clay").unwrap();
    let stone = name_to_state("stone").unwrap();
    for (i, (biome, category, mob, cap_category, y, is_water, is_clay)) in [
        ("minecraft:plains", "ambient", "minecraft:bat", MobCategory::Ambient, 20, false, false),
        ("minecraft:plains", "underground_water_creature", "minecraft:glow_squid", MobCategory::UndergroundWaterCreature, 20, true, false),
        ("minecraft:lush_caves", "axolotls", "minecraft:axolotl", MobCategory::Axolotls, 20, true, true),
        ("minecraft:lush_caves", "water_ambient", "minecraft:tropical_fish", MobCategory::WaterAmbient, 20, true, false),
    ].into_iter().enumerate() {
        let entry = p02_biome_row(biome, category, mob);
        let pos = NaturalSpawnPos { x: 80_200 + i as i32 * 4, y, z: 80_010 };
        set_block_dim(DimId::Overworld, pos.x, y - 1, pos.z, if is_clay { clay } else if is_water { water } else { stone });
        set_block_dim(DimId::Overworld, pos.x, y, pos.z, if is_water { water } else { air });
        set_block_dim(DimId::Overworld, pos.x, y + 1, pos.z, if is_water { water } else { air });
        let mut queries = P02SpawnQueries { y, biome, water: is_water, clay: is_clay, dark: true };
        assert!(live_underground_spawn_attempt(cap_category, &entry, pos, usize::MAX, &queries, &mut P02ZeroDraws),
                "{mob} should spawn in its dark underground habitat");
        if mob == "minecraft:axolotl" {
            set_block_dim(DimId::Overworld, pos.x, y - 1, pos.z, stone);
            queries.clay = false;
        } else if is_water {
            set_block_dim(DimId::Overworld, pos.x, y, pos.z, air);
        } else {
            queries.dark = false;
        }
        assert!(!live_underground_spawn_attempt(cap_category, &entry, pos, usize::MAX, &queries, &mut P02ZeroDraws),
                "{mob} must reject invalid underground habitat");
    }
}

#[test]
fn combat_enchantment_targets_and_critical_gates_follow_vanilla_sets() {
    let _guard = crate::world_guard();
    for name in ["husk", "drowned", "wither", "phantom", "zombie_horse"] {
        assert!(enchantment_targets_undead(name_to_etype(name).unwrap()), "{name}");
    }
    for name in ["cave_spider", "silverfish", "endermite", "bee"] {
        assert!(enchantment_targets_arthropod(name_to_etype(name).unwrap()), "{name}");
    }
    let cow = name_to_etype("cow").unwrap();
    assert!(!enchantment_targets_undead(cow));
    assert!(!enchantment_targets_arthropod(cow));

    let can_crit = |charge, grounded, falling, elytra, sprinting, water, climbable, blind| {
        melee_critical_allowed(
            charge, grounded, falling, elytra, sprinting, water, climbable, blind,
        )
    };
    assert!(can_crit(0.91, false, true, false, false, false, false, false));
    assert!(!can_crit(0.90, false, true, false, false, false, false, false));
    assert!(!can_crit(1.0, true, true, false, false, false, false, false));
    assert!(!can_crit(1.0, false, true, false, true, false, false, false));
    // Gliding does not bar a crit in 1.21.1 (`Player.attack` has no `fallFlying`
    // term), so this row is the legal elytra crit.
    assert!(can_crit(1.0, false, true, true, false, false, false, false));
    assert!(!can_crit(1.0, false, true, false, false, true, false, false));
    assert!(!can_crit(1.0, false, true, false, false, false, true, false));
    assert!(!can_crit(1.0, false, true, false, false, false, false, true));
    assert_eq!(fire_aspect_duration_ticks(1), server_ticks(80) as i32);
    assert_eq!(fire_tick_update(80, 20, false), (79, true));
    assert_eq!(fire_tick_update(80, 20, true), (79, false));
    assert_eq!(fire_tick_update(0, 20, false), (0, false));
}

/// Isolate the mutable entity and crop registries for round-trip regression tests.
///
/// The entity half reuses the loader's own [`WorldOwnedEntityState`]: the
/// pools a save load replaces are exactly the pools a test must restore, so a
/// test that forgets a local reset (the XP orb append was the proven leak)
/// cannot strand rows in the next test. `crops` and `next_eid` are live runtime
/// state outside that owner and stay explicit here.
struct RuntimeRegistrySnapshot {
    entities: WorldOwnedEntityState,
    crops: HashMap<DimBlockPos, u8>,
    next_eid: i32,
}

impl RuntimeRegistrySnapshot {
    fn take() -> Self {
        Self {
            entities: WorldOwnedEntityState::take(),
            crops: std::mem::take(&mut *crops().lock().unwrap_or_else(|e| e.into_inner())),
            next_eid: NEXT_EID.load(Ordering::SeqCst),
        }
    }
}

impl std::ops::Drop for RuntimeRegistrySnapshot {
    fn drop(&mut self) {
        std::mem::take(&mut self.entities).restore();
        *crops().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.crops);
        NEXT_EID.store(self.next_eid, Ordering::SeqCst);
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn d1_nether_crop_growth_writes_only_its_dimension() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();
    let (x, y, z) = (0, 70, 0);
    set_block_dim(DimId::Overworld, x, y, z, 1);
    set_block_dim(DimId::Nether, x, y, z, 4278);
    crops().lock().unwrap_or_else(|e| e.into_inner()).insert((DimId::Nether, x, y, z), 0);

    // y ^ tick is zero here, so this crop is due immediately.
    grow_crops(y as u64, |_, _| true);

    assert_eq!(block_at_dim(DimId::Nether, x, y, z), 4279);
    assert_eq!(block_at_dim(DimId::Overworld, x, y, z), 1);
    assert_eq!(crops().lock().unwrap_or_else(|e| e.into_inner()).get(&(DimId::Nether, x, y, z)), Some(&1));
}

#[cfg(megu_vanilla_data)]
#[test]
fn d1_reload_saved_drop_eid_does_not_collide_with_mob() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();
    NEXT_EID.store(1000, Ordering::SeqCst);
    mobs().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(Mob {
        dim: DimId::Overworld,
        eid: 1001,
        uuid: [0; 16],
        etype: 22,
        pos: Mutex::new((0.5, 70.0, 0.5, 0.0, 0.0)),
        hp: Mutex::new(10.0),
        last_hit: Mutex::new(Instant::now()),
        hurt_at: Mutex::new(Instant::now()),
        last_hurt_tick: Mutex::new(None),
        vel: Mutex::new([0.0; 3]),
        fuse: Mutex::new(0),
        fire_ticks: Mutex::new(0),
        love: Mutex::new(0),
        air: Mutex::new(300),
    }));
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 1000,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        item: name_to_item("stone").unwrap(),
        cnt: 1,
        comps: Vec::new(),
        age: 0,
        target: None,
        thrower: None,
    });
    let mut saved = Vec::new();
    save_world_into(&mut saved);
    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    NEXT_EID.store(1000, Ordering::SeqCst);

    load_world_from(&saved).unwrap();
    let mob_ids: Vec<i32> = mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|m| m.eid).collect();
    let drop_ids: Vec<i32> = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| d.eid).collect();
    assert_eq!(mob_ids.len(), 1);
    assert_eq!(drop_ids, [1000]);
    assert_ne!(mob_ids[0], drop_ids[0]);
    assert!(NEXT_EID.load(Ordering::SeqCst) > mob_ids[0].max(drop_ids[0]));
}

/// The disk save the server runs lands in `MEGU_OVERLAY_DIR`, never in the working directory.
///
/// Isolated parallel test children keep the parent's cwd — they must, or `assets/` and
/// `datapacks/` stop resolving — so a cwd-anchored overlay makes sibling children rotate the same
/// `world_overlay.bin.bak*` chain, and no in-process mutex can serialize that. `run_isolated_child`
/// pins the variable per child; this proves the pin reaches the production save path
/// (`save_world` → `world_save_dir`), not only the resolver the unit tests cover.
#[test]
fn save_world_writes_into_the_configured_overlay_dir_and_never_the_cwd() {
    let _guard = world_guard();
    let dir = std::env::temp_dir().join(format!("megu-overlay-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Every writer of the cwd overlay holds this same guard, so nothing else in this process can
    // create or remove it while the test runs — the sample is sound.
    let cwd_overlay = std::path::PathBuf::from(WORLD_FILE);
    let cwd_existed = cwd_overlay.exists();
    let state = name_to_state("stone").unwrap_or(1);
    let dir_text = dir.to_string_lossy().into_owned();

    crate::test_support::with_overlay_dir_env(Some(&dir_text), || {
        set_block_dim(DimId::Overworld, 40, 90, 40, state);
        save_world();

        let written = dim_overlay_path(&dir, DimId::Overworld);
        assert!(
            written.is_file(),
            "the configured overlay dir holds the save: {}",
            written.display()
        );
        // The snapshot index the save publishes beside the overlay follows the same base.
        assert!(
            world_snapshot_manifest_path(&dir).is_file(),
            "the snapshot manifest follows the overlay base"
        );
        assert_eq!(
            cwd_overlay.exists(),
            cwd_existed,
            "a pinned save must not write {WORLD_FILE} into the working directory"
        );
    });

    world().remove(&(DimId::Overworld, 40 >> 4, 40 >> 4));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A save load replaces the world-owned entity pools; it never appends to a
/// runtime that already holds a world. The old loader appended, so a single
/// save/load cycle doubled every pooled entity (the XP orb pool was the
/// measured case: repeated cycles reached tens of millions of orbs before the
/// gravity test even ran, and the retained payloads serialized the backlog).
#[cfg(megu_vanilla_data)]
#[test]
fn save_load_replaces_world_entity_pools_instead_of_appending() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let _runtime = RuntimeRegistrySnapshot::take();

    xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
        eid: 7001,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        val: 3,
        age: 0,
    });
    arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
        eid: 7002,
        owner: 1,
        x: 2.5,
        y: 70.0,
        z: 2.5,
        dx: 0.5,
        dy: 0.0,
        dz: 0.5,
        ttl: 200,
        dmg: 6.0,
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
    });
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 7003,
        x: 4.5,
        y: 70.0,
        z: 4.5,
        item: name_to_item("stone").unwrap(),
        cnt: 1,
        comps: Vec::new(),
        age: 0,
        target: None,
        thrower: None,
    });

    let mut payload = Vec::new();
    save_world_into(&mut payload);

    // Existing save tests clear the runtime before the first load; keep that
    // shape so the first cycle is not doing the replacement's work for it.
    xps().lock().unwrap_or_else(|e| e.into_inner()).clear();
    arrows().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    load_world_from(&payload).unwrap();
    assert_eq!(xps().lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
    assert_eq!(arrows().lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
    assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), 1);

    // Loading into the now-populated runtime must replace, not append. An
    // append-only loader doubles the pools on every cycle.
    for cycle in 0..3 {
        let mut next = Vec::new();
        save_world_into(&mut next);
        load_world_from(&next).unwrap();
        assert_eq!(
            xps().lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "xp orbs doubled on save/load cycle {cycle}"
        );
        assert_eq!(
            arrows().lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "arrows doubled on save/load cycle {cycle}"
        );
        assert_eq!(
            drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "drops doubled on save/load cycle {cycle}"
        );
    }
}

#[test]
fn gp2_saved_mob_dimensions_follow_legacy_record_order() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();

    WORLD_SEED.store(4242, Ordering::Relaxed);
    WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()).3 = 45.0;
    world_border().lock().unwrap_or_else(|e| e.into_inner()).center_x = 12.5;
    let pos = (0.5, 70.0, 0.5, 0.0, 0.0);
    for dim in DimId::ALL {
        assert!(insert_live_mob(22, dim, pos, 10.0, None));
    }
    let mut saved = Vec::new();
    save_world_into(&mut saved);
    let (without_seed, seed) = read_world_seed_footer(&saved).unwrap();
    assert_eq!(seed, Some(4242));
    let (legacy, dimensions) = read_mob_dimensions_footer(without_seed).unwrap();
    assert_eq!(dimensions, DimId::ALL);
    for (payload, expected) in [
        (saved.as_slice(), DimId::ALL),
        (legacy, [DimId::Overworld; 3]),
    ] {
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()).3 = 0.0;
        *world_border().lock().unwrap_or_else(|e| e.into_inner()) = WorldBorderState::default();
        load_world_from(payload).unwrap();
        let actual: Vec<_> = mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|mob| mob.dim).collect();
        assert_eq!(actual, expected);
        assert_eq!(world_border().lock().unwrap_or_else(|e| e.into_inner()).center_x, 12.5);
        assert_eq!(WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()).3, 45.0);
    }
}

#[test]
fn gp2_mismatched_mob_dimension_footer_does_not_apply_overlay() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    let chunk: DimChunkKey = (DimId::Overworld, 2, 3);
    let cell = local_idx(32, 70, 48);
    let mut payload = Vec::new();
    write_varint(&mut payload, 1);
    payload.extend_from_slice(&chunk.1.to_be_bytes());
    payload.extend_from_slice(&chunk.2.to_be_bytes());
    write_varint(&mut payload, 1);
    payload.extend_from_slice(&cell.to_be_bytes());
    write_varint(&mut payload, 1);
    payload.extend_from_slice(b"MET4");
    write_varint(&mut payload, 0);
    append_mob_dimensions_footer(&mut payload, &[DimId::Nether]);

    assert_eq!(
        load_world_from(&payload),
        Err("mob dimension count does not match mob records")
    );
    assert!(!world().contains_key(&chunk));
}

#[cfg(megu_vanilla_data)]
#[test]
fn d1_player_fluid_checks_use_nether_blocks() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _world = WorldSnapshot::take();
    let (y, z) = (60, 0);
    // A crouched player's eyes at y+1.27 are below source water at y+1.
    set_block_dim(DimId::Nether, 8, y + 1, z, 80);
    set_block_dim(DimId::Overworld, 8, y + 1, z, 1);
    // Lava intersects the player's feet in the Nether only.
    set_block_dim(DimId::Nether, 16, y, z, 96);
    set_block_dim(DimId::Overworld, 16, y, z, 1);

    assert!(player_drowning_submerged(DimId::Nether, 8.5, y as f64, 0.5, true, false));
    assert!(!player_drowning_submerged(DimId::Overworld, 8.5, y as f64, 0.5, true, false));
    assert!(player_in_lava(DimId::Nether, 16.5, y as f64, 0.5, false, false));
    assert!(!player_in_lava(DimId::Overworld, 16.5, y as f64, 0.5, false, false));
}

#[test]
fn m2_crafting_log_to_planks_uses_item_registry_ids() {
    let _guard = crate::world_guard();
    for (log, plank) in [
        ("oak_log", "oak_planks"),
        ("spruce_log", "spruce_planks"),
        ("birch_log", "birch_planks"),
        ("jungle_log", "jungle_planks"),
        ("acacia_log", "acacia_planks"),
        ("cherry_log", "cherry_planks"),
        ("dark_oak_log", "dark_oak_planks"),
        ("mangrove_log", "mangrove_planks"),
        ("bamboo_block", "bamboo_planks"),
        ("crimson_stem", "crimson_planks"),
        ("warped_stem", "warped_planks"),
    ] {
        let log_id = name_to_item(log).unwrap();
        let plank_id = name_to_item(plank).unwrap();
        // Vanilla yields 4 planks per log but only 2 per bamboo block.
        let want = if log == "bamboo_block" { 2 } else { 4 };
        assert_eq!(planks_yield_for_log(log_id), Some((plank_id, want)), "{log}");
        assert!(tag_planks(plank_id), "{plank}");
        let grid = HashMap::from([(1i16, (log_id, 1u8, Vec::new()))]);
        assert_eq!(craft_result(&grid), Some((plank_id, want, Vec::new())), "{log}");
    }
    assert!(!tag_planks(name_to_item("tuff_wall").unwrap()));
}

#[test]
fn m2_join_game_uses_actual_player_entity_id() {
    let first = join_game(DimId::Overworld, 1, 41);
    let second = join_game(DimId::Overworld, 1, 42);
    assert_eq!(i32::from_be_bytes(first[..4].try_into().unwrap()), 41);
    assert_eq!(i32::from_be_bytes(second[..4].try_into().unwrap()), 42);
    assert_eq!(first[4..], second[4..]);
}

#[cfg(megu_vanilla_data)]
#[test]
fn generated_fluid_handoff_matches_native_proto_unpack() {
    fn ticks(text: &str) -> Vec<scheduled_ticks::ScheduledTick> {
        text.split(';')
            .filter(|v| !v.is_empty())
            .map(|v| {
                let a: Vec<_> = v.split(',').collect();
                assert_eq!(a.len(), 7);
                assert_eq!(a[5], "NORMAL");
                scheduled_ticks::ScheduledTick {
                    pos: (
                        a[1].parse().unwrap(),
                        a[2].parse().unwrap(),
                        a[3].parse().unwrap(),
                    ),
                    block: match a[0] {
                        "W" => 0,
                        "L" => 2,
                        _ => panic!("unknown native identity"),
                    },
                    due: a[4].parse().unwrap(),
                    priority: 0,
                    sub_order: a[6].parse().unwrap(),
                }
            })
            .collect()
    }
    fn schedule_live(
        owner: &mut GeneratedFluidOwner,
        events: Vec<scheduled_ticks::ScheduledTick>,
        now: i64,
    ) {
        for t in events {
            assert_eq!(t.due, now);
            owner.schedule(
                t.pos,
                flowing_fluid::Fluid {
                    kind: if t.block == 0 {
                        flowing_fluid::Kind::Water
                    } else {
                        flowing_fluid::Kind::Lava
                    },
                    level: 0,
                },
                now,
                true,
            );
        }
    }
    fn render(events: Vec<scheduled_ticks::ScheduledTick>) -> String {
        events
            .into_iter()
            .map(|t| {
                assert_eq!(t.priority, 0);
                format!(
                    "{},{},{},{},{},NORMAL,{}",
                    match t.block {
                        0 => "W",
                        2 => "L",
                        _ => panic!("unknown delivered identity"),
                    },
                    t.pos.0,
                    t.pos.1,
                    t.pos.2,
                    t.due,
                    t.sub_order
                )
            })
            .collect::<Vec<_>>()
            .join(";")
    }
    let mut cases = 0;
    for row in include_str!("../tests/data/proto_tick_1211.tsv").lines() {
        let a: Vec<_> = row.split('\t').collect();
        assert_eq!(a.len(), 8);
        let now: i64 = a[1].parse().unwrap();
        let limit: usize = a[2].parse().unwrap();
        let cold: HashSet<_> = a[3]
            .split(';')
            .filter(|v| !v.is_empty())
            .map(|v| {
                let (x, z) = v.split_once(',').unwrap();
                (x.parse::<i32>().unwrap(), z.parse::<i32>().unwrap())
            })
            .collect();
        let mut owner = GeneratedFluidOwner::new();
        schedule_live(&mut owner, ticks(a[4]), now);
        let pending: Vec<_> = ticks(a[5])
            .into_iter()
            .map(|t| {
                assert_eq!(t.due, 0);
                (t.pos, t.block)
            })
            .collect();
        owner.unpack_generated(pending.clone(), now);
        for (p, _) in pending {
            assert!(owner.owned.contains(&p), "generated fluid ownership {p:?}");
        }
        schedule_live(&mut owner, ticks(a[6]), now);
        if cases % 3 == 2 {
            let mut bytes = Vec::new();
            owner.queue.encode(&mut bytes);
            let mut input = bytes.as_slice();
            owner.queue = scheduled_ticks::ScheduledTicks::decode(&mut input).unwrap();
            assert!(input.is_empty());
        }
        let first = render(owner.queue.collect(now, limit, |c| !cold.contains(&c)));
        let second = render(owner.queue.collect(now + 1, limit, |_| true));
        assert_eq!(
            format!("{first}|{second}"),
            a[7],
            "actual native proto unpack -> LevelTicks callback, case {} (not fluid physics)",
            a[0]
        );
        cases += 1;
    }
    assert_eq!(cases, 18);
}

#[test]
fn generated_dispatchers_unpack_the_published_generator_queues() {
    let _world_guard = world_guard();
    let _gen_guard = worldgen::lock_gen_for_tests();
    let is_parent = std::env::var_os("MEGU_GENERATED_DISPATCH_CHILD").as_deref()
        != Some(std::ffi::OsStr::new("1"));
    let epoch = worldgen::generation_seq();
    if is_parent {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tick_tests::generated_dispatchers_unpack_the_published_generator_queues",
                "--test-threads=1",
            ])
            .env("MEGU_GENERATED_DISPATCH_CHILD", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let output = child.wait_with_output().unwrap();
                panic!(
                    "isolated dispatcher fixture timed out: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "isolated dispatcher fixture failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed; 0 ignored;"),
            "isolated dispatcher test did not execute"
        );
    } else {
        generated_dispatcher_fixture();
    }
    if is_parent {
        assert_eq!(worldgen::generation_seq(),epoch,"dispatcher fixture changed the parent generator; even restoring world maps leaves real generation active in later tick tests");
    }
}

#[cfg(megu_vanilla_data)]
// Gen initialization is process-global and cannot be undone by WorldSnapshot.
// Keep this fixture in the child; otherwise later cadence tests generate terrain.
fn generated_dispatcher_fixture() {
    struct TickTime(u64);
    impl std::ops::Drop for TickTime {
        fn drop(&mut self) {
            TICK_IDX.store(self.0, Ordering::Relaxed);
        }
    }
    let _time = TickTime(TICK_IDX.load(Ordering::Relaxed));
    let _snapshot = WorldSnapshot::take();
    assert!(worldgen::init(0, name_to_state));
    set_test_region(HashSet::new(), HashSet::new());
    let row: Vec<_> = include_str!("../tests/data/proto_tick_1211.tsv")
        .lines()
        .next()
        .unwrap()
        .split('\t')
        .collect();
    assert_eq!(row[0], "0");
    assert!(row[3].is_empty() && row[4].is_empty() && row[6].is_empty());
    let now: i64 = row[1].parse().unwrap();
    TICK_IDX.store(now as u64, Ordering::Relaxed);
    let reg = crate::block_registry::breg().unwrap();
    for fluid in [true, false] {
        // Native W/L are opaque identities here. Real registry leaf identities
        // exercise the block dispatcher; ineligible chunks prevent physics.
        let ids = if fluid {
            [0, 2]
        } else {
            [
                reg.state_of("minecraft:oak_leaves", None),
                reg.state_of("minecraft:birch_leaves", None),
            ]
        };
        worldgen::with_gen(|g| {
            for entry in row[5].split(';') {
                let a: Vec<_> = entry.split(',').collect();
                let p = (
                    a[1].parse().unwrap(),
                    a[2].parse().unwrap(),
                    a[3].parse().unwrap(),
                );
                let id = ids[usize::from(a[0] == "L")];
                if fluid {
                    g.schedule_generated_fluid(p, id);
                } else {
                    g.schedule_generated_leaf(p, id);
                }
            }
        })
        .unwrap();
        let events = if fluid {
            let pending = worldgen::with_gen(|g| g.generated_fluid_ticks()).unwrap();
            assert!(!pending.is_empty());
            for _ in 0..2 {
                let mut payload = Vec::new();
                with_save_guard(|| save_world_into(&mut payload));
                let (payload, _) = read_world_seed_footer(&payload).expect("decode the seed footer");
                let saved = tick_persistence::TickState::read(payload)
                    .expect("decode the tick footer")
                    .expect("save includes a tick footer");
                assert_eq!(
                    saved.generated_fluids, pending,
                    "save includes the pending fluids"
                );
                assert_eq!(
                    worldgen::with_gen(|g| g.generated_fluid_ticks()).unwrap(),
                    pending,
                    "saving must leave generated fluids available for live intake"
                );
            }
            generated_fluid_tick();
            assert!(
                worldgen::take_generated_fluid_ticks().is_empty(),
                "dispatcher did not drain published fluids"
            );
            GENERATED_FLUID_OWNER
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .queue
                .collect(now, 65536, |_| true)
        } else {
            scheduled_block_tick();
            assert!(
                worldgen::take_generated_leaf_ticks().is_empty(),
                "dispatcher did not drain published leaves"
            );
            block_ticks().lock().unwrap_or_else(|e| e.into_inner()).collect(now, 65536, |_| true)
        };
        let text = events
            .into_iter()
            .map(|t| {
                assert_eq!(t.priority, 0);
                let label = if t.block == ids[0] {
                    "W"
                } else {
                    assert_eq!(t.block, ids[1]);
                    "L"
                };
                format!(
                    "{label},{},{},{},{},NORMAL,{}",
                    t.pos.0, t.pos.1, t.pos.2, t.due, t.sub_order
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(
            text,
            row[7].split_once('|').unwrap().0,
            "native collector metadata through production dispatcher; fluid={fluid}"
        );
    }
}

/// `adv_event` used to build its (lazily initialized) event index while holding the
/// advancement map's own lock, whose initializer locks that same non-reentrant mutex:
/// the first call deadlocked the server and chunk streaming stopped after eight packets.
/// The failure mode is a hang, so the call runs on another thread and the test fails
/// (rather than hanging) if it does not return.
#[test]
fn adv_event_returns_with_a_loaded_advancement_set() {
    let _guard = crate::world_guard();
    advancements().lock().unwrap_or_else(|e| e.into_inner()).insert(
        "test:ping".to_string(),
        Advancement {
            title: "ping".to_string(),
            criteria: vec![("crit".to_string(), "tick".to_string(), None)],
        },
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        adv_event("GuardTester", "tick", None);
        adv_event("GuardTester", "tick", None); // the index is built by now
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok(),
        "adv_event did not return: the event index build deadlocks on the advancement map"
    );
    advancements().lock().unwrap_or_else(|e| e.into_inner()).remove("test:ping");
    adv_prog().lock().unwrap_or_else(|e| e.into_inner()).remove("GuardTester");
    adv_done().lock().unwrap_or_else(|e| e.into_inner()).remove("GuardTester");
}

/// Captures the globals a world test mutates and restores them when dropped, so a failing assertion
/// cannot leak them into a later test. A leaked hot set was the eight-thread flake: the pins made it
/// deterministic for one test, but a panic on the straight-line restore left it polluted for the
/// next one. Dropping this guard runs the restore on every unwind path.
struct WorldSnapshot {
    world: HashMap<DimChunkKey, HashMap<u32, u32>>,
    falling: Vec<Fall>,
    drops: Vec<Drop>,
    clients: Vec<Arc<Client>>,
    forced: HashSet<(i32, i32)>,
    region: crate::RegionSets,
    scheduled_blocks: scheduled_ticks::ScheduledTicks,
    generated_fluids: Option<GeneratedFluidOwner>,
    pending_block_loot: HashMap<DimBlockPos, PendingBlockLoot>,
    generated_leaves: Vec<worldgen::GeneratedTick>,
    generation_effects: worldgen::GenerationEffectsIsolationSnapshot,
    gen_seq: u64,
}
impl WorldSnapshot {
    fn take() -> WorldSnapshot {
        // One store per statement: a guard written into the struct literal below would live
        // until the whole snapshot is built, parking every store at once.
        let world = world().take_all();
        let falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
        let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        let region = {
            let region = test_region();
            set_test_region(HashSet::new(), HashSet::new());
            region
        };
        let scheduled_blocks = std::mem::replace(
            &mut *block_ticks().lock().unwrap_or_else(|e| e.into_inner()),
            scheduled_ticks::ScheduledTicks::new(),
        );
        let generated_fluids = GENERATED_FLUID_OWNER.get().map(|owner| {
            std::mem::replace(&mut *owner.lock().unwrap_or_else(|e| e.into_inner()), GeneratedFluidOwner::new())
        });
        let pending_block_loot = std::mem::take(&mut *pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()));
        // Park the worldgen leaf backlog alongside `block_ticks`: the next
        // `scheduled_block_tick` unpacks every pending generated tick, and a backlog
        // accumulated by earlier tests turns an ordinary falling-booking drain into a
        // chunk-generation storm. The generator keeps the drained half parked for the
        // snapshot's lifetime so the test runs against a clean scheduled-tick queue.
        let generated_leaves = worldgen::take_generated_leaf_ticks();
        let generation_effects = worldgen::take_generation_effects_for_isolation();
        let gen_seq = worldgen::generation_seq();
        WorldSnapshot {
            world,
            falling,
            drops,
            clients,
            forced,
            region,
            scheduled_blocks,
            generated_fluids,
            pending_block_loot,
            generated_leaves,
            generation_effects,
            gen_seq,
        }
    }
}
impl std::ops::Drop for WorldSnapshot {
    fn drop(&mut self) {
        // Poison-tolerant: an assertion that fails while holding one of these mutexes poisons it, and
        // `unwrap()` here would panic inside a destructor -- a double panic aborts the whole test
        // binary and skips the restore, the opposite of what this guard is for.
        world().restore_all(std::mem::take(&mut self.world));
        *falling().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.falling);
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.drops);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.clients);
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.forced);
        set_test_region(self.region.0.clone(), self.region.1.clone());
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::replace(
            &mut self.scheduled_blocks,
            scheduled_ticks::ScheduledTicks::new(),
        );
        if let Some(owner) = GENERATED_FLUID_OWNER.get() {
            *owner.lock().unwrap_or_else(|e| e.into_inner()) = self
                .generated_fluids
                .take()
                .unwrap_or_else(GeneratedFluidOwner::new);
        }
        *pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()) =
            std::mem::take(&mut self.pending_block_loot);
        // Return the parked leaf backlog to the generator it was drained from. A re-`init`
        // bumps `generation_seq` and swaps the published queues, so leaves parked under a
        // different generator are dropped rather than queued into a world they never
        // belonged to.
        let same_generation = worldgen::generation_seq() == self.gen_seq;
        let leaves = std::mem::take(&mut self.generated_leaves);
        if !leaves.is_empty() && same_generation {
            worldgen::with_gen(|g| g.append_generated_ticks(leaves, vec![]));
        }
        if same_generation {
            worldgen::restore_generation_effects_for_isolation(std::mem::replace(
                &mut self.generation_effects,
                worldgen::GenerationEffectsIsolationSnapshot::empty(),
            ));
        }
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn fragile_support_loss_drops_torches_and_lanterns_exactly_once() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::from([(0, 0)]));
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);
    let wall_torch = reg.with_prop(
        reg.state_of("minecraft:wall_torch", None), "facing", "north",
    );
    let lantern = reg.with_prop(
        reg.state_of("minecraft:lantern", None), "hanging", "true",
    );
    let cases = [
        ((3, 230, 3), (3, 229, 3), reg.state_of("minecraft:torch", None)),
        ((7, 230, 3), (7, 230, 4), wall_torch),
        ((11, 230, 3), (11, 231, 3), lantern),
    ];
    for (block, support, state) in cases {
        assert!(reg.block_drop(state).is_some(),
            "supported fragile family must have a known drop");
        set_block(support.0, support.1, support.2, stone);
        set_block(block.0, block.1, block.2, state);
        assert_eq!(block_at(block.0, block.1, block.2), state);
        // Removing an unrelated side does not break an attached block.
        let unrelated = (block.0 + 1, block.1, block.2);
        set_block(unrelated.0, unrelated.1, unrelated.2, air);
        assert_eq!(block_at(block.0, block.1, block.2), state);
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        set_block(support.0, support.1, support.2, air);
        assert_eq!(block_at(block.0, block.1, block.2), air,
            "support loss must clear the fragile block");
        assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), before + 1,
            "exactly one drop from the detached block");
        let last_item = drops().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().item;
        assert_eq!(last_item, reg.block_drop(state).unwrap());
        set_block(support.0, support.1, support.2, air);
        assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), before + 1,
            "repeated notifications must not duplicate drops");
    }
}

#[test]
fn fragile_direction_matching_is_not_just_any_air_neighbor() {
    let _guard = crate::world_guard();
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let stone = reg.state_of("minecraft:stone", None);
    let floor = reg.state_of("minecraft:torch", None);
    let wall = reg.with_prop(reg.state_of("minecraft:wall_torch", None), "facing", "north");
    let hanging = reg.with_prop(reg.state_of("minecraft:lantern", None), "hanging", "true");
    assert!(reg.fragile_loses_support(floor, 0, air));
    assert!(!reg.fragile_loses_support(floor, 1, air));
    assert!(!reg.fragile_loses_support(floor, 0, stone));
    assert!(reg.fragile_loses_support(wall, 3, air));
    assert!(!reg.fragile_loses_support(wall, 2, air));
    assert!(reg.fragile_loses_support(hanging, 1, air));
    assert!(!reg.fragile_loses_support(hanging, 0, air));
    assert!(!reg.fragile_loses_support(stone, 0, air));
}

#[test]
fn multiway_wall_post_and_compatible_fence_pane_connections() {
    let _guard = crate::world_guard();
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let stone = reg.state_of("minecraft:stone", None);
    let waterlogged = reg.with_prop(
        reg.state_of("minecraft:cobblestone_wall", None), "waterlogged", "true",
    );
    let north = reg.wall_after_full_neighbor(waterlogged, stone, air, 2).unwrap();
    assert_eq!(reg.get_prop(north, "north").as_deref(), Some("low"));
    assert_eq!(reg.get_prop(north, "up").as_deref(), Some("true"));
    let straight = reg.wall_after_full_neighbor(north, stone, air, 3).unwrap();
    assert_eq!(reg.get_prop(straight, "south").as_deref(), Some("low"));
    assert_eq!(reg.get_prop(straight, "up").as_deref(), Some("false"));
    let tee = reg.wall_after_full_neighbor(straight, stone, air, 5).unwrap();
    assert_eq!(reg.get_prop(tee, "east").as_deref(), Some("low"));
    assert_eq!(reg.get_prop(tee, "up").as_deref(), Some("true"));
    let straight_again = reg.wall_after_full_neighbor(tee, air, air, 5).unwrap();
    assert_eq!(straight_again, straight, "T junction disconnect restores straight wall");
    assert_eq!(reg.get_prop(straight_again, "waterlogged").as_deref(), Some("true"));
    assert_eq!(
        reg.wall_after_full_neighbor(straight_again, air, air, 3).unwrap(),
        north,
        "single-arm wall must keep its post"
    );

    let fence = reg.state_of("minecraft:oak_fence", None);
    let spruce = reg.state_of("minecraft:spruce_fence", None);
    let nether = reg.state_of("minecraft:nether_brick_fence", None);
    let joined = reg.connection_after_neighbor(fence, spruce, air, 5).unwrap();
    assert_eq!(reg.get_prop(joined, "east").as_deref(), Some("true"));
    assert!(reg.connection_after_neighbor(fence, nether, air, 5).is_none());
    assert_eq!(
        reg.connection_after_neighbor(joined, air, air, 5).unwrap(),
        fence,
        "wood fence disconnect"
    );
    let pane = reg.state_of("minecraft:glass_pane", None);
    let bars = reg.state_of("minecraft:iron_bars", None);
    let joined = reg.connection_after_neighbor(pane, bars, air, 4).unwrap();
    assert_eq!(reg.get_prop(joined, "west").as_deref(), Some("true"));
    assert_eq!(
        reg.connection_after_neighbor(joined, air, air, 4).unwrap(),
        pane,
        "glass pane disconnect"
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn runtime_connected_shapes_connect_and_disconnect_with_waterlogged_retained() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
    set_test_region(HashSet::from([(0, 0)]), HashSet::from([(0, 0)]));
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);
    let fence = reg.state_of("minecraft:oak_fence", None);
    let pane = reg.with_prop(
        reg.state_of("minecraft:glass_pane", None), "waterlogged", "true",
    );
    let wall = reg.state_of("minecraft:cobblestone_wall", None);
    let p = (6, 220, 6);
    let east = (7, 220, 6);
    let west = (5, 220, 6);
    let north = (6, 220, 5);
    for (pos, state) in [(p, air), (east, fence), (west, pane),
        (north, wall), ((6, 221, 5), air)] {
        set_block(pos.0, pos.1, pos.2, state);
    }
    set_block(p.0, p.1, p.2, stone);
    assert_eq!(reg.get_prop(block_at(east.0, east.1, east.2), "west").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(block_at(west.0, west.1, west.2), "east").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(block_at(north.0, north.1, north.2), "south").as_deref(), Some("low"));
    set_block(p.0, p.1, p.2, air);
    assert_eq!(reg.get_prop(block_at(east.0, east.1, east.2), "west").as_deref(), Some("false"));
    assert_eq!(reg.get_prop(block_at(west.0, west.1, west.2), "east").as_deref(), Some("false"));
    assert_eq!(reg.get_prop(block_at(north.0, north.1, north.2), "south").as_deref(), Some("none"));
    assert_eq!(reg.get_prop(block_at(west.0, west.1, west.2), "waterlogged").as_deref(), Some("true"));
    // Re-applying the same state does not start an endless shape cascade.
    set_block(p.0, p.1, p.2, air);
    assert_eq!(reg.get_prop(block_at(west.0, west.1, west.2), "east").as_deref(), Some("false"));
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
}

#[cfg(megu_vanilla_data)]
#[test]
fn waterlogged_source_flows_on_fifth_game_tick_without_replacing_its_block() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);
    let pane = reg.with_prop(
        reg.state_of("minecraft:glass_pane", None), "waterlogged", "true",
    );
    let p = (6, 211, 6);
    let east = (7, 211, 6);
    assert!(waterlogged_source(pane));
    assert_eq!(reg.fluid_name(pane), "minecraft:water");
    {
        // Explicit closed chamber, so FluidReader never silently consults
        // unspecified generated terrain as a fixture input.
        let mut world = world().write(&(DimId::Overworld, 0, 0));
        let chunk = world.entry((DimId::Overworld, 0, 0)).or_default();
        for y in 210..=212 {
            for z in 2..=10 {
                for x in 2..=10 {
                    chunk.insert(local_idx(x, y, z), stone);
                }
            }
        }
        chunk.insert(local_idx(p.0, p.1, p.2), pane);
        chunk.insert(local_idx(east.0, east.1, east.2), air);
    }
    assert_eq!(
        flowing_fluid::Reader::cell(&mut FluidReader, p).unwrap(),
        flowing_fluid::Cell::Fluid(flowing_fluid::Fluid {
            kind: flowing_fluid::Kind::Water, level: 0,
        })
    );
    let mut owner = GeneratedFluidOwner::new();
    owner.schedule(
        p, flowing_fluid::Fluid { kind: flowing_fluid::Kind::Water, level: 0 },
        100, false,
    );
    let eligible = HashSet::from([(0, 0)]);
    owner.tick(104, &eligible).unwrap();
    assert_eq!(block_at(east.0, east.1, east.2), air,
        "waterlogged water must not flow before the 5-GT deadline");
    owner.tick(105, &eligible).unwrap();
    assert_eq!(block_at(p.0, p.1, p.2), pane,
        "the fluid source must not destroy its waterlogged block");
    assert_eq!(block_at(east.0, east.1, east.2), 81,
        "the 5-GT source tick must spread to the only open side");
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
}

/// `LiquidBlock.updateShape` re-arms a block beside a changed cell when either that
/// block's own fluid or the changed neighbour's fluid is a **source**. That is the whole
/// predicate: no ownership test, no same-fluid test, no dimension test. A liquid the
/// engine has never scheduled wakes exactly like one it has, which is what the old
/// `owner.owned.contains(&neighbour)` gate broke, and a pair of flowing cells does not
/// wake at all.
#[test]
fn a_neighbour_shape_change_rearms_a_liquid_only_through_the_source_test() {
    let water_source = flowing_fluid::Fluid {
        kind: flowing_fluid::Kind::Water,
        level: 0,
    };
    let water_flowing = flowing_fluid::Fluid {
        kind: flowing_fluid::Kind::Water,
        level: 3,
    };
    let water_falling = flowing_fluid::Fluid {
        kind: flowing_fluid::Kind::Water,
        level: 8,
    };
    let lava_source = flowing_fluid::Fluid {
        kind: flowing_fluid::Kind::Lava,
        level: 0,
    };
    let lava_flowing = flowing_fluid::Fluid {
        kind: flowing_fluid::Kind::Lava,
        level: 2,
    };

    // Either side being a source is enough, and the two sides need not share a fluid.
    assert!(liquid_wakes_on_neighbour_change(
        water_source,
        Some(lava_flowing)
    ));
    assert!(liquid_wakes_on_neighbour_change(
        water_flowing,
        Some(lava_source)
    ));
    assert!(liquid_wakes_on_neighbour_change(water_source, None));
    // Two flowing cells are not a source, so vanilla leaves them asleep.
    assert!(!liquid_wakes_on_neighbour_change(
        water_flowing,
        Some(lava_flowing)
    ));
    assert!(!liquid_wakes_on_neighbour_change(water_flowing, None));
    // A falling column is not a source and does not re-arm through this rule.
    assert!(!liquid_wakes_on_neighbour_change(
        water_falling,
        Some(lava_flowing)
    ));
    assert!(!liquid_wakes_on_neighbour_change(
        water_flowing,
        Some(water_falling)
    ));
}

#[cfg(megu_vanilla_data)]
#[test]
fn world_mechanisms_fluid_reactions_resolve_vanilla_blocks() {
    let _guard = crate::world_guard();
    crate::test_support::require_vanilla_data();
    let reg = crate::block_registry::breg().unwrap();
    for (reaction, name) in [
        (flowing_fluid::Solidification::Obsidian, "minecraft:obsidian"),
        (flowing_fluid::Solidification::Cobblestone, "minecraft:cobblestone"),
        (flowing_fluid::Solidification::Stone, "minecraft:stone"),
    ] {
        assert_eq!(fluid_solidification_state(reaction), Some(reg.state_of(name, None)));
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn world_mechanisms_fluid_wash_away_excludes_waterloggable_hosts() {
    let _guard = crate::world_guard();
    crate::test_support::require_vanilla_data();
    let reg = crate::block_registry::breg().unwrap();
    for name in ["minecraft:torch", "minecraft:wall_torch", "minecraft:wheat", "minecraft:short_grass"] {
        let state = reg.state_of(name, None);
        assert!(fluid_washes_away(reg, state), "water must replace {name}");
    }
    for name in ["minecraft:stone", "minecraft:air", "minecraft:ladder"] {
        assert!(!fluid_washes_away(reg, reg.state_of(name, None)), "water must not wash away {name}");
    }
    for name in ["minecraft:rail", "minecraft:powered_rail", "minecraft:glass_pane", "minecraft:oak_stairs"] {
        let state = reg.state_of(name, None);
        assert!(reg.get_prop(state, "waterlogged").is_some(), "{name} is waterloggable in Java 1.21.1");
        assert!(!fluid_washes_away(reg, state), "waterlogging retains the host {name}");
        let wet = reg.with_prop(state, "waterlogged", "true");
        assert_eq!(reg.get_prop(wet, "waterlogged").as_deref(), Some("true"));
        assert!(!fluid_washes_away(reg, wet));
    }
    for name in [
        "minecraft:vine",
        "minecraft:cave_vines",
        "minecraft:cave_vines_plant",
        "minecraft:weeping_vines",
        "minecraft:weeping_vines_plant",
        "minecraft:twisting_vines",
        "minecraft:twisting_vines_plant",
        "minecraft:spore_blossom",
        "minecraft:moss_carpet",
        "minecraft:pink_petals",
        "minecraft:cobweb",
        "minecraft:redstone_wire",
        "minecraft:lever",
        "minecraft:tripwire",
        "minecraft:tripwire_hook",
        "minecraft:dead_bush",
        "minecraft:fern",
        "minecraft:large_fern",
        "minecraft:short_grass",
        "minecraft:tall_grass",
    ] {
        assert!(
            fluid_washes_away(reg, reg.state_of(name, None)),
            "water must wash away {name}"
        );
    }
}

/// BUG-SP6: `FluidReader` classifies every cell the way `Cell`'s contract
/// defines it, so a deferred spring tick next to cave blocks can never stall
/// on `unsupported fluid shape`.
#[cfg(megu_vanilla_data)]
#[test]
fn fluid_reader_classifies_waterloggable_washaway_and_solid_cells() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    {
        // A closed stone chamber, so a classification never silently
        // consults unspecified generated terrain as a fixture input.
        let mut world = world().write(&(DimId::Overworld, 12, 12));
        let chunk = world.entry((DimId::Overworld, 12, 12)).or_default();
        for y in 200..=204 {
            for z in 200..=204 {
                for x in 200..=204 {
                    chunk.insert(local_idx(x, y, z), stone);
                }
            }
        }
    }
    let cell_at = |pos: BlockPos, state: u32| {
        world()
            .write(&(DimId::Overworld, pos.0 >> 4, pos.2 >> 4))
            .entry((DimId::Overworld, pos.0 >> 4, pos.2 >> 4))
            .or_default()
            .insert(local_idx(pos.0, pos.1, pos.2), state);
        flowing_fluid::Reader::cell(&mut FluidReader, pos)
    };
    let p = (202, 202, 202);
    // Hosts and shaped solids a spread cannot enter — the dry-chest
    // contract: `SimpleWaterloggedBlock` is `canHoldFluid`'s first branch,
    // and this machine does not model `placeLiquid`, so a dry host is Solid.
    for name in [
        "minecraft:glow_lichen",
        "minecraft:sculk_vein",
        "minecraft:rail",
        "minecraft:powered_rail",
        "minecraft:detector_rail",
        "minecraft:activator_rail",
        "minecraft:oak_sign",
        "minecraft:ladder",
        "minecraft:amethyst_cluster",
        "minecraft:small_amethyst_bud",
        "minecraft:medium_amethyst_bud",
        "minecraft:large_amethyst_bud",
        "minecraft:pointed_dripstone",
        "minecraft:small_dripleaf",
        "minecraft:big_dripleaf",
        "minecraft:big_dripleaf_stem",
        "minecraft:hanging_roots",
        "minecraft:chain",
        "minecraft:lantern",
        "minecraft:glass_pane",
        "minecraft:iron_bars",
        "minecraft:oak_fence",
        "minecraft:cobblestone_wall",
        "minecraft:oak_slab",
        "minecraft:oak_stairs",
        "minecraft:oak_door",
        "minecraft:oak_trapdoor",
        "minecraft:chest",
    ] {
        assert_eq!(
            cell_at(p, reg.state_of(name, None)),
            Ok(flowing_fluid::Cell::Solid),
            "{name} is a waterloggable host a spread cannot enter"
        );
    }
    // The same host already waterlogged reads as the source water it
    // carries — `getFluidState`, not the block shape, answers.
    let wet_rail = reg.with_prop(reg.state_of("minecraft:rail", None), "waterlogged", "true");
    assert_eq!(
        cell_at(p, wet_rail),
        Ok(flowing_fluid::Cell::Fluid(flowing_fluid::Fluid {
            kind: flowing_fluid::Kind::Water,
            level: 0,
        })),
        "a waterlogged rail is a water source cell"
    );
    // Always-submerged water plants are source water too.
    for name in [
        "minecraft:kelp",
        "minecraft:kelp_plant",
        "minecraft:seagrass",
        "minecraft:tall_seagrass",
        "minecraft:bubble_column",
    ] {
        assert_eq!(
            cell_at(p, reg.state_of(name, None)),
            Ok(flowing_fluid::Cell::Fluid(flowing_fluid::Fluid {
                kind: flowing_fluid::Kind::Water,
                level: 0,
            })),
            "{name} carries source water"
        );
    }
    // Non-waterloggable cells a spread destroys are Passable.
    for name in [
        "minecraft:vine",
        "minecraft:cave_vines",
        "minecraft:weeping_vines",
        "minecraft:twisting_vines",
        "minecraft:spore_blossom",
        "minecraft:moss_carpet",
        "minecraft:pink_petals",
        "minecraft:cobweb",
        "minecraft:redstone_wire",
        "minecraft:lever",
        "minecraft:tripwire",
        "minecraft:tripwire_hook",
        "minecraft:dead_bush",
        "minecraft:fern",
        "minecraft:short_grass",
        "minecraft:tall_grass",
        "minecraft:torch",
    ] {
        assert_eq!(
            cell_at(p, reg.state_of(name, None)),
            Ok(flowing_fluid::Cell::Passable),
            "water washes away {name}"
        );
    }
    // Non-waterloggable cells a spread cannot enter are Solid — translucent
    // full blocks, shaped solids and the refused families, none of which may
    // reach the unsupported-shape error.
    for name in [
        "minecraft:glass",
        "minecraft:tinted_glass",
        "minecraft:white_stained_glass",
        "minecraft:ice",
        "minecraft:packed_ice",
        "minecraft:blue_ice",
        "minecraft:oak_leaves",
        "minecraft:cactus",
        "minecraft:bamboo",
        "minecraft:sugar_cane",
        "minecraft:nether_portal",
        "minecraft:end_portal",
        "minecraft:end_gateway",
        "minecraft:structure_void",
        "minecraft:spawner",
        "minecraft:glowstone",
        "minecraft:sea_lantern",
        "minecraft:beacon",
        "minecraft:barrier",
    ] {
        assert_eq!(
            cell_at(p, reg.state_of(name, None)),
            Ok(flowing_fluid::Cell::Solid),
            "{name} is solid to a spreading fluid"
        );
    }
    // End to end: a water source beside a glow-lichen-covered wall produces a
    // plan, not a deferred unsupported-shape error.
    let source = (201, 202, 202);
    let _ = cell_at(source, 80);
    let _ = cell_at(p, reg.state_of("minecraft:glow_lichen", None));
    assert!(
        flowing_fluid::tick(
            &mut FluidReader,
            source,
            flowing_fluid::Kind::Water,
            true,
            true,
        )
        .is_ok(),
        "a spring tick beside glow lichen must not report an unsupported fluid shape"
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn world_mechanisms_generated_fluids_cross_chunk_borders_on_their_tick_deadlines() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    WATERLOGGED_DEFER.with(|deferred| deferred.borrow_mut().clear());
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);

    for (origin_x, kind, source_state, level, delay) in [
        (15i32, flowing_fluid::Kind::Water, 80, 81, 5),
        (-1, flowing_fluid::Kind::Water, 80, 81, 5),
        (15, flowing_fluid::Kind::Lava, 96, 98, 30),
        (-1, flowing_fluid::Kind::Lava, 96, 98, 30),
    ] {
        let source = (origin_x, 217, 5);
        let target = (origin_x + 1, 217, 5);
        {
            let mut chunks = world().write_all();
            chunks.clear();
            for x in origin_x - 3..=origin_x + 4 {
                for z in 2i32..=8 {
                    for y in 216..=218 {
                        let chunk = chunks.entry((DimId::Overworld, x.div_euclid(16), z.div_euclid(16))).or_default();
                        chunk.insert(local_idx(x, y, z), stone);
                    }
                }
            }
            chunks.get_mut(&(DimId::Overworld, origin_x.div_euclid(16), 0))
                .unwrap().insert(local_idx(source.0, source.1, source.2), source_state);
            chunks.get_mut(&(DimId::Overworld, target.0.div_euclid(16), 0))
                .unwrap().insert(local_idx(target.0, target.1, target.2), air);
        }
        let eligible = HashSet::from([(origin_x.div_euclid(16), 0), (target.0.div_euclid(16), 0)]);
        let mut owner = GeneratedFluidOwner::new();
        owner.schedule(source, flowing_fluid::Fluid { kind, level: 0 }, 100, false);
        owner.tick(100 + delay - 1, &eligible).unwrap();
        assert_eq!(block_at(target.0, target.1, target.2), air,
            "{kind:?} crossed the chunk edge before {delay} ticks");
        owner.tick(100 + delay, &eligible).unwrap();
        assert_eq!(block_at(source.0, source.1, source.2), source_state);
        assert_eq!(block_at(target.0, target.1, target.2), level,
            "{kind:?} failed to cross chunk edge {origin_x} -> {}", target.0);
    }
    WATERLOGGED_DEFER.with(|deferred| deferred.borrow_mut().clear());
}

#[cfg(megu_vanilla_data)]
#[test]
fn scheduled_leaf_distance_matches_native_vectors() {
    let _guard = crate::world_guard();
    let reg = crate::block_registry::breg().unwrap();
    let make = |kind: &str| -> u32 {
        match kind {
            "A" => reg.state_of("minecraft:air", None),
            "S" => reg.state_of("minecraft:stone", None),
            "T" => reg.state_of("minecraft:oak_log", None),
            _ if kind.starts_with('C') => reg.with_prop(
                reg.state_of("minecraft:scaffolding", None),
                "distance",
                &kind[1..],
            ),
            _ => {
                let st = reg.with_prop(
                    reg.state_of("minecraft:oak_leaves", None),
                    "distance",
                    &kind[1..],
                );
                let st = reg.with_prop(
                    st,
                    "persistent",
                    if kind.starts_with(['P', 'B']) {
                        "true"
                    } else {
                        "false"
                    },
                );
                reg.with_prop(
                    st,
                    "waterlogged",
                    if kind.starts_with(['W', 'B']) {
                        "true"
                    } else {
                        "false"
                    },
                )
            }
        }
    };
    let mut count = 0;
    for line in include_str!("../tests/data/leaf_tick_1211.tsv").lines() {
        let fields: Vec<_> = line.split('\t').collect();
        assert_eq!(fields.len(), 4);
        let mut neighbors = [make("A"); 6];
        for (direction, kind) in fields[1].split(',').zip(fields[2].split(',')) {
            neighbors[direction.parse::<usize>().unwrap()] = make(kind);
        }
        assert_eq!(
            leaf_distance_update(reg, make(fields[0]), neighbors),
            make(fields[3]),
            "{line}"
        );
        count += 1;
    }
    assert_eq!(count, 172);
}

#[test]
fn leaf_updates_wait_for_an_eligible_chunk_and_propagate() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    let old_tick = TICK_IDX.load(Ordering::Relaxed);
    let reg = crate::block_registry::breg().unwrap();
    let log = reg.state_of("minecraft:oak_log", None);
    let leaves = reg.with_prop(reg.state_of("minecraft:oak_leaves", None), "distance", "7");
    let p = (2, 220, 0);
    set_test_region(HashSet::new(), HashSet::new());
    set_block(1, 220, 0, leaves);
    set_block(p.0, p.1, p.2, leaves);
    set_block(0, 220, 0, log);
    TICK_IDX.store(old_tick + 1, Ordering::Relaxed);
    scheduled_block_tick();
    assert_eq!(
        reg.get_prop(block_at(1, 220, 0), "distance").as_deref(),
        Some("7")
    );
    set_test_region(HashSet::from([(0, 0)]), HashSet::from([(0, 0)]));
    scheduled_block_tick();
    assert_eq!(
        reg.get_prop(block_at(1, 220, 0), "distance").as_deref(),
        Some("1")
    );
    TICK_IDX.store(old_tick + 2, Ordering::Relaxed);
    scheduled_block_tick();
    assert_eq!(
        reg.get_prop(block_at(p.0, p.1, p.2), "distance").as_deref(),
        Some("2")
    );
    set_block(0, 220, 0, 0);
    for tick in 3..=12 {
        TICK_IDX.store(old_tick + tick, Ordering::Relaxed);
        scheduled_block_tick();
    }
    assert_eq!(
        reg.get_prop(block_at(1, 220, 0), "distance").as_deref(),
        Some("7")
    );
    assert_eq!(
        reg.get_prop(block_at(p.0, p.1, p.2), "distance").as_deref(),
        Some("7")
    );
    TICK_IDX.store(old_tick, Ordering::Relaxed);
}

#[test]
fn pickup_tick_drains_across_selected_offhand_then_hotbar() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, _receiver) = client_pair();
    *client.held.lock().unwrap_or_else(|e| e.into_inner()) = 4;
    let stone = name_to_item("stone").unwrap();
    *client.inv.lock().unwrap_or_else(|e| e.into_inner()) = [9, 36, 40, 45]
        .into_iter()
        .map(|key| (key, (stone, 60, vec![])))
        .collect();
    let client = Arc::new(client);
    clients().lock().unwrap_or_else(|e| e.into_inner()).push(client.clone());
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9999,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: 100,
        target: None,
        thrower: None,
    });
    drop_tick();
    let remaining: Vec<_> = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| d.cnt).collect();
    let actual = client.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        remaining.is_empty(),
        "pickup left entity counts {remaining:?}"
    );
    assert_eq!(
        actual,
        HashMap::from([
            (40, (stone, 64, vec![])),
            (45, (stone, 64, vec![])),
            (36, (stone, 62, vec![])),
            (9, (stone, 60, vec![])),
        ])
    );
}

#[test]
fn pickup_tick_keeps_the_partial_entity_without_a_take_event() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, mut receiver) = client_pair();
    let stone = name_to_item("stone").unwrap();
    let dirt = name_to_item("dirt").unwrap();
    *client.inv.lock().unwrap_or_else(|e| e.into_inner()) = (9..=44).map(|key| (key, (dirt, 64, vec![]))).collect();
    client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(45, (stone, 60, vec![]));
    client.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9999);
    let client = Arc::new(client);
    clients().lock().unwrap_or_else(|e| e.into_inner()).push(client.clone());
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9999,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: 100,
        target: None,
        thrower: None,
    });
    drop_tick();
    let remaining: Vec<_> = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| d.cnt).collect();
    let offhand = client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&45).cloned();
    client
        .sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    let mut packets = Vec::new();
    while let Some((id, _)) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1)) {
        packets.push(id);
    }
    assert_eq!(remaining, [6]);
    assert_eq!(offhand, Some((stone, 64, vec![])));
    assert!(
        packets.contains(&0x15) && packets.contains(&0x58),
        "missing slot/entity updates: {packets:?}"
    );
    assert!(
        !packets.contains(&0x6f),
        "partial add returned false but sent take: {packets:?}"
    );
}

#[test]
fn pickup_tick_tries_the_next_player_but_never_inserts_a_stale_stack() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (first, _first_rx) = client_pair();
    let (mut second, _second_rx) = client_pair();
    second.eid += 1;
    let first = Arc::new(first);
    let second = Arc::new(second);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![first.clone(), second.clone()];
    let stone = name_to_item("stone").unwrap();
    // With two eligible players, the live drop is consumed only once.
    for (full, creative) in [(false, false), (true, false), (true, true)] {
        *first.gm.lock().unwrap_or_else(|e| e.into_inner()) = u8::from(creative);
        first.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
        second.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if full {
            *first.inv.lock().unwrap_or_else(|e| e.into_inner()) = (9..=44).map(|key| (key, (stone, 64, vec![]))).collect();
        }
        drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
            eid: 9999,
            x: 0.0,
            y: 70.0,
            z: 0.0,
            item: stone,
            cnt: 10,
            comps: vec![],
            age: 100,
            target: None,
            thrower: None,
        });
        drop_tick();
        let remaining = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        let a = first.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let b = second.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(remaining, 0);
        if full {
            assert_eq!(a[&36].1, 64);
            if creative {
                assert!(
                    b.is_empty(),
                    "creative fallback consumes the entity before the next player"
                );
            } else {
                assert_eq!(b, HashMap::from([(36, (stone, 10, vec![]))]));
            }
        } else {
            assert_eq!(a, HashMap::from([(36, (stone, 10, vec![]))]));
            assert!(b.is_empty(), "a stale candidate duplicated the item");
        }
    }
}

// The pickup delay is one rule with two consumers. These fixtures drive the real `drop_tick`
// caller over a TCP `Client`, so a green tick means the client's slots, the live entity and the
// packets agree - not that the age counter advanced. The insertion rules themselves are pinned
// by the native 1.21.1 fixture; what is measured here is when they are allowed to run.

/// The negative control for the delay guard. The candidate scan in `drop_tick` copies positions,
/// not ages, so the decision has to be taken on the live entity under the take's own locks. Before
/// the guard a client standing on a fresh drop collected it on the tick it spawned: this test then
/// sees a changed inventory, an emptied entity and packets on a socket that must stay silent.
#[test]
fn pickup_tick_refuses_a_drop_inside_its_pickup_delay() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, mut receiver) = client_pair();
    let stone = name_to_item("stone").unwrap();
    let eid = client.eid;
    // Register the client as an observer, so "no packet" means the take did not happen rather
    // than the client being outside the broadcast audience.
    client.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9120);
    let client = Arc::new(client);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![client.clone()];
    let delay = server_ticks(PICKUP_DELAY_GT) as i32;
    assert!(
        delay > 1,
        "the boundary fixture needs at least one tick below the delay"
    );
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9120,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: 0,
        target: None,
        thrower: None,
    });
    // Fresh. The cell is hot, so the same tick that refuses the take advances the age.
    drop_tick();
    let fresh = drops()
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.eid == 9120)
        .map(|d| (d.age, d.cnt));
    assert_eq!(
        fresh,
        Some((1, 10)),
        "a refused take must leave the entity's count and its aging stage alone"
    );
    let young = client.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        young.is_empty(),
        "a fresh drop was collected: {young:?}"
    );
    // Boundary: one tick short still refuses, and that tick is also the one that ages the entity
    // up to the threshold. The age stage stays after the take; the test reads the order, not a
    // reordering done to make the test pass.
    for d in drops().lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
        if d.eid == 9120 {
            d.age = delay - 1;
        }
    }
    drop_tick();
    let at_edge = drops()
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.eid == 9120)
        .map(|d| (d.age, d.cnt));
    assert_eq!(
        at_edge,
        Some((delay, 10)),
        "age {} is inside the delay and must refuse the take",
        delay - 1
    );
    let edge = client.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        edge.is_empty(),
        "the tick before the threshold collected: {edge:?}"
    );
    client
        .sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    let mut packets = Vec::new();
    while let Some((id, body)) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1)) {
        packets.push((id, body));
    }
    assert!(
        packets.is_empty(),
        "a drop inside its delay was reported to the client: {packets:?}"
    );
    // The call after the boundary is the first one allowed to take it, so the refusal above was
    // the delay and not a candidate the scan never offers again.
    drop_tick();
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|d| d.eid != 9120),
        "the drop that reached the delay was never collected"
    );
    assert_eq!(
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
        Some(&(stone, 10, vec![])),
        "the aged drop must reach the selected slot, collector {eid}"
    );
}

/// The positive half of the same boundary: at exactly the delay the take runs, and it keeps the
/// whole contract the native fixture pins - both slots the stack spills into, the take event
/// carrying the entity's original count, and the destroy that removes the entity.
#[test]
fn pickup_tick_collects_at_the_delay_and_reports_the_original_count() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, mut receiver) = client_pair();
    let stone = name_to_item("stone").unwrap();
    let eid = client.eid;
    client.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9130);
    // The offhand holds 60, so the ten items spill from it into the selected slot: two slots
    // must change, and the entity is still consumed whole.
    client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(45, (stone, 60, vec![]));
    let client = Arc::new(client);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![client.clone()];
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9130,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: server_ticks(PICKUP_DELAY_GT) as i32,
        target: None,
        thrower: None,
    });
    drop_tick();
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "a drop at its delay must be consumed whole"
    );
    assert_eq!(
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&45),
        Some(&(stone, 64, vec![])),
        "the offhand must be filled from the aged drop"
    );
    assert_eq!(
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
        Some(&(stone, 6, vec![])),
        "the spill must reach the selected slot"
    );
    client
        .sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1)) {
        packets.push(packet);
    }
    // Picking up stone can legitimately unlock stone recipes (`0x41`) and
    // trigger advancement chat notices (`0x6c`) alongside the inventory/take
    // packets; verify the exact pickup packet order excluding those side-band
    // progression broadcasts.
    let ids: Vec<i64> = packets
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !matches!(*id, 0x41 | 0x6c))
        .collect();
    assert_eq!(
        ids,
        vec![0x15, 0x15, 0x6f, 0x42],
        "pickup packets were {packets:?}"
    );
    let (_, body) = packets
        .iter()
        .find(|(id, _)| *id == 0x6f)
        .expect("the take event");
    let mut body = body.as_slice();
    assert_eq!(read_varint(&mut body), Some(9130), "take names the entity");
    assert_eq!(read_varint(&mut body), Some(eid as i64), "take names the collector");
    assert_eq!(read_varint(&mut body), Some(10), "take carries the original count");
}

/// A full inventory only partially absorbs a drop, and that partial result is a `false` return in
/// 1.21.1 - so no take event, a metadata update with the remainder, and the entity still alive.
/// The delay must not change any of it: the tick before does nothing at all.
#[test]
fn pickup_tick_delay_boundary_keeps_the_partial_insert_and_leftover() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, mut receiver) = client_pair();
    let stone = name_to_item("stone").unwrap();
    let dirt = name_to_item("dirt").unwrap();
    client.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9140);
    *client.inv.lock().unwrap_or_else(|e| e.into_inner()) = (9..=44).map(|key| (key, (dirt, 64, vec![]))).collect();
    client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(45, (stone, 60, vec![]));
    let client = Arc::new(client);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![client.clone()];
    let delay = server_ticks(PICKUP_DELAY_GT) as i32;
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9140,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: delay - 1,
        target: None,
        thrower: None,
    });
    drop_tick();
    assert_eq!(
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&45),
        Some(&(stone, 60, vec![])),
        "the tick before the threshold merged into the offhand"
    );
    assert_eq!(
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&9),
        Some(&(dirt, 64, vec![])),
        "the tick before the threshold rewrote another slot"
    );
    let before = drops()
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.eid == 9140)
        .map(|d| (d.age, d.cnt));
    assert_eq!(before, Some((delay, 10)), "the entity moved inside its delay");
    // One tick later the same fixture runs the pinned insertion rule. Nothing about the partial
    // result is different for having waited.
    drop_tick();
    let remaining: Vec<u8> = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| d.cnt).collect();
    let offhand = client.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&45).cloned();
    assert_eq!(remaining, [6], "the leftover must stay on the entity");
    assert_eq!(offhand, Some((stone, 64, vec![])));
    client
        .sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1)) {
        packets.push(packet);
    }
    let ids: Vec<i64> = packets.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![0x15, 0x58], "partial pickup packets were {packets:?}");
    let (_, body) = packets
        .iter()
        .find(|(id, _)| *id == 0x58)
        .expect("the entity metadata update");
    let mut body = body.as_slice();
    assert_eq!(read_varint(&mut body), Some(9140));
    assert_eq!(read_varint(&mut body), Some(8), "metadata key 8 is the item");
    assert_eq!(read_varint(&mut body), Some(7), "type 7 is item_stack");
    assert_eq!(read_varint(&mut body), Some(6), "the leftover count on the wire");
}

/// The delay is per entity, not per player: a full player keeps refusing the take, and the next
/// eligible player must still get the drop once it has aged. Judging the age before the candidate
/// list is built would have to remember this; judging it on the live entity cannot lose it.
#[test]
fn pickup_tick_delay_keeps_the_next_player_eligible() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (first, _first_rx) = client_pair();
    let (mut second, _second_rx) = client_pair();
    second.eid += 1;
    let first = Arc::new(first);
    let second = Arc::new(second);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![first.clone(), second.clone()];
    let stone = name_to_item("stone").unwrap();
    let dirt = name_to_item("dirt").unwrap();
    *first.inv.lock().unwrap_or_else(|e| e.into_inner()) = (9..=44).map(|key| (key, (dirt, 64, vec![]))).collect();
    let full = first.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let delay = server_ticks(PICKUP_DELAY_GT) as i32;
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9150,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 10,
        comps: vec![],
        age: delay - 1,
        target: None,
        thrower: None,
    });
    drop_tick();
    assert!(
        second.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the second player collected a drop inside its delay"
    );
    assert_eq!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| (d.eid, d.cnt)).collect::<Vec<_>>(),
        [(9150, 10)],
        "a drop inside its delay must stay on the ground"
    );
    drop_tick();
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the full player monopolized the drop instead of letting the next one take it"
    );
    assert_eq!(
        *second.inv.lock().unwrap_or_else(|e| e.into_inner()),
        HashMap::from([(36, (stone, 10, vec![]))]),
        "the next eligible player must receive the aged drop"
    );
    assert_eq!(
        *first.inv.lock().unwrap_or_else(|e| e.into_inner()),
        full,
        "the full player's inventory must not change"
    );
}

#[test]
fn pickup_tick_excludes_spectator_and_dead_players() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (spectator, mut spectator_rx) = client_pair();
    *spectator.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
    spectator.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9201);
    let spectator = Arc::new(spectator);

    let (mut dead, mut dead_rx) = client_pair();
    dead.eid += 1;
    *dead.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
    dead.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(9201);
    let dead = Arc::new(dead);

    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![spectator.clone(), dead.clone()];
    let stone = name_to_item("stone").unwrap();
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9201,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 8,
        comps: vec![],
        age: 100,
        target: None,
        thrower: None,
    });
    drop_tick();
    assert!(
        spectator.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "spectator player must never pick up drops"
    );
    assert!(
        dead.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "dead player (hp <= 0) must never pick up drops"
    );
    assert_eq!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|d| (d.eid, d.cnt)).collect::<Vec<_>>(),
        [(9201, 8)],
        "spectator/dead players must leave the drop intact"
    );

    spectator
        .sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    dead.sock
        .lock()
        .unwrap()
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    assert!(read_packet(&mut spectator_rx, Instant::now() + Duration::from_secs(1)).is_none());
    assert!(read_packet(&mut dead_rx, Instant::now() + Duration::from_secs(1)).is_none());

    // Switching the player back out of spectator into survival allows pickup.
    *spectator.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    drop_tick();
    assert!(drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert_eq!(
        spectator.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
        Some(&(stone, 8, vec![]))
    );
}

#[test]
fn pickup_tick_matches_1_21_1_player_touch_aabb_boundaries() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let (client, _rx) = client_pair();
    let client = Arc::new(client);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![client.clone()];
    let stone = name_to_item("stone").unwrap();
    let ready = server_ticks(PICKUP_DELAY_GT) as i32;

    // Player at (0.0, 70.0, 0.0):
    // Standing bounding box (0.6f x 1.8f) inflated by (1.0, 0.5, 1.0) covers
    // X,Z in [-1.300000011920929, +1.300000011920929], Y in [69.5, 72.29999995231628].
    // ItemEntity bounding box (0.25 x 0.25) is [x - 0.125, x + 0.125] x [y, y + 0.25].
    let cases = [
        // (eid, x, y, z, sneaking, fall_fly, should_pick_up, reason)
        // Above player head (y=72.0): old <1.3 sphere had dist^2 = 4.0 and failed; 1.21.1 AABB touches!
        (9210, 0.0, 72.0, 0.0, false, false, true, "vertical reach inside [py-0.5, py+2.3]"),
        // Exact top edge y=72.3 >= max_y (strict `<` in AABB.intersects): must NOT touch.
        (9211, 0.0, 72.3, 0.0, false, false, false, "vertical top boundary y=py+2.3 must not touch"),
        // Drop bottom y=69.25 -> drop max_y=69.5 == player min_y (strict `>`): must NOT touch.
        (9212, 0.0, 69.25, 0.0, false, false, false, "vertical bottom boundary y+0.25==py-0.5 must not touch"),
        // Slightly higher (y=69.26 -> max_y=69.51 > 69.5): touches!
        (9213, 0.0, 69.26, 0.0, false, false, true, "vertical bottom inside reach"),
        // Horizontal corner (1.4, 70.0, 1.4): old sphere failed (dist^2 = 3.92 > 1.69), AABB touches (1.4 - 0.125 = 1.275 < 1.3)!
        (9214, 1.4, 70.0, 1.4, false, false, true, "horizontal corner inside AABB"),
        // Horizontal reach just outside 1.3 + 0.125 = 1.425: must NOT touch.
        (9215, 1.426, 70.0, 0.0, false, false, false, "horizontal outside 1.3+0.125 must not touch"),
        // Horizontal inside 1.42: touches!
        (9216, 1.42, 70.0, 0.0, false, false, true, "horizontal inside 1.3+0.125"),
        // Crouching (height 1.5 -> max_y = 72.0): y=72.05 must NOT touch while crouching.
        (9217, 0.0, 72.05, 0.0, true, false, false, "crouching max_y=py+2.0 excludes y=72.05"),
        // Same y=72.05 when standing (height 1.8 -> max_y ~ 72.3): touches!
        (9218, 0.0, 72.05, 0.0, false, false, true, "standing max_y=py+2.3 includes y=72.05"),
        // Fall-flying (height 0.6 -> max_y ~ 71.1): y=71.15 must NOT touch.
        (9219, 0.0, 71.15, 0.0, false, true, false, "fall-flying max_y=py+1.1 excludes y=71.15"),
    ];

    for (eid, x, y, z, sneaking, fall_fly, expect_pickup, reason) in cases {
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        *client.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = sneaking;
        *client.fall_fly.lock().unwrap_or_else(|e| e.into_inner()) = fall_fly;
        drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
            eid,
            x,
            y,
            z,
            item: stone,
            cnt: 1,
            comps: vec![],
            age: ready,
            target: None,
            thrower: None,
        });
        drop_tick();
        let picked = drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        assert_eq!(picked, expect_pickup, "case {eid} ({reason})");
    }
}

#[test]
fn pickup_tick_enforces_target_uuid_over_closer_non_target() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    set_test_region(HashSet::from([(0, 0)]), HashSet::new());
    let uuid_non_target = [0x11; 16];
    let uuid_owner = [0x22; 16];

    let (mut closer, _rx1) = client_pair();
    closer.uuid = uuid_non_target;
    *closer.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.0, 70.0, 0.0, 0.0, 0.0, true);
    let closer = Arc::new(closer);

    let (mut owner, _rx2) = client_pair();
    owner.eid += 1;
    owner.uuid = uuid_owner;
    *owner.pos.lock().unwrap_or_else(|e| e.into_inner()) = (1.2, 70.0, 0.0, 0.0, 0.0, true);
    let owner = Arc::new(owner);

    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![closer.clone(), owner.clone()];
    let stone = name_to_item("stone").unwrap();
    let ready = server_ticks(PICKUP_DELAY_GT) as i32;

    // 1. Target = uuid_owner, Thrower = uuid_non_target: closer (even at distance 0 & thrower) is rejected; owner collects!
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9230,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 5,
        comps: vec![],
        age: ready,
        target: Some(uuid_owner),
        thrower: Some(uuid_non_target),
    });
    drop_tick();
    assert!(drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert!(closer.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "non-target closer player must not pick up targeted drop");
    assert_eq!(
        owner.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
        Some(&(stone, 5, vec![])),
        "target owner must pick up targeted drop"
    );

    // 2. Target = None, Thrower = uuid_owner: thrower alone does NOT restrict pickup in 1.21.1 ItemEntity.playerTouch.
    closer.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
    owner.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9231,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 3,
        comps: vec![],
        age: ready,
        target: None,
        thrower: Some(uuid_owner),
    });
    drop_tick();
    assert!(drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert_eq!(
        closer.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
        Some(&(stone, 3, vec![])),
        "thrower alone must not block another player from picking up an untargeted drop"
    );

    // 3. Targeted drop with non-present owner stays on the ground even when closer non-target or an Actor is on top.
    closer.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let old_actors = std::mem::take(&mut *actors().lock().unwrap_or_else(|e| e.into_inner()));
    let actor = Arc::new(Actor {
        name: "bot".into(),
        eid: 9239,
        pos: Mutex::new((0.0, 70.0, 0.0)),
        look: Mutex::new(None),
        action: Mutex::new(""),
        held: Mutex::new((0, 0, Vec::new())),
        inv: Mutex::new(HashMap::new()),
    });
    actors().lock().unwrap_or_else(|e| e.into_inner()).insert("bot".into(), actor.clone());
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![closer.clone()];
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9232,
        x: 0.0,
        y: 70.0,
        z: 0.0,
        item: stone,
        cnt: 4,
        comps: vec![],
        age: ready,
        target: Some(uuid_owner),
        thrower: None,
    });
    drop_tick();
    actor_tick();
    assert!(closer.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert!(actor.inv.lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "actor without matching UUID must not absorb targeted drop");
    assert_eq!(drops().lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
    *actors().lock().unwrap_or_else(|e| e.into_inner()) = old_actors;
}

/// Sets a test's saver-thread stop flag when dropped, so a panic does not leave the thread taking
/// `SAVE_LOCK` for the rest of the test binary.
struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl std::ops::Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn furnace(input_count: u8) -> Furnace {
    Furnace {
        input: (name_to_item("raw_iron").unwrap(), input_count, Vec::new()),
        fuel: (name_to_item("coal").unwrap(), 64, Vec::new()),
        output: (0, 0, Vec::new()),
        burn_left: 0,
        lit_duration: 0,
        cook_total: 0,
        progress: 0,
        dirty: false,
        xp: 0.0,
        recipe_cache: CachedLookup::default(),
        fuel_cache: CachedLookup::default(),
    }
}

#[test]
fn game_tick_progresses_warm_furnace_and_keeps_cold_furnace_unchanged() {
    let _world_guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    let old_furnaces = std::mem::take(&mut *furnaces().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let old_time = WORLD_TIME.swap(1000, Ordering::Relaxed);
    let old_daylight = GR_DAYLIGHT_CYCLE.swap(1, Ordering::Relaxed);
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    let warm_pos = (0, 70, 0);
    let cold_pos = (1600, 70, 1600);
    furnaces().lock().unwrap_or_else(|e| e.into_inner()).insert(ow_block(warm_pos), furnace(2));
    furnaces().lock().unwrap_or_else(|e| e.into_inner()).insert(ow_block(cold_pos), furnace(2));
    rebuild_furnace_due_queue();
    game_tick(|_, tick| tick());
    let actual = {
        let fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let hot = &fs[&ow_block(warm_pos)];
        let cold = &fs[&ow_block(cold_pos)];
        (
            hot.progress,
            hot.burn_left,
            hot.fuel.1,
            cold.progress,
            cold.burn_left,
            cold.fuel.1,
        )
    };
    let clocks = (
        TICK.load(Ordering::Relaxed),
        TICK_IDX.load(Ordering::Relaxed),
        WORLD_TIME.load(Ordering::Relaxed),
    );
    *furnaces().lock().unwrap_or_else(|e| e.into_inner()) = old_furnaces;
    rebuild_furnace_due_queue();
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    WORLD_TIME.store(old_time, Ordering::Relaxed);
    GR_DAYLIGHT_CYCLE.store(old_daylight, Ordering::Relaxed);
    assert_eq!(actual, (1, 1600, 63, 0, 0, 64));
    assert_eq!(clocks, (2, 1, 1001));
}

#[test]
fn region_membership_matches_hot_plus_skirt_across_input_changes() {
    let _world_guard = world_guard();
    // A client left behind by an earlier live-connection test would show up as an
    // extra region voter, so park the registry and restore it at the end.
    let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
    let old_actors = std::mem::take(&mut *actors().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    let mut observations = Vec::new();
    refresh_hot();
    observations.push((
        test_region().0,
        test_region().1,
        HashSet::new(),
        HashSet::new(),
    ));
    for name in ["moving", "stationary"] {
        actors().lock().unwrap_or_else(|e| e.into_inner()).insert(
            name.into(),
            Arc::new(Actor {
                name: name.into(),
                eid: 4242,
                pos: Mutex::new((0.0, 70.0, 0.0)),
                look: Mutex::new(None),
                action: Mutex::new(""),
                held: Mutex::new((0, 0, Vec::new())),
                inv: Mutex::new(HashMap::new()),
            }),
        );
    }
    for (i, (x, z, cx, cz)) in [
        (0.0, 0.0, 0, 0),
        (15.999, 15.999, 0, 0),
        (16.0, 16.0, 1, 1),
        (-0.01, -0.01, -1, -1),
        (-16.0, -16.0, -1, -1),
        (-16.01, -16.01, -2, -2),
        (160.0, -160.0, 10, -10),
        (30_000_000.0, -30_000_000.0, 1_875_000, -1_875_000),
    ]
    .into_iter()
    .enumerate()
    {
        *actors().lock().unwrap_or_else(|e| e.into_inner())["moving"].pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, 70.0, z);
        forceloaded().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut expected_hot = HashSet::new();
        if i % 2 == 0 {
            forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((200, -200));
            expected_hot.insert((200, -200));
        }
        for (px, pz) in [(cx, cz), (0, 0)] {
            for dx in -5..=5 {
                for dz in -5..=5 {
                    expected_hot.insert((px + dx, pz + dz));
                }
            }
        }
        // Independent oracle: the original hot-then-skirt algorithm.
        let mut expected_warm = expected_hot.clone();
        for &(px, pz) in &expected_hot {
            for dx in -3..=3 {
                for dz in -3..=3 {
                    expected_warm.insert((px + dx, pz + dz));
                }
            }
        }
        refresh_hot();
        observations.push((
            test_region().0,
            test_region().1,
            expected_hot,
            expected_warm,
        ));
    }
    actors().lock().unwrap_or_else(|e| e.into_inner()).clear();
    for x in 0..10 {
        for z in 0..10 {
            let name = format!("dense-{x}-{z}");
            actors().lock().unwrap_or_else(|e| e.into_inner()).insert(
                name.clone(),
                Arc::new(Actor {
                    name,
                    eid: 4242,
                    pos: Mutex::new((16.0 * x as f64, 70.0, 16.0 * z as f64)),
                    look: Mutex::new(None),
                    action: Mutex::new(""),
                    held: Mutex::new((0, 0, Vec::new())),
                    inv: Mutex::new(HashMap::new()),
                }),
            );
        }
    }
    refresh_hot();
    let expected_hot = (-5..=14)
        .flat_map(|x| (-5..=14).map(move |z| (x, z)))
        .collect();
    let expected_warm = (-8..=17)
        .flat_map(|x| (-8..=17).map(move |z| (x, z)))
        .collect();
    observations.push((
        test_region().0,
        test_region().1,
        expected_hot,
        expected_warm,
    ));
    actors().lock().unwrap_or_else(|e| e.into_inner()).clear();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((-12, 9));
    refresh_hot();
    let expected_hot = HashSet::from([(-12, 9)]);
    let mut expected_warm = HashSet::new();
    for dx in -3..=3 {
        for dz in -3..=3 {
            expected_warm.insert((-12 + dx, 9 + dz));
        }
    }
    observations.push((
        test_region().0,
        test_region().1,
        expected_hot,
        expected_warm,
    ));
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).clear();
    refresh_hot();
    observations.push((
        test_region().0,
        test_region().1,
        HashSet::new(),
        HashSet::new(),
    ));
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
    *actors().lock().unwrap_or_else(|e| e.into_inner()) = old_actors;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
    for (actual_hot, actual_warm, expected_hot, expected_warm) in observations {
        assert_eq!(actual_hot, expected_hot);
        assert_eq!(actual_warm, expected_warm);
    }
}

#[test]
fn refresh_hot_skips_rebuild_while_inputs_are_unchanged() {
    let _world_guard = world_guard();
    let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
    let old_actors = std::mem::take(&mut *actors().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    // `set_test_region` invalidates the stored signature, so the first refresh
    // after it must rebuild — that is the baseline the skip is measured from.
    set_test_region(old_hot.clone(), old_warm.clone());

    HOT_REBUILDS.store(0, Ordering::Relaxed);
    refresh_hot();
    assert_eq!(HOT_REBUILDS.load(Ordering::Relaxed), 1, "an invalidated signature rebuilds once");
    refresh_hot();
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        1,
        "idle ticks with unchanged chunks, forceloads and radius skip the rebuild"
    );

    actors().lock().unwrap_or_else(|e| e.into_inner()).insert(
        "mover".into(),
        Arc::new(Actor {
            name: "mover".into(),
            eid: 4242,
            pos: Mutex::new((0.5, 70.0, 0.5)),
            look: Mutex::new(None),
            action: Mutex::new(""),
            held: Mutex::new((0, 0, Vec::new())),
            inv: Mutex::new(HashMap::new()),
        }),
    );
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        2,
        "a new observer chunk triggers exactly one rebuild"
    );
    refresh_hot();
    assert_eq!(HOT_REBUILDS.load(Ordering::Relaxed), 2, "still idle after the join");

    // A move inside the same chunk is not a signature change; crossing the
    // boundary at x=16 is.
    *actors().lock().unwrap_or_else(|e| e.into_inner())["mover"]
        .pos.lock().unwrap_or_else(|e| e.into_inner()) = (8.5, 70.0, 8.5);
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        2,
        "a move within the same chunk does not rebuild"
    );
    *actors().lock().unwrap_or_else(|e| e.into_inner())["mover"]
        .pos.lock().unwrap_or_else(|e| e.into_inner()) = (16.5, 70.0, 0.5);
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        3,
        "crossing a chunk boundary rebuilds immediately"
    );

    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((9, -9));
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        4,
        "a new forceloaded chunk rebuilds immediately"
    );
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).remove(&(9, -9));
    refresh_hot();
    assert_eq!(
        HOT_REBUILDS.load(Ordering::Relaxed),
        5,
        "releasing a forceloaded chunk rebuilds immediately"
    );

    *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
    *actors().lock().unwrap_or_else(|e| e.into_inner()) = old_actors;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
}

#[test]
fn sharded_world_read_write_parity_across_dimensions_and_chunk_edges() {
    let _world_guard = world_guard();
    let saved = world().take_all();
    world().clear();

    // Same cell in three dimensions, plus cells straddling every chunk edge:
    // (0,0,0) and (-1,*,*) sit in different chunks, as do (15,*) and (16,*).
    let stone = 42u32;
    for (dim, x, y, z) in [
        (DimId::Overworld, 0, 70, 0),
        (DimId::Nether, 0, 70, 0),
        (DimId::End, 0, 70, 0),
        (DimId::Overworld, -1, 70, 0),
        (DimId::Overworld, 15, 70, 15),
        (DimId::Overworld, 16, 70, 16),
        (DimId::Nether, -1, 70, -1),
    ] {
        let key = (dim, x >> 4, z >> 4);
        world()
            .write(&key)
            .entry(key)
            .or_default()
            .insert(local_idx(x, y, z), stone + y as u32);
    }
    // Read-after-write through the same per-shard readers `overlay_block_dim`
    // uses: every key answers only its own cells.
    for (dim, x, y, z) in [
        (DimId::Overworld, 0, 70, 0),
        (DimId::Nether, 0, 70, 0),
        (DimId::End, 0, 70, 0),
        (DimId::Overworld, -1, 70, 0),
        (DimId::Overworld, 15, 70, 15),
        (DimId::Overworld, 16, 70, 16),
        (DimId::Nether, -1, 70, -1),
    ] {
        let key = (dim, x >> 4, z >> 4);
        assert_eq!(
            world().read(&key).get(&key).and_then(|c| c.get(&local_idx(x, y, z))).copied(),
            Some(stone + y as u32),
            "{dim:?} ({x},{y},{z})"
        );
        assert_eq!(overlay_block_dim(dim, x, y, z), Some(stone + y as u32));
    }
    // Edge cells stay in their own chunk: x=-1 must not leak into chunk (0,0),
    // and the Nether's (-1,-1) must not leak into the Overworld's.
    assert!(
        !world()
            .read(&(DimId::Overworld, 0, 0))
            .get(&(DimId::Overworld, 0, 0))
            .is_some_and(|c| c.contains_key(&local_idx(-1, 70, 0))),
        "x=-1 lives in chunk (-1,0), not (0,0)"
    );
    assert!(!world().contains_key(&(DimId::Overworld, -1, -1)));
    assert_eq!(world().len(), 6, "only the six distinct chunk keys exist");
    let whole = world().snapshot();
    assert_eq!(whole.len(), 6);
    world().restore_all(saved);
}

#[test]
fn sharded_world_concurrent_readers_writers_no_races_no_deadlock() {
    let _world_guard = world_guard();
    let saved = world().take_all();
    world().clear();

    const LANES: i32 = 8;
    const ITERS: i32 = 64;
    let mut handles = Vec::new();
    // Writers: each owns a stripe of chunks, so every write lands on a
    // different shard lane than most of the others.
    for lane in 0..LANES {
        handles.push(std::thread::spawn(move || {
            for i in 0..ITERS {
                let key = (DimId::Overworld, lane * 4, i);
                world()
                    .write(&key)
                    .entry(key)
                    .or_default()
                    .insert(i as u32, (lane * 1000 + i) as u32);
                assert_eq!(
                    world().read(&key).get(&key).and_then(|c| c.get(&(i as u32))).copied(),
                    Some((lane * 1000 + i) as u32),
                    "read-after-write on the writer's own chunk"
                );
            }
        }));
    }
    // Readers: shared read locks on per-key shards plus whole-map reads that
    // take every shard in index order — the deadlock-shape the ordering rule
    // exists for.
    for lane in 0..LANES {
        handles.push(std::thread::spawn(move || {
            for i in 0..ITERS {
                let key = (DimId::Overworld, lane * 4, i);
                let _ = world().read(&key).get(&key).map(HashMap::len);
                let _ = world().len();
                let _ = world().snapshot();
            }
        }));
    }
    for handle in handles {
        handle.join().expect("no panic and no deadlock");
    }

    // Every writer's last write to each of its chunks survived.
    for lane in 0..LANES {
        for i in 0..ITERS {
            let key = (DimId::Overworld, lane * 4, i);
            assert_eq!(
                world().read(&key).get(&key).and_then(|c| c.get(&(i as u32))).copied(),
                Some((lane * 1000 + i) as u32),
                "lane {lane} iter {i}"
            );
        }
    }
    world().restore_all(saved);
}

#[test]
fn cadence_owner_keeps_world_clock_at_vanilla_rate() {
    let _world_guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    // 20 game ticks per real second is the invariant the world clock must keep.
    // A cadence change is only coherent if this product stays 20.
    assert_eq!(TICKS_PER_SECOND * GAME_TICKS_PER_TICK, 20);
    assert_eq!(TICKS_PER_SECOND as u64 * TICK_MS, 1000);
    let old_time = WORLD_TIME.swap(1000, Ordering::Relaxed);
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let old_actors = std::mem::take(&mut *actors().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    let advanced = {
        game_tick(|_, tick| tick());
        WORLD_TIME.load(Ordering::Relaxed) - 1000
    };
    *actors().lock().unwrap_or_else(|e| e.into_inner()) = old_actors;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    WORLD_TIME.store(old_time, Ordering::Relaxed);
    assert_eq!(advanced, GAME_TICKS_PER_TICK as u64);
}

#[test]
fn wall_clock_boundaries_are_gated_on_elapsed_time_not_tick_count() {
    let _world_guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    let (client, mut receiver) = client_pair();
    let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(0, Ordering::Relaxed);
    let old_time = WORLD_TIME.swap(1000, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let old_actors = std::mem::take(&mut *actors().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    let old_anchors: Vec<_> = [&TIME_NOTIFY_AT, &SIZE_LOG_AT]
        .iter()
        .map(|cell| *wall_anchor(cell).lock().unwrap_or_else(|e| e.into_inner()))
        .collect();
    // Re-anchor every period so this test starts from a known wall clock and
    // cannot inherit an anchor another test initialized long ago.
    for cell in [&TIME_NOTIFY_AT, &SIZE_LOG_AT] {
        *wall_anchor(cell).lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }
    clients().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(client));
    // Neither packet should originate from the fresh timing anchors.
    let mut seen = Vec::new();
    while let Some((packet, _)) =
        read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
    {
        if packet == 0x26 || packet == 0x64 {
            seen.push(packet);
        }
    }
    // Rewinding an anchor past its period must make the next tick fire it,
    // which is what proves the mechanism is a wall clock and not a counter.
    *wall_anchor(&TIME_NOTIFY_AT).lock().unwrap_or_else(|e| e.into_inner()) =
        Instant::now() - Duration::from_millis(TIME_NOTIFY_MS + 1);
    game_tick(|_, tick| tick());
    let mut fired = Vec::new();
    while let Some((packet, _)) =
        read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
    {
        if packet == 0x26 || packet == 0x64 {
            fired.push(packet);
        }
    }
    // Restore before asserting so a failure cannot poison the shared fixture.
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
    TICK.store(old_tick, Ordering::Relaxed);
    WORLD_TIME.store(old_time, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    *actors().lock().unwrap_or_else(|e| e.into_inner()) = old_actors;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
    for (cell, anchor) in [&TIME_NOTIFY_AT, &SIZE_LOG_AT].iter().zip(old_anchors) {
        *wall_anchor(cell).lock().unwrap_or_else(|e| e.into_inner()) = anchor;
    }
    assert!(
        seen.is_empty(),
        "tick-count boundaries fired immediately: {seen:?}"
    );
    assert_eq!(fired, [0x64], "environment tick only sends time notifications");
    assert_eq!(TICKS_PER_SECOND as u64 * TICK_MS, 1000);
}

#[test]
fn game_tick_periods_preserve_the_vanilla_real_time_interval() {
    // The property that must survive a cadence change: a vanilla interval of N
    // game ticks is N * 50ms, so period * TICK_MS must equal that exactly.
    for game_ticks in [10, 20, 40, 80, 100] {
        assert_eq!(
            server_ticks(game_ticks) * TICK_MS,
            game_ticks * 50,
            "game-tick period {game_ticks} no longer spans {}ms",
            game_ticks * 50
        );
    }
    // At the current cadence these are exactly the counts that used to be literal.
    assert_eq!(server_ticks(10), 10); // lava, void, suffocation, contact
    assert_eq!(server_ticks(20), 20); // fire, drowning, elytra, cactus, berries
    assert_eq!(server_ticks(80), 80); // slow natural regeneration
                                      // A period below one server tick must never collapse to zero, which would
                                      // make the modulo divide by zero at a faster cadence.
    assert_eq!(server_ticks(0), 1);
    assert_eq!(server_ticks(1), 1);
}

#[test]
fn stored_tick_durations_match_the_vanilla_game_tick_values() {
    // The real-time duration must survive a cadence change, so each stored
    // threshold is the vanilla game-tick value divided down to server ticks.
    for game_ticks in [10, 20, 40, 80, 100, 200, 300, 1600, 3600, 12000, 16000] {
        assert_eq!(
            server_ticks(game_ticks) * TICK_MS,
            game_ticks * 50,
            "game-tick duration {} no longer spans {}ms",
            game_ticks,
            game_ticks * 50
        );
    }
    // At the current cadence these are exactly the literals used before.
    assert_eq!(server_ticks(200), 200); // furnace total cook time
    assert_eq!(fuel_ticks(name_to_item("coal").unwrap()), 1600);
    assert_eq!(fuel_ticks(name_to_item("coal_block").unwrap()), 16000);
    assert_eq!(server_ticks(300), 300); // air supply
    assert_eq!(server_ticks(12000), 12000); // rain
                                            // Thunder used to share rain's counter, which was 600s rather than the
                                            // vanilla 180s minimum. Pinning the derived value keeps that fixed.
    assert_eq!(server_ticks(3600), 3600);
    // The lazy-schedule ladder keeps its 0.5s..4s real-time steps.
    assert_eq!(
        (1..=4).map(backoff_ticks).collect::<Vec<_>>(),
        vec![10, 20, 40, 80]
    );
    assert_eq!(backoff_ticks(4) * TICK_MS, 4000);
}

#[test]
fn per_tick_rates_keep_the_same_chance_per_real_second() {
    // A per-tick probability is not an interval: the denominator has to scale
    // WITH ticks per second so the chance per real second is unchanged.
    // Crop growth keeps its current 1/30 per second at any cadence.
    assert_eq!(CROP_GROWTH_DENOMINATOR, 600); // 120 at 4TPS, 600 at 20TPS
    assert_eq!(CROP_GROWTH_DENOMINATOR * TICK_MS, 30 * 1000);
    assert_eq!(TICKS_PER_SECOND as u64 * 30, CROP_GROWTH_DENOMINATOR);
    // Every recurring schedule and one-shot life that used to be a tick literal
    // now names its vanilla game-tick value. Each must keep both its previous
    // server-tick literal and its real-time spacing.
    let schedules: [(&str, u64, u64, u64); 5] = [
        ("autosave", AUTOSAVE_GT, 600, 30_000),
        ("spawn cycle", SPAWN_CYCLE_GT, 200, 10_000),
        ("creeper fuse", CREEPER_FUSE_GT, 100, 5_000),
        ("bobber packet", BOBBER_PACKET_GT, 15, 750),
        ("lightning life", BOLT_LIFE_GT, 10, 500),
    ];
    for (name, game_ticks, expected_ticks, millis) in schedules {
        assert_eq!(
            server_ticks(game_ticks),
            expected_ticks,
            "{name} no longer spans its game-tick count"
        );
        assert_eq!(
            server_ticks(game_ticks) * TICK_MS,
            millis,
            "{name} no longer spans {millis}ms"
        );
    }
}

#[test]
fn tnt_fuse_counts_down_in_server_ticks_and_pauses_when_cold() {
    let _world_guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    let old_primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    // Pin the vanilla game-tick values themselves. At 4TPS a one-game-tick drift
    // quantises away, so the projection alone cannot catch it.
    assert_eq!(TNT_FUSE_GT, 80);
    assert_eq!(server_ticks(TNT_FUSE_GT) * TICK_MS, 4000);
    // Chain-lit TNT keeps 0.5s..1.5s of fuse. Assert the production expression,
    // because its 4TPS projection quantises a one-game-tick drift away.
    assert_eq!(chain_fuse_left(0), server_ticks(10));
    assert_eq!(chain_fuse_left(1023), server_ticks(30));
    assert_eq!(chain_fuse_left(0) * TICK_MS, 500);
    assert_eq!(chain_fuse_left(1023) * TICK_MS, 1500);
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
        eid: 9001,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        left: server_ticks(TNT_FUSE_GT) as i32,
    });
    let mut exploded_at = None;
    for step in 1..=200 {
        game_tick(|_, tick| tick());
        if primed().lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            exploded_at = Some(step);
            break;
        }
    }
    // Far outside the hot set the fuse must not advance at all, so an unloaded
    // TNT survives indefinitely instead of exploding on a wall-clock timer.
    primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
        eid: 9002,
        x: 30_000_000.0,
        y: 70.0,
        z: 30_000_000.0,
        left: 3,
    });
    for _ in 0..20 {
        game_tick(|_, tick| tick());
    }
    let cold_left = primed()
        .lock()
        .unwrap()
        .iter()
        .find(|p| p.eid == 9002)
        .map(|p| p.left);
    // Chain-lit TNT keeps its 0.5s..1.5s remaining fuse in game ticks.
    let mut chain_range = Vec::new();
    for jitter in [0u64, 1, 20, 1000, 1023] {
        chain_range.push(server_ticks(10 + jitter.min(20)) as i32);
    }
    *primed().lock().unwrap_or_else(|e| e.into_inner()) = old_primed;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    assert_eq!(
        exploded_at,
        Some(80),
        "the 4s fuse must fire on its 80th hot tick"
    );
    assert_eq!(cold_left, Some(3), "a cold fuse must not count down");
    // jitter 1 now survives the integer divide, which 4TPS quantised away.
    assert_eq!(chain_range, vec![10, 11, 30, 30, 30]);
}

#[test]
fn entity_life_and_pickup_delay_count_server_ticks_and_freeze_when_cold() {
    let _world_guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    let old_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
    let old_xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    // The first tick's environment stage reads whatever hot set a previous test left behind; pin
    // it empty so the xp orb is not already hot when this test starts (it is made hot by
    // refresh_hot on the first tick instead).
    set_test_region(HashSet::new(), old_warm.clone());
    // Pin the vanilla game-tick values, not just their 4TPS projection.
    assert_eq!(PICKUP_DELAY_GT, 10);
    assert_eq!(DROP_LIFE_GT, 6000);
    assert_eq!(XP_LIFE_GT, 6000);
    assert_eq!(server_ticks(PICKUP_DELAY_GT) * TICK_MS, 500);
    assert_eq!(server_ticks(DROP_LIFE_GT) * TICK_MS, 300_000);
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9101,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        item: 1,
        cnt: 1,
        comps: Vec::new(),
        age: 0,
        target: None,
        thrower: None,
    });
    xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
        eid: 9102,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        val: 1,
        age: 0,
    });
    // A drop far outside the hot set must not age, so an unloaded world keeps it.
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9103,
        x: 30_000_000.0,
        y: 70.0,
        z: 30_000_000.0,
        item: 1,
        cnt: 1,
        comps: Vec::new(),
        age: 0,
        target: None,
        thrower: None,
    });
    for _ in 0..5 {
        game_tick(|_, tick| tick());
    }
    let hot_age = drops()
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.eid == 9101)
        .map(|d| d.age);
    let cold_age = drops()
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.eid == 9103)
        .map(|d| d.age);
    let xp_age = xps()
        .lock()
        .unwrap()
        .iter()
        .find(|x| x.eid == 9102)
        .map(|x| x.age);
    // A drop past its lifespan must be removed by the despawn pass.
    let life = server_ticks(DROP_LIFE_GT) as i32;
    drops()
        .lock()
        .unwrap()
        .iter_mut()
        .find(|d| d.eid == 9101)
        .unwrap()
        .age = life;
    for _ in 0..2 {
        game_tick(|_, tick| tick());
    }
    let expired = drops().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|d| d.eid != 9101);
    // Pickup must stay blocked until the delay has elapsed in ticks. Use a hot
    // drop: 9103 is deliberately outside the hot set and therefore never ages.
    drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
        eid: 9104,
        x: 0.5,
        y: 70.0,
        z: 0.5,
        item: 1,
        cnt: 1,
        comps: Vec::new(),
        age: 0,
        target: None,
        thrower: None,
    });
    let mut pickup_ready_at = None;
    for step in 1..=20 {
        game_tick(|_, tick| tick());
        let d = drops()
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.eid == 9104)
            .map(|d| d.age)
            .unwrap_or(0);
        if d >= server_ticks(PICKUP_DELAY_GT) as i32 {
            pickup_ready_at = Some(step);
            break;
        }
    }
    *drops().lock().unwrap_or_else(|e| e.into_inner()) = old_drops;
    *xps().lock().unwrap_or_else(|e| e.into_inner()) = old_xps;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    assert_eq!(hot_age, Some(5), "a hot drop must age once per tick");
    // XP aging runs in the environment stage, which precedes refresh_hot, so it
    // observes the previous tick hot set and trails the drop pass by one tick.
    assert_eq!(
        xp_age,
        Some(4),
        "a hot xp orb must age once per tick, one stage late"
    );
    assert_eq!(cold_age, Some(0), "a cold drop must not age");
    assert!(expired, "a drop past its lifespan must be removed");
    assert_eq!(
        pickup_ready_at,
        Some(10),
        "the 0.5s pickup delay is 10 server ticks"
    );
}

#[test]
fn air_supply_is_derived_everywhere_a_creature_is_constructed() {
    let _world_guard = world_guard();
    // The air supply is a duration, so it must come from the cadence owner. A
    // leftover 4TPS literal would give 3s instead of the vanilla 15s, and only
    // the reset paths had been converted, not the construction sites.
    assert_eq!(AIR_SUPPLY_GT, 300);
    assert_eq!(server_ticks(AIR_SUPPLY_GT) * TICK_MS, 15_000);
    let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    let expected = server_ticks(AIR_SUPPLY_GT) as i32;
    // Every construction path shares one helper, so exercising the spawn path
    // covers the sites that build creatures directly.
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    game_tick(|_, tick| tick());
    let mut seen: Vec<i32> = mobs()
        .lock()
        .unwrap()
        .iter()
        .map(|m| *m.air.lock().unwrap_or_else(|e| e.into_inner()))
        .collect();
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = old_mobs;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    seen.retain(|air| *air > 0);
    assert!(
        seen.iter().all(|air| *air == expected),
        "air supply was {seen:?}, expected {expected}"
    );
}

#[test]
fn projectile_lifetimes_keep_their_real_time_at_any_cadence() {
    // AbstractArrow uses 1200 game ticks only after it is in the ground; it has
    // no corresponding flying lifetime. Other projectiles retain their own TTLs.
    for (name, game_ticks, millis) in [
        ("pearl", PEARL_TTL_GT, 12_500u64),
        ("snowball", SNOWBALL_TTL_GT, 15_000),
    ] {
        assert_eq!(
            server_ticks(game_ticks) * TICK_MS,
            millis,
            "{name} no longer spans {millis}ms"
        );
    }
    assert_eq!(ARROW_TTL_GT, 1200);
    assert_eq!(MOB_ARROW_TTL_GT, 1200);
    assert_eq!(server_ticks(ARROW_TTL_GT) * TICK_MS, 60_000);
    assert_eq!(server_ticks(MOB_ARROW_TTL_GT) * TICK_MS, 60_000);
}

#[test]
fn remaining_tick_periods_and_chances_keep_their_real_time() {
    // Same class as the projectile TTLs: recurring periods must divide by
    // GAME_TICKS_PER_TICK, and per-tick probabilities must multiply by
    // TICKS_PER_SECOND. Getting the direction wrong changes the rate 5x or 8x.
    for (name, game_ticks, millis) in [
        ("starvation", STARVE_GT, 4_000u64),
        ("fluid tick", FLUID_TICK_GT, 1_500),
    ] {
        assert_eq!(
            server_ticks(game_ticks) * TICK_MS,
            millis,
            "{name} no longer spans {millis}ms"
        );
    }
    // Per-tick probabilities keep the same chance per real second. The rate is
    // ticks per second over the denominator, and it must equal the 4TPS rate.
    for (name, denominator, old_denominator) in [
        ("rain", RAIN_CHANCE_DENOMINATOR, 6000u64),
        ("mob spawn", MOB_SPAWN_CHANCE_DENOMINATOR, 400u64),
    ] {
        assert_eq!(
            TICKS_PER_SECOND as u64 * old_denominator,
            4 * denominator,
            "{name} no longer fires at the same rate per second as at 4TPS"
        );
    }
}

#[test]
fn tick_pacing_holds_cadence_and_refuses_to_catch_up() {
    // The deadline must advance by exactly one interval each tick, so tick work
    // that overruns does not walk the clock later. A plain sleep(TICK_MS) would
    // lose the overrun every tick and drift.
    let start = Instant::now();
    let mut deadline = start;
    for _ in 0..100 {
        deadline += Duration::from_millis(TICK_MS);
    }
    assert_eq!(deadline, start + Duration::from_millis(TICK_MS * 100));
    // Without an overrun the deadline is kept, so cadence does not slip.
    assert_eq!(next_deadline(deadline, false), deadline);
    // With an overrun the deadline is re-anchored to now, so the loop cannot
    // spin to catch up and add more work to an already overloaded server.
    let reanchored = next_deadline(deadline, true);
    assert!(reanchored >= start);
    assert!(reanchored < deadline);
    // The interval itself must be the single cadence owner.
    assert_eq!(
        Duration::from_millis(TICK_MS),
        Duration::from_millis(1000 / TICKS_PER_SECOND as u64)
    );
}

#[test]
#[ignore = "explicit release-profile run from the isolated tick profiler"]
fn profile_game_tick() {
    let _world_guard = world_guard();
    let scratch =
        std::env::var("MEGU_TICK_PROFILE_DIR").expect("use the isolated profiling runner");
    assert_eq!(
        std::env::current_dir().unwrap(),
        std::path::PathBuf::from(scratch)
    );
    assert_ne!(
        std::env::current_dir().unwrap(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    );
    assert!(
        !worldgen::enabled(),
        "this fixture measures the flat/headless tick only"
    );
    for (scenario, actor_count, machines, active) in [
        ("empty", 0, 0, false),
        ("idle_actor", 1, 0, false),
        ("idle_furnaces", 1, 400, false),
        ("active_furnaces", 1, 400, true),
        ("crowded_actors", 100, 0, false),
        ("dense_actors", 100, 0, false),
        // Without drops, xp, crops and mobs in the fixture the per-item membership
        // locks never fire, so hoisting them cannot be measured.
        ("entity_heavy", 1, 0, false),
        ("entity_heavy_furnaces", 1, 400, true),
        // The arm the other furnace scenarios cannot exercise. A fixture with no
        // datapacks leaves the smelt list empty, so resolving a result costs nothing
        // there and the recipe cache has nothing to save. This one loads 40 pack
        // recipes that match nothing, so each furnace walks the whole list.
        ("active_furnaces_pack", 1, 400, true),
        // A pile: the bucket merge is O(n x neighbourhood), so concentrating
        // drops in one area grows the neighbourhood back toward n.
        ("drop_pile", 1, 0, false),
    ] {
        actors().lock().unwrap_or_else(|e| e.into_inner()).clear();
        furnaces().lock().unwrap_or_else(|e| e.into_inner()).clear();
        forceloaded().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        xps().lock().unwrap_or_else(|e| e.into_inner()).clear();
        crops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        json_smelts().lock().unwrap_or_else(|e| e.into_inner()).clear();
        if scenario == "active_furnaces_pack" {
            for i in 0..40i64 {
                json_smelts()
                    .lock()
                    .unwrap()
                    .push((Ingr::Item(900_000 + i), 42, 1, 0.0));
            }
            CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        }
        if scenario == "drop_pile" {
            // 600 drops inside a 3x3 block area, all mergeable, plus 600 spread
            // far apart that must not merge, to separate merge cost from scan cost.
            for i in 0..600 {
                let (x, y, z) = (
                    0.5 + (i % 3) as f64 * 0.05,
                    70.0,
                    0.5 + (i / 3 % 3) as f64 * 0.05,
                );
                drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
                    eid: 30_000 + i,
                    x,
                    y,
                    z,
                    item: 811,
                    cnt: 1,
                    comps: Vec::new(),
                    age: i,
                    target: None,
                    thrower: None,
                });
            }
            for i in 0..600 {
                let (x, y, z) = (
                    400.0 + (i % 20) as f64 * 0.4,
                    70.0,
                    400.0 + (i / 20) as f64 * 0.4,
                );
                drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
                    eid: 31_000 + i,
                    x,
                    y,
                    z,
                    item: 812,
                    cnt: 1,
                    comps: Vec::new(),
                    age: i,
                    target: None,
                    thrower: None,
                });
            }
        }
        if scenario.starts_with("entity_heavy") {
            for i in 0..600 {
                let (x, y, z) = (16.0 * (i % 20) as f64, 70.0, 16.0 * (i / 20) as f64);
                drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
                    eid: 20_000 + i,
                    x,
                    y,
                    z,
                    item: 811,
                    cnt: 1,
                    comps: Vec::new(),
                    age: (i % 400),
                    target: None,
                    thrower: None,
                });
                xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
                    eid: 21_000 + i,
                    x,
                    y,
                    z,
                    val: 1,
                    age: (i % 400),
                });
                crops()
                    .lock()
                    .unwrap()
                    .insert(ow_block((x as i32, y as i32, z as i32)), (i % 7) as u8);
                mobs().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(Mob {
                    dim: DimId::Overworld,
                    eid: 22_000 + i,
                    uuid: [0u8; 16],
                    etype: 124,
                    pos: Mutex::new((x + 1.0, y, z, 0.0, 0.0)),
                    hp: Mutex::new(20.0),
                    last_hit: Mutex::new(Instant::now()),
                    hurt_at: Mutex::new(Instant::now()),
                    last_hurt_tick: Mutex::new(None),
                    vel: Mutex::new([0.0; 3]),
                    fuse: Mutex::new(0),
                    fire_ticks: Mutex::new(0),
                    love: Mutex::new(0),
                    air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
                }));
            }
        }
        TICK.store(1, Ordering::Relaxed);
        TICK_IDX.store(0, Ordering::Relaxed);
        WORLD_TIME.store(1000, Ordering::Relaxed);
        for i in 0..actor_count {
            let name = format!("tick-profile-{i}");
            let pos = if scenario == "dense_actors" {
                (16.0 * (i % 10) as f64, 70.0, 16.0 * (i / 10) as f64)
            } else {
                (0.0, 70.0, 0.0)
            };
            actors().lock().unwrap_or_else(|e| e.into_inner()).insert(
                name.clone(),
                Arc::new(Actor {
                    name,
                    eid: 4242 + i,
                    pos: Mutex::new(pos),
                    look: Mutex::new(None),
                    action: Mutex::new(""),
                    held: Mutex::new((0, 0, Vec::new())),
                    inv: Mutex::new(HashMap::new()),
                }),
            );
        }
        for i in 0..machines {
            furnaces().lock().unwrap_or_else(|e| e.into_inner()).insert(
                ow_block((i % 16, 70 + i / 256, (i / 16) % 16)),
                furnace(if active { 64 } else { 0 }),
            );
        }
        rebuild_furnace_due_queue();
        for _ in 0..100 {
            game_tick(|_, tick| tick());
        }
        let mut totals: std::collections::BTreeMap<&str, (u128, u128, usize)> =
            std::collections::BTreeMap::new();
        let mut samples = Vec::with_capacity(1000);
        for _ in 0..1000 {
            let start = Instant::now();
            game_tick(|name, tick| {
                let begin = Instant::now();
                tick();
                let elapsed = begin.elapsed().as_nanos();
                let item = totals.entry(name).or_default();
                item.0 += elapsed;
                item.1 = item.1.max(elapsed);
                item.2 += 1;
            });
            samples.push(start.elapsed().as_nanos());
        }
        if machines > 0 {
            // Assert the machines actually ran, so a faster measurement cannot be
            // a stage that silently stopped doing work. The counts themselves are
            // cadence dependent, so bound them rather than pin them.
            let fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            for f in fs.values() {
                assert_eq!(
                    (
                        f.output.1 > 0,
                        f.progress > 0,
                        f.burn_left > 0,
                        f.fuel.1 < 64
                    ),
                    if active {
                        (true, true, true, true)
                    } else {
                        (false, false, false, false)
                    }
                );
            }
        }
        samples.sort_unstable();
        println!(
            "PROFILE\t{scenario}\ttick\t{}\t{}\t{}\t{}\t{}",
            samples.len(),
            samples.iter().sum::<u128>(),
            samples[499],
            samples[949],
            samples[989]
        );
        for (stage, (total, max, calls)) in totals {
            println!("PROFILE\t{scenario}\t{stage}\t{calls}\t{total}\t{max}");
        }
    }
}

/// The velocity itself must decay, which only a test driving the production loop
/// can observe. Checking the arithmetic alone passes even when arrow_tick still
/// applies drag to the displacement.
#[test]
fn the_production_arrow_loop_decays_horizontal_velocity() {
    let _world_guard = world_guard();
    let old_arrows = std::mem::take(&mut *arrows().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
        eid: 8001,
        owner: 1,
        x: 0.5,
        y: 120.0,
        z: 0.5,
        dx: 1.0,
        dy: 0.0,
        dz: 0.0,
        // A flying arrow with one ground tick left must keep flying.
        ttl: 1,
        dmg: 6.0,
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
    });
    let (mut prev_x, mut prev_v) = (0.5f64, 1.0f64);
    let mut steps = Vec::new();
    for _ in 0..5 {
        game_tick(|_, tick| tick());
        let a = arrows().lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = a.iter().find(|a| a.eid == 8001) else {
            break;
        };
        let (x, v) = (a.x, a.dx);
        steps.push((x - prev_x, v));
        prev_x = x;
        prev_v = v;
    }
    let survived_flight = steps.len() == 5;
    {
        let mut arrows = arrows().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arrow) = arrows.iter_mut().find(|a| a.eid == 8001) {
            arrow.stuck = true;
            arrow.ttl = 2;
        }
    }
    arrow_tick();
    let stuck_ttl_after_one_tick = arrows()
        .lock()
        .unwrap()
        .iter()
        .find(|a| a.eid == 8001)
        .map(|a| a.ttl);
    arrow_tick();
    let removed_after_two_ticks = arrows().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|a| a.eid != 8001);
    *arrows().lock().unwrap_or_else(|e| e.into_inner()) = old_arrows;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    assert!(
        survived_flight,
        "the flying arrow expired at its ground TTL"
    );
    assert_eq!(
        stuck_ttl_after_one_tick,
        Some(1),
        "a stuck arrow counts down its in-ground lifetime"
    );
    assert!(
        removed_after_two_ticks,
        "a stuck arrow expires when its in-ground lifetime ends"
    );
    // Vanilla 1.21.1 AbstractArrow.tick computes the destination with the
    // incoming velocity, then applies drag and gravity to the next velocity.
    let mut incoming = 1.0f64;
    for (step, velocity) in &steps {
        assert!(
            (*step - incoming).abs() < 1e-9,
            "displacement {step} != incoming velocity {incoming}"
        );
        let outgoing = incoming * 0.99;
        assert!(
            (*velocity - outgoing).abs() < 1e-9,
            "velocity after drag {velocity} != {outgoing}"
        );
        incoming = outgoing;
    }
    assert!(prev_v < 0.96, "velocity barely decayed: {prev_v}");
}

/// Pins how water spreads under the current implementation, cell by cell and tick
/// by tick. The scheduled-tick migration must reproduce this trace exactly: it
/// replaces the per-tick sweep of every registered cell with a delay queue, and a
/// scheduling site that is missed would make a cell stop updating. A trace is the
/// only way to see that, because the failure is silent.
///
/// This pins the pre-migration behaviour, not vanilla's. It is an equivalence
/// gate for the migration, not a parity claim.
#[test]
fn water_spread_trace_is_stable_across_the_scheduler_migration() {
    let _world_guard = world_guard();
    let old_waters = std::mem::take(&mut *waters().lock().unwrap_or_else(|e| e.into_inner()));
    let old_water_queue = std::mem::replace(
        &mut *water_queue().lock().unwrap_or_else(|e| e.into_inner()),
        tick_queue::TickQueue::new(),
    );
    let old_backoff = std::mem::take(&mut *backoff().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_block_ticks = std::mem::replace(
        &mut *block_ticks().lock().unwrap_or_else(|e| e.into_inner()),
        scheduled_ticks::ScheduledTicks::new(),
    );
    let old_fluid_owner = std::mem::replace(
        &mut *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()),
        GeneratedFluidOwner::new(),
    );
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    refresh_hot();
    // One source block at the surface of a flat warm area.
    // In the air above the surface: this exercises the falling column, which
    // schedules a new cell every tick and is the path the queue replaces. A
    // surface source barely flows in the current implementation, so it would not
    // exercise the scheduler at all.
    // High enough that forty ticks of falling cannot reach the ground whatever
    // the surface height is, so the trace does not depend on whether another test
    // has left worldgen enabled.
    let y = 150;
    let src = name_to_state("water").unwrap_or(80);
    // Snapshot the column so the test can put it back: leaving flooded cells in
    // the shared world makes any later test that reads the world order-dependent.
    // Clear the column to air first so a prior test's residue in (0, 105..=151, 0)
    // cannot pre-populate the falling water column.
    let original: Vec<(i32, u32)> = (105..=151).map(|y| (y, block_at(0, y, 0))).collect();
    for cy in 105..=151 {
        if block_at(0, cy, 0) != 0 {
            set_block(0, cy, 0, 0);
        }
    }
    set_block(0, y, 0, src);
    // Record the water cells and their levels after each tick.
    let mut trace: Vec<Vec<(i32, i32, i32, u32)>> = Vec::new();
    for _ in 0..40 {
        game_tick(|_, tick| tick());
        let mut cells: Vec<(i32, i32, i32, u32)> = {
            let w = world().read_all();
            let mut v = Vec::new();
            for (&(_dim, cx, cz), c) in w.iter() {
                for (idx, st) in c.iter() {
                    let (wx, wy, wz) = (
                        cx * 16 + (*idx & 15) as i32,
                        (*idx >> 8) as i32 + MIN_Y,
                        cz * 16 + ((*idx >> 4) & 15) as i32,
                    );
                    if (80..=95).contains(st) && wx == 0 && wz == 0 {
                        v.push((wx, wy, wz, *st - 80));
                    }
                }
            }
            v
        };
        cells.sort_unstable();
        trace.push(cells);
    }
    let flooded = trace.last().unwrap().len();
    let max_level = trace.last().unwrap().iter().map(|c| c.3).max().unwrap_or(0);
    for (y, st) in original {
        set_block(0, y, 0, st);
    }
    *waters().lock().unwrap_or_else(|e| e.into_inner()) = old_waters;
    *water_queue().lock().unwrap_or_else(|e| e.into_inner()) = old_water_queue;
    *backoff().lock().unwrap_or_else(|e| e.into_inner()) = old_backoff;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = old_block_ticks;
    *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = old_fluid_owner;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    // The scenario must actually do something, or the trace proves nothing.
    assert!(flooded > 3, "the source barely spread: {flooded} cells");
    assert!(max_level >= 1, "no flowing level appeared");
    let per_tick: Vec<(usize, u32)> = trace
        .iter()
        .map(|c| (c.len(), c.iter().map(|x| x.3).max().unwrap_or(0)))
        .collect();
    // Vanilla 1.21.1 water flows on a 5-tick cadence: ticks 1..=4 keep only the
    // source (1 cell, level 0), then each 5th tick adds one falling level-8 cell.
    let expected_per_tick: Vec<(usize, u32)> = (1..=40)
        .map(|t| {
            let count = 1 + t / 5;
            let max_lvl = if count > 1 { 8u32 } else { 0u32 };
            (count, max_lvl)
        })
        .collect();
    // The source keeps level 0 and the 8 falling cells below it (y=142..=149) are level 8.
    let mut expected_final: Vec<(i32, i32, i32, u32)> =
        (142..=149).map(|y| (0, y, 0, 8u32)).collect();
    expected_final.push((0, 150, 0, 0));
    assert_eq!(
        per_tick, expected_per_tick,
        "the fluid scheduler changed how many cells run or when they run"
    );
    let mut actual = trace.last().unwrap().clone();
    let mut exp = expected_final.clone();
    actual.sort_unstable();
    exp.sort_unstable();
    let missing: Vec<_> = exp.iter().filter(|c| !actual.contains(c)).collect();
    let extra: Vec<_> = actual.iter().filter(|c| !exp.contains(c)).collect();
    assert_eq!((missing, extra), (vec![], vec![]), "flooded set differs");
}

/// Pins hopper item movement tick by tick, for the same reason as the water
/// trace: the scheduler migration replaces the sweep of every registered hopper,
/// and a missed re-queue would silently stop a hopper moving items.
#[test]
fn hopper_transfer_trace_is_stable_across_the_scheduler_migration() {
    let _world_guard = world_guard();
    let old_hoppers = std::mem::take(&mut *hoppers().lock().unwrap_or_else(|e| e.into_inner()));
    let old_chests = std::mem::take(&mut *chests().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    refresh_hot();
    let hy = 120;
    let hopper_st = 9225u32; // facing down
    let chest_st = name_to_state("chest").unwrap_or(9225);
    set_block(0, hy, 0, hopper_st);
    set_block(0, hy - 1, 0, chest_st);
    hoppers().lock().unwrap_or_else(|e| e.into_inner()).insert((0, hy, 0));
    let item = name_to_item("raw_iron").unwrap_or(1);
    chests()
        .lock()
        .unwrap()
        .entry(ContainerKey::ow((0, hy, 0)))
        .or_default()
        .insert(0, (item, 3, Vec::new()));
    let mut trace: Vec<(u8, u8)> = Vec::new();
    for _ in 0..24 {
        game_tick(|_, tick| tick());
        let own = chests()
            .lock()
            .unwrap()
            .get(&ContainerKey::ow((0, hy, 0)))
            .map(|m| m.values().map(|v| v.1).sum::<u8>())
            .unwrap_or(0);
        let dst = chests()
            .lock()
            .unwrap()
            .get(&ContainerKey::ow((0, hy - 1, 0)))
            .map(|m| m.values().map(|v| v.1).sum::<u8>())
            .unwrap_or(0);
        trace.push((own, dst));
    }
    // restore
    set_block(0, hy, 0, 0);
    set_block(0, hy - 1, 0, 0);
    *hoppers().lock().unwrap_or_else(|e| e.into_inner()) = old_hoppers;
    *chests().lock().unwrap_or_else(|e| e.into_inner()) = old_chests;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    // Vanilla hopper transfer cooldown: one item every 8 game ticks (ticks 0, 8, 16).
    let expected: Vec<(u8, u8)> = std::iter::repeat_n((2, 1), 8)
        .chain(std::iter::repeat_n((1, 2), 8))
        .chain(std::iter::repeat_n((0, 3), 8))
        .collect();
    assert_eq!(
        trace, expected,
        "the hopper scheduler changed what moves, or when"
    );
}

/// Pins lava flow for the same reason as water and hoppers. Lava's cadence is the
/// complication: lava_tick runs once per server_ticks(FLUID_TICK_GT), while the
/// queue advances one step per due() call, so the delay must be expressed in
/// invocations. Because a cell can only ever be visited on those boundaries,
/// "due at tick T" and "first visit at or after T" are the same thing, and the
/// conversion is exact rather than an approximation.
#[test]
fn lava_spread_trace_is_stable_across_the_scheduler_migration() {
    let _world_guard = world_guard();
    let old_lavas = std::mem::take(&mut *lavas().lock().unwrap_or_else(|e| e.into_inner()));
    let old_lava_queue = std::mem::replace(
        &mut *lava_queue().lock().unwrap_or_else(|e| e.into_inner()),
        tick_queue::TickQueue::new(),
    );
    let old_backoff = std::mem::take(&mut *backoff().lock().unwrap_or_else(|e| e.into_inner()));
    let old_fluid_owner = std::mem::replace(
        &mut *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()),
        GeneratedFluidOwner::new(),
    );
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    refresh_hot();
    // High enough that the test never reaches terrain whatever worldgen state
    // another test leaves behind. Snapshot the full 7x7 horizontal spread footprint
    // (`lava_slope_find_distance` = 3) so sideways arms that pour downward never
    // leak into later tests at `(0, 150, 0)`.
    let top = 150;
    let src = name_to_state("lava").unwrap_or(96);
    let mut original: Vec<(i32, i32, i32, u32)> = Vec::new();
    for dx in -3..=3 {
        for dz in -3..=3 {
            for y in 95..=151 {
                let st = block_at(dx, y, dz);
                original.push((dx, y, dz, st));
                if st != 0 {
                    set_block(dx, y, dz, 0);
                }
            }
        }
    }
    set_block(0, top, 0, src);
    let mut trace: Vec<(u64, Vec<u32>)> = Vec::new();
    let mut last: Vec<u32> = Vec::new();
    for tick in 0..400u64 {
        game_tick(|_, t| t());
        let mut col: Vec<u32> = (80..=152).map(|y| block_at(0, y, 0)).collect();
        col.retain(|st| (96..=111).contains(st));
        if col != last {
            trace.push((tick, col.clone()));
            last = col;
        }
    }
    for (dx, y, dz, st) in original {
        if block_at(dx, y, dz) != st {
            set_block(dx, y, dz, st);
        }
    }
    *lavas().lock().unwrap_or_else(|e| e.into_inner()) = old_lavas;
    *lava_queue().lock().unwrap_or_else(|e| e.into_inner()) = old_lava_queue;
    *backoff().lock().unwrap_or_else(|e| e.into_inner()) = old_backoff;
    *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = old_fluid_owner;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    assert!(trace.len() > 3, "lava never flowed: {trace:?}");
    // One falling-lava cell (104) is added below the source (96) per invocation,
    // and invocations land every server_ticks(FLUID_TICK_GT).
    assert_eq!(trace[0], (0, vec![96u32]), "the source must start alone");
    for (k, (tick, col)) in trace.iter().enumerate().skip(1) {
        let mut expected = vec![104u32; k];
        expected.push(96);
        assert_eq!(col, &expected, "column shape at change {k}");
        assert_eq!(*tick, 29 + 30 * (k as u64 - 1), "timing at change {k}");
    }
}

/// A neighbour change has to make a backed-off fluid cell due promptly. Clearing
/// the backoff map alone did not: the delay queues carry their own deadline, so a
/// waiting cell kept its old slot and was not visited until it came round, which
/// is the opposite of being woken. This is the regression for that.
#[test]
fn a_neighbour_change_promotes_a_waiting_fluid_cell() {
    let _world_guard = world_guard();
    let pos = (3, 70, 3);
    // Park the cell far out in the queue, as a backed-off cell would be.
    water_queue()
        .lock()
        .unwrap()
        .schedule(pos, tick_queue::MAX_DELAY);
    assert!(
        !water_queue().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the cell must be waiting"
    );
    // A block change next to it must pull it forward.
    sched_invalidate(pos.0 + 1, pos.1, pos.2);
    // drain one tick's worth: the promoted cell must be in it
    let mut found = false;
    for _ in 0..2 {
        let due = {
            let mut q = water_queue().lock().unwrap_or_else(|e| e.into_inner());
            q.due()
        };
        if due.contains(&pos) {
            found = true;
            break;
        }
    }
    // clean up whatever is left
    water_queue().lock().unwrap_or_else(|e| e.into_inner()).cancel(pos);
    assert!(
        found,
        "a neighbour change must wake a waiting cell within two ticks"
    );
}

/// The spread traces cannot cover this: a flowing cell returns before it is ever
/// backed off, so its re-queue always takes the no-backoff branch where the period
/// does not matter. Replacing the period with 1 left every trace green, which is
/// the gap this closes. The conversion itself is what a periodic system gets wrong
/// (lava was thirty times too slow before), so it is pinned directly.
#[test]
fn a_periodic_system_expresses_its_backoff_in_invocations() {
    let _world_guard = world_guard();
    let pos = (11, 70, 11);
    let period = server_ticks(FLUID_TICK_GT);
    // How many invocations pass before the cell comes due.
    let invocations = |ahead: u64| -> usize {
        backoff()
            .lock()
            .unwrap()
            .insert(
                (DimId::Overworld, pos.0, pos.1, pos.2),
                (TICK_IDX.load(Ordering::Relaxed) + ahead, 1),
            );
        lava_queue().lock().unwrap_or_else(|e| e.into_inner()).cancel(pos);
        requeue_lava(pos.0, pos.1, pos.2);
        for n in 1..=12 {
            let due = {
                let mut q = lava_queue().lock().unwrap_or_else(|e| e.into_inner());
                q.due()
            };
            if due.contains(&pos) {
                return n;
            }
        }
        panic!("the cell never came due");
    };
    // A backoff inside the next period still lands on the next invocation, because
    // that is the earliest moment the system can visit it at all.
    assert_eq!(invocations(1), invocations(period), "within one period");
    assert_eq!(
        invocations(period + 1),
        invocations(2 * period),
        "one period later"
    );
    assert_eq!(
        invocations(2 * period + 1),
        invocations(3 * period),
        "two periods later"
    );
    assert!(
        invocations(period + 1) > invocations(period),
        "crossing a period boundary must cost an invocation"
    );
    lava_queue().lock().unwrap_or_else(|e| e.into_inner()).cancel(pos);
    backoff()
        .lock()
        .unwrap()
        .remove(&(DimId::Overworld, pos.0, pos.1, pos.2));
}

/// The delay queue caps a wait at four seconds, but the backoff ladder does not:
/// after four consecutive no-op visits `backoff_ticks` returns more than
/// `MAX_DELAY`, so the queue on its own would visit the cell early. The
/// `sched_ready` guard is what holds the cell to its real deadline, which makes it
/// load-bearing rather than the "cannot fire" net a reachability model suggested.
/// This drives the real `game_tick`/`water_tick` path and reads the visit times
/// off the backoff map's fail counter, because the guard re-queues without
/// touching that counter.
#[test]
fn a_backoff_past_the_queue_cap_waits_for_its_real_deadline() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _world_guard = world_guard();

    // This test drives 700 production `game_tick`s. Without parking the live
    // world/client/entity state, earlier tests turn every one of those ticks
    // into unrelated chunk/entity work and the backoff probe itself becomes a
    // minutes-long full-suite stall. The snapshot restores that state even
    // when an assertion fails.
    let _snapshot = WorldSnapshot::take();
    let old_waters = std::mem::take(&mut *waters().lock().unwrap_or_else(|e| e.into_inner()));
    let old_queue = std::mem::replace(
        &mut *water_queue().lock().unwrap_or_else(|e| e.into_inner()),
        tick_queue::TickQueue::new(),
    );
    let old_backoff = std::mem::take(&mut *backoff().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    refresh_hot();

    assert!(
        backoff_ticks(5) > tick_queue::MAX_DELAY as u64,
        "this test is vacuous unless the ladder exceeds the queue cap"
    );
    let pos = (0, 150, 0);
    let stone = name_to_state("stone").unwrap();
    let water = name_to_state("water").unwrap();
    let cells = [
        (0, 150, 0),
        (0, 149, 0),
        (1, 150, 0),
        (-1, 150, 0),
        (0, 150, 1),
        (0, 150, -1),
    ];
    let original: Vec<(i32, i32, i32, u32)> = cells
        .iter()
        .map(|&(x, y, z)| (x, y, z, block_at(x, y, z)))
        .collect();
    for &(x, y, z) in &cells[1..] {
        set_block(x, y, z, stone);
    }
    // Placing the water registers and schedules it. Walled in on every side it has
    // no work to do, so each visit is a no-op and the ladder climbs past the cap.
    set_block(pos.0, pos.1, pos.2, water);

    let mut visits: Vec<u64> = Vec::new();
    let mut fails = 0u32;
    for t in 0..=700u64 {
        game_tick(|_, tick| tick());
        if let Some((_, f)) = backoff()
            .lock()
            .unwrap()
            .get(&(DimId::Overworld, pos.0, pos.1, pos.2))
            .copied()
        {
            if f != fails {
                fails = f;
                visits.push(t);
            }
        }
    }
    for (x, y, z, st) in original {
        set_block(x, y, z, st);
    }
    *waters().lock().unwrap_or_else(|e| e.into_inner()) = old_waters;
    *water_queue().lock().unwrap_or_else(|e| e.into_inner()) = old_queue;
    *backoff().lock().unwrap_or_else(|e| e.into_inner()) = old_backoff;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);

    let deltas: Vec<u64> = visits.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        deltas.len() >= 6,
        "the ladder must climb past the cap: {visits:?}"
    );
    let expected: Vec<u64> = (1..=deltas.len() as u64).map(backoff_ticks).collect();
    // The claim is "not early": a queue-cap failure visits at MAX_DELAY (80 ticks) where the
    // real ladder is 160 or 320, so an early visit is the bug. The upper bound is the
    // measured clock drift: under the full gate's load a visit lands 1–3 ticks late (41,
    // 162, 163 against 40, 160, 160), which is the global tick counter moving inside the
    // window, not the guard releasing early. Six isolated runs and two full 8-thread suites
    // show no drift at all, so the tolerance stays small and one-sided.
    for (index, (got, want)) in deltas.iter().zip(expected.iter()).enumerate() {
        assert!(
            *got >= *want,
            "visit {} came {} ticks into a {}-tick backoff: the guard released early \
             instead of holding the real deadline (visits: {visits:?})",
            index + 1,
            got,
            want
        );
        assert!(
            *got <= want + 4,
            "visit {} came {} ticks into a {}-tick backoff, more than clock drift explains \
             (visits: {visits:?})",
            index + 1,
            got,
            want
        );
    }
}

/// Vanilla grows sugar cane one stage per random tick and adds a block on the tick that
/// would pass age 15, so sixteen random ticks raise the column by one. That makes it the
/// one behaviour a random tick can drive that can be pinned exactly, which is why it is
/// the first consumer of the stream.
#[cfg(megu_vanilla_data)]
#[test]
fn sixteen_random_ticks_raise_sugar_cane_one_block() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (old_hot, old_warm) = test_region();
    let top = 150;
    let cane = name_to_state("sugar_cane").expect("sugar_cane must exist");
    let sand = name_to_state("sand").expect("sand must exist");
    let water = name_to_state("water").expect("water must exist");
    let original: Vec<(i32, u32)> = (top - 1..=top + 4).map(|y| (y, block_at(0, y, 0))).collect();
    let orig_water = block_at(1, top - 1, 0);
    for y in top..=top + 4 {
        set_block(0, y, 0, 0);
    }
    set_block(0, top - 1, 0, sand);
    set_block(1, top - 1, 0, water);
    set_block(0, top, 0, cane);

    let reg = crate::block_registry::breg().expect("the block registry must load from assets/");
    let tick = || on_random_tick(crate::block_registry::breg().unwrap(), 0, top, 0);
    let age = |y: i32| {
        reg.get_prop(block_at(0, y, 0), "age")
            .and_then(|a| a.parse::<u32>().ok())
    };
    let is_cane = |y: i32| reg.name_of(block_at(0, y, 0)) == "minecraft:sugar_cane";

    assert!(
        is_cane(top) && !is_cane(top + 1),
        "the test must start with one cane"
    );
    assert_eq!(age(top), Some(0), "a placed cane starts at age 0");

    // Fifteen ticks walk the age up without adding a block.
    for i in 0..15 {
        tick();
        assert!(
            !is_cane(top + 1),
            "no block may appear before the sixteenth tick (tick {i})"
        );
    }
    assert_eq!(age(top), Some(15), "fifteen ticks must reach age 15");

    // The sixteenth adds the block above and resets the age.
    tick();
    assert!(is_cane(top + 1), "the sixteenth tick must add a cane above");
    assert_eq!(age(top), Some(0), "adding a block must reset the age");
    assert_eq!(age(top + 1), Some(0), "the new cane starts at age 0");

    // Sixteen more make three, and a third round must not make four.
    for _ in 0..16 {
        tick();
        on_random_tick(crate::block_registry::breg().unwrap(), 0, top + 1, 0);
    }
    assert!(
        is_cane(top + 2) && !is_cane(top + 3),
        "the column must stop at height 3"
    );
    for _ in 0..40 {
        tick();
        on_random_tick(crate::block_registry::breg().unwrap(), 0, top + 1, 0);
        on_random_tick(crate::block_registry::breg().unwrap(), 0, top + 2, 0);
    }
    assert!(
        !is_cane(top + 3),
        "a column of three must not grow a fourth"
    );

    for (y, st) in original {
        set_block(0, y, 0, st);
    }
    set_block(1, top - 1, 0, orig_water);
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(old_hot, old_warm);
}

/// The two light computations run per chunk send, which the tick fixture never reaches, so
/// they are measured here directly. Run with --nocapture to see the numbers. The point of the
/// pair is the difference: with no light source in the chunk the block light spread must do
/// nothing, and that is what makes it safe to compute unconditionally.
#[cfg(megu_vanilla_data)]
#[test]
fn measure_the_light_cost_per_chunk() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    refresh_hot();

    let time_it = |f: &mut dyn FnMut()| {
        let t = std::time::Instant::now();
        f();
        t.elapsed()
    };
    let rounds = 200;

    let sky = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(sky_light_sections(0, 0));
        }
    });
    let gen = GenSources::new();
    let none = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(block_light_sections(0, 0, &gen));
        }
    });

    // With a torch placed, the block light spread has something to do.
    let (tx, ty, tz) = (5, height_at(5, 7), 7);
    let old = block_at(tx, ty, tz);
    set_block(
        tx,
        ty,
        tz,
        name_to_state("torch").expect("torch must exist"),
    );
    let lit = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(block_light_sections(0, 0, &gen));
        }
    });
    set_block(tx, ty, tz, old);

    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;

    // Split the sky cost: the surface lookup and the walk down through block_at are the two
    // candidates, and which one dominates decides what to fix.
    let heights = time_it(&mut || {
        for _ in 0..rounds {
            for lz in 0..16 {
                for lx in 0..16 {
                    std::hint::black_box(height_at(lx, lz));
                }
            }
        }
    });
    let walks = time_it(&mut || {
        for _ in 0..rounds {
            let reg = crate::block_registry::breg().unwrap();
            for lz in 0..16 {
                for lx in 0..16 {
                    let mut y = height_at(lx, lz) - 1;
                    let mut steps = 0;
                    while steps < 16 {
                        if reg.opacity_of(block_at(lx, y, lz)) > 0 {
                            break;
                        }
                        y -= 1;
                        steps += 1;
                    }
                }
            }
        }
    });
    // The two halves of sky_light_sections, measured apart: building the floors, and packing
    // them. The split so far did not add up, and guessing which half was missing has been
    // wrong twice, so both are timed with the same inputs the real call uses.
    let reg = crate::block_registry::breg().unwrap();
    let mut real_floors = [0i32; 256];
    for lz in 0..16usize {
        for lx in 0..16usize {
            let mut y = height_at(lx as i32, lz as i32) - 1;
            let mut steps = 0;
            while steps < 16 {
                if reg.opacity_of(block_at(lx as i32, y, lz as i32)) > 0 {
                    break;
                }
                y -= 1;
                steps += 1;
            }
            real_floors[(lz << 4) | lx] = y;
        }
    }
    let floors_only = time_it(&mut || {
        for _ in 0..rounds {
            for lz in 0..16usize {
                for lx in 0..16usize {
                    let mut y = height_at(lx as i32, lz as i32) - 1;
                    let mut steps = 0;
                    while steps < 16 {
                        if reg.opacity_of(block_at(lx as i32, y, lz as i32)) > 0 {
                            break;
                        }
                        y -= 1;
                        steps += 1;
                    }
                    std::hint::black_box(y);
                }
            }
        }
    });
    let pack_only = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(sky_light_sections_from(0, 0, &real_floors));
        }
    });
    // The halves did not sum to the whole, so the suspicion is that black_box on a Vec did not
    // force the bytes to be produced - black_box sees the pointer, not the 53 kilobytes behind
    // it. Reading every byte into a checksum removes that doubt: if the packing was being
    // optimised away, this is where it shows up.
    let checksum = |v: &Vec<[u8; 2048]>| -> u64 {
        let mut acc = 0u64;
        for s in v {
            for b in s.iter() {
                acc = acc.wrapping_add(*b as u64);
            }
        }
        acc
    };
    let pack_read = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(checksum(&sky_light_sections_from(0, 0, &real_floors)));
        }
    });
    let sky_read = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(checksum(&sky_light_sections(0, 0)));
        }
    });
    // The same rig for block light, which is where the earlier numbers came from and where
    // none of them were trustworthy. Reading the bytes is what makes this one comparable.
    let gen = GenSources::new();
    let block_read = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(checksum(&block_light_sections(0, 0, &gen)));
        }
    });
    set_block(
        tx,
        ty,
        tz,
        name_to_state("torch").expect("torch must exist"),
    );
    let block_read_lit = time_it(&mut || {
        for _ in 0..rounds {
            std::hint::black_box(checksum(&block_light_sections(0, 0, &gen)));
        }
    });
    set_block(tx, ty, tz, old);

    // Where the block light spread's time goes: the same sources with an opacity function that
    // reads nothing, against the one that reads the world through block_at.
    let free_op = time_it(&mut || {
        for _ in 0..rounds {
            // one sample per round: this used to be a degenerate
            // `for x in -16..32 { for z in -16..32 { ..; break } break }`,
            // which clippy reads as a loop that never loops.
            let _ = std::hint::black_box(block_light_sections_from(
                0,
                0,
                &[((5, height_at(5, 7), 7), 15)],
                |_, _, _| 0,
            ));
        }
    });
    println!(
        "LIGHT_READ per chunk over {rounds} rounds: pack_read={pack_read:?} sky_read={sky_read:?} block_read={block_read:?} block_read_lit={block_read_lit:?} free_op={free_op:?}"
    );
    println!(
        "LIGHT_HALVES per chunk over {rounds} rounds: floors_only={floors_only:?} pack_only={pack_only:?}"
    );
    println!(
        "LIGHT_SPLIT per chunk over {rounds} rounds: surface_lookup={heights:?} surface_plus_walk={walks:?}"
    );
    println!(
        "LIGHT_COST per chunk over {rounds} rounds: sky={sky:?} block_no_source={none:?} block_with_torch={lit:?}"
    );
    // No source, no work: the spread must not be doing a scan per chunk.
    assert!(
        none.as_nanos() < lit.as_nanos(),
        "a chunk with no source must be cheaper than one with a torch ({none:?} vs {lit:?})"
    );
}

/// Only count bookable gravity callbacks in currently eligible chunks.
/// Cold chunks can retain persistent callbacks without blocking live tests.
fn eligible_falling_bookings() -> bool {
    let Some(reg) = crate::block_registry::breg() else { return false };
    let eligible = scheduled_tick_chunks();
    block_ticks().lock().unwrap_or_else(|e| e.into_inner()).has_pending_matching(|t| {
        reg.behaviour_of(t.block) == crate::block_registry::B_FALLING
            && eligible.contains(&(t.pos.0 >> 4, t.pos.2 >> 4))
    })
}

fn advance_falling_scheduled_tick() {
    TICK_IDX.fetch_add(1, Ordering::Relaxed);
    scheduled_block_tick();
}

fn drain_falling_bookings(max: usize) {
    for _ in 0..max {
        if !eligible_falling_bookings() { return; }
        advance_falling_scheduled_tick();
    }
    assert!(!eligible_falling_bookings(), "falling callbacks did not drain within {max} game ticks");
}

fn falling_work_in_progress() -> bool {
    !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() || eligible_falling_bookings()
}

/// The real game tick always runs scheduled callbacks before entity physics.
/// Never advance only the entity in a test that expects a pending block to move.
fn falling_world_tick_test() {
    advance_falling_scheduled_tick();
    falling_tick();
}

/// A delayed gravity callback must re-read support; re-adding the floor
/// before due time prevents conversion, and a subsequent removal rebooks.
#[cfg(megu_vanilla_data)]
#[test]
fn falling_booking_is_two_game_ticks_and_support_rescue_cancels_it() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    let old_tick = TICK_IDX.load(Ordering::Relaxed);
    let (hot, warm) = test_region();
    let mut eligible = warm.clone();
    eligible.insert((0, 0));
    set_test_region(eligible.clone(), eligible);
    let reg = crate::block_registry::breg().unwrap();
    let sand = reg.state_of("minecraft:sand", None);
    let stone = reg.state_of("minecraft:stone", None);
    let (x, y, z) = (12, 220, 12);
    set_block(x, y, z, 0);
    set_block(x, y + 1, z, 0);
    set_block(x, y, z, stone);
    set_block(x, y + 1, z, sand);
    set_block(x, y, z, 0);
    assert_eq!(block_at(x, y + 1, z), sand);
    advance_falling_scheduled_tick();
    assert_eq!(block_at(x, y + 1, z), sand, "t+1 must not spawn a falling entity");
    set_block(x, y, z, stone);
    advance_falling_scheduled_tick();
    assert_eq!(block_at(x, y + 1, z), sand, "a restored support cancels the fall");
    assert!(falling().lock().unwrap_or_else(|e| e.into_inner()).iter().all(|f| (f.x.floor() as i32, f.y.floor() as i32, f.z.floor() as i32) != (x, y + 1, z)));
    set_block(x, y, z, 0);
    advance_falling_scheduled_tick();
    assert_eq!(block_at(x, y + 1, z), sand, "rescheduled callback still waits +1 GT");
    advance_falling_scheduled_tick();
    assert_eq!(block_at(x, y + 1, z), 0, "second callback converts unsupported sand");
    assert_eq!(falling().lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|f| f.state == sand
        && f.x.floor() as i32 == x && f.z.floor() as i32 == z).count(), 1,
        "gravity conversion is exactly once");
    TICK_IDX.store(old_tick, Ordering::Relaxed);
    set_test_region(hot, warm);
}

/// Sand over air falls as a vanilla falling-block entity: the block leaves the world, the
/// entity integrates `dy -= 0.04; y += dy; dy *= 0.98` per tick (vanilla `FallingBlockEntity.tick`
/// gravity and vertical air drag), and it lands on the first solid block below. The bytecode
/// contract is evidence/gameplay/falling-vanilla.
#[cfg(megu_vanilla_data)]
#[test]
fn sand_falls_under_vanilla_gravity_until_it_lands() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let base = 150;
    let original: Vec<(i32, u32)> = (base..=base + 4).map(|y| (y, block_at(3, y, 3))).collect();
    for y in base..=base + 4 {
        set_block(3, y, 3, 0);
    }
    set_block(
        3,
        base,
        3,
        name_to_state("stone").expect("stone must exist"),
    );
    set_block(
        3,
        base + 2,
        3,
        name_to_state("dirt").expect("dirt must exist"),
    );
    set_block(3, base + 3, 3, sand);
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "supported sand must not fall"
    );

    let name = |y: i32| {
        crate::block_registry::breg()
            .unwrap()
            .name_of(block_at(3, y, 3))
            .to_string()
    };
    // Removing support books a callback for two game ticks later, and only
    // the due callback can convert the still-unsupported block into an entity.
    set_block(3, base + 2, 3, 0);
    assert_eq!(block_at(3, base + 3, 3), sand, "reserved, not immediately converted");
    assert!(falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    advance_falling_scheduled_tick();
    assert_eq!(block_at(3, base + 3, 3), sand, "no fall at +1 GT");
    advance_falling_scheduled_tick();
    assert_eq!(
        block_at(3, base + 3, 3),
        0,
        "the block must leave the world"
    );
    let entity = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(entity.len(), 1, "exactly one falling entity");
    assert_eq!(entity[0].state, sand, "the entity carries the block state");
    assert!(
        (entity[0].y - (base + 3) as f64).abs() < 1e-9,
        "it starts at the block cell"
    );

    // The exact gravity trace, tick by tick, for the nine airborne ticks.
    let mut expected = (base + 3) as f64;
    let mut expected_dy = 0.0f64;
    for n in 1..=9 {
        falling_tick();
        expected_dy -= 0.04;
        expected += expected_dy;
        expected_dy *= 0.98;
        let cur = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(cur.len(), 1, "still in flight at tick {n}");
        assert!(
            (cur[0].y - expected).abs() < 1e-9,
            "tick {n}: y={} but vanilla gravity gives {expected}",
            cur[0].y
        );
    }
    // Tick ten reaches the floor's top face and places the block there.
    falling_tick();
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the entity landed and despawned"
    );
    assert_eq!(
        name(base + 1),
        "minecraft:sand",
        "the block is placed on the floor"
    );
    assert_eq!(name(base + 2), "minecraft:air", "nothing is left above it");

    for (y, st) in original {
        set_block(3, y, 3, st);
    }
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// A fall that moves more than one block per tick must still land on a one-block platform it
/// crosses. The support scan starts at the old feet and sweeps down to the new feet, so it sees
/// a platform whose cell is entirely above `floor(new_y)`.
#[cfg(megu_vanilla_data)]
#[test]
fn a_fast_falling_block_lands_on_a_thin_platform_it_crosses() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let start = 150;
    let original: Vec<(i32, u32)> = (60..=start).map(|y| (y, block_at(3, y, 3))).collect();
    for y in 60..=start {
        set_block(3, y, 3, 0);
    }
    set_block(3, 60, 3, stone); // the world floor below the platform
    set_block(3, 97, 3, stone); // one-block platform at 97 (top face 98)
    set_block(3, start, 3, sand);
    drain_falling_bookings(4);

    // With vanilla 0.98 drag (`dy -= 0.04; y += dy; dy *= 0.98`), tick 60 leaves
    // the feet at y=98.84 (above the platform) and tick 61 steps by -1.42 blocks
    // to y=97.42, sweeping across the one-block platform at y=97.
    for _ in 0..61 {
        falling_tick();
    }
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the entity must have landed"
    );
    let name = |y: i32| {
        crate::block_registry::breg()
            .unwrap()
            .name_of(block_at(3, y, 3))
            .to_string()
    };
    assert_eq!(
        name(98),
        "minecraft:sand",
        "it lands on the platform's top face"
    );
    assert_eq!(name(97), "minecraft:stone", "the platform is untouched");

    for (y, st) in original {
        set_block(3, y, 3, st);
    }
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// A tick must not drain the falling queue: a save on another thread clones the queue during
/// the pass, and an empty queue would drop blocks that are already out of the world.
#[test]
fn beginning_a_falling_tick_leaves_the_queue_visible() {
    let _world_guard = world_guard();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    falling().lock().unwrap_or_else(|e| e.into_inner()).push(Fall {
        eid: 7,
        x: 0.5,
        y: 80.0,
        z: 0.5,
        dy: 0.0,
        state: 1,
        time: 0,
    });
    let (active, processed) = begin_falling_tick();
    assert_eq!(active.len(), 1, "the tick advances the in-flight entity");
    assert_eq!(processed.len(), 1);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "a concurrent save must still see the in-flight entity"
    );
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
}

/// A save that runs while blocks are falling must not lose or duplicate them. A saver thread
/// snapshots under `SAVE_LOCK` throughout the fall, and a snapshot taken mid-fall is reloaded and
/// ticked to completion: every starting block must reappear exactly once.
#[cfg(megu_vanilla_data)]
#[test]
fn a_save_concurrent_with_falling_conserves_every_block() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let base = 150;
    let height = 4;
    let columns = [(1, 1), (2, 1), (3, 1), (1, 2), (2, 2)];
    let expected = columns.len() * height as usize;
    for &(x, z) in &columns {
        for y in base..=base + height + 2 {
            set_block(x, y, z, 0);
        }
        set_block(x, base, z, stone);
        set_block(x, base + 1, z, name_to_state("dirt").unwrap());
        for i in 1..=height {
            set_block(x, base + 1 + i, z, sand);
        }
    }

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _stop_guard = StopOnDrop(stop.clone());
    let snapshots_store = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let saves_during_fall = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saver = {
        let stop = stop.clone();
        let snapshots_store = snapshots_store.clone();
        let saves_during_fall = saves_during_fall.clone();
        std::thread::spawn(move || {
            let mut n = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let mut buf = Vec::new();
                with_save_guard(|| save_world_into(&mut buf));
                let mut store = snapshots_store.lock().unwrap_or_else(|e| e.into_inner());
                if store.len() < 16 {
                    store.push(buf);
                }
                drop(store);
                if !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                    saves_during_fall.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                n += 1;
                // Between iterations the lock drops: yield so a waiter woken by the unlock
                // can complete its acquisition instead of losing the re-acquisition race to
                // this loop, which would starve every `with_save_guard` writer in the suite.
                std::thread::yield_now();
            }
            n
        })
    };

    // Knock out every support; queued callbacks then convert the blocks.
    for &(x, z) in &columns {
        set_block(x, base + 1, z, 0);
    }
    drain_falling_bookings(2 * height as usize + 4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        expected,
        "every block becomes an entity"
    );
    // Keep the fall active until the saver has completed a snapshot while the
    // in-flight entities are present. This removes scheduler timing from the
    // assertion and ensures the test actually covers the concurrent state.
    let wait = std::time::Instant::now();
    while saves_during_fall.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        assert!(
            wait.elapsed().as_secs() < 10,
            "the saver never captured a snapshot during the fall"
        );
        std::thread::yield_now();
    }
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 200 {
        falling_tick();
        ticks += 1;
    }
    assert!(ticks < 200, "every entity must land");
    stop.store(true, Ordering::Relaxed);
    let saves = saver.join().expect("saver thread");
    assert!(saves > 0, "the saver must complete at least one snapshot");

    let name = |x: i32, y: i32, z: i32| {
        crate::block_registry::breg()
            .unwrap()
            .name_of(block_at(x, y, z))
            .to_string()
    };
    let placed = |columns: &[(i32, i32)]| -> usize {
        let mut n = 0;
        for &(x, z) in columns {
            for y in base..=base + height + height {
                if name(x, y, z) == "minecraft:sand" {
                    n += 1;
                }
            }
        }
        n
    };
    assert_eq!(
        placed(&columns),
        expected,
        "live: no block is lost or duplicated"
    );
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "nothing is left in flight"
    );
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "landed blocks do not drop"
    );

    // Reload every concurrent snapshot into a clean state and land it: each must conserve its
    // blocks. A snapshot taken mid-transition would drop or duplicate one.
    let saved = snapshots_store.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(!saved.is_empty(), "the saver stored a snapshot");
    for (i, snap) in saved.iter().enumerate() {
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(snap).unwrap();
        let mut t = 0;
        while falling_work_in_progress() && t < 200 {
            falling_world_tick_test();
            t += 1;
        }
        assert_eq!(
            placed(&columns),
            expected,
            "snapshot {i} loses or duplicates a block"
        );
    }
}

/// A block that falls out of the world becomes exactly one item; a save racing that
/// transition must neither duplicate nor lose the item when its snapshot is reloaded.
#[cfg(megu_vanilla_data)]
#[test]
fn a_saved_below_world_drop_is_not_duplicated() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _world_guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0)]);
    // Falling does not depend on the hot set, so start from an empty one rather than whatever a
    // previous test left, and restore the ambient region at the end.
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let sand_item = name_to_item("sand").expect("sand item must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    // Clear a column down to the world floor, then perch one sand on a support.
    for y in MIN_Y..=(MIN_Y + 6) {
        set_block(1, y, 1, 0);
    }
    set_block(1, MIN_Y + 3, 1, stone);
    set_block(1, MIN_Y + 4, 1, sand);

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _stop_guard = StopOnDrop(stop.clone());
    let snapshots_store = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let saver = {
        let stop = stop.clone();
        let snapshots_store = snapshots_store.clone();
        std::thread::spawn(move || {
            let mut n = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let mut buf = Vec::new();
                with_save_guard(|| save_world_into(&mut buf));
                let mut store = snapshots_store.lock().unwrap_or_else(|e| e.into_inner());
                if store.len() < 16 {
                    store.push(buf);
                }
                drop(store);
                n += 1;
                // See the matching saver above: the yield is what lets a queued
                // `with_save_guard` writer win the lock this loop just released.
                std::thread::yield_now();
            }
            n
        })
    };

    // The saver's first snapshot can be slower than the whole fall (the world may be
    // larger than when this test runs alone), and a test that asserted "a save ran"
    // without waiting for one would fail on scheduling and world size rather than on
    // the race it is about. Wait for the thread to prove itself, then start the fall.
    let wait = std::time::Instant::now();
    while snapshots_store.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        assert!(
            wait.elapsed().as_secs() < 10,
            "the saver never stored a snapshot"
        );
        std::thread::yield_now();
    }
    // Knock out the support so the block falls out of the world.
    set_block(1, MIN_Y + 3, 1, 0);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "the block becomes an entity"
    );
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 400 {
        falling_tick();
        ticks += 1;
    }
    assert!(ticks < 400, "the entity must leave the world");
    stop.store(true, Ordering::Relaxed);
    let saves = saver.join().expect("saver thread");
    assert!(saves > 0, "a save must have run during the fall");

    let live: u32 = drops()
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.item == sand_item)
        .map(|d| d.cnt as u32)
        .sum();
    assert_eq!(live, 1, "the below-world block becomes exactly one item");
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "nothing is left in flight"
    );

    // A snapshot may predate the fall (the block is still on its support), be mid-fall (an entity),
    // or be after it (the item). Conservation holds in every case: blocks + items == 1.
    let sand_blocks = || {
        (MIN_Y..=MIN_Y + 6)
            .filter(|&y| {
                crate::block_registry::breg()
                    .unwrap()
                    .name_of(block_at(1, y, 1))
                    == "minecraft:sand"
            })
            .count() as u32
    };
    assert_eq!(sand_blocks() + live, 1, "live: block + item is conserved");
    let saved = snapshots_store.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(!saved.is_empty(), "the saver stored a snapshot");
    for (i, snap) in saved.iter().enumerate() {
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(snap).unwrap();
        let mut t = 0;
        while falling_work_in_progress() && t < 400 {
            falling_world_tick_test();
            t += 1;
        }
        let n: u32 = drops()
            .lock()
            .unwrap()
            .iter()
            .filter(|d| d.item == sand_item)
            .map(|d| d.cnt as u32)
            .sum();
        assert_eq!(
            sand_blocks() + n,
            1,
            "snapshot {i} loses or duplicates the below-world block"
        );
    }
}

/// The connection thread drops a gravity block's support while the tick thread advances the fall.
/// Neither takes the test's world guard, which is the point: `set_block` from a non-tick thread
/// runs against `falling_tick`, and every block must still land exactly once.
#[test]
fn concurrent_knockout_and_falling_conserve_blocks() {
    let _world_guard = world_guard();
    let _snap = WorldSnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    for x in 0..6 {
        for z in 0..6 {
            warm.insert((x, z));
        }
    }
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let base = 120;
    let height = 3;
    let cols: Vec<(i32, i32)> = (1..5).flat_map(|x| (1..5).map(move |z| (x, z))).collect();
    let expected = cols.len() * height as usize;
    for &(x, z) in &cols {
        set_block(x, base - 1, z, stone);
        set_block(x, base, z, stone);
        for i in 1..=height {
            set_block(x, base + i, z, sand);
        }
    }

    let knocker = {
        let cols = cols.clone();
        std::thread::spawn(move || {
            for &(x, z) in &cols {
                // Remove the support only while it is the support, so the knock-out never deletes a
                // block that has already landed in the cell.
                if block_at(x, base, z) == stone {
                    set_block(x, base, z, 0);
                }
                std::thread::yield_now();
            }
        })
    };
    let mut ticks = 0;
    while ticks < 800 {
        falling_world_tick_test();
        ticks += 1;
        if knocker.is_finished() && !falling_work_in_progress() {
            break;
        }
    }
    knocker.join().expect("knocker thread");
    while falling_work_in_progress() && ticks < 1600 {
        falling_world_tick_test();
        ticks += 1;
    }
    assert!(ticks < 1600, "the fall must settle");

    let mut placed = 0;
    for &(x, z) in &cols {
        for y in (base - 1)..=(base + height + 4) {
            if block_at(x, y, z) == sand {
                placed += 1;
            }
        }
    }
    assert_eq!(
        placed, expected,
        "a concurrent knock-out duplicated or lost a block"
    );
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "nothing is left in flight"
    );
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "landed blocks do not drop"
    );
}

/// Two stacked blocks must both fall, and must not deadlock. The first version held the queue lock
/// while calling set_block, which reaches note_falling_above, which takes the same lock: with one
/// block it never showed, because the check returns before locking when there is nothing above.
#[cfg(megu_vanilla_data)]
#[test]
fn two_stacked_sand_blocks_fall_without_deadlocking() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let base = 150;
    let original: Vec<(i32, u32)> = (base..=base + 5).map(|y| (y, block_at(5, y, 5))).collect();
    for y in base..=base + 5 {
        set_block(5, y, 5, 0);
    }
    set_block(
        5,
        base,
        5,
        name_to_state("stone").expect("stone must exist"),
    );
    set_block(
        5,
        base + 2,
        5,
        name_to_state("dirt").expect("dirt must exist"),
    );
    set_block(5, base + 3, 5, sand);
    set_block(5, base + 4, 5, sand);
    // Removing the support converts the lower block, whose removal makes the upper one
    // unsupported, so both become entities in the same call.
    set_block(5, base + 2, 5, 0);
    drain_falling_bookings(8);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        2,
        "both blocks must become entities"
    );

    let name = |y: i32| {
        crate::block_registry::breg()
            .unwrap()
            .name_of(block_at(5, y, 5))
            .to_string()
    };
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 30 {
        falling_tick();
        ticks += 1;
    }
    assert!(ticks < 30, "both entities must land");
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "nothing left in flight"
    );
    assert_eq!(name(base + 1), "minecraft:sand", "the lower one lands");
    assert_eq!(
        name(base + 2),
        "minecraft:sand",
        "and the upper one rests on it"
    );
    assert_eq!(
        name(base + 3),
        "minecraft:air",
        "nothing is left in the air"
    );

    for (y, st) in original {
        set_block(5, y, 5, st);
    }
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// A falling entity has already left its block cell, so a *new* gravity block placed into that
/// same cell must still fall. Keying the spawn guard on "an entity occupies this cell" suppressed
/// it and left the block hanging in the air forever.
#[cfg(megu_vanilla_data)]
#[test]
fn a_new_block_in_a_passing_entity_cell_still_falls() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let base = 150;
    let (x, z) = (7, 7);
    let original: Vec<(i32, u32)> = (base..=base + 4).map(|y| (y, block_at(x, y, z))).collect();
    for y in base..=base + 4 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, name_to_state("stone").unwrap());
    set_block(x, base + 3, z, sand);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "the first block becomes an entity"
    );
    // The entity is still at y = base+3, so its cell is exactly the cell we now refill.
    set_block(x, base + 3, z, sand);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        2,
        "a new block in the passing entity's cell must still fall"
    );
    assert_eq!(block_at(x, base + 3, z), 0, "and must leave the world");
    // Both entities are co-located and descend in lockstep. Landing both must keep both blocks:
    // the batch must not overwrite one with the other.
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 40 {
        falling_tick();
        ticks += 1;
    }
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "both entities must land"
    );
    let name = |y: i32| {
        crate::block_registry::breg()
            .unwrap()
            .name_of(block_at(x, y, z))
            .to_string()
    };
    assert_eq!(
        name(base + 1),
        "minecraft:sand",
        "the first lands on the floor"
    );
    assert_eq!(
        name(base + 2),
        "minecraft:sand",
        "the second must not be destroyed"
    );
    for (y, st) in original {
        set_block(x, y, z, st);
    }

    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// Vanilla's collision uses the block shape, so a falling block passes through a replaceable
/// block (a flower) and replaces it, rather than resting on top of it.
#[cfg(megu_vanilla_data)]
#[test]
fn a_falling_block_passes_through_a_replaceable_block() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let reg = crate::block_registry::breg().unwrap();
    let flower = name_to_state("short_grass")
        .or_else(|| name_to_state("dandelion"))
        .expect("a replaceable plant must exist in the asset");
    assert!(
        reg.is_replaceable(flower),
        "the fixture plant must be replaceable"
    );
    let sand = name_to_state("sand").unwrap();
    let base = 150;
    let (x, z) = (9, 9);
    let original: Vec<(i32, u32)> = (base..=base + 4).map(|y| (y, block_at(x, y, z))).collect();
    for y in base..=base + 4 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, name_to_state("stone").unwrap());
    set_block(x, base + 1, z, flower);
    set_block(x, base + 3, z, sand);
    set_block(x, base + 2, z, 0);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "the sand must fall, not rest on the plant"
    );
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 40 {
        falling_tick();
        ticks += 1;
    }
    let name = |y: i32| reg.name_of(block_at(x, y, z)).to_string();
    assert_eq!(
        name(base + 1),
        "minecraft:sand",
        "the sand replaces the plant on the floor"
    );
    assert!(
        !reg.in_tag(block_at(x, base + 1, z), "minecraft:replaceable"),
        "the plant is gone"
    );
    for (y, st) in original {
        set_block(x, y, z, st);
    }

    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// A long unsupported column must convert entirely in one pass, not stop at the neighbour-update
/// recursion bound.
#[cfg(megu_vanilla_data)]
#[test]
fn a_long_unsupported_column_converts_in_one_pass() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").unwrap();
    let stone = name_to_state("stone").unwrap();
    let base = 150;
    let (x, z) = (13, 9);
    // Taller than the neighbour-update recursion cap (64), so the cap must defer the rest rather
    // than discard it: every block still has to leave the world in one pass.
    let height = 70;
    let original: Vec<(i32, u32)> = (base..=base + height + 2)
        .map(|y| (y, block_at(x, y, z)))
        .collect();
    for y in base..=base + height + 2 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, stone);
    for i in 1..=height {
        set_block(x, base + i, z, sand);
    }
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "a supported column must not fall yet"
    );
    set_block(x, base, z, 0);
    drain_falling_bookings(2 * height as usize + 10);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        height as usize,
        "the whole column must become entities in one pass"
    );
    for (y, st) in original {
        set_block(x, y, z, st);
    }

    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// Placing unsupported sand must queue the air the world now holds, not the sand that was
/// requested: the block converts to an entity in the same call, and notifying the requested state
/// would leave a ghost block on the client.
#[cfg(megu_vanilla_data)]
#[test]
fn placing_unsupported_sand_queues_air_not_a_ghost() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_world = world().snapshot();
    pending_blocks().lock().unwrap_or_else(|e| e.into_inner()).clear();
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").unwrap();
    let (x, y, z) = (3, 150, 3);
    let original: Vec<(i32, u32)> = (y - 1..=y + 1).map(|yy| (yy, block_at(x, yy, z))).collect();
    set_block(x, y - 1, z, 0);
    set_block(x, y, z, 0);
    place_block(x, y, z, sand);
    assert_eq!(block_at(x, y, z), sand, "sand remains during 2-GT booking");
    drain_falling_bookings(4);
    assert_eq!(block_at(x, y, z), 0, "due callback leaves air");
    let idx = ((x & 15) as u16) << 8 | ((z & 15) as u16) << 4 | (y & 15) as u16;
    let queued = pending_blocks()
        .lock()
        .unwrap()
        .get(&(DimId::Overworld, x >> 4, y >> 4, z >> 4))
        .and_then(|m| m.get(&idx))
        .copied();
    assert_eq!(
        queued,
        Some(0),
        "the queued update is the air the world holds, not a ghost sand"
    );
    for (yy, st) in original {
        set_block(x, yy, z, st);
    }
    world().restore_all(old_world);
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// Placing a gravity block in mid-air changes that cell and leaves everything under it untouched,
/// so a scheduler that only looked at the cell above would leave it hanging forever. Every falling
/// block name from the asset is walked here, because the registry test alone cannot tell whether a
/// name that is classified as falling is also scheduled and moved - reverting the tick to a hand
/// list of three states kept that test green.
#[cfg(megu_vanilla_data)]
#[test]
fn every_falling_block_becomes_an_entity_and_lands() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    set_test_region(warm.clone(), warm);
    let reg = crate::block_registry::breg().unwrap();
    let names: std::collections::BTreeSet<String> = (0..reg.state_count() as u32)
        .filter(|&st| reg.behaviour_of(st) == crate::block_registry::B_FALLING)
        .map(|st| reg.name_of(st).trim_start_matches("minecraft:").to_string())
        .collect();
    assert_eq!(names.len(), 23, "the asset set changed: {names:?}");
    let base = 150;
    let mut x = 20;
    for n in &names {
        x += 2;
        let st = name_to_state(n).unwrap_or_else(|| panic!("{n} must be a placeable block"));
        for y in base..=base + 4 {
            set_block(x, y, 9, 0);
        }
        set_block(x, base, 9, name_to_state("stone").unwrap());
        *falling().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        set_block(x, base + 3, 9, st);
        drain_falling_bookings(4);
        assert_eq!(
            block_at(x, base + 3, 9),
            0,
            "{n} must leave the world when it falls"
        );
        assert_eq!(
            falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "{n} must become one entity"
        );
        assert_eq!(
            falling().lock().unwrap_or_else(|e| e.into_inner())[0].state,
            st,
            "{n} must keep its state"
        );
        let mut ticks = 0;
        while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 30 {
            falling_tick();
            ticks += 1;
        }
        assert!(ticks < 30, "{n} must land");
        let landed = block_at(x, base + 1, 9);
        if reg.in_tag(st, "minecraft:anvil") {
            assert!(
                reg.in_tag(landed, "minecraft:anvil")
                    || (n == "damaged_anvil" && reg.is_air(landed)),
                "{n} must land as an anvil (or shatter if damaged_anvil), got {}",
                reg.name_of(landed)
            );
        } else if matches!(n.as_str(), "suspicious_sand" | "suspicious_gravel") {
            assert!(
                reg.is_air(landed),
                "{n} must shatter on landing, got {}",
                reg.name_of(landed)
            );
        } else {
            assert_eq!(
                reg.name_of(landed).trim_start_matches("minecraft:"),
                n.as_str(),
                "{n} must land on the floor's top face"
            );
        }
    }
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    set_test_region(oh, ow);
}

/// A queued block in a chunk nobody is near must not move. Vanilla's falling block is an entity and
/// entities do not tick where there is no player, so without this the queue would carry a block all
/// the way down and land it in a chunk nobody had ever visited.
#[cfg(megu_vanilla_data)]
#[test]
fn a_falling_block_waits_in_a_cold_chunk() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let (oh, ow) = test_region();
    set_test_region(HashSet::new(), HashSet::new());
    let base = 150;
    for y in base..=base + 4 {
        set_block(11, y, 11, 0);
    }
    set_block(11, base, 11, name_to_state("stone").unwrap());
    let sand = name_to_state("sand").unwrap();
    set_block(11, base + 3, 11, sand);
    // A scheduled block callback cannot run in a cold chunk, and a falling
    // entity must not be created before callback collection.
    for _ in 0..4 {
        advance_falling_scheduled_tick();
    }
    assert_eq!(block_at(11, base + 3, 11), sand, "cold: block remains");
    assert!(falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "cold: no falling entity");
    // After warming, the overdue block callback runs first and the entity
    // moves only when the entity-physics stage runs.
    let mut warm = ow.clone();
    warm.extend([(0, 0)]);
    set_test_region(warm.clone(), warm);
    advance_falling_scheduled_tick();
    assert_eq!(block_at(11, base + 3, 11), 0, "warm: callback converts block");
    let y0 = {
        let q = falling().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(q.len(), 1);
        q[0].y
    };
    falling_tick();
    let q = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(q.len() == 1 && q[0].y < y0,
            "warm: entity physics resumes after scheduled callback: {q:?}");

    set_test_region(oh, ow);
    *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
}

/// A live container is the positive control: a no-op reader must fail this round trip.
#[test]
fn a_broken_chest_leaves_no_orphan_entry_across_a_save_and_load() {
    let _guard = crate::world_guard();
    if test_support::isolated_world_test() {
        return;
    }
    let broken = (21, 150, 21);
    let live = (23, 150, 21);
    let barrel = (25, 150, 21);
    let stack = (name_to_item("iron_ingot").unwrap(), 5, vec![(2, vec![0])]);
    for (pos, name) in [(broken, "chest"), (live, "chest"), (barrel, "barrel")] {
        set_block(pos.0, pos.1, pos.2, name_to_state(name).unwrap());
        chests()
            .lock()
            .unwrap()
            .entry(ContainerKey::ow(pos))
            .or_default()
            .insert(0, stack.clone());
    }
    set_block(broken.0, broken.1, broken.2, 0);
    assert!(
        !chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&ContainerKey::ow(broken)),
        "cleanup on break"
    );
    let mut payload = Vec::new();
    save_world_into(&mut payload);
    world().clear();
    chests().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    load_world_from(&payload).unwrap();
    assert_eq!(
        block_at(live.0, live.1, live.2),
        name_to_state("chest").unwrap()
    );
    let containers = chests().lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(containers.len(), 2);
    assert!(
        !containers.contains_key(&ContainerKey::ow(broken)),
        "broken contents must not resurrect"
    );
    for pos in [live, barrel] {
        assert_eq!(
            containers.get(&ContainerKey::ow(pos)).and_then(|slots| slots.get(&0)),
            Some(&stack)
        );
        assert!(container_kind(block_at(pos.0, pos.1, pos.2)).is_some());
    }
    let ground = drops().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        ground.len(),
        1,
        "the spilled stack persists once, not twice"
    );
    assert_eq!(
        (ground[0].item, ground[0].cnt, &ground[0].comps),
        (stack.0, stack.1, &stack.2)
    );
}

#[test]
fn client_information_carries_the_view_distance_after_the_locale() {
    let body = |locale: &str, view: i8| {
        let mut b = Vec::new();
        write_str(&mut b, locale);
        b.push(view as u8);
        b.extend_from_slice(&[0, 1, 127, 1, 0, 1]);
        b
    };
    for view in [12, 127, -1, -128, 0] {
        assert_eq!(
            client_info_view_distance(&body("en_us", view)),
            Some(view as i32)
        );
    }
    let b = body("en_us", 2);
    for end in 0..b.len() {
        assert_eq!(client_info_view_distance(&b[..end]), None);
    }
    let mut oversized = vec![0x80; 5];
    oversized.extend_from_slice(&body("", 2));
    assert_eq!(
        client_info_view_distance(&oversized),
        None,
        "six-byte locale VarInt"
    );
    assert_eq!(
        client_info_view_distance(&body(&"a".repeat(17), 2)),
        None,
        "locale exceeds 16 UTF-16 units"
    );
    assert_eq!(
        client_info_view_distance(&body(&"😀".repeat(8), 2)),
        Some(2)
    );
    assert_eq!(client_info_view_distance(&body(&"😀".repeat(9), 2)), None);
    let mut invalid_utf8 = b.clone();
    invalid_utf8[1] = 0xff;
    assert_eq!(client_info_view_distance(&invalid_utf8), None);
}

// ---------- falling and concurrent operations (specs/falling-concurrency) ----------

fn sand_count(x: i32, z: i32, lo: i32, hi: i32) -> usize {
    let sand = name_to_state("sand").expect("sand must exist");
    (lo..=hi).filter(|&y| block_at(x, y, z) == sand).count()
}

fn drop_count(item: i64) -> usize {
    drops()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|d| d.item == item)
        .map(|d| d.cnt as usize)
        .sum()
}

/// A support placed while the block is in flight lands the entity on its top face, and a save
/// taken at that moment reloads to the same landing. This is the ownership case: the entity has
/// already left its block cell, so the support is placed into an empty cell and the landing is
/// deferred to the next tick's re-check.
#[cfg(megu_vanilla_data)]
#[test]
fn a_support_placed_under_a_falling_entity_is_landed_on() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.insert((0, 0));
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let (x, z, base) = (3, 3, 150);
    for y in base..=base + 8 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, stone);
    set_block(x, base + 4, z, sand);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "the block becomes an entity"
    );
    falling_tick();
    // Place the support one block under the in-flight entity.
    set_block(x, base + 2, z, stone);
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 200 {
        falling_tick();
        ticks += 1;
    }
    assert!(ticks < 200, "the entity must land");
    assert_eq!(
        block_at(x, base + 3, z),
        sand,
        "it lands on the new support's top face"
    );
    assert_eq!(block_at(x, base + 2, z), stone, "the support is untouched");
    assert!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "a landed block does not drop"
    );

    // The same state survives a save/reload: the support and the in-flight entity are written,
    // and the reloaded world lands the entity on the same cell.
    falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    for y in base..=base + 8 {
        set_block(x, y, z, 0);
    }
    // Clearing a lower cell can spawn a fall for the block above it; those entities belong to the
    // previous scenario, not to the snapshot.
    falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    set_block(x, base, z, stone);
    set_block(x, base + 4, z, sand);
    drain_falling_bookings(4);
    falling_tick();
    set_block(x, base + 2, z, stone);
    let mut buf = Vec::new();
    {
        with_save_guard(|| save_world_into(&mut buf));
    }
    world().clear();
    falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    load_world_from(&buf).unwrap();
    let mut t = 0;
    while falling_work_in_progress() && t < 200 {
        falling_world_tick_test();
        t += 1;
    }
    assert!(t < 200, "the reloaded entity must land");
    assert_eq!(
        block_at(x, base + 3, z),
        sand,
        "reload lands on the same support"
    );
    assert_eq!(
        sand_count(x, z, base, base + 8),
        1,
        "exactly one block, not a ghost"
    );
}

/// A support removal and a save in the same tick: the snapshot is taken at the transition, so it
/// must conserve the column (world + falling + drops) both live and after a reload.
#[test]
fn a_knockout_and_a_save_in_the_same_tick_conserve_the_block() {
    let _world_guard = world_guard();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.insert((0, 0));
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let sand_item = name_to_item("sand").expect("sand item must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let (x, z, base, height) = (5, 5, 150, 3);
    for _ in 0..4 {
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        for y in base - 1..=base + height + 4 {
            set_block(x, y, z, 0);
        }
        set_block(x, base - 1, z, stone); // the floor the column lands on
        set_block(x, base, z, stone); // the support that is knocked out
        for i in 1..=height {
            set_block(x, base + i, z, sand);
        }
        set_block(x, base, z, 0); // callbacks are pending; blocks remain until due
        let live = sand_count(x, z, base, base + height + 4)
            + falling().lock().unwrap_or_else(|e| e.into_inner()).len()
            + drop_count(sand_item);
        assert_eq!(
            live, height as usize,
            "live: block + entity + drop is conserved"
        );
        let mut buf = Vec::new();
        {
            with_save_guard(|| save_world_into(&mut buf));
        }
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(&buf).unwrap();
        let mut t = 0;
        while falling_work_in_progress() && t < 400 {
            falling_world_tick_test();
            t += 1;
        }
        assert!(t < 400, "the snapshot's entities must settle");
        let after = sand_count(x, z, base, base + height + 4) + drop_count(sand_item);
        assert_eq!(
            after, height as usize,
            "reload: no block is lost or duplicated"
        );
    }
}

/// Two threads removing adjacent supports while the tick thread runs: every block ends up either
/// placed or dropped, and no block falls twice.
#[cfg(megu_vanilla_data)]
#[test]
fn two_knockouts_of_adjacent_supports_conserve_every_block() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    for x in 0..3 {
        for z in 0..3 {
            warm.insert((x, z));
        }
    }
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let sand_item = name_to_item("sand").expect("sand item must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let base = 120;
    let cols: Vec<(i32, i32)> = [(1, 1), (2, 1), (1, 2), (2, 2)].to_vec();
    let height = 2;
    for &(x, z) in &cols {
        for y in base - 2..=base + height + 2 {
            set_block(x, y, z, 0);
        }
        set_block(x, base - 1, z, stone);
        set_block(x, base, z, stone);
        for i in 1..=height {
            set_block(x, base + i, z, sand);
        }
    }
    let expected = cols.len() * height as usize;
    let knock = |part: Vec<(i32, i32)>| {
        std::thread::spawn(move || {
            for (x, z) in part {
                // Only remove the support while it still is the support.
                if block_at(x, base, z) == name_to_state("stone").unwrap() {
                    set_block(x, base, z, 0);
                }
                std::thread::yield_now();
            }
        })
    };
    let a = knock(vec![(1, 1), (2, 1)]);
    let b = knock(vec![(1, 2), (2, 2)]);
    let mut ticks = 0;
    while ticks < 800 {
        falling_world_tick_test();
        ticks += 1;
        if a.is_finished() && b.is_finished() && !falling_work_in_progress() {
            break;
        }
    }
    a.join().expect("knocker a");
    b.join().expect("knocker b");
    while falling_work_in_progress() && ticks < 1600 {
        falling_world_tick_test();
        ticks += 1;
    }
    assert!(ticks < 1600, "the fall must settle");
    let mut placed = 0;
    for &(x, z) in &cols {
        placed += sand_count(x, z, base - 1, base + height + 4);
        assert_eq!(
            sand_count(x, z, base, base + height - 1),
            height as usize,
            "column ({x},{z}) fell one block onto the floor"
        );
        assert_eq!(
            sand_count(x, z, base + height, base + height + 4),
            0,
            "column ({x},{z}) left its top cell empty"
        );
    }
    let dropped = drop_count(sand_item);
    assert_eq!(placed + dropped, expected, "no block is lost or duplicated");
    assert!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "nothing is left in flight"
    );
}

/// Conversion to a drop at the world floor is one item whether the snapshot is taken in flight or
/// after conversion.
#[cfg(megu_vanilla_data)]
#[test]
fn a_save_during_entity_conversion_has_no_duplicate_drop() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.insert((0, 0));
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand must exist");
    let sand_item = name_to_item("sand").expect("sand item must exist");
    let (x, z) = (7, 7);
    for y in MIN_Y..=MIN_Y + 4 {
        set_block(x, y, z, 0);
    }
    set_block(x, MIN_Y + 1, z, sand);
    drain_falling_bookings(4);
    assert_eq!(
        falling().lock().unwrap_or_else(|e| e.into_inner()).len(),
        1,
        "the block becomes an entity"
    );

    // Snapshot in flight, before the world floor.
    let mut mid = Vec::new();
    {
        with_save_guard(|| save_world_into(&mut mid));
    }
    // Let it convert, then snapshot again.
    let mut t = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && t < 200 {
        falling_tick();
        t += 1;
    }
    assert!(t < 200, "the entity must leave the world");
    assert_eq!(drop_count(sand_item), 1, "one drop in the live world");
    let mut after = Vec::new();
    {
        with_save_guard(|| save_world_into(&mut after));
    }
    for (name, snap) in [("mid-flight", &mid), ("after conversion", &after)] {
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        load_world_from(snap).unwrap();
        let mut t = 0;
        while falling_work_in_progress() && t < 200 {
            falling_world_tick_test();
            t += 1;
        }
        assert_eq!(
            drop_count(sand_item),
            1,
            "{name}: exactly one drop, not duplicated"
        );
        assert_eq!(
            sand_count(x, z, MIN_Y, MIN_Y + 4),
            0,
            "{name}: no block is left behind"
        );
    }
}

/// A block in a chunk that leaves the warm set stays in flight without moving, and lands once the
/// chunk is warm again.
#[cfg(megu_vanilla_data)]
#[test]
fn region_change_mid_fall_keeps_the_entity() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let (_, ow) = test_region();
    let mut warm = ow.clone();
    warm.insert((0, 0));
    set_test_region(warm.clone(), warm.clone());
    let sand = name_to_state("sand").expect("sand must exist");
    let stone = name_to_state("stone").expect("stone must exist");
    let (x, z, base) = (9, 9, 140);
    for y in base..=base + 6 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, stone);
    set_block(x, base + 4, z, sand);
    drain_falling_bookings(4);
    falling_tick();
    let before = falling().lock().unwrap_or_else(|e| e.into_inner())[0].y;
    // Cold: the entity must be kept and not advanced.
    set_test_region(HashSet::new(), HashSet::new());
    for _ in 0..20 {
        falling_tick();
    }
    let held = falling().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(held.len(), 1, "a cold chunk keeps the entity");
    assert_eq!(held[0].y, before, "a cold chunk does not advance it");
    drop(held);
    // Warm again: it lands on the support.
    set_test_region(warm.clone(), warm);
    let mut ticks = 0;
    while !falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty() && ticks < 200 {
        falling_tick();
        ticks += 1;
    }
    assert!(ticks < 200, "the entity must land once the chunk is warm");
    assert_eq!(
        sand_count(x, z, base + 1, base + 5),
        1,
        "exactly one block lands"
    );
    assert_eq!(block_at(x, base + 1, z), sand, "it lands on the support");
}

/// The continuous sweep includes the original tick start, not the old 0.675
/// fraction. Keep the historical contact regression on the production geometry.
#[test]
fn the_projectile_sweep_covers_the_whole_tick() {
    assert!(projectile_segment_hits(
        [6.0, 64.5, -3.0],
        [10.0, 64.0, -3.0],
        (6.0, 64.0, -3.0),
        1.2,
        0.4,
        2.1,
    ));
    assert!(!projectile_segment_hits(
        [7.975, 64.16875, -3.0],
        [10.0, 64.0, -3.0],
        (6.0, 64.0, -3.0),
        1.2,
        0.4,
        2.1,
    ));
}

/// Preserve point-blank start-inside behavior while retiring sampled intersection.
#[test]
fn the_production_arrow_loop_hits_a_target_it_leaves_the_bow_inside() {
    let _guard = crate::world_guard();
    let (hp, arrow_x) = arrow_sweep_outcome(0.6, 5.0);
    assert_eq!(
        hp,
        Some(14.0),
        "the arrow crossed the target but did not hit it: {arrow_x:?}"
    );
}

#[test]
fn primitives_arrow_tick_hits_between_the_old_samples() {
    let _guard = crate::world_guard();
    let (hp, arrow_x) = arrow_sweep_outcome(3.0, 20.0);
    assert_eq!(
        hp,
        Some(14.0),
        "continuous segment missed target between samples: {arrow_x:?}"
    );
}

fn arrow_sweep_outcome(target_x: f64, velocity: f64) -> (Option<f32>, Option<f64>) {
    let old_arrows = std::mem::take(&mut *arrows().lock().unwrap_or_else(|e| e.into_inner()));
    let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
    let old_clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_diff = DIFFICULTY.swap(2, Ordering::Relaxed);
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let (old_hot, old_warm) = test_region();
    forceloaded().lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    // The point-blank case uses ordinary falling-arrow speed. The between-sample
    // discriminator deliberately uses higher velocity, without claiming native physics.
    arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
        eid: 8100,
        owner: 1,
        x: 0.5,
        y: 120.0,
        z: 0.5,
        dx: velocity,
        dy: 0.0,
        dz: 0.0,
        ttl: server_ticks(ARROW_TTL_GT) as i32,
        dmg: 6.0,
        fire: 0,
        punch: 0,
        kind: 0,
        loy: 0,
        ret_item: 0,
        dmg_base: 0.0,
        crit: false,
        shake: 0,
        pickup: 1,
        ret_comps: Vec::new(),
        pierce: 0,
        last_hit: -1,
        stuck: false,
    });
    // One target isolates intersection from entity ordering or block occlusion.
    mobs().lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(Mob {
        dim: DimId::Overworld,
        eid: 8101,
        uuid: [0u8; 16],
        etype: 124,
        pos: Mutex::new((target_x, 120.0, 0.5, 0.0, 0.0)),
        hp: Mutex::new(20.0),
        last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
        hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
        last_hurt_tick: Mutex::new(None),
        vel: Mutex::new([0.0; 3]),
        fuse: Mutex::new(0),
        fire_ticks: Mutex::new(0),
        love: Mutex::new(0),
        air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
    }));
    game_tick(|_, tick| tick());
    let hp = mobs()
        .lock()
        .unwrap()
        .iter()
        .find(|m| m.eid == 8101)
        .map(|m| *m.hp.lock().unwrap_or_else(|e| e.into_inner()));
    let arrow_x = arrows()
        .lock()
        .unwrap()
        .iter()
        .find(|a| a.eid == 8100)
        .map(|a| a.x);
    *arrows().lock().unwrap_or_else(|e| e.into_inner()) = old_arrows;
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = old_mobs;
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = old_clients;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    DIFFICULTY.store(old_diff, Ordering::Relaxed);
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    set_test_region(old_hot, old_warm);
    (hp, arrow_x)
}

#[test]
fn tmp_geode_noise_scale() {
    let n = crate::generation_math::normal_new_l(0, -4, &[1.0]);
    let mut vs = vec![];
    for i in 0..64 {
        for j in 0..64 {
            for k in 0..8 {
                vs.push(n.get((5 + i * 3) as f64, (-32 + j) as f64, (3 + k * 3) as f64));
            }
        }
    }
    let mean = vs.iter().sum::<f64>() / vs.len() as f64;
    let var = vs.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vs.len() as f64;
    let mn = vs.iter().cloned().fold(f64::MAX, f64::min);
    let mx = vs.iter().cloned().fold(f64::MIN, f64::max);
    eprintln!(
        "GEODENOISE mean={mean:.4} sd={:.4} min={mn:.4} max={mx:.4}",
        var.sqrt()
    );
}

#[test]
fn nightly_hostile_type_uses_the_pinned_biome_spawners() {
    let _guard = crate::world_guard();
    // Plains' supported entries in list order: spider(100), zombie(95),
    // skeleton(100), creeper(100); the runtime's entity ids are 100/124/91/23.
    assert_eq!(spawn_etype_for_biome(Some("minecraft:plains"), 0), 100);
    assert_eq!(spawn_etype_for_biome(Some("minecraft:plains"), 100), 124);
    assert_eq!(spawn_etype_for_biome(Some("minecraft:plains"), 195), 91);
    assert_eq!(spawn_etype_for_biome(Some("minecraft:plains"), 295), 23);
    // The End only lists endermen, which this runtime does not own; keep the
    // existing rotation rather than inventing a spawner entry.
    assert_eq!(spawn_etype_for_biome(Some("minecraft:the_end"), 0), 23);
    assert_eq!(spawn_etype_for_biome(None, 1), 91);
}

/// First darkness draws of the pinned xorshift64* world stream: sky roll 29/32 and
/// spawn-light sample 5/8, which a clear midnight (raw brightness 4) accepts.
const NIGHTLY_CELL_SPAWN_SEED: u64 = 1;

/// `NightlySpawnAttempt` carries neither `Debug` nor `Copy`, so the failed-case messages name
/// it here and borrow the value the caller still needs.
fn nightly_attempt_name(attempt: &NightlySpawnAttempt) -> &'static str {
    match attempt {
        NightlySpawnAttempt::Rejected => "Rejected",
        NightlySpawnAttempt::Spawned => "Spawned",
        NightlySpawnAttempt::AtCap => "AtCap",
    }
}

/// Replays the pinned xorshift64* world stream, so a case can state how many draws a live
/// call consumed without hardcoding the resulting state word.
fn world_rng_state_after(seed: u64, draws: u32) -> u64 {
    world_rng::seed(seed);
    for _ in 0..draws {
        world_rng::next_u64();
    }
    world_rng::saved_state()
}

/// `spawn_nightly_hostile_scratch` gates every candidate it is handed: the cell is inside one
/// of the pass' spawn chunks, the nearest same-dimension non-spectator player is outside the
/// 24-block exclusion, the world spawn is too, and the border still contains the cell.
///
/// The pass rolls each chunk's origin y uniformly over the column, so a fixture cannot choose
/// the cells a live pass lands on. Cell, pack and cap behaviour is proven against the
/// production helpers directly; these restated gates are the invariant the driver keeps for
/// whatever its own origin roll produces.
fn nightly_driver_invariant_failures(
    inserted: &[Arc<Mob>],
    anchors: &[(f64, f64, f64)],
    spawn_chunks: &HashSet<(i32, i32)>,
) -> Vec<String> {
    let (min_x, min_z, max_x, max_z) = world_border()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bounds(border_now_ms());
    let (sx, sy, sz, _) = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let mut failures = Vec::new();
    for mob in inserted {
        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let kind = mob.etype;
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        if entity_category_1211(kind) != EntityMobCategory::Monster {
            failures.push(format!("mob {kind} at ({x}, {y}, {z}) is not a monster"));
        }
        if !spawn_chunks.contains(&(bx >> 4, bz >> 4)) {
            failures.push(format!(
                "mob {kind} at ({x}, {y}, {z}) is outside the pass' spawn chunks"
            ));
        }
        let nearest = anchors
            .iter()
            .map(|&(px, py, pz)| (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2))
            .fold(f64::INFINITY, f64::min);
        if !is_right_distance_to_player(nearest) || !within_spawn_distance(nearest, MobCategory::Monster) {
            failures.push(format!(
                "mob {kind} at ({x}, {y}, {z}) is {:.2} blocks from an anchor",
                nearest.sqrt()
            ));
        }
        let spawn_square = (sx.floor() + 0.5 - x).powi(2)
            + (sy.floor() + 0.5 - y).powi(2)
            + (sz.floor() + 0.5 - z).powi(2);
        if spawn_square < SPAWN_MIN_PLAYER_DIST_SQ {
            failures.push(format!(
                "mob {kind} at ({x}, {y}, {z}) is {:.2} blocks from the world spawn",
                spawn_square.sqrt()
            ));
        }
        if !(min_x..max_x).contains(&f64::from(bx)) || !(min_z..max_z).contains(&f64::from(bz)) {
            failures.push(format!("mob {kind} at ({x}, {y}, {z}) is outside the border"));
        }
    }
    failures
}

/// Vanilla spawns packs: up to three groups per chunk origin, each of them walking one Y slice
/// with x/z jittered by `nextInt(6) - nextInt(6)`, and the pass stops the moment the category
/// cap is reached.
///
/// `spawn_nightly_hostile_scratch` rolls the chunk origin's y uniformly over the whole column,
/// so a fixture cannot pin the cells a live pass lands on. The pack walk and the cap are
/// therefore driven through the production `SpawnPack` walk and `try_nightly_monster_at`; the
/// driver below is checked on the cap gate it enforces before it rolls any origin and on the
/// invariant every insertion keeps.
#[test]
fn gp2_nightly_hostiles_spawn_packs_and_stop_at_the_cap() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let creeper = name_to_etype("creeper").unwrap();
    // An 11x11 stone floor pins one Y slice with open sky above it; every jittered cell below
    // stays on it, so support and light are the world's answer and not the fixture's.
    let (x, y, z) = (40, 100, 40);
    for dx in -5..=5 {
        for dz in -5..=5 {
            set_block(x + dx, y - 1, z + dz, stone);
        }
    }
    let light_sources = GenSources::new();
    let rules = OverworldSpawnRules::vanilla();

    // The fixture supplies the jitter draws instead of a seed: pack one steps (2, 0), (-1, 3),
    // (0, -5) and pack two (-2, 1), (4, -3), so the expected cells are written out rather than
    // derived from a random source.
    let jitter: [&[i32]; 2] = [
        &[2, 0, 1, 1, 1, 2, 3, 0, 0, 0, 0, 5],
        &[1, 3, 2, 1, 5, 1, 2, 5],
    ];
    let mut walked = Vec::new();
    for (roll, draws) in [(0.75_f32, jitter[0]), (0.5, jitter[1])] {
        let mut remaining = draws.iter().copied();
        let mut pack = SpawnPack::new(NaturalSpawnPos { x, y, z }, roll);
        while let Some(pos) = pack.next_pos(|bound| {
            assert_eq!(bound, 6, "a spawn pack jitters by nextInt(6) - nextInt(6)");
            remaining
                .next()
                .expect("the fixture supplies every jitter draw the walk asks for")
        }) {
            walked.push(pos);
        }
        assert_eq!(
            remaining.next(),
            None,
            "the walk consumes one jitter pair per step"
        );
    }
    let expected_cells = [(2, 0), (1, 3), (1, -2), (-2, 1), (2, -2)];
    let actual_cells: Vec<(i32, i32)> = walked.iter().map(|pos| (pos.x - x, pos.z - z)).collect();
    assert_eq!(
        actual_cells.as_slice(),
        expected_cells.as_slice(),
        "pack walk geometry"
    );
    assert!(
        walked.iter().all(|pos| pos.y == y),
        "a pack keeps its origin's y"
    );

    // A clear midnight under open sky leaves a raw brightness of 4, so an accepted step needs
    // a sky roll of at least 15 and a spawn-light sample of at least 4. Seed 582 is the pinned
    // stream for five acceptances: rolls 27/17/23/31/29 and samples 7/6/4/4/4, and every
    // insertion then draws the entity yaw.
    let pack_seed = 582;
    DIFFICULTY.store(1, Ordering::Relaxed);
    RAINING.store(0, Ordering::Relaxed);
    THUNDERING.store(0, Ordering::Relaxed);
    WORLD_TIME.store(18000, Ordering::Relaxed);
    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    let mut failures = Vec::new();
    let expected_rng = world_rng_state_after(pack_seed, 15);
    world_rng::seed(pack_seed);
    for pos in &walked {
        let outcome = try_nightly_monster_at(
            DimId::Overworld,
            *pos,
            OverworldSpawnMob::Creeper,
            creeper,
            usize::MAX,
            &light_sources,
            &rules,
        );
        if nightly_attempt_name(&outcome) != "Spawned" {
            failures.push(format!(
                "({}, {}) was {}",
                pos.x,
                pos.z,
                nightly_attempt_name(&outcome),
            ));
        }
    }
    let inserted: Vec<Arc<Mob>> = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut placed = Vec::new();
    for mob in &inserted {
        let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(mob.etype, creeper, "the pack inserts the entry it selected");
        placed.push(((mx.floor() as i32 - x, mz.floor() as i32 - z), my));
    }
    let cells: Vec<(i32, i32)> = placed.iter().map(|&(cell, _)| cell).collect();
    if cells.as_slice() != expected_cells.as_slice() {
        failures.push(format!(
            "expected the pack cells {expected_cells:?}, got {cells:?}"
        ));
    }
    if placed.iter().any(|&(_, my)| my != f64::from(y)) {
        failures.push(format!("expected every pack member at y={y}"));
    }
    if world_rng::saved_state() != expected_rng {
        failures.push(format!(
            "expected 15 world draws for {} insertions",
            expected_cells.len()
        ));
    }

    // The cap is rechecked before every insertion, so the third step of a three-attempt pack
    // is refused once two monsters exist, and a full dimension is refused before any draw.
    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    let expected_rng = world_rng_state_after(pack_seed, 6);
    world_rng::seed(pack_seed);
    let mut outcomes = Vec::new();
    for pos in walked.iter().take(3) {
        outcomes.push(nightly_attempt_name(&try_nightly_monster_at(
            DimId::Overworld,
            *pos,
            OverworldSpawnMob::Creeper,
            creeper,
            2,
            &light_sources,
            &rules,
        )));
    }
    if outcomes != ["Spawned", "Spawned", "AtCap"] {
        failures.push(format!("a three-step pack at a cap of two returned {outcomes:?}"));
    }
    if mobs().lock().unwrap_or_else(|e| e.into_inner()).len() != 2 {
        failures.push("a cap of two let a third pack member through".to_owned());
    }
    if world_rng::saved_state() != expected_rng {
        failures.push("expected six world draws for two insertions at the cap".to_owned());
    }

    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = vec![
        test_mob(20_000, creeper, (0.5, 64.0, 0.5), 20.0),
        test_mob(20_001, creeper, (0.5, 64.0, 0.5), 20.0),
    ];
    let expected_rng = world_rng_state_after(pack_seed, 0);
    world_rng::seed(pack_seed);
    let outcome = nightly_attempt_name(&try_nightly_monster_at(
        DimId::Overworld,
        NaturalSpawnPos { x, y, z },
        OverworldSpawnMob::Creeper,
        creeper,
        2,
        &light_sources,
        &rules,
    ));
    if outcome != "AtCap" {
        failures.push(format!("a full dimension answered {outcome}"));
    }
    if mobs().lock().unwrap_or_else(|e| e.into_inner()).len() != 2 {
        failures.push("a full dimension still inserted a monster".to_owned());
    }
    if world_rng::saved_state() != expected_rng {
        failures.push("a refusal at the cap drew from the world stream".to_owned());
    }

    // The chunk driver with one Overworld anchor derives the 17x17 chunk square and the
    // monster cap from it, and it must insert nothing once the dimension already holds that
    // many monsters: the gate runs before any origin is rolled, so the claim does not depend
    // on where a vanilla origin lands.
    let (client, _peer) = client_pair();
    *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
    *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 100.0, 0.5, 0.0, 0.0, true);
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![Arc::new(client)];
    let driver_tick = server_ticks(SPAWN_CYCLE_GT) / 2;
    let cap = MobCategory::Monster.global_cap(289) as usize;
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = (0..cap)
        .map(|i| test_mob(20_000 + i as i32, creeper, (0.5, 64.0, 0.5), 20.0))
        .collect();
    let mut scratch = SpawnTickScratch::default();
    spawn_nightly_hostile_scratch(driver_tick, DimId::Overworld, &mut scratch);
    if scratch.players_xyz != vec![(0.5, 100.0, 0.5)] {
        failures.push(format!("the pass anchored on {:?}", scratch.players_xyz));
    }
    if scratch.spawn_chunks.len() != 289 {
        failures.push(format!(
            "one anchor covered {} chunks, not 289",
            scratch.spawn_chunks.len()
        ));
    }
    let filled = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
    if filled != cap {
        failures.push(format!("a pass at the cap of {cap} left {filled} monsters"));
    }

    // One monster below that cap the pass may insert; whatever its origin rolls produce, the
    // cap holds and every insertion keeps the driver's candidate gate.
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = (0..cap - 1)
        .map(|i| test_mob(20_000 + i as i32, creeper, (0.5, 64.0, 0.5), 20.0))
        .collect();
    let mut scratch = SpawnTickScratch::default();
    spawn_nightly_hostile_scratch(driver_tick, DimId::Overworld, &mut scratch);
    let pass_mobs: Vec<Arc<Mob>> = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if pass_mobs.len() > cap {
        failures.push(format!(
            "one monster below the cap let the pass reach {}",
            pass_mobs.len()
        ));
    }
    failures.extend(nightly_driver_invariant_failures(
        &pass_mobs[cap - 1..],
        &scratch.players_xyz,
        &scratch.spawn_chunks,
    ));
    assert!(
        failures.is_empty(),
        "{} nightly pack/cap checks failed: {failures:?}",
        failures.len(),
    );
}

/// `SpawnPlacementTypes.ON_GROUND` accepts a cell only when the block below passes
/// `isValidSpawn`, whose default predicate also requires `getLightEmission() < 14`. The ocelot
/// is the case where placement carries the whole support test — its registered predicate is the
/// two-in-three roll alone — so a glowstone floor is the difference between a spawn and a
/// refusal, not a light the type rules would have caught anyway.
#[test]
fn gp2_nightly_hostiles_reject_a_glowing_floor() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let glowstone = reg.state_of("minecraft:glowstone", None);
    let ocelot = name_to_etype("ocelot").unwrap();
    let (x, y, z) = (72, 100, 72);
    for dx in -5..=5 {
        for dz in -5..=5 {
            set_block(x + dx, y - 1, z + dz, stone);
        }
    }
    // Own the two candidate cells so the assertion does not depend on whatever
    // terrain another test left at this coordinate.
    set_block(x, y, z, 0);
    set_block(x, y + 1, z, 0);
    let light_sources = GenSources::new();
    let rules = OverworldSpawnRules::vanilla();
    DIFFICULTY.store(1, Ordering::Relaxed);
    let site = NaturalSpawnPos { x, y, z };
    let attempt = || {
        nightly_attempt_name(&try_nightly_monster_at(
            DimId::Overworld,
            site,
            OverworldSpawnMob::Ocelot,
            ocelot,
            usize::MAX,
            &light_sources,
            &rules,
        ))
    };

    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    world_rng::seed(582);
    assert_eq!(attempt(), "Spawned", "a stone floor supports an ocelot");
    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();

    // Glowstone is a full sturdy block that emits light 15, so the default `isValidSpawn`
    // predicate refuses it as a support even though every face test passes.
    set_block(x, y - 1, z, glowstone);
    world_rng::seed(582);
    assert_eq!(
        attempt(),
        "Rejected",
        "a light-emitting floor must not support a spawn"
    );
    assert_eq!(
        mobs().lock().unwrap_or_else(|e| e.into_inner()).len(),
        0,
        "a refused support inserts nothing"
    );
    set_block(x, y - 1, z, stone);
}

/// `NaturalSpawner.isRightDistanceToPlayerAndSpawnPoint` excludes the 24-block sphere and stops
/// there; the 128-block bound is the separate type gate the nightly pass also keeps. Both read
/// the same non-spectator player set the pass derives its anchors and spawn-chunk union from.
#[test]
fn gp2_nightly_hostiles_respect_player_distance_and_dimension() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    assert_eq!(SPAWN_MIN_PLAYER_DIST_SQ, 576.0, "24 blocks");
    assert_eq!(MobCategory::Monster.despawn_distance(), 128.0);
    assert!(
        !is_right_distance_to_player(SPAWN_MIN_PLAYER_DIST_SQ),
        "24 blocks is too close"
    );
    assert!(
        is_right_distance_to_player(SPAWN_MIN_PLAYER_DIST_SQ + 1.0),
        "just past 24 blocks"
    );
    assert!(
        within_spawn_distance(SPAWN_MAX_PLAYER_DIST_SQ, MobCategory::Monster),
        "128 blocks is in range"
    );
    assert!(
        !within_spawn_distance(SPAWN_MAX_PLAYER_DIST_SQ + 1.0, MobCategory::Monster),
        "past 128 blocks"
    );
    // The position gate carries no upper bound: the type gate is what removes a
    // player 140 blocks above the surface, and it still anchors chunks.
    assert!(is_right_distance_to_player(140.0 * 140.0));
    assert!(!within_spawn_distance(140.0 * 140.0, MobCategory::Monster));
    assert!(!is_right_distance_to_player(f64::NAN));
    assert!(!within_spawn_distance(f64::INFINITY, MobCategory::Monster));

    let player = |dim: DimId, spectator: bool, pos: (f64, f64, f64)| {
        let (client, peer) = client_pair();
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = if spectator { 3 } else { 0 };
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (pos.0, pos.1, pos.2, 0.0, 0.0, true);
        (Arc::new(client), peer)
    };
    let origin = (0.5, 100.0, 0.5);
    let overworld = || player(DimId::Overworld, false, origin);
    let driver_tick = server_ticks(SPAWN_CYCLE_GT) / 2;
    let pass = |audience: &[(Arc<Client>, TcpStream)]| {
        *clients().lock().unwrap_or_else(|e| e.into_inner()) =
            audience.iter().map(|(client, _)| client.clone()).collect();
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut scratch = SpawnTickScratch::default();
        spawn_nightly_hostile_scratch(driver_tick, DimId::Overworld, &mut scratch);
        (
            scratch.players_xyz,
            scratch.spawn_chunks,
            mobs().lock().unwrap_or_else(|e| e.into_inner()).clone(),
        )
    };

    let mut failures = Vec::new();
    let (anchors, chunks, inserted) = pass(&[overworld()]);
    if anchors != vec![origin] {
        failures.push(format!("a lone Overworld player anchored as {anchors:?}"));
    }
    if chunks.len() != 289 {
        failures.push(format!(
            "one anchor covered {} chunks, not 289",
            chunks.len()
        ));
    }
    failures.extend(nightly_driver_invariant_failures(
        &inserted, &anchors, &chunks,
    ));

    // A spectator or a player in another dimension is not an anchor at all: the pass considers
    // no chunk and inserts nothing, which holds without depending on a spawn roll.
    for (name, audience) in [
        (
            "a spectator cannot anchor the pass",
            vec![player(DimId::Overworld, true, origin)],
        ),
        (
            "a Nether player cannot anchor an Overworld pass",
            vec![player(DimId::Nether, false, origin)],
        ),
    ] {
        let (anchors, chunks, inserted) = pass(&audience);
        if !anchors.is_empty() || !chunks.is_empty() || !inserted.is_empty() {
            failures.push(format!(
                "{name}: {anchors:?}, {} chunks, {} mobs",
                chunks.len(),
                inserted.len(),
            ));
        }
    }

    // Nor does either kind join the anchor list beside a real player, so a spectator standing
    // one block away cannot make a candidate "too close".
    for (name, other) in [
        (
            "a nearby spectator is not an anchor",
            player(DimId::Overworld, true, (1.5, 100.0, 0.5)),
        ),
        (
            "a nearby Nether player is not an anchor",
            player(DimId::Nether, false, (1.5, 100.0, 0.5)),
        ),
    ] {
        let (anchors, _, _) = pass(&[overworld(), other]);
        if anchors != vec![origin] {
            failures.push(format!("{name}: anchored as {anchors:?}"));
        }
    }

    // The spawn-chunk union feeds the category cap: the same chunk adds nothing, an adjacent
    // chunk adds one column and a disjoint chunk a whole square.
    for (name, audience, expected) in [
        (
            "two players in one chunk share the square",
            vec![
                overworld(),
                player(DimId::Overworld, false, (1.5, 100.0, 0.5)),
            ],
            289usize,
        ),
        (
            "an adjacent chunk adds one column",
            vec![
                overworld(),
                player(DimId::Overworld, false, (-0.5, 100.0, 0.5)),
            ],
            306,
        ),
        (
            "a disjoint chunk adds a second square",
            vec![
                overworld(),
                player(DimId::Overworld, false, (272.5, 100.0, 0.5)),
            ],
            578,
        ),
    ] {
        let (_, chunks, _) = pass(&audience);
        if chunks.len() != expected {
            failures.push(format!(
                "{name}: covered {} chunks, expected {expected}",
                chunks.len()
            ));
        }
    }

    // A player standing where the previous pass spawned makes that cell too close: the next
    // pass keeps the 24-block exclusion on every cell it can still use.
    if let Some(mob) = inserted.first() {
        let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (anchors, chunks, second) =
            pass(&[overworld(), player(DimId::Overworld, false, (mx, my, mz))]);
        failures.extend(nightly_driver_invariant_failures(&second, &anchors, &chunks));
    }
    assert!(
        failures.is_empty(),
        "{} nightly distance/dimension checks failed: {failures:?}",
        failures.len(),
    );
}

/// `NaturalSpawner.canSpawnForCategory` compares the dimension's living monsters against
/// `70 * spawnableChunks / 289`: the chunks are the union of the anchors' 17x17 squares, the
/// count is that dimension's monsters only, and `MOB_CAP` is the separate hard limit.
#[test]
fn gp2_nightly_monster_cap_uses_the_union_of_eligible_player_chunks() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    // The formula against the unions below: 17x17 = 289 chunks, so a lone player owns the full
    // 70 monsters, an adjacent chunk adds 17 (74) and a disjoint one a second square (140).
    assert_eq!(MobCategory::Monster.max_instances_per_chunk(), 70);
    assert_eq!(MobCategory::Monster.global_cap(289), 70);
    assert_eq!(MobCategory::Monster.global_cap(306), 74);
    assert_eq!(MobCategory::Monster.global_cap(578), 140);
    assert_eq!(MobCategory::Creature.global_cap(289), 10);

    let zombie = name_to_etype("zombie").unwrap();
    let cow = name_to_etype("cow").unwrap();
    let crowd = |count: usize, kind: i64| -> Vec<Arc<Mob>> {
        (0..count)
            .map(|i| test_mob(20_000 + i as i32, kind, (0.5, 64.0, 0.5), 20.0))
            .collect()
    };
    let sixty_nine_monsters = crowd(69, zombie);
    let seventy_monsters = crowd(70, zombie);
    let seventy_cows = crowd(70, cow);
    let nether_monsters: Vec<Arc<Mob>> = (0..70)
        .map(|i| test_mob_in_dim(DimId::Nether, 20_000 + i, zombie, (0.5, 64.0, 0.5), 20.0))
        .collect();
    let cows_and_monsters: Vec<Arc<Mob>> = seventy_cows
        .iter()
        .chain(sixty_nine_monsters.iter())
        .cloned()
        .collect();
    let closed: Vec<Arc<Mob>> = seventy_monsters
        .iter()
        .cloned()
        .chain(std::iter::once(test_mob(21_000, cow, (0.5, 64.0, 0.5), 20.0)))
        .collect();
    let runtime_limit = crowd(MOB_CAP, cow);

    let mut failures = Vec::new();
    type CapCase<'a> = (&'a str, &'a [Arc<Mob>], usize, bool);
    let cases: [CapCase<'_>; 7] = [
        ("one below the unit cap", &sixty_nine_monsters[..], 70, true),
        ("at the unit cap", &seventy_monsters[..], 70, false),
        ("passive mobs leave room for monsters", &seventy_cows[..], 70, true),
        (
            "another dimension's monsters do not count",
            &nether_monsters[..],
            70,
            true,
        ),
        ("passive mobs never consume a slot", &cows_and_monsters[..], 70, true),
        (
            "monsters and passive mobs together close the cap",
            &closed[..],
            70,
            false,
        ),
        ("the hard runtime limit closes any category", &runtime_limit[..], 70, false),
    ];
    for (name, living, cap, expected) in cases {
        let actual = has_room_for_nightly_monster(living, DimId::Overworld, cap);
        if actual != expected {
            failures.push(format!(
                "{name}: {} living mobs at a cap of {cap} answered room={actual}",
                living.len(),
            ));
        }
    }

    // The pass takes the union from the live anchors itself: at the cap that union implies it
    // must insert nothing, so a wrong union shows up as an insertion or as a chunk count.
    let player = |dim: DimId, spectator: bool, pos: (f64, f64, f64)| {
        let (client, peer) = client_pair();
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = if spectator { 3 } else { 0 };
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (pos.0, pos.1, pos.2, 0.0, 0.0, true);
        (Arc::new(client), peer)
    };
    let origin = (0.5, 100.0, 0.5);
    let overworld = || player(DimId::Overworld, false, origin);
    let driver_tick = server_ticks(SPAWN_CYCLE_GT) / 2;
    for (name, audience, expected_chunks) in [
        ("one anchor", vec![overworld()], 289usize),
        (
            "two anchors in one chunk",
            vec![
                overworld(),
                player(DimId::Overworld, false, (1.5, 100.0, 0.5)),
            ],
            289,
        ),
        (
            "an adjacent chunk",
            vec![
                overworld(),
                player(DimId::Overworld, false, (-0.5, 100.0, 0.5)),
            ],
            306,
        ),
        (
            "a disjoint chunk",
            vec![
                overworld(),
                player(DimId::Overworld, false, (272.5, 100.0, 0.5)),
            ],
            578,
        ),
        (
            "a spectator adds nothing",
            vec![
                overworld(),
                player(DimId::Overworld, true, (1.5, 100.0, 0.5)),
            ],
            289,
        ),
        (
            "a Nether player adds nothing",
            vec![
                overworld(),
                player(DimId::Nether, false, (1.5, 100.0, 0.5)),
            ],
            289,
        ),
    ] {
        *clients().lock().unwrap_or_else(|e| e.into_inner()) =
            audience.iter().map(|(client, _)| client.clone()).collect();
        let cap = MobCategory::Monster.global_cap(expected_chunks as u32) as usize;
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = crowd(cap, zombie);
        let mut scratch = SpawnTickScratch::default();
        spawn_nightly_hostile_scratch(driver_tick, DimId::Overworld, &mut scratch);
        if scratch.spawn_chunks.len() != expected_chunks {
            failures.push(format!(
                "{name}: the pass covered {} chunks, expected {expected_chunks}",
                scratch.spawn_chunks.len(),
            ));
        }
        let filled = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        if filled != cap {
            failures.push(format!(
                "{name}: a pass at the cap of {cap} left {filled} monsters"
            ));
        }
    }

    // The insertion path applies the same gate: a dimension full of passive mobs still spawns
    // at a valid cell, and the same count of monsters answers AtCap and inserts nothing.
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let creeper = name_to_etype("creeper").unwrap();
    let (x, y, z) = (8, 100, 8);
    set_block(x, y - 1, z, stone);
    DIFFICULTY.store(1, Ordering::Relaxed);
    RAINING.store(0, Ordering::Relaxed);
    THUNDERING.store(0, Ordering::Relaxed);
    WORLD_TIME.store(18000, Ordering::Relaxed);
    let light_sources = GenSources::new();
    let rules = OverworldSpawnRules::vanilla();
    let attempt = |living: Vec<Arc<Mob>>| {
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = living;
        world_rng::seed(NIGHTLY_CELL_SPAWN_SEED);
        let outcome = nightly_attempt_name(&try_nightly_monster_at(
            DimId::Overworld,
            NaturalSpawnPos { x, y, z },
            OverworldSpawnMob::Creeper,
            creeper,
            70,
            &light_sources,
            &rules,
        ));
        (outcome, mobs().lock().unwrap_or_else(|e| e.into_inner()).len())
    };
    let (outcome, living) = attempt(crowd(70, cow));
    if outcome != "Spawned" || living != 71 {
        failures.push(format!(
            "70 passive mobs left room for a monster: {outcome}, {living} living"
        ));
    }
    let (outcome, living) = attempt(crowd(70, zombie));
    if outcome != "AtCap" || living != 70 {
        failures.push(format!(
            "70 monsters closed a cap of 70: {outcome}, {living} living"
        ));
    }
    assert!(
        failures.is_empty(),
        "{} nightly monster-cap checks failed: {failures:?}",
        failures.len(),
    );
}

#[test]
fn gp2_nightly_placement_respects_support_and_entity_collision() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let water = reg.state_of("minecraft:water", None);
    let snow = reg.with_prop(reg.state_of("minecraft:snow", None), "layers", "1");
    let rail = reg.state_of("minecraft:rail", None);
    assert!(reg.in_tag(rail, "minecraft:prevent_mob_spawning_inside"));
    let creeper = name_to_etype("creeper").unwrap();
    let spider = name_to_etype("spider").unwrap();

    // Exercise the production spawn-at-cell helper directly. The chunk walk above it
    // intentionally uses vanilla's randomized per-chunk origins, so pinning one column
    // through `environment_time_tick` tested the old player-centred ring rather than
    // placement itself.
    let x = 8;
    let z = 8;
    let y = 100;
    let spawn_seed = 1; // First darkness draws: sky roll 29/32, spawn-light sample 5/8.
    type SpawnCase<'a> = (
        &'a str,
        OverworldSpawnMob,
        i64,
        &'a [(i32, i32, u32)],
        Option<i64>,
    );
    let cases: [SpawnCase<'_>; 10] = [
        (
            "clear stone supports a creeper",
            OverworldSpawnMob::Creeper,
            creeper,
            &[],
            Some(creeper),
        ),
        (
            "clear stone supports a spider",
            OverworldSpawnMob::Spider,
            spider,
            &[],
            Some(spider),
        ),
        (
            "blocked feet",
            OverworldSpawnMob::Creeper,
            creeper,
            &[(0, 100, stone)],
            None,
        ),
        (
            "blocked head above a short spider",
            OverworldSpawnMob::Spider,
            spider,
            &[(0, 101, stone)],
            None,
        ),
        (
            "water at feet",
            OverworldSpawnMob::Creeper,
            creeper,
            &[(0, 100, water)],
            None,
        ),
        (
            "one-layer snow support",
            OverworldSpawnMob::Creeper,
            creeper,
            &[(0, 99, snow)],
            None,
        ),
        (
            "rail in the spawn cell",
            OverworldSpawnMob::Creeper,
            creeper,
            &[(0, 100, rail)],
            None,
        ),
        (
            "neighbor blocks a spider",
            OverworldSpawnMob::Spider,
            spider,
            &[(1, 100, stone)],
            None,
        ),
        (
            "neighbor fluid obstructs a spider",
            OverworldSpawnMob::Spider,
            spider,
            &[(1, 100, water)],
            None,
        ),
        (
            "neighbor leaves room for a creeper",
            OverworldSpawnMob::Creeper,
            creeper,
            &[(1, 100, stone)],
            Some(creeper),
        ),
    ];
    let reset_spawn_site = |x: i32, y: i32, z: i32| {
        let mut world = world().write_all();
        for dx in -1..=1 {
            for dz in -1..=1 {
                for by in y..=y + 1 {
                    world
                        .entry((DimId::Overworld, (x + dx) >> 4, (z + dz) >> 4))
                        .or_default()
                        .insert(local_idx(x + dx, by, z + dz), 0);
                }
            }
        }
        world
            .entry((DimId::Overworld, x >> 4, z >> 4))
            .or_default()
            .insert(local_idx(x, y - 1, z), stone);
    };
    let light_sources = GenSources::new();
    let rules = OverworldSpawnRules::vanilla();
    let mut failures = Vec::new();
    for (name, mob_kind, etype, changes, expected) in cases {
        reset_spawn_site(x, y, z);
        {
            let mut world = world().write_all();
            for (dx, by, state) in changes.iter().copied() {
                let bx = x + dx;
                world
                    .entry((DimId::Overworld, bx >> 4, z >> 4))
                    .or_default()
                    .insert(local_idx(bx, by, z), state);
            }
        }
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        DIFFICULTY.store(1, Ordering::Relaxed);
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(0, Ordering::Relaxed);
        WORLD_TIME.store(18000, Ordering::Relaxed);
        world_rng::seed(spawn_seed);
        let outcome = try_nightly_monster_at(
            DimId::Overworld,
            NaturalSpawnPos { x, y, z },
            mob_kind,
            etype,
            usize::MAX,
            &light_sources,
            &rules,
        );

        let actual: Vec<_> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|mob| mob.etype)
            .collect();
        if actual.as_slice() != expected.as_slice() {
            failures.push(format!("{name}: expected {expected:?}, got {actual:?}"));
        }
        let outcome_name = match outcome {
            NightlySpawnAttempt::Rejected => "Rejected",
            NightlySpawnAttempt::Spawned => "Spawned",
            NightlySpawnAttempt::AtCap => "AtCap",
        };
        let spawned = outcome_name == "Spawned";
        if spawned != expected.is_some() {
            failures.push(format!(
                "{name}: outcome expected spawn={}, got {outcome_name}",
                expected.is_some(),
            ));
        }
    }
    reset_spawn_site(x, y, z);
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = vec![test_mob(
        20_000,
        creeper,
        (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5),
        20.0,
    )];
    DIFFICULTY.store(1, Ordering::Relaxed);
    RAINING.store(0, Ordering::Relaxed);
    THUNDERING.store(0, Ordering::Relaxed);
    WORLD_TIME.store(18000, Ordering::Relaxed);
    world_rng::seed(spawn_seed);
    let outcome = try_nightly_monster_at(
        DimId::Overworld,
        NaturalSpawnPos { x, y, z },
        OverworldSpawnMob::Creeper,
        creeper,
        usize::MAX,
        &light_sources,
        &rules,
    );
    let mob_count = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
    let outcome_name = match outcome {
        NightlySpawnAttempt::Rejected => "Rejected",
        NightlySpawnAttempt::Spawned => "Spawned",
        NightlySpawnAttempt::AtCap => "AtCap",
    };
    if mob_count != 1 || outcome_name == "Spawned" {
        failures.push(format!(
            "occupied site: expected one existing mob and rejection, got {mob_count} mobs and {outcome_name}"
        ));
    }
    assert!(
        failures.is_empty(),
        "{} of {} nightly placement cases failed: {failures:?}",
        failures.len(),
        cases.len() + 1,
    );
}

/// `Monster.checkMonsterSpawnRules` rejects on the dimension type's block-light limit, then on
/// the uniform `monster_spawn_light_level` sample against `max(blockLight, skyLight - skyDarken)`.
/// The platform keeps real world light, so every case below reads the same numbers the pass does.
#[test]
fn gp2_nightly_hostiles_respect_spawn_light() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = crate::world_guard();


    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let glowstone = reg.state_of("minecraft:glowstone", None);
    let creeper = name_to_etype("creeper").unwrap();
    let (x, y, z) = (8, 100, 8);
    set_block(x, y - 1, z, stone);
    assert_eq!(surface_y(x, z), f64::from(y));
    let (cx, cz) = (x >> 4, z >> 4);
    assert_eq!(
        nibble_at(&sky_light_sections_world(cx, cz), x, y, z),
        15,
        "an open column reaches full sky light"
    );
    DIFFICULTY.store(1, Ordering::Relaxed);
    RAINING.store(0, Ordering::Relaxed);
    THUNDERING.store(0, Ordering::Relaxed);
    let light_sources = GenSources::new();
    let rules = OverworldSpawnRules::vanilla();

    // A clear midnight leaves a raw sky brightness of 4 and thunder a sky subtraction of 10,
    // leaving 5. Each case re-seeds the world stream, so its two darkness draws are pinned:
    //   seed 1 -> sky roll 29, sample 5: accepted at clear midnight, rejected at noon (15) and
    //             with a block light of one, which the limit of 0 refuses first.
    //   seed 6 -> sky roll 11: refused on the sky roll before the sample roll is drawn.
    //   seed 2 -> sky roll 26, sample 2: refused because the brightness is 4.
    //   seed 5 -> sky roll 20, sample 4: accepted when clear (4 <= 4) and refused in thunder
    //             (5 <= 4 is false).
    // A refused darkness check consumes one draw when the sky roll stops it and two when it
    // reaches the sample roll; an accepted step then draws the entity yaw.
    type LightCase<'a> = (&'a str, u64, bool, bool, bool, bool, u32);
    let cases: [LightCase<'_>; 7] = [
        ("clear midnight", NIGHTLY_CELL_SPAWN_SEED, false, false, false, true, 3),
        ("block light of one", NIGHTLY_CELL_SPAWN_SEED, false, true, false, false, 1),
        ("sky roll of 11", 6, false, false, false, false, 1),
        ("brightness roll of two", 2, false, false, false, false, 2),
        ("thunder with a roll of four", 5, true, false, false, false, 2),
        ("the same roll without thunder", 5, false, false, false, true, 3),
        ("noon", NIGHTLY_CELL_SPAWN_SEED, false, false, true, false, 2),
    ];
    let mut failures = Vec::new();
    let mut rng_failures = Vec::new();
    for (name, seed, thunder, glow, noon, expect_spawn, draws) in cases {
        set_block(x + 14, y, z, if glow { glowstone } else { 0 });
        assert_eq!(
            nibble_at(&block_light_sections(cx, cz, &GenSources::new()), x, y, z),
            if glow { 1 } else { 0 },
            "{name}: the platform's block light from a source fourteen blocks away",
        );
        RAINING.store(if thunder { 100 } else { 0 }, Ordering::Relaxed);
        THUNDERING.store(if thunder { 100 } else { 0 }, Ordering::Relaxed);
        WORLD_TIME.store(if noon { 6000 } else { 18000 }, Ordering::Relaxed);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let expected_rng = world_rng_state_after(seed, draws);
        world_rng::seed(seed);
        let outcome = nightly_attempt_name(&try_nightly_monster_at(
            DimId::Overworld,
            NaturalSpawnPos { x, y, z },
            OverworldSpawnMob::Creeper,
            creeper,
            usize::MAX,
            &light_sources,
            &rules,
        ));
        let expected_outcome = if expect_spawn { "Spawned" } else { "Rejected" };
        let living = mobs().lock().unwrap_or_else(|e| e.into_inner()).len();
        if outcome != expected_outcome || living != usize::from(expect_spawn) {
            failures.push(format!(
                "{name}: expected {expected_outcome}, got {outcome} with {living} mobs",
            ));
        }
        if world_rng::saved_state() != expected_rng {
            rng_failures.push(format!("{name}: expected {draws} world draws"));
        }
    }
    set_block(x + 14, y, z, 0);

    // The predicate itself, over samples a single chunk cannot build: raw sky light alone
    // decides the roll check, the block-light limit is separate from the brightness, and
    // thunder forces a sky subtraction of 10 whatever the level reports.
    let sample = |sky: u8, block: u8, thundering: bool, limit: u8| MonsterLightSample {
        sky_light: sky,
        block_light: block,
        sky_darken: 11,
        thundering,
        monster_spawn_block_light_limit: 0,
        sampled_spawn_light_limit: limit,
    };
    assert!(
        is_dark_enough_to_spawn(sample(0, 0, false, 0), 0),
        "an unlit cell passes on any roll"
    );
    assert!(
        !is_dark_enough_to_spawn(sample(15, 0, false, 7), 14),
        "a full sky needs a roll of at least 15"
    );
    assert!(is_dark_enough_to_spawn(sample(15, 0, false, 7), 15));
    assert!(
        !is_dark_enough_to_spawn(sample(15, 1, false, 7), 31),
        "the block-light limit refuses before the brightness is compared"
    );
    assert!(
        is_dark_enough_to_spawn(sample(15, 0, false, 4), 31),
        "clear midnight leaves a brightness of 4"
    );
    assert!(
        !is_dark_enough_to_spawn(sample(15, 0, true, 4), 31),
        "thunder leaves a brightness of 5"
    );
    assert!(is_dark_enough_to_spawn(sample(15, 0, true, 5), 31));

    assert!(
        failures.is_empty(),
        "{} of {} spawn-light cases passed: {failures:?}",
        cases.len() - failures.len(),
        cases.len(),
    );
    assert!(rng_failures.is_empty(), "{rng_failures:?}");
}

/// A deterministic yardstick for the chunk delivery path, with no socket in the loop.
///
/// The end-to-end numbers on this host swing by 2-3x between runs (other lanes), and the
/// load client's own pacing adds a second source of variance, so a wall-clock A/B there
/// cannot resolve a change. This drives the same sequence `stream_chunks` drives —
/// section terrain, band install, overlay, light arrays — over a fixed sweep of chunk
/// centres, and prints the same counters `MEGU_CHUNK_PROFILE` prints in production.
///
///   MEGU_CHUNK_BENCH=1 cargo test --release --nocapture chunk_delivery_path_bench
#[test]
fn chunk_delivery_path_bench() {
    let _guard = crate::world_guard();
    if std::env::var("MEGU_CHUNK_BENCH").is_err() {
        return;
    }
    // `MEGU_BENCH_WRITER=1` runs a thread that writes blocks the way the tick loop does
    // (~500 writes/s for 90 chunks x 111 writes/chunk in 20 s), so the bench can tell
    // whether the cost the production profile shows is computation or contention on the
    // store/band/world locks that every write takes.
    let writer_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = if std::env::var("MEGU_BENCH_WRITER").is_ok() {
        let stop = writer_stop.clone();
        Some(std::thread::spawn(move || {
            // `=inside` writes into the sweep's own chunks, so the encode loop sees a
            // non-empty overlay and takes its per-cell lookup path; the default writes far
            // away, so only the locks are shared.
            let inside = std::env::var("MEGU_BENCH_WRITER").as_deref() == Ok("inside");
            let (x, z) = if inside {
                (0, 0)
            } else {
                (50 * 16 + 3, 50 * 16 + 5)
            };
            let base = block_at(x, 64, z);
            let mut n = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let st = if n.is_multiple_of(2) { base } else { 0 };
                let _ = set_block_if(x, 64, z, st, None);
                n += 1;
                std::thread::sleep(std::time::Duration::from_micros(2000));
            }
        }))
    } else {
        None
    };
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "worldgen");
    let mut gen_sources: GenSources = HashMap::new();
    // a left-to-right sweep, the shape a moving viewer drives: each step moves one chunk
    let steps: Vec<(i32, i32)> = (0..12).map(|i| (i, 0)).collect();
    let mut outers_first = Vec::new();
    let mut inners_first = Vec::new();
    // Alternate the order between passes and re-init before each, so neither order gets a
    // warm cache the other did not: pass 2 is compared with pass 3, not with pass 1.
    for (run, central) in [
        (0usize, false),
        (1usize, true),
        (2usize, true),
        (3usize, false),
    ] {
        assert!(worldgen::init(0, crate::name_to_state), "worldgen re-init");
        let before = crate::chunkprof::counters();
        let mut per_chunk: Vec<f64> = Vec::new();
        for &(ox, oz) in &steps {
            let mut news: Vec<(i32, i32)> = Vec::new();
            for dx in -2..=2 {
                for dz in -2..=2 {
                    news.push((ox + dx, oz + dz));
                }
            }
            // outers-first (the order `stream_chunks` now uses) vs the natural order
            if central {
                news.sort_by_key(|&(cx, cz)| {
                    std::cmp::Reverse((cx - ox).abs().max((cz - oz).abs()))
                });
            }
            for (cx, cz) in news {
                let t = std::time::Instant::now();
                let _ = chunk_data(cx, cz, DimId::Overworld, &mut gen_sources);
                per_chunk.push(t.elapsed().as_secs_f64() * 1e3);
            }
        }
        let n = per_chunk.len() as f64;
        let total: f64 = per_chunk.iter().sum();
        let after = crate::chunkprof::counters();
        let deltas: Vec<u64> = after
            .iter()
            .zip(before.iter())
            .map(|(a, b)| a - b)
            .collect();
        // counters(): [0] chunks, [1] chunk_data ns, [2] section ns, [3] light ns,
        // [4] band builds, [5] band cells, [6] block_at calls, [7] of which missed the
        // overlay, [8] terrain sections. The ns ones and the counts are both load-free.
        eprintln!(
            "CHUNKBENCH   encode={:.1}ms/chunk hidden={} reads={} base_state={} terrain_passes={}",
            deltas[9] as f64 / 1e6 / n,
            deltas[10] / 300,
            deltas[11] / 300,
            deltas[12] / 300,
            deltas[13] / 300
        );
        eprintln!(
            "CHUNKBENCH   work/chunk: data={:.1}ms sections={} ({:.1}ms) light={:.1}ms band_new={} band_cells={} block_at={} miss={}",
            deltas[1] as f64 / 1e6 / n,
            deltas[8] / 300,
            deltas[2] as f64 / 1e6 / n,
            deltas[3] as f64 / 1e6 / n,
            deltas[4] / 300,
            deltas[5] / 300,
            deltas[6] / 300,
            deltas[7] / 300
        );
        let med = {
            let mut v = per_chunk.clone();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        eprintln!(
            "CHUNKBENCH pass={run} order={} chunks={n} total={total:.0}ms median={med:.1}ms mean={:.1}ms",
            if central { "outer-first" } else { "natural" },
            total / n
        );
        if central {
            inners_first = per_chunk;
        } else {
            outers_first = per_chunk;
        }
    }
    assert_eq!(outers_first.len(), inners_first.len());
    writer_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(w) = writer {
        let _ = w.join();
    }
}

/// The delivered bytes of a fixed sweep, one digest per chunk, for comparing two builds or
/// two flag settings **from outside the process** (the prefetch switch changes when a
/// neighbour is populated, and population order is an input to the feature layer, so the
/// question "does it change the world?" needs a byte comparison).
///
///   MEGU_CHUNK_DIGEST=1 cargo test --release --nocapture chunk_delivery_digest > a.txt
///   MEGU_PREFETCH_NEIGHBOUR=1 MEGU_CHUNK_DIGEST=1 ... > b.txt ; diff a.txt b.txt
///
/// The digest is over the `chunk_data` payload, which is what the client would receive for
/// that chunk (blocks, biomes, light arrays).
#[test]
fn chunk_delivery_digest() {
    let _guard = world_guard();
    if std::env::var("MEGU_CHUNK_DIGEST").is_err() {
        return;
    }
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "worldgen");
    let mut gen_sources: GenSources = HashMap::new();
    // A sweep that walks in +x, so the prefetch switch's +x neighbour is the one that will
    // be delivered next.
    // Hash the *terrain states*, not the encoded packet: the packet's bytes are not
    // reproducible across processes (two identical runs of this test differ), while the
    // question here is whether the world the worldgen layer produces is the same. Decoding
    // the packet would be equivalent and much longer.
    let sweep = |seed: u64,
                 dir: (i32, i32),
                 prefetch: bool,
                 gen_sources: &mut GenSources|
     -> Vec<((i32, i32), String)> {
        assert!(
            worldgen::init(seed, crate::name_to_state),
            "worldgen re-init"
        );
        let mut out = Vec::new();
        for step in 0..10 {
            for lane in -1..=1 {
                let (cx, cz) = (dir.0 * step, dir.1 * step);
                let (cx, cz) = if dir.0 != 0 {
                    (cx, cz + lane)
                } else {
                    (cx + lane, cz)
                };
                let _ = chunk_data_opt(cx, cz, DimId::Overworld, gen_sources, prefetch);
                let mut bytes: Vec<u8> = Vec::new();
                for sec in 0..24 {
                    let sy = sec * 16 + crate::worldgen::min_y();
                    if let Some(arr) =
                        worldgen::worldgen_test_support::terrain_section(cx, sy, cz, crate::feature::populate)
                    {
                        for st in arr.iter() {
                            bytes.extend_from_slice(&st.to_le_bytes());
                        }
                    }
                }
                out.push((
                    (cx, cz),
                    generation_math::md5(&bytes)
                        .iter()
                        .map(|v| format!("{v:02x}"))
                        .collect::<String>(),
                ));
            }
        }
        out
    };
    // Two seeds and three sweep directions. The switch prefetches the +x neighbour, so a
    // +z sweep exercises the case where the prefetched chunk is not the one delivered next.
    type ChangedChunk = (u64, (i32, i32), (i32, i32));
    let mut changed: Vec<ChangedChunk> = Vec::new();
    for seed in [0u64, 60007] {
        for dir in [(1, 0), (0, 1), (-1, 0)] {
            let plain = sweep(seed, dir, false, &mut gen_sources);
            // control: the same setting twice must reproduce, or the yardstick is not
            // measuring the world
            let again = sweep(seed, dir, false, &mut gen_sources);
            assert_eq!(plain, again, "the same sweep twice differs (seed {seed})");
            let prefetched = sweep(seed, dir, true, &mut gen_sources);
            for (((cx, cz), a), (_, b)) in plain.iter().zip(prefetched.iter()) {
                println!("DIGEST\t{seed}\t{dir:?}\t{cx}\t{cz}\t{a}");
                if a != b {
                    changed.push((seed, dir, (*cx, *cz)));
                }
            }
        }
    }
    // Pinned: the prefetch is world-neutral here — which is what makes it safe to consider
    // enabling. It populates the +x neighbour a step early, and population order is an input
    // to the feature layer, so this is a property to keep proving rather than assume: an
    // earlier version of this test reported one changed chunk, and that turned out to be a
    // stale band cache surviving `worldgen::init` (fixed in the same commit), not the
    // prefetch. A future change that makes the switch change the world has to fail here.
    assert!(
        changed.is_empty(),
        "the prefetch switch changed {} chunk(s): {changed:?}",
        changed.len()
    );
    println!("PREFETCH-DIFF\t{}", changed.len());
}

/// P2-3-S1: the per-dimension registry does not move a single Overworld state.
///
/// `9591b6dadd9bc27eb0e198f66f284615` is the Overworld's own answer from *before* the registry
/// existed: seed 0, chunk (0,0), 24 sections in the send layout, `chunk_data` first and then the
/// sections (the sequence `chunk_delivery_digest` prints for seed 0 / `(1, 0)` / `0 0`). It is
/// pinned as a literal because the question is cross-build, and a diff of two `chunk_data`
/// payloads cannot answer it: the palette encoding is not reproducible between processes
/// (measured: 18985 vs 18984 bytes for this chunk) while the states are.
///
/// It installs the world generator, so it runs in its own process: a generator left installed in
/// the suite's process makes every later tick test do worldgen work, and measured, that is enough
/// to push `wall_clock_boundaries_are_gated_on_elapsed_time_not_tick_count` over its one-second
/// budget (filtered `tick_tests::`: 5.5 s green without this test, 28 s and one failure with it).
#[test]
fn p2_3_s1_overworld_streaming_path_keeps_its_bytes() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    const PINNED: &str = "9591b6dadd9bc27eb0e198f66f284615";
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    // What a client would receive for the chunk's blocks: the 24 sections in the send layout,
    // asked for through the dimension seam (`Some`) or the dim-less active path (`None`).
    fn sections_digest(cx: i32, cz: i32, dim: Option<DimId>) -> String {
        let mut bytes: Vec<u8> = Vec::new();
        for sec in 0..24 {
            let sy = sec * 16 + crate::worldgen::min_y();
            let arr = match dim {
                Some(dimension) => {
                    worldgen::terrain_section_dim(dimension, cx, sy, cz, crate::feature::populate)
                }
                None => worldgen::worldgen_test_support::terrain_section(cx, sy, cz, crate::feature::populate),
            };
            let arr = arr.unwrap_or_else(|| panic!("no section {sy} at ({cx},{cz})"));
            for st in arr.iter() {
                bytes.extend_from_slice(&st.to_le_bytes());
            }
        }
        hex(&generation_math::md5(&bytes))
    }

    // Every dimension installed, in the order the server installs them at startup.
    assert!(worldgen::init(0, crate::name_to_state), "worldgen");
    assert!(
        worldgen::init_dim(DimId::Nether, 0, crate::name_to_state),
        "nether"
    );
    assert!(
        worldgen::init_dim(DimId::End, 0, crate::name_to_state),
        "end"
    );
    let mut gen_sources: GenSources = HashMap::new();
    let payload = chunk_data_opt(0, 0, DimId::Overworld, &mut gen_sources, false);
    assert!(!payload.is_empty(), "the Overworld payload is empty");
    assert_eq!(
        sections_digest(0, 0, Some(DimId::Overworld)),
        PINNED,
        "the dimension-explicit Overworld path moved the states"
    );
    // The dim-less (active) path is the same generator, and must answer the same states.
    assert_eq!(sections_digest(0, 0, None), PINNED);

    // The seam answers for the other two dimensions — each built by its own generator, whose
    // window is 0/256 rather than the Overworld's -64/384 — and neither disturbs the Overworld.
    for dimension in [DimId::Nether, DimId::End] {
        let section = worldgen::terrain_section_dim(dimension, 0, 0, 0, crate::feature::populate)
            .unwrap_or_else(|| panic!("{dimension:?}: no section at y=0"));
        assert_eq!(section.len(), 4096, "{dimension:?}: section length");
        assert_eq!(
            worldgen::with_gen_dim(dimension, |g| (g.world_min_y, g.world_height)),
            Some((0, 256)),
            "{dimension:?}: the registry answers with that dimension's window"
        );
    }
    assert_eq!(worldgen::active_dim(), DimId::Overworld);
    assert_eq!((worldgen::world_min_y(), worldgen::world_height()), (-64, 384));
    assert_eq!(sections_digest(0, 0, Some(DimId::Overworld)), PINNED);
}

/// Paired with the authenticated native 1.21.1 canSurvive matrix, not an
/// independently guessed all-block survival model. It is compiled only with
/// native-oracle enabled; CI must pass a real matrix, not a placeholder.
#[cfg(feature = "native-oracle")]
#[test]
fn native_survival_fragile_port_pair() {
    let _guard = crate::world_guard();
    const SCENES: [(&str, u8); 12] = [
        ("empty", 0),
        ("floor_stone", 1),
        ("ceiling_stone", 2),
        ("north_stone", 4),
        ("south_stone", 8),
        ("west_stone", 16),
        ("east_stone", 32),
        ("all_stone", 63),
        ("all_except_floor", 62),
        ("all_except_north", 59),
        ("floor_water", 0),
        ("floor_lava", 0),
    ];
    let path = std::env::var("MC_NATIVE_SURVIVAL_MATRIX")
        .expect("native fixture path required; not a synthetic fallback");
    let matrix = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("native matrix {path}: {e}"));
    let reg = crate::block_registry::breg().expect("load pinned block registry");
    assert_eq!(reg.state_count(), 26_684);

    let mut rows = 0_usize;
    let mut compared = 0_usize;
    let mut families = std::collections::HashSet::new();
    let mut disagreements = Vec::new();
    let air = reg.state_of("minecraft:air", None);
    for (index, line) in matrix.lines().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 5, "malformed native row {index}");
        let sid = (index / SCENES.len()) as u32;
        assert_eq!(fields[0], sid.to_string(), "native row state order {index}");
        assert_eq!(fields[1], SCENES[index % SCENES.len()].0,
                   "native scene order {index}");
        assert!(matches!(fields[2], "T" | "F"),
                "unavailable native truth in row {index}: {}", fields[2]);
        // Compare full property identity too: native state ids alone can
        // accidentally refer to different variants if property order changes.
        let mut properties = reg.properties_of(sid).expect("pinned state properties");
        properties.sort();
        let native_id = if properties.is_empty() {
            reg.name_of(sid).to_string()
        } else {
            format!("{}[{}]", reg.name_of(sid), properties.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>().join(","))
        };
        assert_eq!(fields[3], native_id, "native/Rust state identity for {sid}");
        rows += 1;

        let name = reg.name_of(sid);
        // Only these families have an implemented Rust negative-support rule.
        // Non-fragile families are intentionally not declared correct by default.
        let facing = match name {
            "minecraft:torch" | "minecraft:soul_torch"
            | "minecraft:redstone_torch" => Some(0_u8),
            "minecraft:lantern" | "minecraft:soul_lantern" =>
                Some(if reg.get_prop(sid, "hanging").as_deref() == Some("true")
                     { 1 } else { 0 }),
            "minecraft:wall_torch" | "minecraft:soul_wall_torch"
            | "minecraft:redstone_wall_torch" => {
                match reg.get_prop(sid, "facing").as_deref() {
                    Some("north") => Some(3),
                    Some("south") => Some(2),
                    Some("west") => Some(5),
                    Some("east") => Some(4),
                    other => panic!("invalid native-facing torch {sid}: {other:?}"),
                }
            }
            _ => None,
        };
        if let Some(toward) = facing {
            assert!(reg.fragile_loses_support(sid, toward, air),
                    "missing Rust support rule for {native_id}");
            let bit = 1_u8 << toward;
            let predicted = (SCENES[index % SCENES.len()].1 & bit) != 0;
            let observed = fields[2] == "T";
            if predicted != observed && disagreements.len() < 30 {
                disagreements.push(format!(
                    "{sid} {native_id} {}: native={} rust={}",
                    fields[1], observed, predicted));
            }
            families.insert(name.to_string());
            compared += 1;
        }
    }
    assert_eq!(rows, 26_684 * SCENES.len(), "not the full native matrix");
    assert_eq!(families.len(), 8, "fragile family coverage regressed");
    assert!(compared >= 150, "too few paired fragile-family observations: {compared}");
    assert!(disagreements.is_empty(),
            "native/Rust fragile support divergences: {}", disagreements.join("; "));
    println!("PAIRED_NATIVE_FRAGILE_SUPPORT states={rows} compared={compared} family_count={}",
             families.len());
}


/// Native BlockState.updateShape, one callback per scene, versus the Rust port.
/// Requires an actual JAR-produced 25-case TSV with the original/neighbor/result
/// states and the direction; normal tests never synthesize a passing baseline.
#[cfg(feature = "native-oracle")]
#[test]
fn native_neighbor_shape_port_pair() {
    let _guard = crate::world_guard();
    fn parse(reg: &crate::block_registry::BReg, text: &str) -> u32 {
        let (name, properties) = match text.split_once('[') {
            Some((n, ps)) => (n, Some(ps.strip_suffix(']').expect("closing state ]"))),
            None => (text, None),
        };
        let pairs: Vec<(String, String)> = properties
            .map(|ps| {
                ps.split(',').map(|pair| {
                    let (key, value) = pair.split_once('=').expect("name=value");
                    (key.to_string(), value.to_string())
                }).collect()
            }).unwrap_or_default();
        let id = reg.checked_state(name, &pairs)
            .unwrap_or_else(|| panic!("Rust registry lacks native state {text}"));
        let mut rust_props = reg.properties_of(id).expect("valid native state");
        rust_props.sort();
        let canonical = if rust_props.is_empty() {
            reg.name_of(id).to_string()
        } else {
            format!("{}[{}]", reg.name_of(id), rust_props.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>().join(","))
        };
        assert_eq!(canonical, text, "native state is not the mapped Rust state");
        id
    }

    const CASES: [&str; 25] = [
        "oak_north_bone", "oak_south_bone", "oak_west_bone",
        "oak_east_bone", "nether_west_bone", "pane_west_bone",
        "bars_east_bone", "wall_west_bone", "stairs_outer_left",
        "stairs_inner_left", "torch_down_air", "wall_torch_south_air",
        "lantern_up_air", "wall_post_to_straight", "wall_straight_to_tee",
        "wall_straight_disconnect", "wall_tee_disconnect",
        "pane_east_disconnect", "fence_east_disconnect",
        "pane_bars_join", "wood_fence_join", "nether_no_wood_join",
        "oak_west_air", "pane_west_air", "bone_west_bone",
    ];
    let path = std::env::var("MC_NATIVE_NEIGHBOR_SHAPES")
        .expect("native updateShape TSV required");
    let input = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("native neighbor shapes {path}: {e}"));
    let reg = crate::block_registry::breg().expect("pinned block registry");
    let air = reg.state_of("minecraft:air", None);
    let mut checked = 0;
    let mut mismatches = Vec::new();
    for (i, line) in input.lines().enumerate() {
        let cols: Vec<_> = line.split('\t').collect();
        assert_eq!(cols.len(), 5, "incomplete native shape row {i}");
        assert!(i < CASES.len(), "unrecognized native shape row {i}");
        assert_eq!(cols[0], CASES[i], "reordered native shape at {i}");
        let original = parse(reg, cols[1]);
        let expected = parse(reg, cols[2]);
        let neighbor = parse(reg, cols[3]);
        let (dir, delta) = match cols[4] {
            "DOWN" => (0, (0, -1, 0)),
            "UP" => (1, (0, 1, 0)),
            "NORTH" => (2, (0, 0, -1)),
            "SOUTH" => (3, (0, 0, 1)),
            "WEST" => (4, (-1, 0, 0)),
            "EAST" => (5, (1, 0, 0)),
            other => panic!("unknown native direction {other}"),
        };
        let result = if reg.fragile_loses_support(original, dir, neighbor) {
            air
        } else if reg.name_of(original).ends_with("_stairs") {
            let target = (delta.0, 64 + delta.1, delta.2);
            reg.stair_after_neighbors(original, (0, 64, 0),
                |p| if p == target { neighbor } else { air })
                .unwrap_or(original)
        } else {
            reg.connection_after_neighbor(original, neighbor, air, dir)
                .unwrap_or(original)
        };
        if result != expected {
            mismatches.push(format!(
                "{} native={} rust={} (id {result})",
                cols[0], cols[2], reg.name_of(result)));
        }
        checked += 1;
    }
    assert_eq!(checked, CASES.len(), "native shape cases missing");
    assert!(mismatches.is_empty(),
            "native/Rust updateShape mismatches:\n{}", mismatches.join("\n"));
    println!("PAIRED_NATIVE_NEIGHBOR_SHAPES cases={checked} mismatches=0");
}


/// Replays native-created tick appointments through the Rust per-chunk scheduler,
/// compares every callback in source order, and never merges block/fluid queues.
/// Requires outputs of native_neighbor_trace.py from the same pinned Java run.
#[cfg(feature = "native-oracle")]
#[test]
fn native_level_ticks_port_delivery_pair() {
    let _guard = crate::world_guard();
    #[derive(Clone)]
    struct Request {
        phase: String,
        identity: String,
        pos: (i32, i32, i32),
        due: i64,
        suborder: i64,
    }
    let requests_path = std::env::var("MC_NATIVE_TICK_REQUESTS")
        .expect("real native request TSV required");
    let delivery_path = std::env::var("MC_NATIVE_TICK_DELIVERIES")
        .expect("real native delivery TSV required");
    let requests = std::fs::read_to_string(&requests_path)
        .unwrap_or_else(|e| panic!("native requests {requests_path}: {e}"));
    let native_delivery = std::fs::read_to_string(&delivery_path)
        .unwrap_or_else(|e| panic!("native deliveries {delivery_path}: {e}"));
    let mut cases: Vec<(String, Vec<Request>)> = Vec::new();
    for (index, line) in requests.lines().enumerate() {
        let columns: Vec<_> = line.splitn(3, '\t').collect();
        assert_eq!(columns.len(), 3, "malformed native request line {index}");
        // The source index includes shape and set events; the native Python
        // validator checks complete per-scene event ordering before this runs.
        columns[1].parse::<usize>().expect("native event index");
        if !columns[2].starts_with("tick ") {
            // Preserve first-occurrence scene order, including scenes with no ticks.
            if !cases.iter().any(|(name, _)| name == columns[0]) {
                cases.push((columns[0].to_string(), Vec::new()));
            }
            continue;
        }
        let fields: Vec<_> = columns[2].split_ascii_whitespace().collect();
        assert_eq!(fields.len(), 7, "malformed scheduled tick at row {index}");
        assert_eq!(fields[0], "tick");
        assert!(matches!(fields[1], "block" | "fluid"), "unknown phase");
        assert_eq!(fields[5], "NORMAL",
                   "unmodelled priority must fail closed, never silently coerce");
        let coords: Vec<_> = fields[3].split(',').collect();
        assert_eq!(coords.len(), 3, "native tick position missing coordinate");
        let pos = (coords[0].parse::<i32>().unwrap(),
                   coords[1].parse::<i32>().unwrap(),
                   coords[2].parse::<i32>().unwrap());
        let request = Request {
            phase: fields[1].to_string(),
            identity: fields[2].to_string(),
            pos,
            due: fields[4].parse().expect("native due time"),
            suborder: fields[6].parse().expect("native suborder"),
        };
        if let Some((_, saved)) = cases.iter_mut().find(|(name, _)| name == columns[0]) {
            saved.push(request);
        } else {
            cases.push((columns[0].to_string(), vec![request]));
        }
    }
    let mut replay = Vec::new();
    let mut scheduled = 0;
    for (case, requests) in cases {
        for phase in ["block", "fluid"] {
            let entries: Vec<_> = requests.iter().filter(|r| r.phase == phase).collect();
            if entries.is_empty() {
                continue;
            }
            let mut queue = scheduled_ticks::ScheduledTicks::new();
            let mut names = std::collections::HashMap::<String, u32>::new();
            let mut reverse = Vec::<String>::new();
            for r in entries {
                let id = match names.get(&r.identity) {
                    Some(&id) => id,
                    None => {
                        let id = reverse.len() as u32;
                        names.insert(r.identity.clone(), id);
                        reverse.push(r.identity.clone());
                        id
                    }
                };
                assert!((100..=140).contains(&r.due), "native due outside capture horizon");
                let _inserted = queue.schedule(scheduled_ticks::ScheduledTick {
                    pos: r.pos,
                    block: id,
                    due: r.due,
                    priority: 0,
                    sub_order: r.suborder,
                });
                scheduled += 1;
            }
            // Java LevelTicks.collect runs once per game tick, not a single
            // batch at max time: preserve the callback's actual delivery time.
            for at in 100..=140 {
                for t in queue.collect(at, 65_536, |_| true) {
                    replay.push(format!(
                        "{case}\t{phase}\t{at}\t{}\t{},{},{}",
                        reverse[t.block as usize], t.pos.0, t.pos.1, t.pos.2,
                    ));
                }
            }
        }
    }
    let native: Vec<String> = native_delivery.lines().map(str::to_owned).collect();
    assert!(!native.is_empty(), "native delivery output cannot be empty");
    assert_eq!(replay.len(), native.len(),
               "native/Rust callback count diverged, scheduled {scheduled}");
    for (index, (port, reference)) in replay.iter().zip(native.iter()).enumerate() {
        assert_eq!(port, reference, "native/Rust LevelTicks diverged at callback #{index}");
    }
    println!("PAIRED_NATIVE_LEVEL_TICKS requests={scheduled} deliveries={}",
             native.len());
}

/// A save must not be able to observe the block write without the tick booking
/// that belongs to it. The save path holds `SAVE_LOCK` while it serialises the
/// world and the queue, so holding it here makes a write where a concurrent save
/// would be: the write must not complete until the snapshot is done.
#[test]
fn a_block_write_waits_for_an_in_progress_save_before_booking() {
    let _world_guard = world_guard();
    let _snap = WorldSnapshot::take();
    let (tag, _) = client_pair();
    drop(tag);
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").expect("sand");
    set_block(1, 200, 1, 0);
    *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = scheduled_ticks::ScheduledTicks::new();

    let save = crate::SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        set_block(1, 200, 1, sand);
        tx.send(()).unwrap();
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "the write completed while a save held the lock, so a snapshot can persist \
         the block without its callback and leave it hanging after a reload"
    );
    drop(save);
    assert!(
        rx.recv_timeout(Duration::from_secs(10)).is_ok(),
        "the write must finish once the save releases the lock"
    );
    writer.join().unwrap();

    let due = TICK_IDX.load(Ordering::Relaxed) as i64 + 2;
    let booked: Vec<_> = block_ticks()
        .lock()
        .unwrap()
        .collect(due, 64, |_| true)
        .into_iter()
        .map(|t| (t.pos, t.block))
        .collect();
    assert_eq!(
        booked,
        vec![((1, 200, 1), sand)],
        "the write must leave exactly one callback for the block it placed"
    );
    let _ = oh;
}

/// The invariant the lock protects, checked on the persisted form: a snapshot may
/// not hold a gravity block standing over a fallable cell without the callback
/// that will move it.
#[cfg(megu_vanilla_data)]
#[test]
fn a_saved_snapshot_never_holds_an_unbooked_gravity_block() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0), (1, 0)]);
    set_test_region(warm.clone(), warm);
    let sand = name_to_state("sand").unwrap();
    let stone = name_to_state("stone").unwrap();
    for y in 190..=196 {
        set_block(1, y, 1, 0);
    }
    set_block(1, 190, 1, stone);
    set_block(1, 191, 1, sand);

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _stop_guard = StopOnDrop(stop.clone());
    let snaps = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let saver = {
        let stop = stop.clone();
        let snaps = snaps.clone();
        std::thread::spawn(move || {
            let mut n = 0u32;
            while !stop.load(Ordering::Relaxed) && n < 12 {
                let mut buf = Vec::new();
                with_save_guard(|| save_world_into(&mut buf));
                snaps.lock().unwrap_or_else(|e| e.into_inner()).push(buf);
                n += 1;
                // See the matching saver above: yield so queued writers are not starved.
                std::thread::yield_now();
            }
            n
        })
    };
    // Under parallel load the saver can be scheduled late enough that the whole scenario
    // would already be over before its first snapshot: wait until it has proved itself,
    // like `a_saved_below_world_drop_is_not_duplicated` does, before exercising the writes.
    let wait = std::time::Instant::now();
    while snaps.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        assert!(
            wait.elapsed().as_secs() < 10,
            "the saver never captured a snapshot"
        );
        std::thread::yield_now();
    }
    // A falling column exercises the write and the booking from several paths.
    for y in 191..=193 {
        set_block(1, y, 1, sand);
        TICK_IDX.fetch_add(1, Ordering::Relaxed);
    }
    set_block(1, 190, 1, 0);
    drain_falling_bookings(16);
    stop.store(true, Ordering::Relaxed);
    let n = saver.join().expect("saver");
    assert!(n > 0, "the saver must capture at least one snapshot");

    let reg = crate::block_registry::breg().unwrap();
    let snapshots = snaps.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (i, snap) in snapshots.iter().enumerate() {
        world().clear();
        falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = scheduled_ticks::ScheduledTicks::new();
        load_world_from(snap).unwrap();
        let pending: std::collections::HashSet<_> = block_ticks()
            .lock()
            .unwrap()
            .collect(i64::MAX / 4, 4096, |_| true)
            .into_iter()
            .map(|t| t.pos)
            .collect();
        let cells: Vec<_> = world()
            .read_all()
            .iter()
            .flat_map(|(&(_dim, cx, cz), cells)| {
                cells.iter().map(move |(&idx, &st)| {
                    // local_idx: (y - MIN_Y) << 8 | (z & 15) << 4 | (x & 15)
                    let lx = (idx & 15) as i32;
                    let ly = (idx >> 8) as i32 + MIN_Y;
                    let lz = ((idx >> 4) & 15) as i32;
                    ((cx << 4) + lx, ly, (cz << 4) + lz, st)
                })
            })
            .collect();
        for (x, y, z, st) in cells {
            if reg.behaviour_of(st) != crate::block_registry::B_FALLING {
                continue;
            }
            let below = crate::fallable_state(block_at(x, y - 1, z));
            assert!(
                !below || pending.contains(&(x, y, z)),
                "snapshot {i} holds {:?} at {x},{y},{z} with a fallable cell below and no callback: \
                 it would hang after a reload",
                reg.name_of(st)
            );
        }
    }
    let _ = oh;
}

/// The "book the cell above" branch is the only scheduler when the support under
/// a gravity block is removed: that write never touches the gravity cell itself.
/// The placement booking has already fired by then, so it cannot stand in for it.
#[cfg(megu_vanilla_data)]
#[test]
fn removing_a_support_schedules_the_block_above_after_its_own_booking_fired() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0)]);
    set_test_region(warm.clone(), warm.clone());
    let stone = name_to_state("stone").unwrap();
    let sand = name_to_state("sand").unwrap();
    // Chunk (0,0) so the eligibility predicate below is not what decides the result.
    let (x, z, base) = (11, 11, 150);
    for y in base..=base + 3 {
        set_block(x, y, z, 0);
    }
    // A pending callback for this cell, read from the queue itself rather than
    // through chunk eligibility: a cold chunk would make the weaker check vacuous.
    let pending = |pos: (i32, i32, i32)| {
        block_ticks()
            .lock()
            .unwrap()
            .collect(i64::MAX / 4, 4096, |_| true)
            .into_iter()
            .any(|t| t.pos == pos)
    };
    set_block(x, base, z, stone);
    set_block(x, base + 1, z, sand);
    assert!(pending((x, base + 1, z)), "the placement books the sand itself");
    // Let that booking fire while the sand is still supported: the callback
    // re-checks support and consumes itself.
    for _ in 0..4 {
        advance_falling_scheduled_tick();
    }
    assert_eq!(block_at(x, base + 1, z), sand, "the supported sand stays");
    assert!(falling().lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "no entity while supported");
    assert!(
        !pending((x, base + 1, z)),
        "the placement booking must be consumed before this test means anything"
    );

    // Removing the support writes only the support cell; the sand above must be
    // scheduled from the "cell above" branch.
    set_block(x, base, z, 0);
    assert!(
        pending((x, base + 1, z)),
        "removing a support must schedule the gravity block above it"
    );
    // The conversion itself is covered by the knocked-out-block and column
    // tests; this one pins the branch that schedules it.
    let _ = (oh, stone);
}

/// An entity that is already in flight when its chunk goes cold has to stay put;
/// the block callback gate alone cannot cover this, because the entity exists.
#[cfg(megu_vanilla_data)]
#[test]
fn a_falling_entity_stops_moving_when_its_chunk_goes_cold() {
    let _g = world_guard();
    crate::test_support::require_vanilla_data();
    let _snap = WorldSnapshot::take();
    let (oh, ow) = test_region();
    let mut warm = ow.clone();
    warm.extend([(0, 0)]);
    set_test_region(warm.clone(), warm.clone());
    let stone = name_to_state("stone").unwrap();
    let sand = name_to_state("sand").unwrap();
    let (x, z, base) = (11, 11, 150);
    for y in base..=base + 6 {
        set_block(x, y, z, 0);
    }
    set_block(x, base, z, stone);
    set_block(x, base + 5, z, sand);
    drain_falling_bookings(8);
    let y0 = {
        let q = falling().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(q.len(), 1, "the callback converted the block into one entity");
        q[0].y
    };

    set_test_region(HashSet::new(), HashSet::new());
    for _ in 0..3 {
        falling_tick();
    }
    let cold = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(cold.len(), 1, "the entity stays in flight");
    assert_eq!(cold[0].y, y0, "a cold chunk must not integrate gravity: {cold:?}");

    set_test_region(warm.clone(), warm.clone());
    falling_tick();
    let q = falling().lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(q.len() == 1 && q[0].y < y0, "warming resumes the physics: {q:?}");
    let _ = oh;
}

// ---------- chest world-side contract (M2 slice 3) ----------
//
// Every expectation below is the 1.21.1 mechanism itself, named where it is used:
// `ChestBlock.getStateForPlacement` / `candidatePartnerFacing` / `updateShape`,
// `DoubleBlockCombiner`'s slot order, `Containers.dropContentsOnDestroy` (guarded by the
// *block* changing), and `ContainerOpenersCounter` -> `level.blockEvent(1, count)`.

/// Read one varint straight off a socket; `None` on a close or a read timeout.
fn read_frame_varint(stream: &mut TcpStream) -> Option<i64> {
    let mut value = 0i64;
    for shift in 0..5 {
        let mut byte = [0u8; 1];
        std::io::Read::read_exact(stream, &mut byte).ok()?;
        value |= i64::from(byte[0] & 0x7f) << (7 * shift);
        if byte[0] & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Every frame that arrived on this socket, as `(packet id, payload)`.
fn frames_on(stream: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
    let mut out = Vec::new();
    while let Some(len) = read_frame_varint(stream) {
        let mut body = vec![0u8; usize::try_from(len).ok().unwrap_or(0)];
        if std::io::Read::read_exact(stream, &mut body).is_err() {
            break;
        }
        let mut sl = &body[..];
        let Some(pid) = read_varint(&mut sl) else {
            break;
        };
        out.push((pid, sl.to_vec()));
    }
    out
}

/// `ClientboundBlockEventPacket` (0x08) bodies: pos, action id, action param, block id.
fn block_events(frames: Vec<(i64, Vec<u8>)>) -> Vec<(BlockPos, u8, u8, i64)> {
    frames
        .into_iter()
        .filter(|(pid, _)| *pid == 0x08)
        .map(|(_, body)| {
            let at = play_wire_test_support::read_pos(&body[..8]);
            let mut rest = &body[10..];
            (
                at,
                body[8],
                body[9],
                read_varint(&mut rest).expect("block id varint"),
            )
        })
        .collect()
}

/// A client whose socket the server writes into, standing at `at` so the gated lid
/// broadcast reaches it. The audience is passed explicitly, so no other test's
/// broadcast can land on these sockets.
fn chest_viewer(eid: i32, at: BlockPos) -> (Arc<Client>, TcpStream) {
    let (mut client, receiver) = client_pair();
    client.eid = eid;
    *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
        f64::from(at.0) + 0.5,
        f64::from(at.1),
        f64::from(at.2) + 0.5,
        0.0,
        0.0,
        true,
    );
    receiver
        .set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    (Arc::new(client), receiver)
}

fn chest_state(name: &str) -> u32 {
    name_to_state(name).expect("chest block state")
}

/// A chest placed by a player looking at yaw 0 (south), so `facing` is north.
fn placed_chest(name: &str, pos: BlockPos) -> u32 {
    chest_placement_state(name, pos, 0.0, false, 1)
}

/// `Containers.dropContentsOnDestroy` is guarded by `!state.is(newState.getBlock())`:
/// only the block changing may drop a container. Guarding on `st != old` threw the
/// contents away on every state write on the same chest.
#[test]
fn a_chest_state_change_keeps_its_contents() {
    let _world_guard = world_guard();
    let reg = breg().expect("block registry");
    let pos: BlockPos = (40, 160, 40);
    set_block(pos.0, pos.1, pos.2, chest_state("chest"));
    let stack: Stack = (name_to_item("iron_ingot").expect("iron"), 7, Vec::new());
    chests()
        .lock()
        .unwrap()
        .entry(ContainerKey::ow(pos))
        .or_default()
        .insert(0, stack.clone());
    let dropped = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
    for (prop, value) in [("waterlogged", "true"), ("facing", "east"), ("type", "left")] {
        let current = block_at(pos.0, pos.1, pos.2);
        let next = reg.with_prop(current, prop, value);
        assert_ne!(next, current, "{prop} must move the chest's state");
        set_block(pos.0, pos.1, pos.2, next);
        assert_eq!(
            chests()
                .lock()
                .unwrap()
                .get(&ContainerKey::ow(pos))
                .and_then(|slots| slots.get(&0)),
            Some(&stack),
            "{prop} changed the state, not the block, so the contents must stay"
        );
    }
    assert_eq!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
        dropped,
        "no state change may drop the contents"
    );
    // The break itself does drop, so take the map entry out before clearing the block.
    chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ContainerKey::ow(pos));
    set_block(pos.0, pos.1, pos.2, 0);
}

/// `ChestBlock.getStateForPlacement`: the placed half takes `left`/`right` from the
/// neighbour it pairs with, and the neighbour is repaired to the opposite half.
#[test]
fn chest_placement_pairs_only_with_a_matching_single_chest() {
    let _world_guard = world_guard();
    let y = 162;
    // Two chests side by side, same facing: the pair axis is perpendicular to facing.
    let left = (41, y, 60);
    let right = (42, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    assert_eq!(chest_type(block_at(left.0, left.1, left.2)), Some("left"));
    assert_eq!(chest_type(block_at(right.0, right.1, right.2)), Some("right"));
    assert_eq!(
        chest_facing(block_at(left.0, left.1, left.2)),
        chest_facing(block_at(right.0, right.1, right.2)),
        "both halves carry the placed facing"
    );
    assert_eq!(
        chest_pair(left.0, left.1, left.2),
        Some((right, left)),
        "the pair is ordered right-then-left, as DoubleBlockCombiner orders it"
    );

    // A trap chest beside a chest is a different Block, so `candidatePartnerFacing`
    // rejects it: both stay single.
    let plain = (44, y, 60);
    let trapped = (45, y, 60);
    set_block(plain.0, plain.1, plain.2, chest_state("chest"));
    set_block(
        trapped.0,
        trapped.1,
        trapped.2,
        placed_chest("minecraft:trapped_chest", trapped),
    );
    assert_eq!(chest_type(block_at(plain.0, plain.1, plain.2)), Some("single"));
    assert_eq!(
        chest_type(block_at(trapped.0, trapped.1, trapped.2)),
        Some("single"),
        "a chest and a trapped chest never pair"
    );

    // Three in a row: the middle half is already paired, so it is not a candidate and
    // the third chest stays single (a half cannot belong to two pairs).
    let row = [(47, y, 60), (48, y, 60), (49, y, 60)];
    set_block(row[0].0, row[0].1, row[0].2, chest_state("chest"));
    for cell in &row[1..] {
        set_block(
            cell.0,
            cell.1,
            cell.2,
            placed_chest("minecraft:chest", *cell),
        );
    }
    assert_eq!(chest_type(block_at(row[0].0, row[0].1, row[0].2)), Some("left"));
    assert_eq!(chest_type(block_at(row[1].0, row[1].1, row[1].2)), Some("right"));
    assert_eq!(
        chest_type(block_at(row[2].0, row[2].1, row[2].2)),
        Some("single"),
        "a third chest beside a paired half stays single"
    );
    assert_eq!(
        chest_partner_dim(DimId::Overworld, row[2].0, row[2].1, row[2].2),
        None
    );
    for cell in row.iter().chain([left, right, plain, trapped].iter()) {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

/// The sneaking branch of `getStateForPlacement`: only the clicked block may become the
/// partner, and only when its facing is on the other axis.
#[test]
fn sneak_placement_claims_the_clicked_face_only_across_the_facing_axis() {
    let _world_guard = world_guard();
    let y = 163;
    // Facing north (yaw 0 flip), so its pair axis is x. Sneak-clicking its NORTH face
    // would connect along z, which the axis test rejects.
    let host = (52, y, 60);
    set_block(host.0, host.1, host.2, chest_state("chest"));
    let along = (52, y, 59);
    set_block(
        along.0,
        along.1,
        along.2,
        chest_placement_state("minecraft:chest", along, 0.0, true, 2),
    );
    assert_eq!(
        chest_type(block_at(along.0, along.1, along.2)),
        Some("single"),
        "a click along the partner's facing axis cannot pair"
    );
    assert_eq!(chest_type(block_at(host.0, host.1, host.2)), Some("single"));
    // Sneak-clicking its EAST face connects across the facing axis.
    let across = (53, y, 60);
    set_block(
        across.0,
        across.1,
        across.2,
        chest_placement_state("minecraft:chest", across, 0.0, true, 5),
    );
    assert_eq!(chest_type(block_at(across.0, across.1, across.2)), Some("right"));
    assert_eq!(
        chest_type(block_at(host.0, host.1, host.2)),
        Some("left"),
        "the clicked chest is repaired to the opposite half"
    );
    for cell in [host, along, across] {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

/// `ChestBlock.updateShape`: breaking one half reverts the survivor to `single`.
#[test]
fn breaking_a_half_reverts_the_survivor_to_single() {
    let _world_guard = world_guard();
    let y = 164;
    let left = (55, y, 60);
    let right = (56, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    assert_eq!(chest_type(block_at(right.0, right.1, right.2)), Some("right"));
    set_block(right.0, right.1, right.2, 0);
    assert_eq!(
        chest_type(block_at(left.0, left.1, left.2)),
        Some("single"),
        "the survivor must not stay a half with no partner"
    );
    assert_eq!(
        chest_partner_dim(DimId::Overworld, left.0, left.1, left.2),
        None
    );
    set_block(left.0, left.1, left.2, 0);
}

/// `DoubleBlockCombiner` order: the combined container is `(right, left)`, so window
/// slots 0..=26 are the right half whichever half was clicked.
#[test]
fn a_double_chest_window_opens_right_half_first() {
    let _world_guard = world_guard();
    let y = 165;
    let left = (58, y, 60);
    let right = (59, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    let expected = (
        ContainerKey::ow(right),
        Some(ContainerKey::ow(left)),
    );
    assert_eq!(chest_window(left.0, left.1, left.2), expected, "left half");
    assert_eq!(chest_window(right.0, right.1, right.2), expected, "right half");
    // A single chest is its own window.
    let lone = (61, y, 60);
    set_block(lone.0, lone.1, lone.2, chest_state("chest"));
    assert_eq!(
        chest_window(lone.0, lone.1, lone.2),
        (ContainerKey::ow(lone), None)
    );
    for cell in [left, right, lone] {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

/// `ContainerOpenersCounter`: one counter per half, and `openerCountChanged` is what
/// carries the new count to every viewer.
#[test]
fn two_viewers_move_the_opener_count_and_broadcast_it() {
    let _world_guard = world_guard();
    let y = 166;
    let right = (63, y, 60);
    let left = (64, y, 60);
    for cell in [right, left] {
        set_block(cell.0, cell.1, cell.2, chest_state("chest"));
    }
    let (first, mut r_first) = chest_viewer(1, left);
    let (second, mut r_second) = chest_viewer(2, right);
    let audience = [first.clone(), second.clone()];
    let halves = [right, left];
    let window = (
        ContainerKey::ow(right),
        Some(ContainerKey::ow(left)),
    );
    let chest_id = i64::from(breg().unwrap().block_id_of(block_at(right.0, right.1, right.2)).unwrap());
    assert_eq!(chest_id, 177, "1.21.1's block id for minecraft:chest");

    let before = chest_opener_snapshot(&audience, &halves);
    assert_eq!(before, vec![(right, 0), (left, 0)]);
    *first.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = Some(window);
    sync_chest_openers(&audience, &before);
    let expected = vec![
        (right, 1u8, 1u8, chest_id),
        (left, 1u8, 1u8, chest_id),
    ];
    assert_eq!(block_events(frames_on(&mut r_first)), expected);
    assert_eq!(
        block_events(frames_on(&mut r_second)),
        expected,
        "a viewer that did not open it still learns the lid moved"
    );

    let before = chest_opener_snapshot(&audience, &halves);
    assert_eq!(before, vec![(right, 1), (left, 1)]);
    *second.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = Some(window);
    sync_chest_openers(&audience, &before);
    let expected = vec![
        (right, 1u8, 2u8, chest_id),
        (left, 1u8, 2u8, chest_id),
    ];
    assert_eq!(block_events(frames_on(&mut r_first)), expected);
    assert_eq!(block_events(frames_on(&mut r_second)), expected);

    let before = chest_opener_snapshot(&audience, &halves);
    assert_eq!(before, vec![(right, 2), (left, 2)]);
    *second.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    sync_chest_openers(&audience, &before);
    let expected = vec![
        (right, 1u8, 1u8, chest_id),
        (left, 1u8, 1u8, chest_id),
    ];
    assert_eq!(block_events(frames_on(&mut r_first)), expected);

    let before = chest_opener_snapshot(&audience, &halves);
    *first.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    sync_chest_openers(&audience, &before);
    let expected = vec![
        (right, 1u8, 0u8, chest_id),
        (left, 1u8, 0u8, chest_id),
    ];
    assert_eq!(block_events(frames_on(&mut r_first)), expected);

    // Nothing changed, so nothing is sent: `openerCountChanged` fires on a change.
    let before = chest_opener_snapshot(&audience, &halves);
    sync_chest_openers(&audience, &before);
    assert!(frames_on(&mut r_first).is_empty());
    for cell in [right, left] {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

/// A container the world no longer has closes the menu built on it, and its opener
/// count drops in the same breath (`ChestBlockEntity.setRemoved` -> recheckOpeners).
#[test]
fn a_removed_container_closes_the_window_built_on_it() {
    let _world_guard = world_guard();
    let y = 167;
    let pos: BlockPos = (66, y, 60);
    set_block(pos.0, pos.1, pos.2, chest_state("chest"));
    let (viewer, mut receiver) = chest_viewer(1, pos);
    *viewer.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = Some((ContainerKey::ow(pos), None));
    let closed = invalidate_container_windows(
        std::slice::from_ref(&viewer),
        ContainerKey::ow(pos),
        &[pos],
    );
    assert_eq!(closed, 1, "one window was closed");
    assert!(
        viewer.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none(),
        "a stale window must not survive the block"
    );
    let frames = frames_on(&mut receiver);
    assert_eq!(frames[0].0, 0x12, "ClientboundContainerClosePacket");
    assert_eq!(frames[0].1, vec![1u8], "windowId 1");
    assert_eq!(
        block_events(frames),
        vec![(pos, 1, 0, 177)],
        "the last viewer left, so the count is 0"
    );
    // Second time round there is nothing to close and the count does not move.
    let again =
        invalidate_container_windows(std::slice::from_ref(&viewer), ContainerKey::ow(pos), &[pos]);
    assert_eq!(again, 0);
    assert!(frames_on(&mut receiver).is_empty());
    set_block(pos.0, pos.1, pos.2, 0);
}

/// Breaking a chest spills one entity per non-empty stack and leaves no container
/// behind - the guard that makes a later click into the stale window refuse it.
#[test]
fn breaking_a_chest_drops_each_stack_once_and_leaves_no_entry() {
    let _world_guard = world_guard();
    let pos: BlockPos = (68, 168, 60);
    let iron = name_to_item("iron_ingot").unwrap();
    let gold = name_to_item("gold_ingot").unwrap();
    set_block(pos.0, pos.1, pos.2, chest_state("chest"));
    let mut slots: HashMap<i16, Stack> = HashMap::new();
    slots.insert(0, (iron, 5, Vec::new()));
    slots.insert(7, (gold, 2, Vec::new()));
    slots.insert(9, (0, 0, Vec::new()));
    chests()
        .lock()
        .unwrap()
        .insert(ContainerKey::ow(pos), slots);
    let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
    set_block(pos.0, pos.1, pos.2, 0);
    assert!(
        !chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&ContainerKey::ow(pos)),
        "no container entry may outlive the block"
    );
    assert!(
        !window_live((ContainerKey::ow(pos), None)),
        "the click guard must refuse a window whose block is gone"
    );
    assert!(!container_exists(ContainerKey::ow(pos)));
    let ds = drops().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        ds.len(),
        before + 2,
        "one drop per non-empty stack, not one per item"
    );
    // The container is a `HashMap`, so the spill order is not a property of the contract.
    let mut spilled: Vec<_> = ds[before..].iter().map(|d| (d.item, d.cnt)).collect();
    spilled.sort_unstable();
    let mut expected = vec![(iron, 5), (gold, 2)];
    expected.sort_unstable();
    assert_eq!(spilled, expected);
    drop(ds);
    drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
}

/// The pair relationship is block state and the viewer count is not persisted (`the
/// openCount is deliberately not saved`), so a save/reload keeps exactly the chests
/// that exist and their halves, and invents no container.
#[test]
fn chest_pairing_states_and_contents_survive_a_save_and_load() {
    let _guard = crate::world_guard();
    if test_support::isolated_world_test() {
        return;
    }
    let y = 169;
    let left = (70, y, 60);
    let right = (71, y, 60);
    let lone = (73, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    set_block(lone.0, lone.1, lone.2, chest_state("chest"));
    assert_eq!(chest_type(block_at(left.0, left.1, left.2)), Some("left"));
    assert_eq!(chest_type(block_at(right.0, right.1, right.2)), Some("right"));
    let iron = name_to_item("iron_ingot").unwrap();
    let gold = name_to_item("gold_ingot").unwrap();
    let diamond = name_to_item("diamond").unwrap();
    for (pos, stack) in [
        (left, (iron, 4, Vec::new())),
        (right, (gold, 1, Vec::new())),
        (lone, (diamond, 3, Vec::new())),
    ] {
        chests()
            .lock()
            .unwrap()
            .entry(ContainerKey::ow(pos))
            .or_default()
            .insert(0, stack);
    }
    let mut payload = Vec::new();
    save_world_into(&mut payload);
    world().clear();
    chests().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    load_world_from(&payload).unwrap();
    assert_eq!(
        chest_type(block_at(left.0, left.1, left.2)),
        Some("left"),
        "the half is saved in the block state"
    );
    assert_eq!(chest_type(block_at(right.0, right.1, right.2)), Some("right"));
    assert_eq!(
        chest_pair(left.0, left.1, left.2),
        Some((right, left)),
        "the pair is re-derived from the reloaded states"
    );
    let containers = chests().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let keys: HashSet<ContainerKey> = containers.keys().copied().collect();
    assert_eq!(
        keys,
        HashSet::from([
            ContainerKey::ow(left),
            ContainerKey::ow(right),
            ContainerKey::ow(lone),
        ]),
        "exactly the three chests: no phantom key and no persisted viewer count"
    );
    assert_eq!(
        containers[&ContainerKey::ow(left)].get(&0),
        Some(&(iron, 4, Vec::new()))
    );
    assert_eq!(
        containers[&ContainerKey::ow(right)].get(&0),
        Some(&(gold, 1, Vec::new()))
    );
    assert_eq!(
        containers[&ContainerKey::ow(lone)].get(&0),
        Some(&(diamond, 3, Vec::new()))
    );
    for cell in [left, right, lone] {
        chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ContainerKey::ow(cell));
        set_block(cell.0, cell.1, cell.2, 0);
    }
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

// ---------- chest world-side contract (M2 slice 3c) ----------
//
// `ChestBlock.isChestBlockedAt` / `isBlockedChestByBlock` / `isCatSittingOnChest`,
// `AbstractContainerMenu.broadcastChanges`, and `ChestBlockEntity.recheckOpeners` ->
// `Container.stillValidBlockEntity` (`Player.canInteractWithBlock(pos, 4.0)`).

fn decode_set_slot_frames(frames: Vec<(i64, Vec<u8>)>) -> Vec<(u8, i64, i16, Stack)> {
    frames
        .into_iter()
        .filter(|(pid, _)| *pid == 0x15)
        .map(|(_, body)| {
            let wid = body[0];
            let mut sl = &body[1..];
            let state_id = read_varint(&mut sl).expect("set_slot state_id");
            let (slot, stack) = slot_read_wire(sl).expect("set_slot item wire");
            (wid, state_id, slot, stack)
        })
        .collect()
}

fn fast_chest_viewer(eid: i32, at: BlockPos) -> (Arc<Client>, TcpStream) {
    let (viewer, receiver) = chest_viewer(eid, at);
    receiver
        .set_read_timeout(Some(std::time::Duration::from_millis(25)))
        .unwrap();
    (viewer, receiver)
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_redstone_conductor_matches_1211_rules() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let reg = breg().expect("block registry");
    let cell: BlockPos = (74, 165, 60);

    // Conductors in 1.21.1 `BlockStateBase.isRedstoneConductor`: full collision blocks plus
    // `mud` and `soul_sand`, excluding transparent/redstone exceptions.
    let slab_base = name_to_state("oak_slab").expect("oak_slab");
    let double_slab = reg.with_prop(slab_base, "type", "double");
    let bottom_slab = reg.with_prop(slab_base, "type", "bottom");
    let top_slab = reg.with_prop(slab_base, "type", "top");
    let conductor_states: Vec<(&str, u32)> = [
        "stone",
        "oak_planks",
        "cobblestone",
        "deepslate",
        "bricks",
        "mud",
        "soul_sand",
    ]
    .into_iter()
    .map(|name| (name, name_to_state(name).unwrap_or_else(|| panic!("state for {name}"))))
    .chain(std::iter::once(("oak_slab[type=double]", double_slab)))
    .collect();
    for (name, st) in conductor_states {
        assert!(
            reg.is_redstone_conductor(st),
            "{name} must be isRedstoneConductor=true"
        );
        set_block(cell.0, cell.1 + 1, cell.2, st);
        assert!(
            is_blocked_chest_by_block(cell),
            "{name} above chest must block"
        );
    }

    let non_conductor_states: Vec<(&str, u32)> = [
        "air",
        "glass",
        "white_stained_glass",
        "tinted_glass",
        "ice",
        "frosted_ice",
        "beacon",
        "oak_leaves",
        "glowstone",
        "sea_lantern",
        "redstone_block",
        "tnt",
        "observer",
        "piston",
        "sticky_piston",
        "copper_grate",
        "torch",
        "chest",
        "trapped_chest",
        "ender_chest",
        "water",
    ]
    .into_iter()
    .map(|name| (name, name_to_state(name).unwrap_or_else(|| panic!("state for {name}"))))
    .chain([
        ("oak_slab[type=bottom]", bottom_slab),
        ("oak_slab[type=top]", top_slab),
    ])
    .collect();
    for (name, st) in non_conductor_states {
        assert!(
            !reg.is_redstone_conductor(st),
            "{name} must be isRedstoneConductor=false"
        );
        set_block(cell.0, cell.1 + 1, cell.2, st);
        assert!(
            !is_blocked_chest_by_block(cell),
            "{name} above chest must NOT block"
        );
    }
    set_block(cell.0, cell.1 + 1, cell.2, 0);
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_blocked_single_double_cat_and_unblocked_barrel() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let y = 166;
    let stone = name_to_state("stone").unwrap();
    let glass = name_to_state("glass").unwrap();

    // Single chest blocked by stone, opened by glass.
    let single: BlockPos = (76, y, 60);
    set_block(single.0, single.1, single.2, chest_state("chest"));
    set_block(single.0, single.1 + 1, single.2, stone);
    assert!(is_chest_blocked_at(single));
    assert!(chest_window_blocked((ContainerKey::ow(single), None)));
    set_block(single.0, single.1 + 1, single.2, glass);
    assert!(!is_chest_blocked_at(single));
    assert!(!chest_window_blocked((ContainerKey::ow(single), None)));
    set_block(single.0, single.1 + 1, single.2, 0);

    // Double chest: blocked if EITHER right OR left half has a conductor above.
    let left: BlockPos = (78, y, 60);
    let right: BlockPos = (79, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    let win = chest_window(left.0, left.1, left.2);
    assert_eq!(
        win,
        (ContainerKey::ow(right), Some(ContainerKey::ow(left)))
    );
    assert!(!chest_window_blocked(win));

    set_block(right.0, right.1 + 1, right.2, stone);
    assert!(
        chest_window_blocked(win),
        "stone above right half only must block the double chest"
    );
    set_block(right.0, right.1 + 1, right.2, 0);
    set_block(left.0, left.1 + 1, left.2, stone);
    assert!(
        chest_window_blocked(win),
        "stone above left half only must block the double chest"
    );
    set_block(left.0, left.1 + 1, left.2, glass);
    assert!(!chest_window_blocked(win), "glass above allows open");
    set_block(left.0, left.1 + 1, left.2, 0);

    // Sitting cat (`etype == 15`) intersecting AABB(x, y+1, z, x+1, y+2, z+1) blocks either half.
    let cat_eid = 910_001;
    let cat = Arc::new(Mob {
        dim: DimId::Overworld,
        eid: cat_eid,
        uuid: [0xCA; 16],
        etype: 15,
        pos: Mutex::new((
            f64::from(left.0) + 0.5,
            f64::from(left.1) + 1.0,
            f64::from(left.2) + 0.5,
            0.0,
            0.0,
        )),
        hp: Mutex::new(10.0),
        last_hit: Mutex::new(Instant::now()),
        hurt_at: Mutex::new(Instant::now()),
        last_hurt_tick: Mutex::new(None),
        vel: Mutex::new([0.0; 3]),
        fuse: Mutex::new(0),
        fire_ticks: Mutex::new(0),
        love: Mutex::new(0),
        air: Mutex::new(300),
    });
    mobs().lock().unwrap_or_else(|e| e.into_inner()).push(cat.clone());
    assert!(
        !chest_window_blocked(win),
        "standing cat does not block ChestBlock.isCatSittingOnChest"
    );
    sitting_cats().lock().unwrap_or_else(|e| e.into_inner()).insert(cat_eid);
    assert!(
        is_cat_sitting_on_chest(left),
        "sitting cat on left cell blocks left half"
    );
    assert!(
        chest_window_blocked(win),
        "sitting cat on left half blocks double chest window"
    );
    // Moving the sitting cat off the chest unblocks it.
    *cat.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
        f64::from(left.0) + 0.5,
        f64::from(left.1) + 2.5,
        f64::from(left.2) + 0.5,
        0.0,
        0.0,
    );
    assert!(!chest_window_blocked(win));
    sitting_cats().lock().unwrap_or_else(|e| e.into_inner()).remove(&cat_eid);
    mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != cat_eid);

    for cell in [single, left, right] {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_multi_viewer_broadcast_changes() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let y = 167;
    let left: BlockPos = (82, y, 60);
    let right: BlockPos = (83, y, 60);
    let other: BlockPos = (86, y, 60);
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    set_block(other.0, other.1, other.2, chest_state("chest"));
    let win = chest_window(left.0, left.1, left.2);
    assert_eq!(
        win,
        (ContainerKey::ow(right), Some(ContainerKey::ow(left)))
    );
    let other_win = (ContainerKey::ow(other), None);

    let (v1, mut r1) = fast_chest_viewer(101, right);
    let (v2, mut r2) = fast_chest_viewer(102, left);
    let (v3, mut r3) = fast_chest_viewer(103, other);
    let audience = [v1.clone(), v2.clone(), v3.clone()];

    open_chest_for_client(&v1, win, None, &HashMap::new(), "Chest");
    open_chest_for_client(&v2, win, None, &HashMap::new(), "Chest");
    open_chest_for_client(&v3, other_win, None, &HashMap::new(), "Chest");
    // Drain initial 0x33 + 0x13 packets.
    assert!(frames_on(&mut r1).iter().any(|(pid, _)| *pid == 0x33));
    assert!(frames_on(&mut r2).iter().any(|(pid, _)| *pid == 0x33));
    assert!(frames_on(&mut r3).iter().any(|(pid, _)| *pid == 0x33));

    // Idle tick must emit no 0x15 updates.
    chest_viewer_tick_on(&audience);
    assert!(frames_on(&mut r1).is_empty());
    assert!(frames_on(&mut r2).is_empty());
    assert!(frames_on(&mut r3).is_empty());

    // Mutate right half slot 3 and left half slot 5 (window slots 3 and 32).
    let iron = name_to_item("iron_ingot").unwrap();
    let gold = name_to_item("gold_ingot").unwrap();
    let s_iron: Stack = (iron, 7, Vec::new());
    let s_gold: Stack = (gold, 4, Vec::new());
    {
        let mut all = chests().lock().unwrap_or_else(|e| e.into_inner());
        all.entry(ContainerKey::ow(right))
            .or_default()
            .insert(3, s_iron.clone());
        all.entry(ContainerKey::ow(left))
            .or_default()
            .insert(5, s_gold.clone());
    }
    chest_viewer_tick_on(&audience);
    // The open 0x13 consumed stateId 1 (`sendInitial` -> incrementStateId),
    // so the first delta broadcast starts at 2.
    let expected = vec![
        (1u8, 2i64, 3i16, s_iron.clone()),
        (1u8, 3i64, 32i16, s_gold.clone()),
    ];
    assert_eq!(decode_set_slot_frames(frames_on(&mut r1)), expected);
    assert_eq!(decode_set_slot_frames(frames_on(&mut r2)), expected);
    assert!(
        frames_on(&mut r3).is_empty(),
        "viewer of a separate chest must not receive updates"
    );

    // Viewer 1 takes slot 32 via click (`send_chest_slot`), so only viewer 2 gets tick diff.
    chests()
        .lock()
        .unwrap()
        .entry(ContainerKey::ow(left))
        .or_default()
        .remove(&5);
    let empty: Stack = (0, 0, Vec::new());
    send_chest_slot(&v1, 32, &empty);
    assert_eq!(
        decode_set_slot_frames(frames_on(&mut r1)),
        vec![(1u8, 4i64, 32i16, empty.clone())]
    );
    chest_viewer_tick_on(&audience);
    assert!(
        frames_on(&mut r1).is_empty(),
        "acting viewer already synced slot 32 via click echo"
    );
    assert_eq!(
        decode_set_slot_frames(frames_on(&mut r2)),
        vec![(1u8, 4i64, 32i16, empty)]
    );

    for cell in [right, left, other] {
        chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ContainerKey::ow(cell));
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_recheck_openers_reach_and_lid_close() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let y = 168;
    let left: BlockPos = (88, y, 60);
    let right: BlockPos = (89, y, 60);
    let chest_id = i64::from(breg().unwrap().block_id_of(chest_state("chest")).unwrap());
    set_block(left.0, left.1, left.2, chest_state("chest"));
    set_block(
        right.0,
        right.1,
        right.2,
        placed_chest("minecraft:chest", right),
    );
    let win = chest_window(left.0, left.1, left.2);
    assert_eq!(
        win,
        (ContainerKey::ow(right), Some(ContainerKey::ow(left)))
    );

    // Viewer 1 interacts; Observer sits adjacent to watch 0x08 lid events.
    let (v1, mut r1) = fast_chest_viewer(201, right);
    let (obs, mut r_obs) = fast_chest_viewer(202, right);
    *v1.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let audience = [v1.clone(), obs.clone()];

    // Check exact `Player.canInteractWithBlock(pos, 4.0)` boundary:
    // For survival (`4.5 + 4.0 = 8.5`), eye at z = 69.40 gives dz = 8.40, dy = 0.62 -> dist = 8.423 < 8.5.
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (89.5, f64::from(y), 69.40, 0.0, 0.0, true);
    let before = chest_opener_snapshot(&audience, &[right, left]);
    open_chest_for_client(&v1, win, None, &HashMap::new(), "Chest");
    sync_chest_openers(&audience, &before);
    let _ = frames_on(&mut r1);
    assert_eq!(
        block_events(frames_on(&mut r_obs)),
        vec![(right, 1, 1, chest_id), (left, 1, 1, chest_id)]
    );

    chest_viewer_tick_on(&audience);
    assert!(
        v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        "inside 8.5 block reach stays open"
    );
    assert!(frames_on(&mut r1).is_empty());
    assert!(frames_on(&mut r_obs).is_empty());

    // Move to z = 69.49: dist = sqrt(0.62^2 + 8.49^2) = 8.513 (> 8.5 survival, < 9.0 creative).
    *v1.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (89.5, f64::from(y), 69.49, 0.0, 0.0, true);
    chest_viewer_tick_on(&audience);
    assert!(
        v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        "creative range 5.0 + 4.0 = 9.0 keeps chest open at 8.513"
    );

    // Switch back to survival at 8.513 -> closes window (`0x12`), drops both halves to 0 (`0x08`).
    *v1.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    chest_viewer_tick_on(&audience);
    assert!(v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    assert!(v1.chest_sync.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    let v1_frames = frames_on(&mut r1);
    assert!(
        v1_frames.iter().any(|(pid, body)| *pid == 0x12 && *body == vec![1u8]),
        "out-of-reach viewer must receive ClientboundContainerClosePacket(1)"
    );
    assert_eq!(
        block_events(frames_on(&mut r_obs)),
        vec![(right, 1, 0, chest_id), (left, 1, 0, chest_id)],
        "closing out-of-reach viewer must broadcast lid close (count=0) on both halves"
    );

    // Double chest: within 8.5 of `right` (x = 97.5 -> dx = 7.5) but > 8.5 from `left` (dx = 8.5)
    // must still fail `CompoundContainer.stillValid` and close.
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (97.5, f64::from(y), 60.5, 0.0, 0.0, true);
    open_chest_for_client(&v1, win, None, &HashMap::new(), "Chest");
    let _ = frames_on(&mut r1);
    chest_viewer_tick_on(&audience);
    assert!(
        v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none(),
        "double chest must close when farthest half is beyond reach"
    );
    let _ = frames_on(&mut r1);
    let _ = frames_on(&mut r_obs);

    // Crouching eye height (1.27 vs 1.62) affects vertical reach cleanly.
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (89.5, f64::from(y) + 7.89, 60.5, 0.0, 0.0, true);
    *v1.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
    open_chest_for_client(&v1, win, None, &HashMap::new(), "Chest");
    let _ = frames_on(&mut r1);
    chest_viewer_tick_on(&audience);
    assert!(
        v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        "crouching eye height (y + 1.27 -> dy = 8.16 < 8.5) stays open"
    );
    *v1.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = false;
    chest_viewer_tick_on(&audience);
    assert!(
        v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none(),
        "standing up lifts eye to dy = 8.51 > 8.5 and closes"
    );

    // Ender chest anchor reach check (`is_ender_key`).
    let _ = frames_on(&mut r1);
    let ender_pos: BlockPos = (90, y, 60);
    set_block(
        ender_pos.0,
        ender_pos.1,
        ender_pos.2,
        breg().expect("block registry").state_of("minecraft:ender_chest", None),
    );
    let ek = ender_container_key(&v1.uuid);
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (88.5, f64::from(y), 60.5, 0.0, 0.0, true);
    open_chest_for_client(&v1, (ek, None), Some(ender_pos), &HashMap::new(), "Ender Chest");
    let _ = frames_on(&mut r1);
    chest_viewer_tick_on(&audience);
    assert!(v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some());
    *v1.pos.lock().unwrap_or_else(|e| e.into_inner()) = (100.0, f64::from(y), 60.5, 0.0, 0.0, true);
    chest_viewer_tick_on(&audience);
    assert!(v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    assert!(frames_on(&mut r1)
        .iter()
        .any(|(pid, body)| *pid == 0x12 && *body == vec![1u8]));

    for cell in [left, right, ender_pos] {
        set_block(cell.0, cell.1, cell.2, 0);
    }
}

// --- Behaviour identity -----------------------------------------------------------------
//
// A tick-cost change is only allowed if the world it produces is the same world. This
// pins that: build a deterministic scenario, run it, serialize the save payload and hash
// it. The fixture keeps the block overlay empty on purpose (no crops, no block edits),
// because `save_world_into` walks that overlay as a `HashMap` and its byte order would
// then come from the hasher's random seed instead of from the simulation.

fn payload_digest(bytes: &[u8]) -> String {
    // FNV-1a 128: no dependency, deterministic across processes, and wide enough that a
    // single changed byte cannot land on the same digest.
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for byte in bytes {
        hash ^= *byte as u128;
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}")
}

struct IdentityFixture {
    orbs: usize,
    drops: usize,
}

fn identity_fixture(orbs: &mut Vec<Xp>, items: &mut Vec<Drop>) -> IdentityFixture {
    let mut eid = 40_000;
    let mut orb = |x: f64, y: f64, z: f64, val: i16, age: i32| {
        orbs.push(Xp {
            eid,
            x,
            y,
            z,
            val,
            age,
        });
        // Vanilla `canMerge` only considers entities in the same id residue group
        // modulo 40; consecutive test ids would never merge, however close they are.
        eid += 40;
    };
    // Coincident, then a chain where one step is in range and the next is not.
    for i in 0..6 {
        orb(0.5, 70.0, 0.5, 1, i);
    }
    for i in 0..6 {
        orb(0.2 + i as f64 * 0.8, 70.0, 0.5, (i % 3) as i16 + 1, i);
    }
    // Integer-boundary straddles on all three axes at once, inside the hot chunk.
    for i in 0..4 {
        orb(8.99 - i as f64 * 0.9, 70.99, 0.99, 2, 5 - i);
    }
    // Negative coordinates: floor is not trunc, so these are one cell apart.
    for i in 0..4 {
        orb(-0.01 - i as f64 * 0.9, 70.0, -0.5, 1, i * 2);
    }
    // Out of range: exactly one block apart must never merge, inside the hot chunk.
    for i in 0..8 {
        orb(4.0 + i as f64, 70.0, 5.0, 1, i);
    }
    // Same cell, y straddling the boundary, inside the hot chunk.
    for i in 0..8 {
        orb(12.5, 70.0 + (i % 2) as f64 * 0.98, 12.5, 3, i);
    }
    let mut deid = 50_000;
    let mut push_drop = |x: f64, z: f64, item: i64, age: i32| {
        items.push(Drop {
            eid: deid,
            x,
            y: 70.0,
            z,
            item,
            cnt: 1,
            comps: Vec::new(),
            age,
            target: None,
            thrower: None,
        });
        deid += 1;
    };
    for i in 0..6 {
        push_drop(8.5, 8.5, 811, i);
    }
    for i in 0..6 {
        push_drop(8.2 + i as f64 * 0.2, 8.5, 812, i);
    }
    IdentityFixture {
        orbs: orbs.len(),
        drops: items.len(),
    }
}

#[test]
fn the_tick_preserves_the_saved_world_payload_byte_for_byte() {
    let _world_guard = world_guard();
    // The payload carries process-wide state - the world clock, the weather budget, the
    // random stream - and the digest is only meaningful if that state started where the
    // fixture says it did. A test running beside this one can advance any of them between
    // two ticks, which showed up as a second, perfectly stable digest under
    // `--test-threads=8` and the pinned one under a single thread. A fresh process is the
    // fixture's precondition, not a workaround, so it runs in one.
    if crate::test_support::isolated_world_test() {
        return;
    }
    // Self-check first: this must be the FNV-1a 128 offset basis, or the digest below is
    // not the function it claims to be.
    assert_eq!(
        payload_digest(b""),
        "6c62272e07bb014262b821756295c58d",
        "payload_digest is not FNV-1a 128"
    );
    let (old_hot, old_warm) = test_region();
    let old_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
    let old_orbs = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
    let old_forced = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
    let old_tick = TICK.swap(1, Ordering::Relaxed);
    let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
    let old_time = WORLD_TIME.swap(1000, Ordering::Relaxed);
    let old_weather = (
        RAINING.swap(0, Ordering::Relaxed),
        THUNDERING.swap(0, Ordering::Relaxed),
    );
    // Random ticks are live now and the fixture world is not reset between the
    // two runs, so a tick that mutates a cell makes the second payload differ
    // from the first. Freeze the pass for the duration of the fixture.
    let old_tick_speed = GR_RANDOM_TICK_SPEED.swap(0, Ordering::Relaxed);
    let old_rng = world_rng::saved_state();
    // Exactly one forceloaded chunk, so the orbs and drops in it age through the tick
    // while the payload stays deterministic: `save_world_into` writes the forceload set
    // in `HashSet` iteration order, and one element has only one order.
    let chunks: HashSet<(i32, i32)> = std::iter::once((0, 0)).collect();
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = chunks.clone();
    set_test_region(chunks.clone(), chunks);

    let run_once = || {
        let mut orbs = Vec::new();
        let mut items = Vec::new();
        let counts = identity_fixture(&mut orbs, &mut items);
        *xps().lock().unwrap_or_else(|e| e.into_inner()) = orbs;
        xp_orb_model_for_tests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = items;
        TICK.store(1, Ordering::Relaxed);
        TICK_IDX.store(0, Ordering::Relaxed);
        WORLD_TIME.store(1000, Ordering::Relaxed);
        // Weather and the world's random stream are part of the save, so they are part
        // of what "the same world" means: pin the stream to one seed and start dry. The
        // digest is then also sensitive to the order and count of RNG draws.
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(0, Ordering::Relaxed);
        *weather_state().lock().unwrap_or_else(|e| e.into_inner()) =
            megu_core::world_cycle::VanillaWeatherState::new();
        MIRROR_RAIN.store(0, Ordering::Relaxed);
        MIRROR_THUNDER.store(0, Ordering::Relaxed);
        RAIN_LEVEL_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
        THUNDER_LEVEL_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
        world_rng::restore(0x5EED_0000_0000_1234);
        // `villager_raid`'s special-spawn bookkeeping is process-global too: a
        // fresh state has `patrol_next`/`insomnia_next` at 0, so tick 1 reschedules
        // them with RNG draws and leaves the counters far past the tick range —
        // the pinned seed must stay untouched for the digest below to hold.
        *special_spawn_state().lock().unwrap_or_else(|e| e.into_inner()) = SpecialSpawnState {
            patrol_next: u64::MAX,
            insomnia_next: u64::MAX,
            ..SpecialSpawnState::default()
        };
        for _ in 0..200 {
            game_tick(|_, tick| tick());
        }
        let left = (
            xps().lock().unwrap_or_else(|e| e.into_inner()).len(),
            drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
        );
        let mut payload = Vec::new();
        save_world_into(&mut payload);
        let overlay = world().len();
        let mut state: Vec<String> = Vec::new();
        for x in xps().lock().unwrap_or_else(|e| e.into_inner()).iter() {
            state.push(format!("orb {} {} {} {} {} {}", x.eid, x.x, x.y, x.z, x.val, x.age));
        }
        for d in drops().lock().unwrap_or_else(|e| e.into_inner()).iter() {
            state.push(format!("drop {} {} {} {} {} {}", d.eid, d.x, d.y, d.z, d.item, d.age));
        }
        state.push(format!(
            "border {:?}",
            *world_border().lock().unwrap_or_else(|e| e.into_inner())
        ));
        state.push(format!("rng {}", world_rng::saved_state()));
        (payload, left, counts, overlay, state)
    };
    let (first_payload, first_left, counts, first_overlay, first_state) = run_once();
    // The digest is the oracle, so prove it is stable before trusting it.
    let (second_payload, second_left, _, second_overlay, second_state) = run_once();
    if first_state != second_state {
        for (a, b) in first_state.iter().zip(second_state.iter()) {
            eprintln!("A {a}\nB {b}");
        }
        eprintln!("A len {} B len {}", first_state.len(), second_state.len());
    }
    if first_payload != second_payload {
        let at = first_payload
            .iter()
            .zip(second_payload.iter())
            .position(|(a, b)| a != b);
        if let Some(at) = at {
            let lo = at.saturating_sub(24);
            let hi = (at + 40).min(first_payload.len());
            eprintln!("A bytes {:?}", &first_payload[lo..hi]);
            eprintln!("B bytes {:?}", &second_payload[lo..hi]);
        }
        panic!(
            "the fixture itself is not deterministic: first difference at {at:?}, \
             lens {} / {}, overlay {} / {}, orbs {} / {}, drops {} / {}",
            first_payload.len(),
            second_payload.len(),
            first_overlay,
            second_overlay,
            first_left.0,
            second_left.0,
            first_left.1,
            second_left.1
        );
    }
    let first = payload_digest(&first_payload);
    assert_eq!(first_left, second_left);
    assert!(
        first_left.0 < counts.orbs - 10,
        "the fixture must merge orbs, {} of {} left",
        first_left.0,
        counts.orbs
    );
    assert!(
        first_left.1 < counts.drops,
        "the fixture must merge drops, {} of {} left",
        first_left.1,
        counts.drops
    );
    eprintln!("IDENTITY {first} orbs={} drops={}", first_left.0, first_left.1);

    *drops().lock().unwrap_or_else(|e| e.into_inner()) = old_drops;
    *xps().lock().unwrap_or_else(|e| e.into_inner()) = old_orbs;
    *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
    TICK.store(old_tick, Ordering::Relaxed);
    TICK_IDX.store(old_index, Ordering::Relaxed);
    WORLD_TIME.store(old_time, Ordering::Relaxed);
    RAINING.store(old_weather.0, Ordering::Relaxed);
    THUNDERING.store(old_weather.1, Ordering::Relaxed);
    GR_RANDOM_TICK_SPEED.store(old_tick_speed, Ordering::Relaxed);
    world_rng::restore(old_rng);
    set_test_region(old_hot, old_warm);
    // Pin the legacy payload (including BRD1) and the payload with the SED1 suffix.
    // The outer footers peel in `decode_world_payload` order; the block-entity and
    // save-state extensions sit between the legacy region and GEN1, so the legacy
    // digest is the peeled prefix re-joined to the tail that followed them.
    let (before_seed, seed) = read_world_seed_footer(&first_payload).unwrap();
    assert_eq!(seed, Some(0));
    // Keep this peeling order in sync with decode_world_payload: every optional
    // footer must be removed before interpreting the tick/generated/state frames.
    let (before_aeronautics, _) =
        read_mod_bridge_trailer(before_seed, AERONAUTICS_TRAILER_MAGIC).unwrap();
    let (before_offload, _) =
        read_mod_bridge_trailer(before_aeronautics, MOD_OFFLOAD_TRAILER_MAGIC).unwrap();
    let (before_stats, _) = read_player_stats_footer(before_offload).unwrap();
    let (before_recipes, _) = read_recipe_book_footer(before_stats).unwrap();
    let (before_scoreboard, _) = read_scoreboard_footer(before_recipes).unwrap();
    let (before_teams, _, _) = read_team_footer(before_scoreboard).unwrap();
    let (before_bossbars, _) = read_bossbar_footer(before_teams).unwrap();
    let (before_wbe, _) = read_wbe_footer(before_bossbars).unwrap();
    let (before_signs, _) = read_sign_meta_footer(before_wbe).unwrap();
    let (before_dxt, _) = read_dxt_footer(before_signs).unwrap();
    let (before_mobs, _) = read_mob_dimensions_footer(before_dxt).unwrap();
    let (before_brewing, _) = read_brewing_footer(before_mobs).unwrap();
    let (before_dim2, _) = read_dim2_footer(before_brewing).unwrap();
    let (before_dim, _, _) = read_dim_footer(before_dim2).unwrap();
    let (before_loot, _) = read_block_loot_footer(before_dim).unwrap();
    let (before_cbe, _) = read_command_block_footer(before_loot).unwrap();
    let (before_fex, _) = read_furnace_extras_footer(before_cbe).unwrap();
    let (before_xpo, _) = read_xp_orb_model_footer(before_fex).unwrap();
    let (before_owners, _) = read_drop_owners_footer(before_xpo).unwrap();
    let (before_raid, _) = read_raid_totals_footer(before_owners).unwrap();
    let (before_fluids, _) = read_dim_fluid_footer(before_raid).unwrap();
    let before_ticks = tick_persistence::prefix(before_fluids).unwrap();
    let (before_generated, _) = split_save_footer(before_ticks, b"GEN1").unwrap();
    let before_state_or_v2 = if before_generated.ends_with(SAVE_STATE_V2_MAGIC) {
        split_save_footer(before_generated, SAVE_STATE_V2_MAGIC)
            .unwrap()
            .0
    } else {
        split_save_footer(before_generated, SAVE_STATE_MAGIC)
            .unwrap()
            .0
    };
    let (before_advancements, _) =
        split_save_footer(before_state_or_v2, ADVANCEMENTS_MAGIC).unwrap();
    let (legacy_prefix, _) = split_save_footer(before_advancements, BLOCK_ENTITIES_MAGIC).unwrap();
    let mut legacy = legacy_prefix.to_vec();
    legacy.extend_from_slice(&before_seed[before_generated.len()..]);
    assert_eq!(payload_digest(&legacy), "2c5cd06ad31127f780f0b6ab214d3ab6");
    assert_eq!(first, "61a7f827c1569d191829f48f41cd8627");
}

// ---------- chest world-side contract remainder (M2 slice 3d) ----------

fn decode_block_updates(frames: Vec<(i64, Vec<u8>)>) -> Vec<(BlockPos, u32)> {
    frames
        .into_iter()
        .filter(|(pid, _)| *pid == 0x09)
        .filter_map(|(_, body)| {
            if body.len() < 9 {
                return None;
            }
            let pos = play_wire_test_support::read_pos(&body[..8]);
            let mut sl = &body[8..];
            let state = read_varint(&mut sl)? as u32;
            Some((pos, state))
        })
        .collect()
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_3d_block_loot_stays_lazy_until_first_open() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    // Earlier tests can leave mobs in the global registry; every save/load
    // round-trip here serialises `mobs()` wholesale. The loader now replaces
    // the pools instead of appending, but the guard still keeps a leaked
    // baseline from being re-saved by this test at all.
    let _runtime = RuntimeRegistrySnapshot::take();

    let reg = breg().expect("block registry");
    let chest_pos: BlockPos = (92, 170, 60);
    let save_pos: BlockPos = (93, 170, 60);
    let break_pos: BlockPos = (94, 170, 60);
    set_block(chest_pos.0, chest_pos.1, chest_pos.2, chest_state("chest"));
    set_block(save_pos.0, save_pos.1, save_pos.2, reg.state_of("minecraft:barrel", None));
    set_block(break_pos.0, break_pos.1, break_pos.2, chest_state("chest"));

    let payloads = vec![
        (
            chest_pos,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: "minecraft:chests/abandoned_mineshaft".to_owned(),
                loot_seed: Some(424242),
                record: None,
            },
        ),
        (
            save_pos,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::BlockContainer(27),
                loot_table: "minecraft:chests/abandoned_mineshaft".to_owned(),
                loot_seed: Some(13579),
                record: None,
            },
        ),
        (
            break_pos,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: "minecraft:chests/abandoned_mineshaft".to_owned(),
                loot_seed: Some(24680),
                record: None,
            },
        ),
    ];
    materialize_generation_payloads(payloads);

    assert!(
        !chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&ContainerKey::ow(chest_pos)),
        "placed chest with LootTable must remain unmaterialized before first open"
    );
    assert!(
        !chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&ContainerKey::ow(save_pos)),
        "placed barrel with LootTable must remain unmaterialized before first open"
    );

    // Save and reload before opening preserves unexpanded LootTable+LootTableSeed.
    let mut saved = Vec::new();
    save_world_into(&mut saved);
    chests().lock().unwrap_or_else(|e| e.into_inner()).clear();
    load_world_from(&saved).unwrap();
    assert!(
        !chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&ContainerKey::ow(save_pos)),
        "save/reload before opening must not expand LootTable early"
    );

    // Non-spectator open unpacks deterministically once and clears pending metadata.
    let (viewer, _rx) = fast_chest_viewer(301, chest_pos);
    *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    open_chest_for_client(
        &viewer,
        (ContainerKey::ow(chest_pos), None),
        None,
        &HashMap::new(),
        "Chest",
    );
    let expected_chest = roll_cart_loot(424242);
    assert_eq!(
        chests().lock().unwrap_or_else(|e| e.into_inner()).get(&ContainerKey::ow(chest_pos)).cloned(),
        Some(expected_chest.clone())
    );
    // Clearing slot 0 and re-opening must NOT re-roll the loot table.
    chests()
        .lock()
        .unwrap()
        .entry(ContainerKey::ow(chest_pos))
        .or_default()
        .clear();
    open_chest_for_client(
        &viewer,
        (ContainerKey::ow(chest_pos), None),
        None,
        &HashMap::new(),
        "Chest",
    );
    assert!(
        chests()
            .lock()
            .unwrap()
            .get(&ContainerKey::ow(chest_pos))
            .unwrap()
            .is_empty(),
        "loot table must clear after first unpack and not refill on second open"
    );

    // Saved/reloaded barrel unpacks deterministically from its saved LootTableSeed.
    open_chest_for_client(
        &viewer,
        (ContainerKey::ow(save_pos), None),
        None,
        &HashMap::new(),
        "Barrel",
    );
    assert_eq!(
        chests().lock().unwrap_or_else(|e| e.into_inner()).get(&ContainerKey::ow(save_pos)).cloned(),
        Some(roll_cart_loot(13579))
    );

    // Breaking an unopened loot chest materializes and spills its drops.
    let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
    set_block(break_pos.0, break_pos.1, break_pos.2, 0);
    let expected_drop_count = roll_cart_loot(24680)
        .values()
        .filter(|(it, cnt, _)| *it > 0 && *cnt > 0)
        .count();
    assert_eq!(
        drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
        drops_before + expected_drop_count,
        "breaking an unopened loot chest must unpack and drop its rolled loot stacks"
    );

    // Custom datapack loot table rolls deterministically from explicit LootTableSeed.
    let custom_table = "test:slice3d_seeded_loot";
    loot_tables().lock().unwrap_or_else(|e| e.into_inner()).insert(
        custom_table.to_owned(),
        vec![LootPool {
            rolls: 3,
            chance: 1.0,
            entries: vec![
                LootEntry { item: 264, min: 1, max: 4, funcs: Vec::new() },
                LootEntry { item: 265, min: 2, max: 7, funcs: Vec::new() },
                LootEntry { item: 266, min: 1, max: 3, funcs: Vec::new() },
            ],
            funcs: Vec::new(),
        }],
    );
    let seed_a: BlockPos = (95, 170, 60);
    let seed_b: BlockPos = (95, 170, 62);
    set_block(seed_a.0, seed_a.1, seed_a.2, chest_state("chest"));
    set_block(seed_b.0, seed_b.1, seed_b.2, chest_state("chest"));
    materialize_generation_payloads(vec![
        (
            seed_a,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: custom_table.to_owned(),
                loot_seed: Some(987654321),
                record: None,
            },
        ),
        (
            seed_b,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: custom_table.to_owned(),
                loot_seed: Some(987654321),
                record: None,
            },
        ),
    ]);
    open_chest_for_client(
        &viewer,
        (ContainerKey::ow(seed_a), None),
        None,
        &HashMap::new(),
        "Chest",
    );
    open_chest_for_client(
        &viewer,
        (ContainerKey::ow(seed_b), None),
        None,
        &HashMap::new(),
        "Chest",
    );
    let rolled_a = chests().lock().unwrap_or_else(|e| e.into_inner()).get(&ContainerKey::ow(seed_a)).cloned();
    let rolled_b = chests().lock().unwrap_or_else(|e| e.into_inner()).get(&ContainerKey::ow(seed_b)).cloned();
    assert!(rolled_a.as_ref().is_some_and(|m| !m.is_empty()));
    assert_eq!(
        rolled_a, rolled_b,
        "custom loot_table with explicit LootTableSeed must materialize identically on first open"
    );
    loot_tables().lock().unwrap_or_else(|e| e.into_inner()).remove(custom_table);

    for pos in [chest_pos, save_pos, break_pos, seed_a, seed_b] {
        chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ContainerKey::ow(pos));
        set_block(pos.0, pos.1, pos.2, 0);
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_3d_barrel_toggles_open_property_without_block_event() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();

    let reg = breg().expect("block registry");
    let barrel_pos: BlockPos = (96, 170, 60);
    let closed_north = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:barrel", None), "facing", "north"),
        "open",
        "false",
    );
    let open_north = reg.with_prop(closed_north, "open", "true");
    set_block(barrel_pos.0, barrel_pos.1, barrel_pos.2, closed_north);

    let (v1, mut r1) = fast_chest_viewer(311, barrel_pos);
    let (v2, mut r2) = fast_chest_viewer(312, barrel_pos);
    let (obs, mut r_obs) = fast_chest_viewer(313, barrel_pos);
    let audience = [v1.clone(), v2.clone(), obs.clone()];
    let win = (ContainerKey::ow(barrel_pos), None);

    // 0 -> 1: open becomes true preserving facing=north, 0x09 broadcast, NO 0x08.
    let before = chest_opener_snapshot(&audience, &[barrel_pos]);
    open_chest_for_client(&v1, win, None, &HashMap::new(), "Barrel");
    sync_chest_openers(&audience, &before);
    assert_eq!(block_at(barrel_pos.0, barrel_pos.1, barrel_pos.2), open_north);
    let obs_frames = frames_on(&mut r_obs);
    assert!(
        block_events(obs_frames.clone()).is_empty(),
        "BarrelBlockEntity must never emit 0x08 block events"
    );
    assert_eq!(
        decode_block_updates(obs_frames),
        vec![(barrel_pos, open_north)],
        "0 -> 1 transition must broadcast 0x09 BlockUpdate with open=true"
    );
    let _ = frames_on(&mut r1);

    // 1 -> 2: remains open=true, no extra 0x09 or 0x08.
    let before = chest_opener_snapshot(&audience, &[barrel_pos]);
    open_chest_for_client(&v2, win, None, &HashMap::new(), "Barrel");
    sync_chest_openers(&audience, &before);
    assert_eq!(block_at(barrel_pos.0, barrel_pos.1, barrel_pos.2), open_north);
    assert!(frames_on(&mut r_obs).is_empty(), "1 -> 2 must emit neither 0x08 nor 0x09");
    let _ = frames_on(&mut r2);

    // 2 -> 1: remains open=true, no extra 0x09 or 0x08.
    let before = chest_opener_snapshot(&audience, &[barrel_pos]);
    *v2.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *v2.chest_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
    sync_chest_openers(&audience, &before);
    assert_eq!(block_at(barrel_pos.0, barrel_pos.1, barrel_pos.2), open_north);
    assert!(frames_on(&mut r_obs).is_empty(), "2 -> 1 must stay open without packets");

    // 1 -> 0: open returns to false preserving facing=north, 0x09 broadcast, NO 0x08.
    let before = chest_opener_snapshot(&audience, &[barrel_pos]);
    *v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *v1.chest_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
    sync_chest_openers(&audience, &before);
    assert_eq!(block_at(barrel_pos.0, barrel_pos.1, barrel_pos.2), closed_north);
    let obs_frames = frames_on(&mut r_obs);
    assert!(block_events(obs_frames.clone()).is_empty());
    assert_eq!(
        decode_block_updates(obs_frames),
        vec![(barrel_pos, closed_north)],
        "1 -> 0 transition must broadcast 0x09 BlockUpdate with open=false"
    );

    set_block(barrel_pos.0, barrel_pos.1, barrel_pos.2, 0);
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_3d_waterlogged_double_chest_schedules_and_spreads_without_dry_partner_error() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
    set_test_region(HashSet::from([(6, 3)]), HashSet::from([(6, 3)]));

    let reg = breg().expect("block registry");
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);

    // Build an enclosed chamber inside chunk (6, 3) around (100, 170, 56).
    {
        let mut w = world().write(&(DimId::Overworld, 6, 3));
        let chunk = w.entry((DimId::Overworld, 6, 3)).or_default();
        for y in 169..=171 {
            for z in 54..=59 {
                for x in 98..=104 {
                    chunk.insert(local_idx(x, y, z), stone);
                }
            }
        }
    }
    let left: BlockPos = (100, 170, 56);
    let right: BlockPos = (101, 170, 56);
    let open_west: BlockPos = (99, 170, 56);
    let dry_chest = reg.with_prop(
        reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:chest", None), "facing", "north"),
            "type",
            "single",
        ),
        "waterlogged",
        "false",
    );
    let wet_left = reg.with_prop(
        reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:chest", None), "facing", "north"),
            "type",
            "left",
        ),
        "waterlogged",
        "true",
    );
    let wet_right = reg.with_prop(
        reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:chest", None), "facing", "north"),
            "type",
            "right",
        ),
        "waterlogged",
        "false",
    );
    set_block(open_west.0, open_west.1, open_west.2, air);
    set_block(left.0, left.1, left.2, wet_left);
    set_block(right.0, right.1, right.2, dry_chest);

    // FluidReader must report dry chests as Solid instead of failing with unsupported fluid shape.
    assert_eq!(
        flowing_fluid::Reader::cell(&mut FluidReader, right),
        Ok(flowing_fluid::Cell::Solid),
        "dry chest adjacent to waterlogged chest must be Solid for FlowingFluid"
    );

    // Re-writing the right half to pair `(right, left)` schedules the waterlogged left half (+5 GT).
    let base_tick = TICK_IDX.load(Ordering::Relaxed);
    set_block(right.0, right.1, right.2, wet_right);
    for step in 1..=4 {
        TICK_IDX.store(base_tick + step, Ordering::Relaxed);
        generated_fluid_tick();
        assert_eq!(
            block_at(open_west.0, open_west.1, open_west.2),
            air,
            "waterlogged chest must not flow before +5 GT"
        );
    }
    TICK_IDX.store(base_tick + 5, Ordering::Relaxed);
    generated_fluid_tick();
    assert_eq!(
        block_at(left.0, left.1, left.2),
        wet_left,
        "waterlogged chest half keeps its waterlogged block"
    );
    assert_eq!(
        block_at(right.0, right.1, right.2),
        wet_right,
        "dry chest partner must not be auto-waterlogged by flowing water"
    );
    assert_eq!(
        block_at(open_west.0, open_west.1, open_west.2),
        81,
        "waterlogged chest half must spread water at +5 GT even beside dry chest half"
    );
    WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
}

#[cfg(megu_vanilla_data)]
#[test]
fn chest_contract_3d_ender_chest_emits_block_event_and_invalidates_on_break() {
    let _world_guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _snapshot = WorldSnapshot::take();

    let reg = breg().expect("block registry");
    let ender_st = reg.state_of("minecraft:ender_chest", None);
    let ender_id = i64::from(reg.block_id_of(ender_st).expect("ender_chest block id"));
    let ender_a: BlockPos = (105, 170, 60);
    let ender_b: BlockPos = (108, 170, 60);
    set_block(ender_a.0, ender_a.1, ender_a.2, ender_st);
    set_block(ender_b.0, ender_b.1, ender_b.2, ender_st);

    let (v1, mut r1) = fast_chest_viewer(321, ender_a);
    let (v2, mut r2) = fast_chest_viewer(322, ender_a);
    let (spec, mut r_spec) = fast_chest_viewer(323, ender_a);
    let (other, mut r_other) = fast_chest_viewer(324, ender_b);
    let (obs, mut r_obs) = fast_chest_viewer(325, ender_a);
    *spec.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
    let audience = [v1.clone(), v2.clone(), spec.clone(), other.clone(), obs.clone()];

    // v1 & v2 open ender_a; other opens ender_b; spec stays out of opener count.
    let before = chest_opener_snapshot(&audience, &[ender_a, ender_b]);
    open_chest_for_client(
        &v1,
        (ender_container_key(&v1.uuid), None),
        Some(ender_a),
        &HashMap::new(),
        "Ender Chest",
    );
    sync_chest_openers(&audience, &before);
    assert_eq!(
        block_events(frames_on(&mut r_obs)),
        vec![(ender_a, 1, 1, ender_id)],
        "first ender chest viewer must emit 0x08 action=1 param=1 on anchor"
    );

    let before = chest_opener_snapshot(&audience, &[ender_a, ender_b]);
    open_chest_for_client(
        &v2,
        (ender_container_key(&v2.uuid), None),
        Some(ender_a),
        &HashMap::new(),
        "Ender Chest",
    );
    sync_chest_openers(&audience, &before);
    assert_eq!(
        block_events(frames_on(&mut r_obs)),
        vec![(ender_a, 1, 2, ender_id)],
        "second ender chest viewer on same anchor must emit count=2"
    );

    // Opening ender_b increments ender_b without moving ender_a.
    let before = chest_opener_snapshot(&audience, &[ender_a, ender_b]);
    open_chest_for_client(
        &other,
        (ender_container_key(&other.uuid), None),
        Some(ender_b),
        &HashMap::new(),
        "Ender Chest",
    );
    sync_chest_openers(&audience, &before);
    assert_eq!(
        block_events(frames_on(&mut r_obs)),
        vec![(ender_b, 1, 1, ender_id)],
        "viewer on separate ender chest increments only its own anchor"
    );

    // Spectator opening ender_a must not increment ender_a's opener count.
    let before = chest_opener_snapshot(&audience, &[ender_a]);
    open_chest_for_client(
        &spec,
        (ender_container_key(&spec.uuid), None),
        Some(ender_a),
        &HashMap::new(),
        "Ender Chest",
    );
    sync_chest_openers(&audience, &before);
    assert!(
        block_events(frames_on(&mut r_obs)).is_empty(),
        "spectator must not increment ender chest opener count"
    );

    // Personal ender chest contents survive breaking ender_a, while open windows on ender_a close.
    let diamond = name_to_item("diamond").unwrap();
    chests()
        .lock()
        .unwrap()
        .entry(ender_container_key(&v1.uuid))
        .or_default()
        .insert(0, (diamond, 3, Vec::new()));
    let _ = frames_on(&mut r1);
    let _ = frames_on(&mut r2);
    let _ = frames_on(&mut r_other);
    let _ = frames_on(&mut r_spec);

    // Put audience in global clients() so set_block invalidates windows on ender_a.
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = audience.to_vec();
    set_block(ender_a.0, ender_a.1, ender_a.2, 0);
    assert!(v1.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none(), "breaking ender_a closes v1");
    assert!(v2.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_none(), "breaking ender_a closes v2");
    assert!(
        other.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        "breaking ender_a must NOT close viewer anchored on ender_b"
    );
    assert!(
        frames_on(&mut r1).iter().any(|(pid, b)| *pid == 0x12 && *b == vec![1]),
        "v1 receives ClientboundContainerClosePacket"
    );
    assert_eq!(
        chests()
            .lock()
            .unwrap()
            .get(&ender_container_key(&v1.uuid))
            .and_then(|m| m.get(&0))
            .cloned(),
        Some((diamond, 3, Vec::new())),
        "breaking an ender chest must preserve player's personal ender inventory"
    );

    chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ender_container_key(&v1.uuid));
    set_block(ender_b.0, ender_b.1, ender_b.2, 0);
}

// ---------- M2 Gameplay Slice 4d: `LivingEntity.travel` water/lava branches ----------
//
// Contract: specs/horizon-gameplay/entity-travel.md. Every expected value below is a literal
// read out of the pinned 1.21.1 bytecode, not a re-derivation from the implementation's
// constants, so mutating a constant has to change an assertion.

fn travel_4d_close(actual: [f64; 3], expected: [f64; 3], what: &str) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-6,
            "{what}: axis {axis} expected {} got {} ({actual:?})",
            expected[axis],
            actual[axis]
        );
    }
}

/// The pure step with an identity `Entity.move` and an unobstructed `isFree`.
fn travel_4d_step(
    kind: EntityFluidKind,
    vel: [f64; 3],
    input: [f64; 3],
    yaw_deg: f32,
    ctx: LivingTravelContext,
) -> FluidTravelOutcome {
    let mut identity = |d: [f64; 3]| (d, false);
    let free = |_p: [f64; 3]| true;
    travel_fluid_step(kind, vel, input, yaw_deg, ctx, &mut identity, &free)
}

/// Restores every shared store a `mob_tick` fixture writes to, so a failing assertion cannot
/// leave mobs or blocks behind for the next test.
struct Travel4dWorld {
    world: HashMap<DimChunkKey, HashMap<u32, u32>>,
    mobs: Vec<Arc<Mob>>,
    region: Region,
    clients: Vec<Arc<Client>>,
    tick: u64,
    world_time: u64,
    ultra_warm: bool,
}

impl Travel4dWorld {
    fn take() -> Self {
        // One store per statement: a guard written into the struct literal below would live
        // until the whole snapshot is built, parking every store at once.
        let world = world().take_all();
        let mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let region = std::mem::take(&mut *region().lock().unwrap_or_else(|e| e.into_inner()));
        let clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
        let tick = TICK.load(Ordering::Relaxed);
        let world_time = WORLD_TIME.load(Ordering::Relaxed);
        let ultra_warm = level_ultra_warm();
        Self {
            world,
            mobs,
            region,
            clients,
            tick,
            world_time,
            ultra_warm,
        }
    }
}

impl std::ops::Drop for Travel4dWorld {
    fn drop(&mut self) {
        set_level_ultra_warm(self.ultra_warm);
        TICK.store(self.tick, Ordering::Relaxed);
        WORLD_TIME.store(self.world_time, Ordering::Relaxed);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.clients);
        *region().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.region);
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.mobs);
        world().restore_all(std::mem::take(&mut self.world));
    }
}

fn test_mob(eid: i32, etype: i64, pos: (f64, f64, f64), hp: f32) -> Arc<Mob> {
    test_mob_in_dim(DimId::Overworld, eid, etype, pos, hp)
}

fn test_mob_in_dim(dim: DimId, eid: i32, etype: i64, pos: (f64, f64, f64), hp: f32) -> Arc<Mob> {
    Arc::new(Mob {
        dim,
        eid,
        uuid: [0u8; 16],
        etype,
        pos: Mutex::new((pos.0, pos.1, pos.2, 0.0, 0.0)),
        hp: Mutex::new(hp),
        last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
        hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
        last_hurt_tick: Mutex::new(None),
        vel: Mutex::new([0.0; 3]),
        fuse: Mutex::new(0),
        fire_ticks: Mutex::new(0),
        love: Mutex::new(0),
        air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
    })
}

#[test]
fn travel_contract_4d_water_travel_drag_sprint_dolphins_and_impulse() {
    // `btn.a` offsets 90–113 return `getWaterSlowDown()` = `0.8f` unless `isSprinting()`
    // (`0.9f`), and `bsb.D` DOLPHINS_GRACE overrides it with `0.96f`; offsets 255–269 then
    // multiply `(f, 0.8F, f)` and offsets 273–289 apply `getFluidFallingAdjustedMovement`.
    let water = LivingTravelContext {
        on_ground: true,
        falling: true,
        ..LivingTravelContext::default()
    };

    // Horizontal `0.8f`, vertical `0.8f`, then `-d / 16` = `-0.005` from the falling adjustment.
    let out = travel_4d_step(
        EntityFluidKind::Water,
        [0.5, -0.5, 0.25],
        [0.0; 3],
        0.0,
        water,
    );
    travel_4d_close(out.vel, [0.4, -0.405, 0.2], "water drag");
    travel_4d_close(
        out.moved,
        [0.5, -0.5, 0.25],
        "Entity.move precedes the drag",
    );

    // Sprinting selects `0.9f` and skips `getFluidFallingAdjustedMovement` entirely.
    let sprint = travel_4d_step(
        EntityFluidKind::Water,
        [0.5, 0.0, 0.5],
        [0.0; 3],
        0.0,
        LivingTravelContext {
            sprinting: true,
            ..water
        },
    );
    travel_4d_close(
        sprint.vel,
        [0.45, 0.0, 0.45],
        "sprint slow-down 0.9f, no falling adjust",
    );

    // DOLPHINS_GRACE replaces the slow-down outright.
    let dolphins = travel_4d_step(
        EntityFluidKind::Water,
        [0.5, 0.0, 0.5],
        [0.0; 3],
        0.0,
        LivingTravelContext {
            dolphins_grace: true,
            ..water
        },
    );
    travel_4d_close(dolphins.vel, [0.48, -0.005, 0.48], "dolphins grace 0.96f");

    // `moveRelative(0.02F, input)` at yaw 0 pushes +Z: the impulse is `0.02`, and the vertical
    // drag turns a zero vertical into `-0.005` (the branch adds no upward kick of its own).
    let swim = travel_4d_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [0.0, 0.0, 1.0],
        0.0,
        water,
    );
    travel_4d_close(swim.vel, [0.0, -0.005, 0.016], "liquid swim impulse 0.02");
    travel_4d_close(
        swim.moved,
        [0.0, 0.0, 0.02],
        "impulse reaches Entity.move undamped",
    );

    // Terminal sink: each tick is `0.8 * v - 0.005`, so the sequence converges on `-0.025`.
    let mut v = [0.0, 0.0, 0.0];
    for _ in 0..40 {
        v = travel_4d_step(EntityFluidKind::Water, v, [0.0; 3], 0.0, water).vel;
    }
    assert!(
        (v[1] + 0.025).abs() < 1e-4,
        "water terminal sink must converge on -0.025, got {}",
        v[1]
    );
}

#[test]
fn travel_contract_4d_water_movement_efficiency_blends_slow_down() {
    // `btn.a` offsets 115–178: `h = WATER_MOVEMENT_EFFICIENCY`, halved while airborne;
    // `f += (0.54600006f - f) * h` and `g += (speed - g) * h` with `g` starting at `0.02f`.
    let grounded = travel_4d_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [1.0, 0.0, 0.0],
        0.0,
        LivingTravelContext {
            on_ground: true,
            water_movement_efficiency: 1.0,
            speed: 0.1,
            ..LivingTravelContext::default()
        },
    );
    travel_4d_close(
        grounded.vel,
        [0.054600006, -0.005, 0.0],
        "efficiency slow-down 0.54600006f",
    );

    // Airborne halves `h`, so the blend stops halfway: `g = 0.06`, `f = 0.67300003`.
    let airborne = travel_4d_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [1.0, 0.0, 0.0],
        0.0,
        LivingTravelContext {
            on_ground: false,
            water_movement_efficiency: 1.0,
            speed: 0.1,
            ..LivingTravelContext::default()
        },
    );
    travel_4d_close(
        airborne.vel,
        [0.040380001, -0.005, 0.0],
        "airborne efficiency halves h",
    );
}

#[test]
fn travel_contract_4d_water_jump_threshold_and_input_vector_rotation() {
    // `Entity.getFluidJumpThreshold()` (`bsr.di()`): `eyeHeight < 0.4F ? 0.0 : 0.4`.
    assert_eq!(fluid_jump_threshold(0.35), 0.0, "cat eye height 0.35");
    assert_eq!(fluid_jump_threshold(0.39), 0.0);
    assert_eq!(
        fluid_jump_threshold(0.4),
        0.4,
        "0.4 is not below the threshold"
    );
    assert_eq!(fluid_jump_threshold(0.644), 0.4, "chicken eye height 0.644");
    assert_eq!(fluid_jump_threshold(2.55), 0.4);

    // `Entity.getInputVector`: zero below `1.0E-7`, normalized above unit length, rotated by yaw.
    travel_4d_close(
        fluid_input_vector([1.0e-4, 0.0, 0.0], 0.02, 0.0),
        [0.0; 3],
        "tiny input is zero",
    );
    travel_4d_close(
        fluid_input_vector([0.0, 0.0, 1.0], 0.02, 0.0),
        [0.0, 0.0, 0.02],
        "yaw 0 pushes +Z",
    );
    travel_4d_close(
        fluid_input_vector([0.0, 0.0, 1.0], 0.02, 90.0),
        [-0.02, 0.0, 0.0],
        "yaw 90 turns +Z into -X",
    );
    travel_4d_close(
        fluid_input_vector([3.0, 0.0, 4.0], 0.02, 0.0),
        [0.012, 0.0, 0.016],
        "length 5 input normalizes to unit",
    );
    travel_4d_close(
        fluid_input_vector([0.5, 0.0, 0.0], 0.02, 0.0),
        [0.01, 0.0, 0.0],
        "sub-unit input keeps its length",
    );
}

#[test]
fn travel_contract_4d_lava_drag_and_vertical_sinking() {
    // `btn.a` offsets 353–561: `getFluidHeight(LAVA) <= getFluidJumpThreshold()` selects
    // `multiply(0.5, 0.8F, 0.5)` + falling adjustment; above it, `scale(0.5)`. Either way
    // `if (d != 0.0) add(0.0, -d / 4.0, 0.0)` => `-0.02` at gravity `0.08`.
    let lava = LivingTravelContext {
        on_ground: true,
        falling: true,
        fluid_height: 0.3,
        jump_threshold: 0.4,
        ..LivingTravelContext::default()
    };

    let shallow = travel_4d_step(EntityFluidKind::Lava, [0.4, 0.0, 0.4], [0.0; 3], 0.0, lava);
    travel_4d_close(
        shallow.vel,
        [0.2, -0.025, 0.2],
        "lava 0.5 drag, 0.8F vertical, -0.02 sink",
    );

    // Above the jump threshold the whole vector is `scale(0.5)`, vertical included.
    let deep = travel_4d_step(
        EntityFluidKind::Lava,
        [0.4, -0.2, 0.0],
        [0.0; 3],
        0.0,
        LivingTravelContext {
            fluid_height: 0.5,
            ..lava
        },
    );
    travel_4d_close(
        deep.vel,
        [0.2, -0.12, 0.0],
        "deep lava scale(0.5) then -0.02",
    );

    // Zero gravity drops the `-0.02` term and also short-circuits the falling adjustment,
    // so the vertical is the plain `0.8F` drag: `-0.2 * 0.8F`.
    // `if (d != 0.0) deltaMovement = deltaMovement.add(0.0, -d / 4.0, 0.0)`.
    let weightless = travel_4d_step(
        EntityFluidKind::Lava,
        [0.4, -0.2, 0.0],
        [0.0; 3],
        0.0,
        LivingTravelContext {
            gravity: 0.0,
            ..lava
        },
    );
    travel_4d_close(weightless.vel, [0.2, -0.16, 0.0], "zero gravity skips -d/4");

    // Terminal lava sink is `0.8 * v - 0.005 - 0.02`, converging on `-0.125`.
    let mut v = [0.0, 0.0, 0.0];
    for _ in 0..60 {
        v = travel_4d_step(EntityFluidKind::Lava, v, [0.0; 3], 0.0, lava).vel;
    }
    assert!(
        (v[1] + 0.125).abs() < 1e-4,
        "lava terminal sink must converge on -0.125, got {}",
        v[1]
    );
}

#[test]
fn travel_contract_4d_fluid_falling_adjusted_movement_gravity_and_clamp() {
    // `btn.a(DZLexc;)Lexc;` offsets 0–100.
    travel_4d_close(
        fluid_falling_adjusted_movement(0.08, true, [1.0, 0.0, 2.0], false),
        [1.0, -0.005, 2.0],
        "d / 16 at gravity 0.08",
    );
    // Zero gravity and sprinting both return the vector untouched (offsets 0–12).
    assert_eq!(
        fluid_falling_adjusted_movement(0.0, true, [0.0, 1.0, 0.0], false),
        [0.0, 1.0, 0.0],
        "zero gravity returns the vector"
    );
    assert_eq!(
        fluid_falling_adjusted_movement(0.08, true, [0.0, 1.0, 0.0], true),
        [0.0, 1.0, 0.0],
        "sprinting returns the vector"
    );
    // The `-0.003` terminal frame needs a gravity whose `d / 16` sits away from the `0.005`
    // probe: at `0.01` (SLOW_FALLING) a velocity of `0.0015` satisfies both predicates.
    travel_4d_close(
        fluid_falling_adjusted_movement(0.01, true, [0.0, 0.0015, 0.0], false),
        [0.0, -0.003, 0.0],
        "terminal frame -0.003",
    );
    // A rising entity is never clamped: `bl` false takes the `y - d / 16` arm.
    travel_4d_close(
        fluid_falling_adjusted_movement(0.01, false, [0.0, 0.0015, 0.0], false),
        [0.0, 0.000875, 0.0],
        "rising entity keeps the adjusted arm",
    );
}

#[test]
fn travel_contract_4d_horizontal_collision_lift_and_climbable() {
    // `btn.a` offsets 219–253 (climbable lift `0.2d`) and 292–347 (`isFree` escape lift `0.3f`).
    let free = |_p: [f64; 3]| true;
    let blocked = |_p: [f64; 3]| false;
    let water = LivingTravelContext {
        on_ground: true,
        falling: true,
        ..LivingTravelContext::default()
    };
    let mut collides = |_d: [f64; 3]| ([0.0, 0.0, 0.0], true);

    let lifted = travel_fluid_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [0.0; 3],
        0.0,
        water,
        &mut collides,
        &free,
    );
    travel_4d_close(
        lifted.vel,
        [0.0, 0.30000001192092896, 0.0],
        "isFree escape lift 0.3f",
    );

    let mut collides = |_d: [f64; 3]| ([0.0, 0.0, 0.0], true);
    let not_free = travel_fluid_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [0.0; 3],
        0.0,
        water,
        &mut collides,
        &blocked,
    );
    travel_4d_close(
        not_free.vel,
        [0.0, -0.005, 0.0],
        "obstructed probe keeps the sink",
    );

    // Climbing replaces `y` with `0.2d` before the drag.
    let mut collides = |_d: [f64; 3]| ([0.0, 0.0, 0.0], true);
    let climbing = travel_fluid_step(
        EntityFluidKind::Water,
        [0.0; 3],
        [0.0; 3],
        0.0,
        LivingTravelContext {
            on_climbable: true,
            ..water
        },
        &mut collides,
        &blocked,
    );
    travel_4d_close(
        climbing.vel,
        [0.0, 0.155_000_002_384_185_8, 0.0],
        "climbable lift 0.2d then 0.8f",
    );
}

#[test]
fn travel_contract_4d_lava_push_scale_dimension() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `Entity.bm()` (`bsr.bm()`, offsets 9–35): `dimensionType().ultraWarm() ? 0.007 :
    // 0.0023333333333333335`. The ultra-warm dimension is the one with the larger push.
    assert_eq!(fluid_push_scale(EntityFluidKind::Water, false), 0.014);
    assert_eq!(
        fluid_push_scale(EntityFluidKind::Water, true),
        0.014,
        "water push is dimension independent (`bsr.bn()` = 0.014)"
    );
    assert_eq!(
        fluid_push_scale(EntityFluidKind::Lava, true),
        0.007,
        "ultraWarm (Nether) lava push is 0.007"
    );
    assert_eq!(
        fluid_push_scale(EntityFluidKind::Lava, false),
        0.0023333333333333335,
        "temperate (Overworld) lava push is 0.0023333333333333335"
    );
    // The owner flag reaches the scale, so wiring a dimension is one assignment.
    set_level_ultra_warm(true);
    assert!(level_ultra_warm());
    assert_eq!(
        fluid_push_scale(EntityFluidKind::Lava, level_ultra_warm()),
        0.007
    );
    set_level_ultra_warm(false);
    assert!(!level_ultra_warm());
    assert_eq!(
        fluid_push_scale(EntityFluidKind::Lava, level_ultra_warm()),
        0.0023333333333333335
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn travel_contract_4d_mob_tick_water_and_lava_sink_without_fall_damage() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    let _fixture = Travel4dWorld::take();
    set_level_ultra_warm(false); // Overworld: dimension_type/overworld.json ultra_warm=false
    let stone = name_to_state("stone").unwrap();
    let lava = name_to_state("lava").unwrap();

    // Deep water column under a spider (1.4 x 0.9, eye 0.65) and a lava pocket under a blaze
    // (fire immune, so lava contact damage cannot be confused with the sink). The fixture stays
    // inside the origin chunk on purpose: `worldgen::Gen` keeps a 128-entry FIFO of chunk columns
    // and this binary runs with the generator enabled, so a fixture that pulls its own chunks
    // pushes the columns the rest of the suite reads out of that cache and the next test pays to
    // rebuild them.
    for y in 60..=64 {
        set_block(2, y, 2, 80);
    }
    set_block(2, 59, 2, stone);
    for y in 58..=59 {
        set_block(6, y, 6, lava);
    }
    set_block(6, 57, 6, stone);

    // Only the client's position matters here: it makes the chunk hot and keeps `cls` non-empty.
    let (dummy, _rx) = client_pair();
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![Arc::new(dummy)];

    let spider = test_mob(9501, 100, (2.5, 64.0, 2.5), 16.0);
    let blaze = test_mob(9502, 8, (6.5, 59.5, 6.5), 20.0);
    mobs()
        .lock()
        .unwrap()
        .extend([spider.clone(), blaze.clone()]);
    refresh_hot();

    TICK.store(server_ticks(10), Ordering::Relaxed);
    WORLD_TIME.store(6000, Ordering::Relaxed);
    // `mobs()` and the hot set are process-global and the other `mob_tick` fixtures in this
    // binary take and replace them, so a parallel test can empty either between two of these
    // ticks. Re-assert both rather than read a shorter loop as a sink rate.
    for _ in 0..80 {
        {
            let mut ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
            for m in [&spider, &blaze] {
                if !ms.iter().any(|x| x.eid == m.eid) {
                    ms.push(m.clone());
                }
            }
        }
        refresh_hot();
        mob_tick();
    }

    let (sx, sy, sz, _, _) = *spider.pos.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        sy < 63.0 && sy > 61.5,
        "spider must sink in water at the getFluidFallingAdjustedMovement rate, got y={sy}"
    );
    assert!(
        (sx - 2.5).abs() < 0.1 && (sz - 2.5).abs() < 0.1,
        "still water has no current: no horizontal drift expected, got ({sx}, {sz})"
    );
    assert_eq!(
        *spider.hp.lock().unwrap_or_else(|e| e.into_inner()),
        16.0,
        "descending through water must not charge fall damage"
    );
    assert_ne!(
        *spider.vel.lock().unwrap_or_else(|e| e.into_inner()),
        [0.0; 3],
        "travel keeps a fluid velocity"
    );

    let (_, by, _, _, _) = *blaze.pos.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        (by - 58.0).abs() < 1e-2,
        "blaze must sink to the lava floor at the travel rate, got y={by}"
    );
    assert_eq!(
        *blaze.hp.lock().unwrap_or_else(|e| e.into_inner()),
        20.0,
        "fire-immune blaze takes no lava damage; the sink itself is not damage"
    );

    // A mob must not be snapped by `mob_snap_y` while it is in a fluid: travel owns the vertical
    // motion. The lava case needs a mob with no support below, or the `mob_has_support` arm of the
    // same guard answers first and the assertion would pass without the lava arm existing.
    let mut water_snap = *spider.pos.lock().unwrap_or_else(|e| e.into_inner());
    let before = water_snap.1;
    crate::sky_tower_parity_tests::mob_snap_y(&spider, &mut water_snap);
    assert_eq!(
        water_snap.1, before,
        "mob_snap_y must defer water to travel"
    );

    set_block(6, 57, 6, 0);
    for y in 50..=57 {
        set_block(6, y, 6, lava);
    }
    let (bx, by, bz, _, _) = *blaze.pos.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        !mob_has_support_dim(DimId::Overworld, blaze.etype, bx, by, bz),
        "the lava pocket must have no floor, or the support arm hides the lava arm"
    );
    let mut lava_snap = *blaze.pos.lock().unwrap_or_else(|e| e.into_inner());
    crate::sky_tower_parity_tests::mob_snap_y(&blaze, &mut lava_snap);
    assert_eq!(
        lava_snap.1, by,
        "mob_snap_y must defer a lava mob to travel instead of lifting it out of the pocket"
    );

    // Leaving the fluid clears the stored deltaMovement (the non-fluid branch's friction). A
    // high, dry column keeps this independent of whatever another test did to the overlay.
    let dry = test_mob(9503, 8, (6.5, 120.0, 6.5), 20.0);
    *dry.vel.lock().unwrap_or_else(|e| e.into_inner()) = [0.0, -0.025, 0.0];
    let mut dry_pos = *dry.pos.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        mob_fluid_travel_tick(&dry, &mut dry_pos).is_none(),
        "a mob in neither fluid must not take a fluid travel step"
    );
    assert_eq!(
        *dry.vel.lock().unwrap_or_else(|e| e.into_inner()),
        [0.0; 3],
        "a mob in neither fluid must have its fluid velocity cleared"
    );
}

/// M3 P2b: the section store is keyed by `(DimId, cx, cz)`, so streaming a second
/// dimension cannot overwrite an Overworld chunk at the same coordinates. A patch goes
/// through `Arc::make_mut` and must leave the wire clean flag false even when reverted.
#[test]
fn section_store_is_dimension_keyed_and_patch_dirties_wire() {
    let _guard = world_guard();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();

    // Exclusive chunk coordinates: the store is a process global shared with other tests.
    let (cx, cz) = (31_003i32, 31_003i32);
    let sy = 0; // a valid section index in all three dimensions
    let mk = |st: u32| std::sync::Arc::new(PalettedSection::single(st, false, false));
    publish_section(DimId::Overworld, cx, cz, sy, mk(1));
    publish_section(DimId::Nether, cx, cz, sy, mk(2));
    publish_section(DimId::End, cx, cz, sy, mk(3));

    for (dim, want) in [
        (DimId::Overworld, 1u32),
        (DimId::Nether, 2u32),
        (DimId::End, 3u32),
    ] {
        let sec = stored_section(dim, cx, cz, sy).expect("published section");
        assert_eq!(sec.get(0), want, "{dim:?} read the wrong section");
        assert!(sec.is_clean_wire(), "{dim:?} section should start wire-clean");
        assert_eq!(take_published(dim, cx, cz, sy).unwrap().get(0), want);
    }

    // Each dimension has its own window: Overworld starts at -64 with 24 sections,
    // Nether/End at 0 with 16. `section_index` stays the Overworld convenience wrapper.
    assert_eq!(section_index_dim(DimId::Overworld, MIN_Y), Some(0));
    assert_eq!(section_index_dim(DimId::Overworld, MIN_Y + 16), Some(1));
    assert_eq!(section_index_dim(DimId::Overworld, MIN_Y + 384), None);
    assert_eq!(section_index_dim(DimId::Nether, 0), Some(0));
    assert_eq!(section_index_dim(DimId::Nether, 240), Some(15));
    assert_eq!(section_index_dim(DimId::Nether, 256), None);
    assert_eq!(section_index_dim(DimId::End, 0), Some(0));
    assert_eq!(section_index(MIN_Y), Some(0));

    // Patch one cell in one dimension only; edit + revert keeps the cells but loses the
    // "clean wire" guarantee because `set()` never reclaims the temporary palette entry.
    let (x, y, z) = (cx * 16 + 5, sy + 3, cz * 16 + 7);
    let idx = (((y & 15) as usize) << 8) | (((z & 15) as usize) << 4) | ((x & 15) as usize);
    let original = stored_section(DimId::Nether, cx, cz, sy).unwrap().get(idx);
    let other = if original == 1 { 2 } else { 1 };
    store_patch(DimId::Nether, x, y, z, other);
    store_patch(DimId::Nether, x, y, z, original);

    let patched = stored_section(DimId::Nether, cx, cz, sy).unwrap();
    assert_eq!(patched.get(idx), original, "revert must restore the cell");
    assert!(!patched.is_clean_wire(), "an edited section is no longer wire-clean");
    assert_eq!(stored_state(DimId::Nether, x, y, z), Some(original));
    assert_eq!(
        stored_section(DimId::Overworld, cx, cz, sy).unwrap().get(idx),
        1,
        "Nether patch leaked into Overworld"
    );
    assert_eq!(
        stored_section(DimId::End, cx, cz, sy).unwrap().get(idx),
        3,
        "Nether patch leaked into End"
    );
    assert!(stored_section(DimId::Overworld, cx, cz, sy).unwrap().is_clean_wire());
}

/// M3 P2b: the two section-encode paths `chunk_data_opt` chooses between must produce
/// byte-identical wire *and* the same generated emitter list in the same order. The
/// zero-repack path writes the packed palette directly when the stored section is clean
/// and hidden-free; the fallback unpacks it and calls `section_encode_into`. An edit +
/// revert restores every cell but leaves `is_clean_wire() == false`, which is exactly the
/// condition that forces the fallback. Kept deterministic (no worldgen) because the
/// feature layer's population order makes two full deliveries of the same bytes differ.
#[test]
fn chunk_data_opt_zero_repack_matches_legacy_wire_and_gen_sources() {
    let _guard = crate::world_guard();
    let Some(reg) = breg() else {
        return;
    };
    let biomes: [i64; 64] = std::array::from_fn(|i| (i % 7) as i64);
    let emitter = (0..2000u32)
        .find(|&st| reg.luminance_of(st) > 0 && !is_hidden(st))
        .expect("a non-hidden luminous block state");

    let mut states = [0u32; 4096];
    for (idx, st) in [
        (0usize, 1u32),
        (17, 2),
        (100, emitter),
        (257, emitter),
        (2000, 3),
        (4095, emitter),
    ] {
        states[idx] = st;
    }
    let clean = pack_section(&states);
    assert!(clean.is_clean_wire());
    assert!(!clean.has_hidden(), "the test needs a hidden-free section");
    assert!(clean.any_palette_entry(|st| reg.luminance_of(st) > 0));

    // The delivery path records generated emitters in exact (ly, lz, lx) order.
    let origin = (32i32, -64i32, -16i32);
    let record = |states: &[u32; 4096]| -> Vec<((i32, i32, i32), u8)> {
        let mut out = Vec::new();
        for ly in 0..16 {
            for lz in 0..16 {
                for lx in 0..16 {
                    let gen = states[(ly << 8) | (lz << 4) | lx];
                    let lum = reg.luminance_of(gen);
                    if lum > 0 {
                        out.push((
                            (
                                origin.0 + lx as i32,
                                origin.1 + ly as i32,
                                origin.2 + lz as i32,
                            ),
                            lum,
                        ));
                    }
                }
            }
        }
        out
    };

    // Zero-repack path: write straight from the packed palette, then take the
    // palette-gated emitter scan only when the section actually has an emitter.
    let mut clean_wire = Vec::new();
    let mut clean_sources: Vec<((i32, i32, i32), u8)> = Vec::new();
    clean.write_wire(&biomes, &mut clean_wire);
    if clean.any_palette_entry(|st| reg.luminance_of(st) > 0) {
        let mut unpacked = [0u32; 4096];
        clean.unpack_into(&mut unpacked);
        clean_sources = record(&unpacked);
    }
    assert_eq!(clean_sources.len(), 3, "the fixture needs three emitters");

    // Fallback path: a temporary state grows the palette, reverting restores every cell
    // but leaves the wire dirty, and the legacy encoder writes the unpacked states.
    let mut dirty = clean.clone();
    let is_opaque = |st: u32| reg.opacity_of(st) == 15;
    let is_hid = |st: u32| is_hidden(st);
    dirty.set(100, 4242, &is_opaque, &is_hid);
    dirty.set(100, states[100], &is_opaque, &is_hid);
    assert!(!dirty.is_clean_wire());
    let mut arr = [0u32; 4096];
    dirty.unpack_into(&mut arr);
    assert_eq!(arr, states, "revert must restore every cell");

    let mut legacy_wire = Vec::new();
    section_encode_into(&mut legacy_wire, &arr, &biomes);
    let legacy_sources = record(&arr);

    assert_eq!(clean_wire, legacy_wire, "zero-repack wire is not byte-identical");
    assert_eq!(clean_sources, legacy_sources, "GenSources order/content differs");

    // No emitters: `any_palette_entry` skips the scan and both paths record nothing,
    // yet the wire is still identical.
    let plain = [1u32; 4096];
    let plain_sec = pack_section(&plain);
    assert!(!plain_sec.any_palette_entry(|st| reg.luminance_of(st) > 0));
    let mut plain_wire = Vec::new();
    plain_sec.write_wire(&biomes, &mut plain_wire);
    assert_eq!(plain_wire, section_encode(&plain, &biomes));
}

/// The O(1) `opacity_windowed` shortcut returns a constant for `Empty`/`Opaque` sections;
/// this pins the invariant that makes that exact: those classes really are uniform 0 / 15
/// under the pinned block registry's `opacity_of`.
#[test]
fn section_light_class_answers_are_exactly_uniform_opacity() {
    let _guard = crate::world_guard();
    let Some(reg) = breg() else {
        return;
    };
    let air = pack_section(&[0u32; 4096]);
    assert_eq!(air.light_class(), SectionLightClass::Empty);
    assert!(air.any_palette_entry(|st| reg.opacity_of(st) == 0));
    assert!(!air.any_palette_entry(|st| reg.opacity_of(st) == 15));

    let solid = (0..2000u32)
        .find(|&st| reg.opacity_of(st) == 15)
        .expect("an opaque block state");
    let opaque = pack_section(&[solid; 4096]);
    assert_eq!(opaque.light_class(), SectionLightClass::Opaque);
    assert!(opaque.any_palette_entry(|st| reg.opacity_of(st) == 15));
    assert!(!opaque.any_palette_entry(|st| reg.opacity_of(st) == 0));

    let mut mixed = [0u32; 4096];
    mixed[123] = solid;
    let mixed = pack_section(&mixed);
    assert_eq!(mixed.light_class(), SectionLightClass::Mixed);
    assert_eq!(reg.opacity_of(mixed.get(123)), 15);
    assert_eq!(reg.opacity_of(mixed.get(0)), 0);
}

// ---------- P2-3-S3: three-dimension chunk and light construction ----------
//
// These tests parse the bytes a client receives, not an intermediate helper's return value:
// the section count, the two light masks and the length of each light list are properties of
// the protocol-767 packet itself. They install all three generators, so each runs in its own
// process (`isolated_world_test`) — a generator left installed would change later tick tests.

fn s3_take<'a>(b: &mut &'a [u8], n: usize) -> &'a [u8] {
    assert!(b.len() >= n, "packet truncated: wanted {n}, left {}", b.len());
    let (head, tail) = b.split_at(n);
    *b = tail;
    head
}

fn s3_varint(b: &mut &[u8]) -> usize {
    read_varint(b).expect("packet varint") as usize
}

/// A protocol-767 palette: one bits byte, then either a single value and a zero-length data
/// list (bits 0), a local palette followed by packed words, or packed words only (direct).
fn s3_skip_palette(b: &mut &[u8], max_local_bits: usize) {
    let bits = s3_take(b, 1)[0] as usize;
    if bits == 0 {
        s3_varint(b); // the one palette value
        s3_varint(b); // zero data words
        return;
    }
    if bits > max_local_bits {
        let words = s3_varint(b);
        s3_take(b, words * 8);
        return;
    }
    let distinct = s3_varint(b);
    for _ in 0..distinct {
        s3_varint(b);
    }
    let words = s3_varint(b);
    s3_take(b, words * 8);
}

fn s3_skip_section(b: &mut &[u8]) {
    s3_take(b, 2); // non-air count
    s3_skip_palette(b, 8); // block states, 15 bits means direct
    s3_skip_palette(b, 3); // quart biomes, 6 bits means direct
}

fn s3_skip_nbt(b: &mut &[u8], id: u8) {
    match id {
        0 => {}
        1 => {
            s3_take(b, 1);
        }
        2 => {
            s3_take(b, 2);
        }
        3 | 5 => {
            s3_take(b, 4);
        }
        4 | 6 => {
            s3_take(b, 8);
        }
        7 => {
            let n = i32::from_be_bytes(s3_take(b, 4).try_into().unwrap());
            assert!(n >= 0);
            s3_take(b, n as usize);
        }
        8 => {
            let n = u16::from_be_bytes(s3_take(b, 2).try_into().unwrap());
            s3_take(b, n as usize);
        }
        9 => {
            let element = s3_take(b, 1)[0];
            let n = i32::from_be_bytes(s3_take(b, 4).try_into().unwrap());
            assert!(n >= 0);
            for _ in 0..n {
                s3_skip_nbt(b, element);
            }
        }
        10 => loop {
            let id = s3_take(b, 1)[0];
            if id == 0 {
                break;
            }
            let n = u16::from_be_bytes(s3_take(b, 2).try_into().unwrap());
            s3_take(b, n as usize);
            s3_skip_nbt(b, id);
        },
        11 => {
            let n = i32::from_be_bytes(s3_take(b, 4).try_into().unwrap());
            assert!(n >= 0);
            s3_take(b, (n as usize) * 4);
        }
        12 => {
            let n = i32::from_be_bytes(s3_take(b, 4).try_into().unwrap());
            assert!(n >= 0);
            s3_take(b, (n as usize) * 8);
        }
        _ => panic!("unknown NBT tag {id}"),
    }
}

struct S3Packet {
    heightmap_first: i32,
    sections: usize,
    sky_mask: i64,
    block_mask: i64,
    sky_arrays: usize,
    block_arrays: usize,
}

/// Parse `map_chunk`'s payload: x/z, anonymous heightmaps NBT, the chunk's section list,
/// block entities, then the `write_light_arrays` tail.
fn s3_parse_map_chunk(bytes: &[u8]) -> S3Packet {
    let mut b = bytes;
    s3_take(&mut b, 8); // chunk x and z
    assert_eq!(s3_take(&mut b, 1)[0], 10, "heightmaps compound");
    assert_eq!(s3_take(&mut b, 1)[0], 12, "MOTION_BLOCKING is a long array");
    let name_len = u16::from_be_bytes(s3_take(&mut b, 2).try_into().unwrap()) as usize;
    assert_eq!(s3_take(&mut b, name_len), b"MOTION_BLOCKING");
    let longs = i32::from_be_bytes(s3_take(&mut b, 4).try_into().unwrap());
    assert_eq!(longs, 37);
    let mut first = 0i32;
    for i in 0..longs as usize {
        let value = i64::from_be_bytes(s3_take(&mut b, 8).try_into().unwrap());
        if i == 0 {
            first = (value & 0x1ff) as i32; // column 0 occupies bits 0..9
        }
    }
    assert_eq!(s3_take(&mut b, 1)[0], 12, "WORLD_SURFACE is a long array");
    let ws_name_len = u16::from_be_bytes(s3_take(&mut b, 2).try_into().unwrap()) as usize;
    assert_eq!(s3_take(&mut b, ws_name_len), b"WORLD_SURFACE");
    let ws_longs = i32::from_be_bytes(s3_take(&mut b, 4).try_into().unwrap());
    assert_eq!(ws_longs, 37);
    s3_take(&mut b, (ws_longs as usize) * 8);
    assert_eq!(s3_take(&mut b, 1)[0], 0, "end of heightmaps compound");

    let data_len = s3_varint(&mut b);
    let mut data = s3_take(&mut b, data_len);
    let mut sections = 0;
    while !data.is_empty() {
        s3_skip_section(&mut data);
        sections += 1;
    }
    let entities = s3_varint(&mut b);
    for _ in 0..entities {
        s3_take(&mut b, 3); // packed x/z and the y short
        s3_varint(&mut b); // block entity type
        // `NbtIo.writeTag` output: TAG_End alone for the empty compound,
        // a typed root otherwise — read the tag byte, then skip its payload.
        let tag = s3_take(&mut b, 1)[0];
        s3_skip_nbt(&mut b, tag);
    }

    // Four bitsets: sky, block, empty sky, empty block. Each is zero or one long here.
    let mut masks = [0i64; 4];
    for m in &mut masks {
        let longs = s3_varint(&mut b);
        assert!(longs <= 1, "a light mask is at most one long");
        if longs == 1 {
            *m = i64::from_be_bytes(s3_take(&mut b, 8).try_into().unwrap());
        }
    }
    let [sky_lit, block_lit, sky_empty, block_empty] = masks;
    assert_eq!(sky_lit & sky_empty, 0, "a sky section is lit or empty, not both");
    assert_eq!(block_lit & block_empty, 0, "a block section is lit or empty, not both");
    // All-zero sections travel in the empty masks; together they cover every section.
    let sky_mask = sky_lit | sky_empty;
    let block_mask = block_lit | block_empty;
    let sky_arrays = s3_varint(&mut b);
    assert_eq!(sky_arrays, sky_lit.count_ones() as usize, "one array per lit sky section");
    for _ in 0..sky_arrays {
        assert_eq!(s3_varint(&mut b), 2048);
        s3_take(&mut b, 2048);
    }
    let block_arrays = s3_varint(&mut b);
    assert_eq!(block_arrays, block_lit.count_ones() as usize, "one array per lit block section");
    for _ in 0..block_arrays {
        assert_eq!(s3_varint(&mut b), 2048);
        s3_take(&mut b, 2048);
    }
    assert!(b.is_empty(), "light tail left {} bytes", b.len());
    S3Packet {
        heightmap_first: first,
        sections,
        sky_mask,
        block_mask,
        sky_arrays,
        block_arrays,
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn p2_3_s3_nether_and_end_chunk_packets_emit_16_sections_and_zero_sky_mask() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    assert!(
        worldgen::init_dim(DimId::Nether, 0, crate::name_to_state),
        "nether"
    );
    assert!(
        worldgen::init_dim(DimId::End, 0, crate::name_to_state),
        "end"
    );

    // (dimension, block sections, sky mask override, min_y)
    let cases = [
        (DimId::Overworld, 24, None, -64),
        (DimId::Nether, 16, Some(0), 0),
        (DimId::End, 16, Some(0), 0),
    ];
    for (dim, sections, sky_mask_override, min_y) in cases {
        let mut gen: GenSources = HashMap::new();
        let packet = s3_parse_map_chunk(&map_chunk(0, 0, dim, &mut gen));
        assert_eq!(
            packet.sections, sections,
            "{dim:?}: block section count in the chunk packet"
        );
        // MOTION_BLOCKING is stored relative to this dimension's min_y, not -64.
        let cols = worldgen::chunk_cols_dim(dim, 0, 0).unwrap_or_else(|| panic!("{dim:?}: columns"));
        let top = cols.wtop(0, 0) + 1;
        assert_eq!(
            packet.heightmap_first,
            (top - min_y).max(0),
            "{dim:?}: heightmap column 0 (top {top}, min_y {min_y})"
        );
        let top_block_y = compute_world_surface_chunk(dim, 0, 0)
            .iter()
            .map(|&h| i32::from(h))
            .max()
            .unwrap_or(dim.min_y());
        let window = light_window_sections(dim, top_block_y) as i64;
        let window_mask = (1i64 << window) - 1;
        let sky_mask = sky_mask_override.unwrap_or(window_mask);
        assert_eq!(packet.sky_mask, sky_mask, "{dim:?}: skyLightMask");
        assert_eq!(packet.block_mask, window_mask, "{dim:?}: blockLightMask");
        // Arrays are sent only for sections with light; the rest are in the empty masks.
        assert!(packet.sky_arrays <= window as usize, "{dim:?}: sky light arrays");
        assert!(packet.block_arrays <= window as usize, "{dim:?}: block light arrays");
    }
    assert_eq!(worldgen::active_dim(), DimId::Overworld);
}

#[cfg(megu_vanilla_data)]
#[test]
fn p2_3_s3_nether_and_end_block_light_anchors_at_light_min_y_minus_16() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    assert!(worldgen::init_dim(DimId::Nether, 0, crate::name_to_state));
    assert!(worldgen::init_dim(DimId::End, 0, crate::name_to_state));
    let glowstone = name_to_state("glowstone").expect("glowstone in the pinned registry");
    let ow_band_keys = op_bands()
        .map
        .keys()
        .iter()
        .filter(|k| k.0 == DimId::Overworld)
        .count();
    let ow_section_keys = section_store()
        .map
        .keys()
        .iter()
        .filter(|k| k.0 == DimId::Overworld)
        .count();

    // The light section a y lands in is (y - light_min_y)/16. For the Overworld that is
    // (32 + 80)/16 = 7; the Nether anchors at -16, so the same y lands in section 3.
    for (dim, y, expected_section) in [(DimId::Nether, 32, 3usize), (DimId::End, 64, 5)] {
        let (x, z) = (8, 8);
        set_block_dim(dim, x, y, z, glowstone);
        // Carve the six neighbours to air so the spread has somewhere to go: a glowstone
        // embedded in solid netherrack legitimately lights nothing outside itself.
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            set_block_dim(dim, x + dx, y + dy, z + dz, 0);
        }
        let gen = GenSources::new();
        let sections = block_light_sections_dim(dim, 0, 0, &gen);
        assert_eq!(
            sections.len(),
            dim.light_sections(),
            "{dim:?}: block light array count"
        );
        let nibble = |secs: &[[u8; 2048]], (x, y, z): (i32, i32, i32)| -> i32 {
            let rel = y - dim.light_min_y();
            if rel < 0 || rel >= (dim.light_sections() as i32) * 16 {
                return 0;
            }
            let rel = rel as usize;
            let lx = (x & 15) as usize;
            let lz = (z & 15) as usize;
            i32::from((secs[rel / 16][(rel & 15) * 128 + lz * 8 + lx / 2] >> ((lx & 1) * 4)) & 15)
        };
        let anchored = ((y - dim.light_min_y()) / 16) as usize;
        assert_eq!(anchored, expected_section, "{dim:?}: light section anchor");
        assert_eq!(nibble(&sections, (x, y, z)), 15, "{dim:?}: source brightness");
        assert!(
            nibble(&sections, (x + 1, y, z)) > 0,
            "{dim:?}: light reaches a neighbour cell"
        );
        // An Overworld light pass must not see a Nether/End overlay at the same coordinates.
        let overworld = block_light_sections(0, 0, &gen);
        assert_eq!(
            nibble(&overworld, (x, y, z)),
            0,
            "{dim:?}: its edit lit an Overworld cell"
        );
    }
    assert_eq!(
        op_bands()
            .map
            .keys()
            .iter()
            .filter(|k| k.0 == DimId::Overworld)
            .count(),
        ow_band_keys,
        "a non-Overworld edit changed the Overworld band cache"
    );
    assert_eq!(
        section_store()
            .map
            .keys()
            .iter()
            .filter(|k| k.0 == DimId::Overworld)
            .count(),
        ow_section_keys,
        "a non-Overworld edit changed the Overworld section store"
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn p2_3_s3_chunk_caches_isolate_dimensions_on_same_coords() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    assert!(worldgen::init_dim(DimId::Nether, 0, crate::name_to_state));
    assert!(worldgen::init_dim(DimId::End, 0, crate::name_to_state));
    let stone = name_to_state("stone").expect("stone in the pinned registry");
    let torch = name_to_state("torch").expect("torch in the pinned registry");
    let mut gen: GenSources = HashMap::new();
    let (x, y, z) = (8, 70, 8);

    // The same (0,0) chunk is served three times back to back. Every derived cache must keep
    // one slot per dimension, including the thread-local CELL_SOURCE a light pass holds.
    chunk_data(0, 0, DimId::Overworld, &mut gen);
    set_block(x, y, z, stone);
    let ow_state = stored_state(DimId::Overworld, x, y, z);
    let ow_band = band_state_dim(DimId::Overworld, x, y, z);
    assert_eq!(ow_state, Some(stone), "Overworld store holds its own edit");
    assert_eq!(opacity_windowed_dim(DimId::Overworld, x, y, z), 15);

    chunk_data(0, 0, DimId::Nether, &mut gen);
    set_block_dim(DimId::Nether, x, y, z, torch);
    assert_eq!(
        stored_state(DimId::Overworld, x, y, z),
        ow_state,
        "Nether delivery overwrote the Overworld section store"
    );
    assert_eq!(
        band_state_dim(DimId::Overworld, x, y, z),
        ow_band,
        "Nether delivery overwrote the Overworld band"
    );
    assert_eq!(stored_state(DimId::Nether, x, y, z), Some(torch));
    assert_eq!(opacity_windowed_dim(DimId::Nether, x, y, z), 0);
    // Band coverage is per-dimension: pick a row the Nether's own band spans, then require
    // its write to land there and nowhere in the Overworld's band.
    let (nlo, nhi) = band_range(DimId::Nether, 0, 0).expect("Nether band");
    let by = nlo.min(nhi);
    assert!(by < nhi, "the Nether band has at least two rows");
    set_block_dim(DimId::Nether, x, by, z, torch);
    assert_eq!(
        band_state_dim(DimId::Nether, x, by, z),
        Some(torch),
        "the Nether band must hold the Nether edit, not the Overworld cell"
    );
    assert_eq!(opacity_windowed_dim(DimId::Overworld, x, y, z), 15);
    assert_eq!(opacity_windowed_dim(DimId::Nether, x, y, z), 0);

    chunk_data(0, 0, DimId::End, &mut gen);
    set_block_dim(DimId::End, x, y, z, torch);
    assert_eq!(stored_state(DimId::Overworld, x, y, z), ow_state);
    assert_eq!(stored_state(DimId::Nether, x, y, z), Some(torch));
    assert_eq!(stored_state(DimId::End, x, y, z), Some(torch));
    assert_eq!(opacity_windowed_dim(DimId::Overworld, x, y, z), 15);
    assert_eq!(opacity_windowed_dim(DimId::End, x, y, z), 0);

    let store = section_store();
    for (dim, sections) in [
        (DimId::Overworld, 24),
        (DimId::Nether, 16),
        (DimId::End, 16),
    ] {
        let key = (dim, 0, 0);
        let slots = store
            .map
            .read(&key)
            .get(&key)
            .cloned()
            .unwrap_or_else(|| panic!("{dim:?}: no section store slot at (0,0)"));
        assert_eq!(slots.len(), sections, "{dim:?}: section store window");
    }
}

// ---------- P2-3-S4: cross-dimension client flow ----------
fn s4_varint(b: &[u8], p: &mut usize) -> i64 {
    let mut v = 0i64;
    let mut shift = 0;
    for _ in 0..5 {
        let byte = b[*p];
        *p += 1;
        v |= i64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return v;
        }
        shift += 7;
    }
    panic!("oversized varint");
}
fn s4_str(b: &[u8], p: &mut usize) -> String {
    let n = s4_varint(b, p) as usize;
    let s = String::from_utf8(b[*p..*p + n].to_vec()).unwrap();
    *p += n;
    s
}
/// The spawn-info struct shared by 0x2b and 0x47: (wire dimension_type id, dimension name).
fn s4_spawn_info(b: &[u8], p: &mut usize) -> (i64, String) {
    let id = s4_varint(b, p);
    let name = s4_str(b, p);
    *p += 8; // seed
    for _ in 0..4 {
        *p += 1;
    } // gamemode, prev, is_debug, is_flat
    if b[*p] != 0 {
        *p += 1;
        s4_str(b, p); // death dimension
        *p += 8;
    } else {
        *p += 1;
    }
    s4_varint(b, p); // portal cooldown
    (id, name)
}

#[test]
fn p2_3_s4_dimension_type_wire_ids_come_from_the_pinned_registry() {
    let _guard = crate::world_guard();
    // The blob must be readable from the crate root: the ids are derived from it, not
    // hard-coded, so a regenerated registry with a different order changes the wire id.
    assert!(std::path::Path::new("config_packets.bin").exists());
    let parsed = parse_dim_type_wire_ids().expect("dimension_type registry in config_packets.bin");
    assert_eq!(parsed, [0, 3, 2]);
    assert_eq!(dim_type_wire_id(DimId::Overworld), 0);
    assert_eq!(dim_type_wire_id(DimId::Nether), 3);
    assert_eq!(dim_type_wire_id(DimId::End), 2);
    // The wire id is NOT the internal slot index: Nether is slot 1 but wire id 3.
    assert_ne!(dim_type_wire_id(DimId::Nether), DimId::Nether.index() as i32);
}

#[test]
fn p2_3_s4_join_game_declares_all_three_dimensions_and_names_spawn_dim() {
    let _guard = crate::world_guard();
    for (dim, id, name) in [
        (DimId::Overworld, 0, "minecraft:overworld"),
        (DimId::Nether, 3, "minecraft:the_nether"),
        (DimId::End, 2, "minecraft:the_end"),
    ] {
        let bytes = join_game(dim, 1, 41);
        let mut p = 0;
        let eid = i32::from_be_bytes(bytes[..4].try_into().unwrap()); // entity id
        assert_eq!(eid, 41);
        p += 4;
        assert_eq!(bytes[p], 0);
        p += 1; // hardcore
        let count = s4_varint(&bytes, &mut p);
        assert_eq!(count, 3, "every reachable dimension must be declared");
        let mut names = Vec::new();
        for _ in 0..count {
            names.push(s4_str(&bytes, &mut p));
        }
        assert_eq!(
            names,
            vec![
                "minecraft:overworld",
                "minecraft:the_nether",
                "minecraft:the_end"
            ]
        );
        s4_varint(&bytes, &mut p); // max players
        s4_varint(&bytes, &mut p); // view distance
        s4_varint(&bytes, &mut p); // simulation distance
        p += 3; // reduced debug, respawn screen, limited crafting
        assert_eq!(s4_spawn_info(&bytes, &mut p), (id, name.to_string()));
        assert_eq!(bytes[p], 0); // secure chat off
        p += 1;
        assert_eq!(p, bytes.len(), "join_game left trailing bytes");
    }
}

#[cfg(megu_vanilla_data)]
#[test]
fn p2_3_s4_switch_client_dimension_emits_respawn_clears_chunks_and_syncs_position() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    assert!(
        worldgen::init_dim(DimId::Nether, 0, crate::name_to_state),
        "nether"
    );

    let (client, mut receiver) = client_pair();
    *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
    *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (7.5, 70.0, 9.5, 10.0, 20.0, true);
    client.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(4242);
    client.chunks.lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    client.gen_sources.lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0), Vec::new());
    let client = Arc::new(client);
    // A far-away chunk proves the whole window was dropped, not just the centre.
    client.chunks.lock().unwrap_or_else(|e| e.into_inner()).insert((90, 90));

    switch_client_dimension(&client, DimId::Nether, (100.5, 32.0, 200.5, 30.0, 40.0), 0);

    assert_eq!(*client.dim.lock().unwrap_or_else(|e| e.into_inner()), DimId::Nether);
    assert!(client.seen.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert!(!client.chunks.lock().unwrap_or_else(|e| e.into_inner()).contains(&(90, 90)));
    let p = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!((p.0, p.1, p.2, p.3, p.4), (100.5, 32.0, 200.5, 30.0, 40.0));

    let mut packets = Vec::new();
    let stream_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        while let Some((id, body)) = read_packet(&mut receiver, Instant::now() + Duration::from_millis(20)) {
            packets.push((id, body));
        }
        if packets.iter().any(|(id, _)| *id == 0x27) || Instant::now() >= stream_deadline {
            break;
        }
        chunk_send_for_client(&client, false);
        std::thread::sleep(Duration::from_millis(10));
    }
    let ids: Vec<i64> = packets.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&0x42), "old-world entities must be removed: {ids:?}");
    // The client drops its own chunk map on 0x47. If the server kept the old set it would
    // answer with 0x21 unloads for chunks the client no longer holds — a protocol error.
    assert!(!ids.contains(&0x21), "the old window must be cleared, not unloaded: {ids:?}");
    let respawn = packets.iter().find(|(id, _)| *id == 0x47).map(|(_, b)| b).unwrap();
    let mut p = 0;
    assert_eq!(s4_spawn_info(respawn, &mut p), (3, "minecraft:the_nether".to_string()));
    assert_eq!(respawn[p], 0x03, "data_kept must be 3");
    assert_eq!(p + 1, respawn.len());
    assert!(ids.contains(&0x22), "Game Event 13 must be sent: {ids:?}");
    assert!(ids.contains(&0x40), "authoritative position sync must be sent: {ids:?}");
    assert!(ids.contains(&0x27), "the new dimension's chunks must stream: {ids:?}");
}

#[test]
fn p2_3_s4_portal_scaling_clamps_y_and_the_arrival_guard_blocks_bounce() {
    assert!(is_nether_portal_state(5864) && is_nether_portal_state(5865));
    assert!(is_end_portal_state(7406));
    assert!(!is_nether_portal_state(7406));
    // 1:8 horizontal scaling in both directions, with the y clamped to the destination window.
    assert_eq!(
        nether_portal_target(DimId::Overworld, 100, 40, 80),
        Some((DimId::Nether, 12, 40, 10))
    );
    assert_eq!(
        nether_portal_target(DimId::Nether, 12, 40, 10),
        Some((DimId::Overworld, 96, 40, 80))
    );
    assert_eq!(
        nether_portal_target(DimId::Overworld, 8, 500, 8),
        Some((DimId::Nether, 1, 115, 1))
    );
    assert_eq!(nether_portal_target(DimId::End, 0, 0, 0), None);
}

#[test]
fn p2_3_s4_logout_persists_the_clients_live_dimension() {
    let (client, _rx) = client_pair();
    *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (12.5, 64.0, 48.5, 90.0, -10.0, true);
    *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::End;
    let (dim, x, y, z, yaw, pitch) = client_dim_pos(&client);
    assert_eq!(dim, DimId::End, "the saved dimension is the live one");
    assert_eq!((x, y, z, yaw, pitch), (12.5, 64.0, 48.5, 90.0, -10.0));
    *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
    assert_eq!(client_dim_pos(&client).0, DimId::Nether);
}

#[test]
fn p2_3_s4_broadcast_chunk_dim_filters_other_dimensions() {
    let _guard = world_guard();
    // Two clients holding the same column in different dimensions: only the one in the
    // edited dimension may receive the block delta.
    let (ow, mut ow_rx) = client_pair();
    let (ne, mut ne_rx) = client_pair();
    *ne.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
    ow.chunks.lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    ne.chunks.lock().unwrap_or_else(|e| e.into_inner()).insert((0, 0));
    let (ow, ne) = (Arc::new(ow), Arc::new(ne));
    let saved = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
    clients().lock().unwrap_or_else(|e| e.into_inner()).extend([ow.clone(), ne.clone()]);

    broadcast_chunk_dim(DimId::Nether, 0, 0, |_c| (0x49, vec![1, 2, 3]));

    let mut ne_ids = Vec::new();
    while let Some((id, _)) = read_packet(&mut ne_rx, Instant::now() + Duration::from_secs(1)) {
        ne_ids.push(id);
    }
    let mut ow_ids = Vec::new();
    while let Some((id, _)) = read_packet(&mut ow_rx, Instant::now() + Duration::from_secs(1)) {
        ow_ids.push(id);
    }
    *clients().lock().unwrap_or_else(|e| e.into_inner()) = saved;

    assert!(ne_ids.contains(&0x49), "the Nether holder must see the edit: {ne_ids:?}");
    assert!(!ow_ids.contains(&0x49), "the Overworld holder must not: {ow_ids:?}");
}

#[cfg(megu_vanilla_data)]
#[test]
fn m3_p5_map_chunk_cache_hit_and_invalidation() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    let dim = DimId::Overworld;
    let (cx, cz) = (0, 0);
    let mut gen: GenSources = GenSources::new();
    clear_chunk_caches_for_tests();
    let p1 = map_chunk(cx, cz, dim, &mut gen);
    let mut gen2: GenSources = GenSources::new();
    let p2 = map_chunk(cx, cz, dim, &mut gen2);
    assert_eq!(
        p1, p2,
        "repeated map_chunk at the same version must be a cache hit"
    );
    assert_eq!(
        gen2.get(&(cx, cz)),
        gen.get(&(cx, cz)),
        "cache hit must populate caller GenSources with the chunk's own emitters"
    );
    let v0 = chunk_version_dim(dim, cx, cz);
    let stone = name_to_state("stone").expect("stone in the pinned registry");
    // Write a state that differs from the generated one, so the payload moves.
    let cur = block_at_dim(dim, 8, 70, 8);
    let st = if cur == stone { 12958 } else { stone };
    assert_ne!(st, cur);
    set_block_dim(dim, 8, 70, 8, st);
    assert_ne!(
        chunk_version_dim(dim, cx, cz),
        v0,
        "set_block_dim must move the chunk version"
    );
    let p3 = map_chunk(cx, cz, dim, &mut gen);
    assert_ne!(
        p3, p1,
        "a block edit must invalidate the cached map_chunk payload"
    );
    // A torch placed on the border of neighbor chunk (1, 0) changes block light in (0, 0)
    // without moving (0, 0)'s own version; the 3x3 version tuple must invalidate the cache.
    // Touch (1, 0) before capturing the baseline so both snapshots share identical neighbor
    // feature state and differ strictly by the placed torch.
    let torch = name_to_state("torch").expect("torch in the pinned registry");
    let nb_y = height_at_dim(dim, 16, 8) + 2;
    let nb_cur = block_at_dim(dim, 16, nb_y, 8);
    let _ = map_chunk(cx + 1, cz, dim, &mut gen);
    clear_chunk_caches_for_tests();
    let p3_base = map_chunk(cx, cz, dim, &mut gen);
    set_block_dim(dim, 16, nb_y, 8, torch);
    let p3_nb = map_chunk(cx, cz, dim, &mut gen);
    assert_ne!(
        p3_nb, p3_base,
        "a neighbor-chunk light edit must invalidate the cached map_chunk payload"
    );
    set_block_dim(dim, 16, nb_y, 8, nb_cur);
    let p3_restored = map_chunk(cx, cz, dim, &mut gen);
    assert_eq!(
        p3_restored, p3_base,
        "restoring the neighbor cell must restore the payload"
    );
    // A sign edit goes through the sign registry without moving the version; the
    // per-call signature must catch it.
    let key: SignKey = (dim, 8, 70, 8, 1);
    {
        let mut sg = signs().lock().unwrap_or_else(|e| e.into_inner());
        let mut lines: SignLines = Default::default();
        lines[0] = "hello".to_string();
        sg.insert(key, lines);
    }
    let p4 = map_chunk(cx, cz, dim, &mut gen);
    assert_ne!(
        p4, p3_restored,
        "a sign edit must invalidate the cached map_chunk payload"
    );
    signs().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    set_block_dim(dim, 8, 70, 8, cur);
    clear_chunk_caches_for_tests();
    let p5 = map_chunk(cx, cz, dim, &mut gen);
    let p6 = map_chunk(cx, cz, dim, &mut gen);
    assert_eq!(p5, p6, "a cleared cache rebuilds the same payload");
}

/// The section-store snapshot inside `sky_floors_dim` must answer what the per-cell
/// `opacity` callback answered: identical `[i32; 256]` on a chunk whose sections and
/// band were installed by a real delivery, with overlay edits spread across every
/// read regime — inside a published section/band row (write-through), high above the
/// surface where only the overlay answers, and a surface block carved back to air.
#[cfg(megu_vanilla_data)]
#[test]
fn perf_sky_floors_fast_matches_reference_cell_for_cell() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    let dim = DimId::Overworld;
    let (cx, cz) = (0, 0);
    clear_chunk_caches_for_tests();
    // Deliver the chunk: the section store and the opacity band are populated the
    // way a real stream leaves them, not hand-built.
    let mut gen: GenSources = GenSources::new();
    let _ = map_chunk(cx, cz, dim, &mut gen);

    let stone = name_to_state("stone").expect("stone in the pinned registry");
    let surface = height_at_dim(dim, 8, 8);
    // A placed block above the terrain top but inside the band's reach — the
    // write-through patch on the published section/band is what both paths read.
    set_block_dim(dim, 8, surface + 2, 8, stone);
    // Far above the band and above the published surface sections: only the edit
    // overlay can answer this cell, so a snapshot that dropped it would break here.
    set_block_dim(dim, 8, dim.min_y() + dim.height() - 3, 8, stone);
    // A surface block carved to air: the floor must descend through the patched
    // section, not stop at the stale generated terrain.
    let dug_y = height_at_dim(dim, 4, 5) - 1;
    set_block_dim(dim, 4, dug_y, 5, 0);

    let op = |x: i32, y: i32, z: i32| light_block_windowed_dim(dim, x, y, z);

    // Reference: the same function with the snapshot disabled — every cell resolves
    // through the live section-store/band/overlay/worldgen chain, exactly as before
    // this change.
    SKY_FLOORS_SNAPSHOT_CELLS.store(0, Ordering::Relaxed);
    let gen_scans_before = SKY_FLOORS_GEN_SCANS.load(Ordering::Relaxed);
    SKY_FLOORS_NO_SNAPSHOT.store(true, Ordering::Relaxed);
    let reference = sky_floors_dim(dim, cx, cz, &op);
    SKY_FLOORS_NO_SNAPSHOT.store(false, Ordering::Relaxed);
    assert_eq!(
        SKY_FLOORS_SNAPSHOT_CELLS.load(Ordering::Relaxed),
        0,
        "the reference pass must not have read the snapshot"
    );
    assert_eq!(
        SKY_FLOORS_GEN_SCANS.load(Ordering::Relaxed),
        gen_scans_before,
        "the reference pass must keep paying the per-cell chain, not the one-lock scan"
    );

    // Drop only the floors memo: the section store and band the fast path reads
    // stay exactly as the delivery and the edits left them.
    sky_floors_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .clear();

    let fast = sky_floors_dim(dim, cx, cz, &op);
    assert_eq!(
        fast, reference,
        "the snapshot scan must produce the per-cell scan's floors cell for cell"
    );
    assert!(
        SKY_FLOORS_SNAPSHOT_CELLS.load(Ordering::Relaxed) > 0,
        "the snapshot must have settled cells for the fast path to be on test"
    );
    assert_eq!(
        SKY_FLOORS_GEN_SCANS.load(Ordering::Relaxed),
        gen_scans_before,
        "a streamed chunk's sections settle every cell — no generator lock needed"
    );

    // A neighbour that was never streamed has no published sections: the scan
    // resolves every cell from the generator, and it must do so under a single
    // lock while still answering exactly the per-cell chain's floors.
    let (ucx, ucz) = (4, 4);
    // Prime it first: the scan's own block reads populate the chunk's feature
    // layer as a side effect, which raises the start bound a later call scans
    // from. Prime so both passes share the bound and the populated cells —
    // only the lock shape is on test here.
    let _ = sky_floors_dim(dim, ucx, ucz, &op);
    sky_floors_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .clear();
    let gen_scans_before = SKY_FLOORS_GEN_SCANS.load(Ordering::Relaxed);
    let gen_cells_before = SKY_FLOORS_GEN_CELLS.load(Ordering::Relaxed);
    SKY_FLOORS_NO_SNAPSHOT.store(true, Ordering::Relaxed);
    let reference = sky_floors_dim(dim, ucx, ucz, &op);
    SKY_FLOORS_NO_SNAPSHOT.store(false, Ordering::Relaxed);
    sky_floors_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .clear();
    let fast = sky_floors_dim(dim, ucx, ucz, &op);
    assert_eq!(
        fast, reference,
        "the one-lock scan must produce the per-cell scan's floors cell for cell"
    );
    assert_eq!(
        SKY_FLOORS_GEN_SCANS.load(Ordering::Relaxed),
        gen_scans_before + 1,
        "an unstreamed chunk must take the generator lock once for the whole scan"
    );
    assert!(
        SKY_FLOORS_GEN_CELLS.load(Ordering::Relaxed) > gen_cells_before,
        "the unstreamed scan must have resolved cells against the generator"
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn p2_c_uniform_sections_emitters_match_cell_by_cell() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    crate::test_support::require_vanilla_data();
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    assert!(worldgen::enabled(), "worldgen must be loaded");
    let reg = crate::block_registry::breg().expect("block registry");
    let dim = DimId::Overworld;
    let (cx, cz) = (7, -3);
    let mut gen: GenSources = GenSources::new();

    // The same `hmax` `chunk_data_opt` computes: sections with `sy > hmax + 8`
    // take the bare-air fast path and push no emitters (worldgen loaded).
    let mut hmax = i32::MIN;
    for lz in 0..16i32 {
        for lx in 0..16i32 {
            hmax = hmax.max(height_at_dim(dim, cx * 16 + lx, cz * 16 + lz));
        }
    }
    let sections = dim.sections();
    let min_y = dim.min_y();

    // Publish `sec` for every section of the chunk and run the production encode
    // (`chunk_data`): the emit list lands in `gen`.
    let mut run = |sec: std::sync::Arc<PalettedSection>| -> Vec<((i32, i32, i32), u8)> {
        for sec_idx in 0..sections {
            publish_section(dim, cx, cz, sec_idx * 16 + min_y, sec.clone());
        }
        let _ = chunk_data(cx, cz, dim, &mut gen);
        gen.get(&(cx, cz)).cloned().unwrap_or_default()
    };

    let torch = name_to_state("torch").expect("torch in the pinned registry");
    let lum = reg.luminance_of(torch);
    assert!(lum > 0, "torch must be a light-emitting state");

    // Uniform sections (`Single`): the fast path and the cell-by-cell reference
    // must agree exactly, in order and in value.
    for (st, expect) in [
        (
            torch,
            {
                let mut want = Vec::new();
                for sec_idx in 0..sections {
                    let sy = sec_idx * 16 + min_y;
                    if sy > hmax + 8 {
                        continue;
                    }
                    for ly in 0..16i32 {
                        for lz in 0..16usize {
                            for lx in 0..16usize {
                                want.push((
                                    (cx * 16 + lx as i32, sy + ly, cz * 16 + lz as i32),
                                    lum,
                                ));
                            }
                        }
                    }
                }
                want
            },
        ),
        (name_to_state("stone").expect("stone"), Vec::new()),
        (name_to_state("netherrack").expect("netherrack"), Vec::new()),
        (0, Vec::new()),
    ] {
        let states = [st; 4096];
        let sec = PalettedSection::pack(&states, &|_| false, &|_| false);
        assert_eq!(sec.uniform_state(), Some(st), "uniform_state on st={st}");
        assert_eq!(
            run(std::sync::Arc::new(sec)),
            expect,
            "emitters for st={st}"
        );
    }

    // Mixed section: `uniform_state` is None, the cell-by-cell path runs, and the
    // emit list still matches the cell-by-cell reference of the same states.
    let mut mixed = [name_to_state("stone").expect("stone"); 4096];
    for (idx, state) in mixed.iter_mut().enumerate() {
        if idx % 3 == 0 {
            *state = torch;
        }
    }
    let sec = PalettedSection::pack(&mixed, &|_| false, &|_| false);
    assert_eq!(sec.uniform_state(), None);
    let mut want = Vec::new();
    for sec_idx in 0..sections {
        let sy = sec_idx * 16 + min_y;
        if sy > hmax + 8 {
            continue;
        }
        for ly in 0..16usize {
            for lz in 0..16usize {
                for lx in 0..16usize {
                    let lum = reg.luminance_of(mixed[(ly << 8) | (lz << 4) | lx]);
                    if lum > 0 {
                        want.push((
                            (cx * 16 + lx as i32, sy + ly as i32, cz * 16 + lz as i32),
                            lum,
                        ));
                    }
                }
            }
        }
    }
    assert_eq!(run(std::sync::Arc::new(sec)), want);
}
#[test]
fn sign_edit_distance_uses_eight_block_squared_limit() {
    assert!(crate::sign_edit_in_range((0.5, 64.5, 0.5), 8, 64, 0));
    assert!(!crate::sign_edit_in_range((0.5, 64.5, 0.5), 9, 64, 0));
}

/// The observable per-mob state `mob_tick` is allowed to change, in `mobs()`
/// order. `Instant` fields (`hurt_at`, `last_hit`) are wall-clock and excluded;
/// everything else must be bit-identical between a serial run and a parallel
/// run of the same fixture.
type MobObs = (i32, i64, [f64; 5], f32, i32, i32, i32, i32, Option<u64>, [f64; 3]);
fn mob_tick_observables() -> Vec<MobObs> {
    let mut out: Vec<MobObs> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|m| {
            let p = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
            (
                m.eid,
                m.etype,
                [p.0, p.1, p.2, f64::from(p.3), f64::from(p.4)],
                *m.hp.lock().unwrap_or_else(|e| e.into_inner()),
                *m.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()),
                *m.air.lock().unwrap_or_else(|e| e.into_inner()),
                *m.love.lock().unwrap_or_else(|e| e.into_inner()),
                *m.fuse.lock().unwrap_or_else(|e| e.into_inner()),
                *m.last_hurt_tick.lock().unwrap_or_else(|e| e.into_inner()),
                *m.vel.lock().unwrap_or_else(|e| e.into_inner()),
            )
        })
        .collect();
    out.sort_by_key(|m| m.0);
    out
}

fn world_overlay_observables() -> Vec<(DimChunkKey, u32, u32)> {
    let mut out = Vec::new();
    for (key, cells) in world().read_all().iter() {
        for (cell, state) in cells {
            out.push((*key, *cell, *state));
        }
    }
    out.sort();
    out
}

/// H9/H10/H11 regression: the worker-pool path must leave a world that is
/// bit-identical to the serial path — same mob positions/hp/timers, same block
/// writes, same xp drops, same AI-state map, same RNG position — while
/// `TICKPAR_COMPUTED` proves the plans really were produced off the tick
/// thread. Every mob in the fixture exercises a different plan field: the pig
/// and blaze take fluid travel, the zombie targets (attackable pick + LOS ray +
/// melee), the enderman exercises the stare scan, the wolf takes the pet
/// teleport, the sheared sheep reads the block below, and the cow reads the
/// tempting item off the player's hand.
#[test]
fn tick_parallel_mob_tick_matches_serial_observably() {
    let _guard = world_guard();
    crate::test_support::require_vanilla_data();
    set_level_ultra_warm(false);

    type RunObs = (
        Vec<MobObs>,
        Vec<(DimChunkKey, u32, u32)>,
        Vec<(i32, f64, f64, f64, i16, i32)>,
        usize,
        Vec<i32>,
        Vec<u64>,
    );
    let run = |parallel: bool| -> RunObs {
        let _fixture = Travel4dWorld::take();
        // Same starting stores, same seed, same eid counter — anything not
        // reset here is either untouched by mob_tick or covered by the fixture.
        LIVE_MOB_AI.with(|ai| ai.borrow_mut().clear());
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        w1_live_mob_ai()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        live_mob_projectiles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        w1_evoker_fangs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        mob_custom_names()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        mob_can_pick_up_loot_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        mob_meta_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // The sound state is keyed by eid and the eid counter rewinds to 9000
        // for every run: an inherited ambient countdown or step accumulator
        // fires on a different tick than a fresh one, and the firing draws
        // rng — the parallel/serial streams diverge without a reset.
        mob_sound_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        sitting_cats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        xps().lock().unwrap_or_else(|e| e.into_inner()).clear();
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        NEXT_EID.store(9_000, Ordering::Relaxed);
        world_rng::seed(0x5EED_5EED);
        DIFFICULTY.store(2, Ordering::Relaxed);
        RAINING.store(0, Ordering::Relaxed);
        TICK.store(server_ticks(10), Ordering::Relaxed);
        WORLD_TIME.store(14000, Ordering::Relaxed);
        crate::tick_workers::set_parallel_override(Some(parallel));

        let grass = name_to_state("grass_block").unwrap();
        let lava = name_to_state("lava").unwrap();
        for x in 0..24 {
            for z in 0..24 {
                set_block(x, 63, z, grass);
            }
        }
        for y in 64..=66 {
            set_block(2, y, 2, 80); // water column
        }
        set_block(12, 64, 12, lava);

        let (dummy, _rx) = client_pair();
        // Facing +x, toward the enderman: yaw -90 makes the look vector +x.
        *dummy.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (8.5, 64.0, 8.5, -90.0, 0.0, true);
        dummy
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (name_to_item("wheat").unwrap(), 1, Vec::new()));
        let client = Arc::new(dummy);
        *clients().lock().unwrap_or_else(|e| e.into_inner()) = vec![client.clone()];

        let fixture: Vec<Arc<Mob>> = vec![
            test_mob(9_101, 22, (6.5, 64.0, 6.5), 10.0), // cow, tempted by wheat
            test_mob(9_102, 87, (9.5, 64.0, 9.5), 8.0),  // sheep on grass
            test_mob(9_103, 124, (11.5, 64.0, 10.5), 20.0), // zombie targets player
            test_mob(9_104, 33, (20.5, 64.0, 8.5), 40.0),   // enderman in look cone
            test_mob(9_105, 8, (12.5, 65.0, 12.5), 20.0),   // blaze in lava
            test_mob(9_106, 122, (24.5, 64.0, 24.5), 8.0),  // wolf, owner >12 away
            test_mob(9_107, 19, (2.5, 65.0, 2.5), 10.0),    // pig in water
        ];
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(fixture.iter().cloned());
        let mut wolf_state = LiveMobState::new(122);
        if let Some(MobBehaviorState::Wolf(pet)) = &mut wolf_state.behavior {
            pet.owner = Some(client.uuid);
            pet.sitting = false;
        }
        live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(9_106, wolf_state);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(9_102);
        refresh_hot();

        let mut tick_rng = Vec::new();
        for _ in 0..12 {
            mob_tick();
            tick_rng.push(world_rng::saved_state());
        }

        let xp_obs: Vec<(i32, f64, f64, f64, i16, i32)> = xps()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|x| (x.eid, x.x, x.y, x.z, x.val, x.age))
            .collect();
        let state_keys: Vec<i32> = {
            let mut keys: Vec<i32> = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .copied()
                .collect();
            keys.sort_unstable();
            keys
        };
        (
            mob_tick_observables(),
            world_overlay_observables(),
            xp_obs,
            drops().lock().unwrap_or_else(|e| e.into_inner()).len(),
            state_keys,
            tick_rng,
        )
    };

    let serial = run(false);
    // A concurrent test's `set_block`/world activation bumps the world epoch
    // and can stale one whole batch — the window is dispatch→commit per tick,
    // so one unlucky collision must not flake the proof. If plans still never
    // commit fresh across four runs (48 ticks), that is a real regression.
    let mut attempts = 0;
    let (parallel, computed_delta, fresh_delta) = loop {
        let c0 = crate::tick_workers::TICKPAR_COMPUTED.load(Ordering::Relaxed);
        let f0 = crate::tick_workers::TICKPAR_FRESH.load(Ordering::Relaxed);
        let parallel = run(true);
        let cd = crate::tick_workers::TICKPAR_COMPUTED.load(Ordering::Relaxed) - c0;
        let fd = crate::tick_workers::TICKPAR_FRESH.load(Ordering::Relaxed) - f0;
        attempts += 1;
        if (cd > 0 && fd > 0) || attempts >= 4 {
            break (parallel, cd, fd);
        }
    };
    crate::tick_workers::set_parallel_override(None);

    for (tick, (serial_state, parallel_state)) in serial.5.iter().zip(&parallel.5).enumerate() {
        assert_eq!(
            serial_state, parallel_state,
            "rng state first diverges after tick {tick}"
        );
    }
    assert_eq!(
        serial, parallel,
        "parallel mob_tick diverged from serial observables"
    );
    assert!(
        computed_delta > 0,
        "no plans were computed on the worker pool — the parallel path did not run"
    );
    assert!(
        fresh_delta > 0,
        "no worker plan was consumed — commits never trusted a plan"
    );
}

// ---------- W4-SERVER-FARMLAND-RANDOMTICK-CAULDRON ----------
//
// Vanilla owners: `FarmBlock` (`div`) randomTick/fallOn/canSurvive,
// `ServerChunkCache`/`DistanceManager` 128-block random-tick range,
// `ServerLevel.tickPrecipitation` (`aqu.a(jd)`) freeze + `handlePrecipitation`.

fn w4_moisture(reg: &crate::block_registry::BReg, st: u32) -> Option<u8> {
    reg.get_prop(st, "moisture").and_then(|v| v.parse().ok())
}

fn w4_farmland(reg: &crate::block_registry::BReg, moisture: u8) -> u32 {
    reg.with_prop(
        reg.state_of("minecraft:farmland", None),
        "moisture",
        &moisture.to_string(),
    )
}

#[test]
fn farm_random_tick_hydrates_to_seven_inside_the_nine_by_two_by_nine_water_box() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let old_rain = RAINING.swap(0, Ordering::Relaxed);
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let water = reg.state_of("minecraft:water", None);
    let (x, y, z) = (320, 96, 320);

    // `isNearWater` box edge: dx=+4, dy=0 hydrates moisture 3 -> 7.
    set_block_dim(DimId::Overworld, x, y, z, w4_farmland(reg, 3));
    set_block_dim(DimId::Overworld, x + 4, y, z, water);
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)),
        Some(7),
        "water on the +x edge of the box must hydrate to 7"
    );

    // Water two blocks above the farmland (dy=+2) is outside the box.
    set_block_dim(DimId::Overworld, x + 4, y, z, air);
    set_block_dim(DimId::Overworld, x, y + 2, z, water);
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)),
        Some(6),
        "water at dy=+2 is outside the 9x2x9 box; moisture must dry instead"
    );

    // The top layer of the box (dy=+1, dx=-4) hydrates again.
    set_block_dim(DimId::Overworld, x, y + 2, z, air);
    set_block_dim(DimId::Overworld, x - 4, y + 1, z, water);
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)),
        Some(7),
        "water at dy=+1 inside the box must hydrate"
    );

    // Five blocks away horizontally is outside the box.
    set_block_dim(DimId::Overworld, x - 4, y + 1, z, air);
    set_block_dim(DimId::Overworld, x + 5, y, z, water);
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)),
        Some(6),
        "water at dx=5 is outside the box; moisture must dry"
    );
    set_block_dim(DimId::Overworld, x + 5, y, z, air);
    RAINING.store(old_rain, Ordering::Relaxed);
}

#[test]
fn farm_random_tick_dries_to_dirt_and_spares_crop_cover() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let old_rain = RAINING.swap(0, Ordering::Relaxed);
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let wheat = reg.state_of("minecraft:wheat", None);
    let (x, y, z) = (336, 96, 336);

    // No water, no rain, no crop: moisture 7 drains one step per tick and a
    // dry farmland turns to dirt on the tick after it reaches 0.
    set_block_dim(DimId::Overworld, x, y, z, w4_farmland(reg, 7));
    for expected in (0u8..=6).rev() {
        on_random_tick_dim(reg, DimId::Overworld, x, y, z);
        assert_eq!(
            w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)),
            Some(expected),
            "moisture must dry one step per random tick"
        );
    }
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
        "minecraft:dirt",
        "dry, crop-free farmland must turn to dirt"
    );

    // A crop in `minecraft:maintains_farmland` above pins moisture at 0.
    set_block_dim(DimId::Overworld, x, y, z, w4_farmland(reg, 0));
    set_block_dim(DimId::Overworld, x, y + 1, z, wheat);
    for _ in 0..3 {
        on_random_tick_dim(reg, DimId::Overworld, x, y, z);
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
            "minecraft:farmland",
            "farmland under a crop must never decay"
        );
        assert_eq!(w4_moisture(reg, block_at_dim(DimId::Overworld, x, y, z)), Some(0));
    }
    set_block_dim(DimId::Overworld, x, y + 1, z, air);

    // moisture=0 with no crop and no water decays on the first tick.
    on_random_tick_dim(reg, DimId::Overworld, x, y, z);
    assert_eq!(
        reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
        "minecraft:dirt"
    );
    RAINING.store(old_rain, Ordering::Relaxed);
}

#[test]
fn farm_fall_on_thresholds_match_the_vanilla_farmblock_bytecode() {
    // `div.a(dcw,dtc,jd,bsr,float)`: `random.nextFloat() < fallDistance - 0.5`,
    // the entity must be living, a player always qualifies while other mobs
    // need `mobGriefing`, and `width^2 * height > 0.512`.
    use crate::landing::eligible;
    // distance 1.0, random 0.5: 0.5 < 0.5 is false — the boundary is strict.
    assert!(!eligible(1.0, 0.5, true, true, true, 0.6, 1.8));
    assert!(eligible(1.0, 0.49, true, true, true, 0.6, 1.8));
    // A non-player mob needs mobGriefing; a player never does.
    assert!(!eligible(5.0, 0.0, true, false, false, 0.6, 1.8));
    assert!(eligible(5.0, 0.0, true, false, true, 0.6, 1.8));
    assert!(eligible(5.0, 0.0, true, true, false, 0.6, 1.8));
    // Hitbox gate: 0.6^2 * 0.5 = 0.18 <= 0.512 fails; 0.6^2 * 1.8 = 0.648 passes.
    assert!(!eligible(5.0, 0.0, true, true, true, 0.6, 0.5));
    assert!(eligible(5.0, 0.0, true, true, true, 0.6, 1.8));
    // Non-living entities never trample.
    assert!(!eligible(5.0, 0.0, false, true, true, 0.6, 1.8));
}

#[test]
fn farm_can_survive_rejects_solid_cover_but_keeps_gates_and_pistons() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let reg = crate::block_registry::breg().unwrap();
    let (x, y, z) = (352, 96, 352);
    set_block_dim(DimId::Overworld, x, y, z, w4_farmland(reg, 7));
    let above = |st: u32| {
        set_block_dim(DimId::Overworld, x, y + 1, z, st);
        farm_block_can_survive(reg, DimId::Overworld, x, y, z)
    };
    // Air and plants do not count as solid cover.
    assert!(above(reg.state_of("minecraft:air", None)));
    assert!(above(reg.state_of("minecraft:wheat", None)));
    // A fence gate and a piston head keep the soil viable (`dix`/`dsu`).
    assert!(above(reg.state_of("minecraft:oak_fence_gate", None)));
    assert!(above(reg.state_of("minecraft:piston_head", None)));
    // A plain solid block on top turns the farmland to dirt in vanilla.
    assert!(!above(reg.state_of("minecraft:stone", None)));
}

#[test]
fn chunk_in_random_tick_range_uses_the_vanilla_128_block_radius() {
    // Chunk (0,0) centre is (8,8); `euclideanDistanceSquared < 16384.0`.
    assert!(chunk_in_random_tick_range(0, 0, &[(8.0, 8.0, false)]));
    // 127.9 blocks out is inside; 128.0 exactly and 128.1 are outside.
    assert!(chunk_in_random_tick_range(0, 0, &[(8.0 + 127.9, 8.0, false)]));
    assert!(!chunk_in_random_tick_range(0, 0, &[(8.0 + 128.0, 8.0, false)]));
    assert!(!chunk_in_random_tick_range(0, 0, &[(8.0 + 128.1, 8.0, false)]));
    // Spectators never count, even standing on the centre.
    assert!(!chunk_in_random_tick_range(0, 0, &[(8.0, 8.0, true)]));
    // No players at all means no player-anchored ticking (forceload is the
    // caller's bypass, not this predicate's).
    assert!(!chunk_in_random_tick_range(0, 0, &[]));
    // One qualifying player is enough; the rest may be far or spectating.
    assert!(chunk_in_random_tick_range(
        0,
        0,
        &[(9000.0, 9000.0, false), (8.0, 8.0, false), (8.0, 8.0, true)]
    ));
}

#[test]
fn quiescent_chunk_tick_gates_random_ticks_by_player_distance_and_forceload() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let old_rain = RAINING.swap(0, Ordering::Relaxed);
    // Hot chunks (0,0) and (12,0); (10,0) is forceloaded only.
    set_test_region(HashSet::from([(0, 0), (12, 0)]), HashSet::new());
    forceloaded()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((10, 0));

    // No players: only the forceloaded chunk publishes, in every dimension.
    quiescent_chunk_tick();
    let chunks = quiescent_random_tick_chunks();
    assert!(chunks.contains(&(DimId::Overworld, 10, 0)));
    assert!(!chunks.contains(&(DimId::Overworld, 0, 0)));
    assert!(!chunks.contains(&(DimId::Overworld, 12, 0)));

    // A survival player at the (0,0) centre pulls that chunk in for the
    // Overworld; (12,0) stays out of range and other dimensions stay empty.
    let (client, _receiver) = client_pair();
    *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (8.5, 64.0, 8.5, 0.0, 0.0, true);
    *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
    *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    let client = Arc::new(client);
    clients().lock().unwrap_or_else(|e| e.into_inner()).push(client.clone());
    quiescent_chunk_tick();
    let chunks = quiescent_random_tick_chunks();
    assert!(chunks.contains(&(DimId::Overworld, 0, 0)));
    assert!(chunks.contains(&(DimId::Overworld, 10, 0)));
    assert!(!chunks.contains(&(DimId::Overworld, 12, 0)));
    assert!(!chunks.contains(&(DimId::Nether, 0, 0)));

    // The same position as a spectator anchors nothing.
    *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
    quiescent_chunk_tick();
    let chunks = quiescent_random_tick_chunks();
    assert!(!chunks.contains(&(DimId::Overworld, 0, 0)));
    assert!(chunks.contains(&(DimId::Overworld, 10, 0)));
    RAINING.store(old_rain, Ordering::Relaxed);
}

#[test]
fn precipitation_freeze_eval_requires_cold_light_and_an_open_water_edge() {
    // `Biome.shouldFreeze` (`ddw.a(dcz,jd)`): cold biome, block light < 10,
    // a water source block, and not all four horizontal neighbours water.
    let base = PrecipitationFreezeInput {
        cold_biome: true,
        block_light: 9,
        water_source_block: true,
        all_water_neighbors: false,
    };
    assert!(eval_precipitation_freeze(base));
    // Block light boundary: 9 freezes, 10 does not.
    assert!(eval_precipitation_freeze(PrecipitationFreezeInput { block_light: 9, ..base }));
    assert!(!eval_precipitation_freeze(PrecipitationFreezeInput { block_light: 10, ..base }));
    assert!(!eval_precipitation_freeze(PrecipitationFreezeInput { block_light: 15, ..base }));
    // Warm biome, non-source water and the deep-ocean exemption all refuse.
    assert!(!eval_precipitation_freeze(PrecipitationFreezeInput { cold_biome: false, ..base }));
    assert!(!eval_precipitation_freeze(PrecipitationFreezeInput {
        water_source_block: false,
        ..base
    }));
    assert!(!eval_precipitation_freeze(PrecipitationFreezeInput {
        all_water_neighbors: true,
        ..base
    }));
}

#[test]
fn precipitation_water_source_and_neighbor_scan_read_the_live_world() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let water = reg.state_of("minecraft:water", None);
    let stone = reg.state_of("minecraft:stone", None);
    let (x, y, z) = (368, 96, 368);

    // A source water block qualifies; air and stone do not.
    set_block_dim(DimId::Overworld, x, y, z, water);
    let st = block_at_dim(DimId::Overworld, x, y, z);
    assert!(precipitation_water_source(reg, st));
    set_block_dim(DimId::Overworld, x, y, z, air);
    assert!(!precipitation_water_source(reg, block_at_dim(DimId::Overworld, x, y, z)));
    set_block_dim(DimId::Overworld, x, y, z, stone);
    assert!(!precipitation_water_source(reg, block_at_dim(DimId::Overworld, x, y, z)));

    // Three water sides + one stone side is not the deep-ocean exemption.
    set_block_dim(DimId::Overworld, x, y, z, water);
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1)] {
        set_block_dim(DimId::Overworld, x + dx, y, z + dz, water);
    }
    set_block_dim(DimId::Overworld, x, y, z - 1, stone);
    assert!(!precipitation_all_water_neighbors(reg, DimId::Overworld, x, y, z));
    // All four water sides is.
    set_block_dim(DimId::Overworld, x, y, z - 1, water);
    assert!(precipitation_all_water_neighbors(reg, DimId::Overworld, x, y, z));
}

#[test]
fn precipitation_tick_at_fills_an_exposed_cauldron_in_rain_up_to_level_three() {
    let _guard = world_guard();
    let _snapshot = WorldSnapshot::take();
    crate::test_support::require_vanilla_data();
    let old_rain = RAINING.swap(100, Ordering::Relaxed);
    let reg = crate::block_registry::breg().unwrap();
    let cauldron = reg.state_of("minecraft:cauldron", None);
    // The surface cell below the motion-blocking heightmap is where
    // `handlePrecipitation` lands. `height_at_dim` is the procedural terrain
    // skin — placed blocks do not move it — so find a dry column and put the
    // cauldron on its surface block.
    let mut spot = None;
    'search: for dx in 0..8 {
        for dz in 0..8 {
            let (sx, sz) = (384 + dx * 16, 384 + dz * 16);
            let sy = precipitation_surface_y(reg, DimId::Overworld, sx, sz);
            let below = sy - 1;
            let st = block_at_dim(DimId::Overworld, sx, below, sz);
            if !precipitation_water_source(reg, st) && cauldron_state_of(reg, st).is_none() {
                spot = Some((sx, below, sz));
                break 'search;
            }
        }
    }
    let (x, y, z) = spot.expect("a dry surface column for the cauldron");
    set_block_dim(DimId::Overworld, x, y, z, cauldron);
    // `CauldronBlock.handlePrecipitation`: 1/20 per sample while raining;
    // loop until the fill chain reaches level 3 (cap is orders past the mean).
    let mut reached = CauldronState::Empty;
    for _ in 0..4000 {
        precipitation_tick_at(DimId::Overworld, x, z);
        let st = block_at_dim(DimId::Overworld, x, y, z);
        reached = cauldron_state_of(reg, st).unwrap();
        if reached == CauldronState::Water(3) {
            break;
        }
    }
    assert_eq!(
        reached,
        CauldronState::Water(3),
        "rain must fill an empty cauldron to water level 3"
    );
    // At level 3 the cauldron stays put however often it rains.
    for _ in 0..200 {
        precipitation_tick_at(DimId::Overworld, x, z);
    }
    assert_eq!(
        cauldron_state_of(reg, block_at_dim(DimId::Overworld, x, y, z)),
        Some(CauldronState::Water(3))
    );
    // No rain, no fill: a fresh empty cauldron under the same sky is untouched.
    RAINING.store(0, Ordering::Relaxed);
    let mut spot2 = None;
    'search2: for dx in 0..8 {
        for dz in 0..8 {
            let (sx, sz) = (416 + dx * 16, 416 + dz * 16);
            let sy = precipitation_surface_y(reg, DimId::Overworld, sx, sz);
            let below = sy - 1;
            let st = block_at_dim(DimId::Overworld, sx, below, sz);
            if !precipitation_water_source(reg, st) && cauldron_state_of(reg, st).is_none() {
                spot2 = Some((sx, below, sz));
                break 'search2;
            }
        }
    }
    let (x2, y2, z2) = spot2.expect("a dry surface column for the dry cauldron");
    set_block_dim(DimId::Overworld, x2, y2, z2, cauldron);
    for _ in 0..200 {
        precipitation_tick_at(DimId::Overworld, x2, z2);
    }
    assert_eq!(
        cauldron_state_of(reg, block_at_dim(DimId::Overworld, x2, y2, z2)),
        Some(CauldronState::Empty)
    );
    RAINING.store(old_rain, Ordering::Relaxed);
}

#[test]
fn cauldron_weather_fill_matches_handle_precipitation_chances_and_levels() {
    use CauldronPrecip::*;
    use CauldronState::*;
    // `shouldFill`: roll < 0.05 rain / < 0.10 snow; at the cap nothing grows.
    assert_eq!(cauldron_weather_fill(Empty, Rain, 0.049), Water(1));
    assert_eq!(cauldron_weather_fill(Empty, Rain, 0.05), Empty);
    assert_eq!(cauldron_weather_fill(Empty, Snow, 0.099), PowderSnow(1));
    assert_eq!(cauldron_weather_fill(Empty, Snow, 0.10), Empty);
    // Layered cauldrons only accept their own precipitation.
    assert_eq!(cauldron_weather_fill(Water(1), Rain, 0.0), Water(2));
    assert_eq!(cauldron_weather_fill(Water(2), Rain, 0.0), Water(3));
    assert_eq!(cauldron_weather_fill(Water(3), Rain, 0.0), Water(3));
    assert_eq!(cauldron_weather_fill(Water(1), Snow, 0.0), Water(1));
    assert_eq!(cauldron_weather_fill(PowderSnow(1), Snow, 0.0), PowderSnow(2));
    assert_eq!(cauldron_weather_fill(PowderSnow(2), Snow, 0.0), PowderSnow(3));
    assert_eq!(cauldron_weather_fill(PowderSnow(3), Snow, 0.0), PowderSnow(3));
    assert_eq!(cauldron_weather_fill(PowderSnow(1), Rain, 0.0), PowderSnow(1));
    // Lava never fills from the sky.
    assert_eq!(cauldron_weather_fill(Lava, Rain, 0.0), Lava);
    assert_eq!(cauldron_weather_fill(Lava, Snow, 0.0), Lava);
}

/// M52-C: a published `LiveColumn` is the authoritative block source for its
/// chunk, not a cache a reader has to correct against the `WORLD` overlay.
///
/// `publish_section` folds the overlay into the section under the chunk's
/// `WORLD` shard and every later overlay write patches the section under that
/// same shard, so `stored_state`/`block_at_dim`/`height_at_published_dim` and
/// `overlay_block_dim` must always agree. These tests fail against the previous
/// architecture: the fold did not exist, so an edit that landed before the
/// publish was invisible to the column, and an edit that dug the surface out
/// left `height_at_published_dim` reporting the old (pre-edit) height.
mod live_column_tests {
    use super::*;

    fn air_section() -> std::sync::Arc<PalettedSection> {
        std::sync::Arc::new(pack_section(&[0u32; 4096]))
    }

    fn column_version(dim: DimId, cx: i32, cz: i32) -> Option<u64> {
        let key = (dim, cx, cz);
        section_store().map.read(&key).get(&key).map(|c| c.version)
    }

    fn drop_column(dim: DimId, cx: i32, cz: i32) {
        let key = (dim, cx, cz);
        world().write(&key).remove(&key);
        section_store().remove_column(&key);
    }

    /// Every cell `chunk`'s edit log holds must read back from the published
    /// column it was mirrored into. This is the invariant that lets a block probe
    /// stop taking the `WORLD` lock: a write that reached the overlay without
    /// reaching the section — a fixture calling `world().write(..)` directly, or
    /// a load path that skipped `invalidate_published_columns` — shows up here as
    /// a mismatch instead of as a silently stale read.
    fn assert_column_matches_overlay(dim: DimId, cx: i32, cz: i32) {
        let cells: Vec<(i32, i32, i32, u32)> = {
            let key = (dim, cx, cz);
            let all = world().read_all();
            all.get(&key)
                .map(|edits| {
                    edits
                        .iter()
                        .map(|(&idx, &st)| {
                            (
                                cx * 16 + (idx & 15) as i32,
                                MIN_Y + (idx >> 8) as i32,
                                cz * 16 + ((idx >> 4) & 15) as i32,
                                st,
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for (x, y, z, edited) in cells {
            assert_eq!(
                stored_state(dim, x, y, z),
                Some(edited),
                "({dim:?} {x},{y},{z}) is {edited} in the edit log but the \
                 published column does not agree"
            );
        }
    }

    /// An overlay edit that landed before the chunk was streamed is folded into
    /// the section the publish installs, so the column answers the edited state
    /// and the surface height reflects it.
    #[test]
    fn an_edit_before_publish_is_folded_into_the_published_section() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_121, -31_127);
        let (x, y, z) = (cx * 16 + 4, 7, cz * 16 + 9);
        let diamond = reg.state_of("minecraft:diamond_block", None);

        // The edit lands in the overlay while the chunk has no published column,
        // which is what a `/fill` on an unstreamed chunk does.
        set_block_dim(dim, x, y, z, diamond);
        assert_eq!(
            stored_state(dim, x, y, z),
            None,
            "no section is published yet, so the store cannot answer"
        );
        assert_eq!(overlay_block_dim(dim, x, y, z), Some(diamond));

        publish_section(dim, cx, cz, 0, air_section());

        assert_eq!(
            stored_state(dim, x, y, z),
            Some(diamond),
            "publish must fold the earlier overlay edit into the section"
        );
        assert_eq!(block_at_dim(dim, x, y, z), diamond);
        assert_eq!(block_at_cached_dim(dim, x, y, z), diamond);
        assert_eq!(
            height_at_published_dim(dim, x, z),
            Some(y + 1),
            "the folded edit is the column's top solid cell"
        );
        assert_column_matches_overlay(dim, cx, cz);
        drop_column(dim, cx, cz);
    }

    /// A publish-then-edit patches the live column in place, advances its
    /// version, and keeps the three read paths on the same answer.
    #[test]
    fn an_edit_after_publish_patches_the_live_column_and_bumps_its_version() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_131, -31_137);
        let (x, y, z) = (cx * 16 + 6, 3, cz * 16 + 11);
        let diamond = reg.state_of("minecraft:diamond_block", None);

        publish_section(dim, cx, cz, 0, air_section());
        let before = column_version(dim, cx, cz).expect("published column");
        assert_eq!(stored_state(dim, x, y, z), Some(0), "a fresh section is air");

        set_block_dim(dim, x, y, z, diamond);

        assert_eq!(
            column_version(dim, cx, cz),
            Some(before + 1),
            "one write advances the column version exactly once"
        );
        assert_eq!(stored_state(dim, x, y, z), Some(diamond));
        assert_eq!(overlay_block_dim(dim, x, y, z), Some(diamond));
        assert_eq!(
            block_at_dim(dim, x, y, z),
            diamond,
            "the store fast path must answer the edited state"
        );
        assert_eq!(block_at_cached_dim(dim, x, y, z), diamond);
        assert_eq!(block_at_loaded_dim(dim, x, y, z), Some(diamond));
        assert_column_matches_overlay(dim, cx, cz);
        drop_column(dim, cx, cz);
    }

    /// Digging the top solid cell out of a published column lowers the published
    /// surface height in the same call. The previous shape scanned the sections
    /// and then only let overlay edits *raise* the height, so a dug-out column
    /// kept reporting the pre-edit surface.
    #[test]
    fn clearing_the_top_solid_cell_lowers_the_published_height() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_141, -31_147);
        let (lx, lz) = (2usize, 3usize);
        let (x, z) = (cx * 16 + lx as i32, cz * 16 + lz as i32);
        let stone = reg.state_of("minecraft:stone", None);

        let mut states = [0u32; 4096];
        for ly in 0..16usize {
            states[(ly << 8) | (lz << 4) | lx] = stone;
        }
        publish_section(dim, cx, cz, 0, std::sync::Arc::new(pack_section(&states)));
        assert_eq!(height_at_published_dim(dim, x, z), Some(16));

        set_block_dim(dim, x, 15, z, 0);

        assert_eq!(stored_state(dim, x, 15, z), Some(0));
        assert_eq!(
            height_at_published_dim(dim, x, z),
            Some(15),
            "the dug-out cell must lower the published surface"
        );
        assert_column_matches_overlay(dim, cx, cz);
        drop_column(dim, cx, cz);
    }

    /// Interleaved publishes and writes on one chunk lose no write: every
    /// mirrored patch is either folded by the next publish or applied on top of
    /// the section it installed, never dropped between the two.
    #[test]
    fn interleaved_publish_and_edit_lose_no_write() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_151, -31_157);
        let diamond = reg.state_of("minecraft:diamond_block", None);

        publish_section(dim, cx, cz, 0, air_section());
        let cells: Vec<(i32, i32, i32)> = (0..8i32)
            .map(|i| (cx * 16 + i, 5, cz * 16 + i))
            .collect();
        let writer_cells = cells.clone();
        let writers: Vec<std::thread::JoinHandle<()>> = writer_cells
            .into_iter()
            .map(|(x, y, z)| std::thread::spawn(move || set_block_dim(dim, x, y, z, diamond)))
            .collect();
        let publisher = std::thread::spawn(move || {
            for _ in 0..32 {
                publish_section(dim, cx, cz, 0, air_section());
            }
        });
        for writer in writers {
            writer.join().expect("edit thread");
        }
        publisher.join().expect("publish thread");

        for (x, y, z) in cells {
            assert_eq!(
                overlay_block_dim(dim, x, y, z),
                Some(diamond),
                "the overlay kept the write"
            );
            assert_eq!(
                stored_state(dim, x, y, z),
                Some(diamond),
                "the published column kept the write at ({x},{y},{z})"
            );
            assert_eq!(block_at_dim(dim, x, y, z), diamond);
        }
        assert_column_matches_overlay(dim, cx, cz);
        drop_column(dim, cx, cz);
    }

    /// A cold-cache reset drops every published column, and the chunk's `WORLD`
    /// edits still read back accurately through the overlay chain.
    #[test]
    fn clearing_chunk_caches_drops_columns_and_keeps_overlay_edits_readable() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_161, -31_167);
        let (x, y, z) = (cx * 16 + 1, 9, cz * 16 + 14);
        let diamond = reg.state_of("minecraft:diamond_block", None);

        publish_section(dim, cx, cz, 0, air_section());
        set_block_dim(dim, x, y, z, diamond);
        assert_eq!(stored_state(dim, x, y, z), Some(diamond));

        clear_chunk_caches_for_tests();

        assert_eq!(
            stored_state(dim, x, y, z),
            None,
            "a cold cache reset leaves no published column behind"
        );
        assert_eq!(
            overlay_block_dim(dim, x, y, z),
            Some(diamond),
            "the edit log is not a cache and survives the reset"
        );
        assert_eq!(block_at_dim(dim, x, y, z), diamond);
        drop_column(dim, cx, cz);
    }

    /// A column published under a replaced generator is not authoritative: the
    /// readers fall back to the overlay instead of answering for the old world.
    #[test]
    fn a_stale_generation_column_is_not_authoritative() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (cx, cz) = (31_171, -31_177);
        let (x, y, z) = (cx * 16 + 8, 2, cz * 16 + 8);
        let diamond = reg.state_of("minecraft:diamond_block", None);

        publish_section(dim, cx, cz, 0, air_section());
        set_block_dim(dim, x, y, z, diamond);
        assert_eq!(stored_state(dim, x, y, z), Some(diamond));

        let store = section_store();
        let live = current_gen_seq();
        let stale = live.wrapping_add(1);
        let saved = store.generation.swap(stale, Ordering::Relaxed);
        let current = store_is_current(store);
        let from_store = stored_state(dim, x, y, z);
        let from_chain = block_at_dim(dim, x, y, z);
        store.generation.store(saved, Ordering::Relaxed);

        assert!(!current, "a column from another generator is not current");
        assert_eq!(
            from_store, None,
            "a stale column must not answer a block probe"
        );
        assert_eq!(
            from_chain, diamond,
            "the overlay still answers while the column is stale"
        );
        assert!(store_is_current(store), "the generation is restored");
        assert_eq!(stored_state(dim, x, y, z), Some(diamond));
        assert_column_matches_overlay(dim, cx, cz);
        drop_column(dim, cx, cz);
    }
}

/// M53-B: the server-side mob tick fast path.
///
/// Three exactness properties the perf work cannot be allowed to break:
/// the integer-hashed entity side tables answer every id the SipHash ones did;
/// the death-epoch gate skips the registry prune only when nothing died; and the
/// retained work buffer feeds the fire/persistence step the same mobs a freshly
/// built one did.
mod m53_mob_tick_perf_tests {
    use super::*;

    /// The first sweep of a process (or of a fixture) must always run: a stamp
    /// that no list can carry is the same "nothing has been pruned yet" state
    /// `MOB_TICK_SCRATCH` starts in.
    fn never_pruned() -> MobSetStamp {
        MobSetStamp {
            epoch: 0,
            len: usize::MAX,
            eid_xor: 0,
            eid_sum: 0,
        }
    }

    fn drop_at(eid: i32, item: i64, pos: (f64, f64, f64)) -> Drop {
        Drop {
            eid,
            x: pos.0,
            y: pos.1,
            z: pos.2,
            item,
            cnt: 1,
            comps: Vec::new(),
            age: 0,
            target: None,
            thrower: None,
        }
    }

    #[test]
    fn entity_int_sided_tables_roundtrip_every_entity_id() {
        // Entity ids are dense sequential integers handed out by `NEXT_EID`, so
        // the table has to carry a full wave of them — and the negative ids a
        // protocol packet can carry must not alias their positive counterparts.
        let mut map: EntityIntMap<usize> = EntityIntMap::default();
        let eids: Vec<i32> = (0..4096).map(|i| 1 + i * 3).collect();
        for (idx, eid) in eids.iter().enumerate() {
            map.insert(*eid, idx);
        }
        assert_eq!(map.len(), eids.len(), "no id collides with another");
        for (idx, eid) in eids.iter().enumerate() {
            assert_eq!(map.get(eid).copied(), Some(idx));
        }
        map.insert(-7, 4096);
        assert_eq!(map.get(&-7).copied(), Some(4096));
        assert_eq!(map.get(&7).copied(), Some(2), "`-7` is not `7`");
        assert_eq!(map.remove(&-7), Some(4096));
        assert!(!map.contains_key(&-7));
        map.retain(|eid, _| *eid % 2 == 1);
        assert!(map.keys().all(|eid| *eid % 2 == 1));

        let mut set: EntityIntSet = EntityIntSet::default();
        assert!(set.insert(42));
        assert!(!set.insert(42), "a set entry is inserted once");
        assert!(set.contains(&42));
        assert!(!set.contains(&43));
        set.clear();
        assert!(set.is_empty());

        // The hasher's own contract: equal keys hash equal, and sequential ids
        // spread across the bucket space instead of bunching the way an
        // identity hash would.
        use std::hash::BuildHasher;
        let builder = std::hash::BuildHasherDefault::<EntityIntHasher>::default();
        let hash_of = |eid: i32| builder.hash_one(eid);
        assert_eq!(hash_of(9_001), hash_of(9_001));
        let spread: std::collections::HashSet<u64> = (0..1024i32).map(hash_of).collect();
        assert_eq!(
            spread.len(),
            1024,
            "1024 sequential entity ids must land in 1024 distinct hash values"
        );
    }

    #[test]
    fn the_registry_prune_skips_a_tick_that_changed_no_mob_and_runs_on_a_death() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let saved_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let saved_falls = std::mem::take(
            &mut *mob_fall_distances()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let cow_t = name_to_etype("cow").unwrap();

        let mut snap: Vec<Arc<Mob>> = Vec::new();
        let mut alive = EntityIntSet::default();
        let mut pruned = never_pruned();

        let a = test_mob(93_001, cow_t, (0.5, 70.0, 0.5), 10.0);
        let b = test_mob(93_002, cow_t, (1.5, 70.0, 0.5), 10.0);
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = vec![a.clone(), b.clone()];
        // A row the previous world left for an id no live mob carries.
        mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(93_999, 3.0);

        assert!(
            prune_dead_mob_registries(&mut snap, &mut alive, &mut pruned),
            "the first sweep of a fixture must always run"
        );
        assert_eq!(snap.len(), 2, "the snapshot is refilled either way");
        assert!(
            !mob_fall_distances()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&93_999),
            "a stale row is swept by the sweep that runs"
        );
        assert!(alive.contains(&93_001) && alive.contains(&93_002));

        // Nothing died: the sweep is skipped, so a row that appears between two
        // ticks is still there afterwards. That is the whole saving — six
        // `retain` scans and a set build per tick on an idle server.
        mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(93_998, 1.0);
        assert!(
            !prune_dead_mob_registries(&mut snap, &mut alive, &mut pruned),
            "an unchanged mob set must not re-scan every registry"
        );
        assert!(
            mob_fall_distances()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&93_998),
            "the skipped sweep did nothing at all"
        );
        mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&93_998);

        // `b` dies and `c` spawns in the same tick, so the length is unchanged:
        // the eid fingerprint, not the count, is what catches it.
        let c = test_mob(93_003, cow_t, (2.5, 70.0, 0.5), 10.0);
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = vec![a.clone(), c.clone()];
        mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(93_002, 5.0);
        assert!(
            prune_dead_mob_registries(&mut snap, &mut alive, &mut pruned),
            "a death must run the sweep even when the mob count is unchanged"
        );
        assert!(
            !mob_fall_distances()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&93_002),
            "the dead mob's row is gone"
        );
        assert!(alive.contains(&93_003) && !alive.contains(&93_002));

        // A removal site that bumped the epoch while the id set stood still: the
        // counter alone is enough to force the sweep back on.
        bump_mob_death_epoch();
        assert!(
            prune_dead_mob_registries(&mut snap, &mut alive, &mut pruned),
            "a bumped death epoch re-runs the sweep"
        );

        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = saved_mobs;
        *mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = saved_falls;
    }

    #[test]
    fn the_fire_and_persistence_pass_reads_a_retained_work_buffer_like_a_fresh_one() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let saved_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let saved_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let saved_raining = RAINING.swap(0, Ordering::Relaxed);
        let saved_tick = TICK_IDX.load(Ordering::Relaxed);
        let zombie_t = name_to_etype("zombie").unwrap();
        let stone = name_to_item("stone").unwrap();
        let (near, far) = (93_501, 93_502);
        let near_mob = test_mob(near, zombie_t, (0.5, 120.0, 0.5), 10.0);
        let far_mob = test_mob(far, zombie_t, (400.5, 120.0, 400.5), 10.0);
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = vec![near_mob.clone()];
        for eid in [near, far] {
            // The pickup roll is a `finalizeSpawn` draw, so pin it: the test is
            // about the work buffer, not about the RNG.
            set_mob_can_pick_up_loot(eid, true);
        }
        // A dry tick on a burn boundary: every burning mob pays exactly one
        // countdown step and, on that step, one point of damage.
        TICK_IDX.store(server_ticks(MOB_BURN_TICK_GT), Ordering::Relaxed);

        // The retained run first fills the buffer with a mob that stands nowhere
        // near the drop, so the slot the second call reuses holds another id,
        // another position and another health.
        let mut retained: Vec<Mob> = Vec::new();
        let retained_out = {
            ignite_mob(far, server_ticks(80) as u32);
            ignite_mob(near, server_ticks(80) as u32);
            mob_fire_and_persistence_tick(std::slice::from_ref(&far_mob), &mut retained);
            let far_fire = mob_fire_ticks_of(far);
            drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(drop_at(93_601, stone, (0.5, 120.0, 0.5)));
            *near_mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
            ignite_mob(near, server_ticks(80) as u32);
            mob_fire_and_persistence_tick(std::slice::from_ref(&near_mob), &mut retained);
            let held = mob_picked_up_items()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&near)
                .copied();
            (
                far_fire,
                mob_fire_ticks_of(near),
                *near_mob.hp.lock().unwrap_or_else(|e| e.into_inner()),
                held,
            )
        };

        // The same two mobs against a buffer that has never held one.
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        clear_mob_persistence_state(near);
        let mut fresh: Vec<Mob> = Vec::new();
        let fresh_out = {
            ignite_mob(far, server_ticks(80) as u32);
            mob_fire_and_persistence_tick(std::slice::from_ref(&far_mob), &mut fresh);
            let far_fire = mob_fire_ticks_of(far);
            drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(drop_at(93_601, stone, (0.5, 120.0, 0.5)));
            *near_mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
            ignite_mob(near, server_ticks(80) as u32);
            mob_fire_and_persistence_tick(std::slice::from_ref(&near_mob), &mut fresh);
            let held = mob_picked_up_items()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&near)
                .copied();
            (
                far_fire,
                mob_fire_ticks_of(near),
                *near_mob.hp.lock().unwrap_or_else(|e| e.into_inner()),
                held,
            )
        };
        assert_eq!(
            retained_out, fresh_out,
            "a reused work slot must read back exactly what a fresh one does"
        );
        assert_eq!(
            retained_out.1,
            server_ticks(80) as u32 - 1,
            "the burning mob inside the pass pays one countdown step"
        );
        assert!(
            retained_out.2 < 10.0,
            "the burn boundary pays one point of fire damage"
        );
        assert_eq!(
            retained_out.3,
            Some(stone as u32),
            "the near mob takes the drop it stands on"
        );
        assert!(
            !mobs().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "the pickup does not disturb the live list"
        );

        for eid in [near, far] {
            extinguish_mob_fire(eid);
            clear_mob_persistence_state(eid);
            clear_mob_can_pick_up_loot(eid);
            // The fire damage above is a real hit: it left the loot-roll
            // context and the hurt stamps behind for these two ids.
            lk(mob_loot_hits()).remove(&eid);
        }
        drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = saved_drops;
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = saved_mobs;
        RAINING.store(saved_raining, Ordering::Relaxed);
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
    }
}

/// M54-C: the last SipHash entity tables, and the chunk-frame entity lookup.
///
/// Two exactness properties the perf work cannot be allowed to break: every
/// entity side table answers the whole `i32` id space (a packet may name a
/// negative id, and a long-lived world reaches `i32::MAX`) with its eviction
/// bounds intact, and `chunk_frame_entities` splices exactly the block entities
/// of the chunk asked for — none from the global map, none from a neighbour.
mod m54_entity_proto_perf_tests {
    use super::*;

    /// Entity ids the table must keep apart: `next_eid` hands out dense positive
    /// ids, but `-1`/`-2_147_483_648` are reachable from a packet field and
    /// `i32::MAX` from a long session, and a hasher that aliases any pair of
    /// them would hand one mob another's state.
    const PROBE_EIDS: [i32; 6] = [-1, i32::MIN, 0, 1, 9_001, i32::MAX];

    /// Park one shared eid map for the duration of a test and put it back on
    /// `Drop`, so a failed assertion cannot leak a row into the next test.
    struct ParkedMap<V: 'static> {
        table: &'static Mutex<EntityIntMap<V>>,
        saved: EntityIntMap<V>,
    }

    impl<V: 'static> ParkedMap<V> {
        fn take(table: &'static Mutex<EntityIntMap<V>>) -> Self {
            let saved = std::mem::take(&mut *table.lock().unwrap_or_else(|e| e.into_inner()));
            Self { table, saved }
        }
    }

    impl<V: 'static> std::ops::Drop for ParkedMap<V> {
        fn drop(&mut self) {
            *self.table.lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.saved);
        }
    }

    /// The [`EntityIntSet`] half of [`ParkedMap`].
    struct ParkedSet {
        table: &'static Mutex<EntityIntSet>,
        saved: EntityIntSet,
    }

    impl ParkedSet {
        fn take(table: &'static Mutex<EntityIntSet>) -> Self {
            let saved = std::mem::take(&mut *table.lock().unwrap_or_else(|e| e.into_inner()));
            Self { table, saved }
        }
    }

    impl std::ops::Drop for ParkedSet {
        fn drop(&mut self) {
            *self.table.lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.saved);
        }
    }

    /// Every probe id inserts, reads back, and removes, and the table is empty
    /// again — the round trip a per-tick lookup does.
    fn roundtrip_map<V>(table: &Mutex<EntityIntMap<V>>, make: impl Fn(i32) -> V) {
        let mut rows = table.lock().unwrap_or_else(|e| e.into_inner());
        for eid in PROBE_EIDS {
            assert!(
                rows.insert(eid, make(eid)).is_none(),
                "each probe id occupies its own row"
            );
        }
        assert_eq!(rows.len(), PROBE_EIDS.len(), "no two probe ids collide");
        for eid in PROBE_EIDS {
            assert!(rows.contains_key(&eid), "id {eid} reads back");
        }
        for eid in PROBE_EIDS {
            assert!(rows.remove(&eid).is_some(), "id {eid} removes");
        }
        assert!(rows.is_empty(), "the table drains");
    }

    fn roundtrip_set(table: &Mutex<EntityIntSet>) {
        let mut rows = table.lock().unwrap_or_else(|e| e.into_inner());
        for eid in PROBE_EIDS {
            assert!(rows.insert(eid), "each probe id is inserted once");
        }
        assert_eq!(rows.len(), PROBE_EIDS.len(), "no two probe ids collide");
        for eid in PROBE_EIDS {
            assert!(rows.contains(&eid), "id {eid} reads back");
        }
        for eid in PROBE_EIDS {
            assert!(rows.remove(&eid), "id {eid} removes");
        }
        assert!(rows.is_empty(), "the set drains");
    }

    /// The four tables M53-B left on the default hasher, plus every eid store in
    /// `entity_synched_data.rs` and `mob_behaviors.rs`, answer the full id space.
    #[test]
    fn every_entity_side_table_roundtrips_the_whole_entity_id_space() {
        let _guard = world_guard();

        // The four former SipHash tables, parked by the same fixture fields the
        // save/live paths use.
        let _sheared = ParkedSet::take(sheared());
        let _sitting = ParkedSet::take(sitting_cats());
        let _states = ParkedMap::take(live_mob_states());
        let _hurt = ParkedMap::take(mob_last_hurt_amount());

        // `entity_synched_data.rs` spawn rolls and change-event ledgers.
        let _rolls = ParkedMap::take(mob_meta_rolls());
        let _paintings = ParkedMap::take(painting_variant_rolls());
        let _pickup = ParkedMap::take(mob_can_pick_up_loot_rolls());
        let _brown = ParkedSet::take(mooshroom_brown());
        let _bolt = ParkedMap::take(mooshroom_last_bolt());
        let _bogged = ParkedSet::take(bogged_sheared());
        let _ignited = ParkedSet::take(creeper_ignited());
        let _fuse = ParkedMap::take(creeper_fuse_limits());
        let _villager = ParkedMap::take(villager_meta_sent());
        let _shulker = ParkedMap::take(shulker_peek_sent());
        let _armadillo = ParkedMap::take(armadillo_state_sent());
        let _guardian = ParkedMap::take(guardian_meta_sent());
        let _swell = ParkedMap::take(creeper_swell_sent());

        // The breeding and conversion lanes.
        let _breed = ParkedMap::take(live_animal_breed_states());
        let _pregnant = ParkedSet::take(live_frog_pregnancies());
        let _nests = ParkedMap::take(live_turtle_nests());
        let _drown = ParkedMap::take(live_zombie_drown_states());
        let _stray = ParkedMap::take(live_skeleton_stray_states());

        // The per-player combat ledgers and the water-touch overlay.
        let _combat = ParkedMap::take(combat_sessions());
        let _floating = ParkedMap::take(floating_ticks());
        let _touches = ParkedMap::take(water_touch_states());

        roundtrip_set(sheared());
        roundtrip_set(sitting_cats());
        roundtrip_map(live_mob_states(), |_| LiveMobState::new(0));
        roundtrip_map(mob_last_hurt_amount(), |_| 1.0f32);

        roundtrip_map(mob_meta_rolls(), |_| MobMetaRolls::default());
        roundtrip_map(painting_variant_rolls(), |eid| eid as u32);
        roundtrip_map(mob_can_pick_up_loot_rolls(), |_| true);
        roundtrip_set(mooshroom_brown());
        roundtrip_map(mooshroom_last_bolt(), |eid| eid);
        roundtrip_set(bogged_sheared());
        roundtrip_set(creeper_ignited());
        roundtrip_map(creeper_fuse_limits(), |eid| eid as u64);
        roundtrip_map(villager_meta_sent(), |eid| (eid, eid, eid));
        roundtrip_map(shulker_peek_sent(), |eid| eid as u8);
        roundtrip_map(armadillo_state_sent(), |eid| eid as u8);
        roundtrip_map(guardian_meta_sent(), |eid| (eid < 0, eid));
        roundtrip_map(creeper_swell_sent(), |eid| eid);

        roundtrip_map(live_animal_breed_states(), |_| AnimalBreedState::default());
        roundtrip_set(live_frog_pregnancies());
        roundtrip_map(live_turtle_nests(), |_| TurtleEggState::default());
        roundtrip_map(live_zombie_drown_states(), |_| ZombieDrownState {
            submerged: 0,
            converting: 0,
        });
        roundtrip_map(live_skeleton_stray_states(), |eid| eid as u32);

        let now = std::time::Instant::now();
        roundtrip_map(combat_sessions(), |_| (now, now));
        roundtrip_map(floating_ticks(), |_| (0u32, 0.0f64));
        roundtrip_map(water_touch_states(), |_| (false, 0.0f64, 0.0f64, 0.0f64));
    }

    /// `MAX_MOB_LAST_HURT_ENTRIES` still holds the table to its ceiling, and a
    /// table at or under it is left alone — including the negative and maximum
    /// ids, which an eviction must never treat as out of range.
    #[test]
    fn mob_last_hurt_amount_keeps_its_ceiling_on_the_entity_int_map() {
        let _guard = world_guard();
        let mut rows: EntityIntMap<f32> = EntityIntMap::default();
        for eid in 0..(MAX_MOB_LAST_HURT_ENTRIES as i32 + 8) {
            rows.insert(eid, 1.0);
        }
        rows.insert(-1, 2.0);
        rows.insert(i32::MAX, 3.0);
        bound_mob_last_hurt_amount(&mut rows);
        assert_eq!(
            rows.len(),
            MAX_MOB_LAST_HURT_ENTRIES,
            "the ceiling trims the table back to exactly its bound"
        );

        // At the ceiling the helper is a no-op, so a live row survives a sweep.
        let mut small: EntityIntMap<f32> = EntityIntMap::default();
        for eid in [-1, 0, 4_242, i32::MAX] {
            small.insert(eid, 2.5);
        }
        bound_mob_last_hurt_amount(&mut small);
        assert_eq!(small.len(), 4, "a table under the ceiling keeps every row");
        assert_eq!(small.get(&-1).copied(), Some(2.5), "a negative id is kept");
        assert_eq!(small.get(&i32::MAX).copied(), Some(2.5), "the maximum id is kept");
    }

    /// The eviction helpers the sweep uses accept both hashers, so the eid
    /// stores other lanes still keep on the default hasher trim the same way.
    #[test]
    fn the_eviction_helpers_accept_both_hashers() {
        let mut int_map: EntityIntMap<u8> = EntityIntMap::default();
        for eid in 0..8 {
            int_map.insert(eid, 1);
        }
        evict_excess_entity_map(&mut int_map, 4);
        assert_eq!(int_map.len(), 4, "an EntityIntMap trims to the ceiling");

        let mut int_set: EntityIntSet = EntityIntSet::default();
        for eid in 0..8 {
            int_set.insert(eid);
        }
        evict_excess_entity_ids(&mut int_set, 4);
        assert_eq!(int_set.len(), 4, "an EntityIntSet trims to the ceiling");

        let mut plain: std::collections::HashSet<i32> = std::collections::HashSet::new();
        for eid in 0..8 {
            plain.insert(eid);
        }
        evict_excess_entity_ids(&mut plain, 4);
        assert_eq!(plain.len(), 4, "a default-hasher set still trims");
    }

    /// `chunk_frame_entities` is exact: nothing for a chunk with no block
    /// entities, exactly the one block entity for a populated chunk, and nothing
    /// from the neighbouring chunk either way.
    #[test]
    fn chunk_frame_entities_is_exact_for_empty_and_populated_chunks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let air = name_to_state("air").expect("air state id");
        // A family `LiveBlockEntity` materializes — a chest is deliberately not
        // one (`chests()` owns container state), so it would never be spliced.
        assert!(
            live_block_entity_id("minecraft:campfire").is_some(),
            "the campfire family is the one this fixture relies on"
        );
        let campfire = name_to_state("campfire").expect("campfire state id");
        let (x, y, z) = (23, 70, 23);
        let (dim, cx, cz) = (DimId::Overworld, x >> 4, z >> 4);

        // A chunk no write ever put a block entity in answers empty, on both the
        // exposed and the occluded lane — the common case, and the one the
        // indexed lookup returns without touching the world map.
        assert!(
            chunk_frame_entities(DimId::Overworld, 996, 996, false).is_empty(),
            "a chunk with no block entities carries none"
        );
        assert!(
            chunk_frame_entities(DimId::Overworld, 996, 996, true).is_empty(),
            "the occluded lane is empty for the same chunk"
        );

        // One campfire with six air neighbours: exposed, unburied, and the whole
        // block-entity population of `(cx, cz)`.
        let writes: [((i32, i32, i32), u32); 7] = [
            ((x, y, z), campfire),
            ((x + 1, y, z), air),
            ((x - 1, y, z), air),
            ((x, y + 1, z), air),
            ((x, y - 1, z), air),
            ((x, y, z + 1), air),
            ((x, y, z - 1), air),
        ];
        let mut saved: [((i32, i32, i32), u32); 7] = [((0, 0, 0), 0); 7];
        for (slot, &((px, py, pz), new)) in writes.iter().enumerate() {
            let old = block_at(px, py, pz);
            saved[slot] = ((px, py, pz), old);
            set_block(px, py, pz, new);
            live_block_changed(dim, RsPos(px, py, pz), old, new);
        }

        let frame = chunk_frame_entities(dim, cx, cz, false);
        let at_cell: Vec<&ChunkBlockEntity> =
            frame.iter().filter(|(pos, _, _)| *pos == (x, y, z)).collect();
        assert_eq!(
            at_cell.len(),
            1,
            "the campfire is spliced into its chunk once"
        );
        assert!(
            !at_cell[0].2.is_empty(),
            "the spliced entry carries network NBT"
        );

        // The bucket the production query now reads agrees with the frame.
        let indexed = live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries_in_chunk(dim, cx, cz);
        assert!(
            indexed.contains(&(dim, x, y, z)),
            "the chunk index holds the cell the frame splices"
        );

        // The campfire is next door, not in the neighbouring chunk.
        let neighbour = chunk_frame_entities(dim, cx + 1, cz, false);
        assert!(
            neighbour.iter().all(|(pos, _, _)| *pos != (x, y, z)),
            "a chunk never splices its neighbour's block entities"
        );

        for (&((px, py, pz), new), ((_, _, _), old)) in writes.iter().zip(saved) {
            set_block(px, py, pz, old);
            live_block_changed(dim, RsPos(px, py, pz), new, old);
        }
    }

    /// The revision `chunk_frame_lookup` derives is a function of the world
    /// state alone: two probes of an unchanged chunk agree, whether the cache
    /// answers both from the store or neither.
    #[test]
    fn chunk_frame_lookup_revision_is_stable_for_an_unchanged_chunk() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (dim, cx, cz) = (DimId::Overworld, 998, 998);
        let mut gen: GenSources = HashMap::new();
        let first = chunk_frame_lookup(None, &mut gen, dim, cx, cz, false);
        let second = chunk_frame_lookup(None, &mut gen, dim, cx, cz, false);
        match (first, second) {
            (ChunkFrameLookup::Miss(a), ChunkFrameLookup::Miss(b)) => assert_eq!(
                a.revision, b.revision,
                "an unchanged chunk must derive the same revision twice"
            ),
            (ChunkFrameLookup::Hit(a), ChunkFrameLookup::Hit(b)) => {
                assert_eq!(a, b, "a cached frame is byte-stable while nothing changes")
            }
            _ => panic!("an unchanged world must not change the lookup outcome"),
        }
    }
}
