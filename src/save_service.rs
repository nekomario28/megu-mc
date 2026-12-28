// Pure Vanilla 1.21.1 Anvil world persistence service.
//
// Owns the process-wide save serialization locks (`SAVE_LOCK`, `SAVE_WRITER`),
// world directory resolution (`world_save_dir`), session locking, derived
// index rebuild, entity-pool parking, and the unified `save_world*` /
// `load_world*` entry points backed directly by `src/anvil_io.rs`.

const OVERLAY_DIR_ENV: &str = "MEGU_OVERLAY_DIR";
const WORLD_DIR_ENV: &str = "MEGU_WORLD_DIR";

fn env_dir_opt(var: &str) -> Option<std::path::PathBuf> {
    let raw = std::env::var_os(var)?;
    let trimmed = raw.to_str().map(|text| text.trim().to_owned());
    match trimmed.as_deref() {
        Some("") => None,
        Some(text) => Some(std::path::PathBuf::from(text)),
        None => Some(std::path::PathBuf::from(raw)),
    }
}

/// The directory the world save lives in.
///
/// Precedence: `MEGU_ANVIL_WORLD_DIR` > `MEGU_WORLD_DIR` > `MEGU_OVERLAY_DIR`
/// > `default_world_save_dir()`.
fn world_save_dir() -> std::path::PathBuf {
    anvil_world_dir_from_env()
        .or_else(|| env_dir_opt(WORLD_DIR_ENV))
        .or_else(|| env_dir_opt(OVERLAY_DIR_ENV))
        .unwrap_or_else(default_world_save_dir)
}

#[cfg(not(test))]
fn default_world_save_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(".")
}

#[cfg(test)]
fn test_overlay_dir_fallback() -> &'static std::path::Path {
    static FALLBACK: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("megu-test-world-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clear the stale per-process test world dir");
        }
        std::fs::create_dir_all(&dir).expect("create the per-process test world dir");
        dir
    })
}

#[cfg(test)]
fn default_world_save_dir() -> std::path::PathBuf {
    test_overlay_dir_fallback().to_path_buf()
}

// Separate ownership transitions from file writers. Writers serialize before
// taking their snapshots so an older snapshot cannot overtake a newer one.
static SAVE_LOCK: Mutex<()> = Mutex::new(());
static SAVE_WRITER: Mutex<()> = Mutex::new(());
thread_local! { static SAVE_GUARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) } }

fn save_lock_prof() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MEGU_LOCK_PROF").is_some())
}

/// Run a world/entity ownership transition under `SAVE_LOCK`, re-entrant per thread.
#[track_caller]
fn with_save_guard<R>(f: impl FnOnce() -> R) -> R {
    if SAVE_GUARD.with(|g| g.get()) {
        return f();
    }
    let prof = save_lock_prof();
    let __wt = std::time::Instant::now();
    let _save = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if prof {
        let __w = __wt.elapsed();
        if __w > std::time::Duration::from_millis(20) {
            eprintln!("[save-lock] wait {:?} at {}", __w, std::panic::Location::caller());
        }
    }
    let __ht = std::time::Instant::now();
    struct HoldLog(std::time::Instant, &'static std::panic::Location<'static>, bool);
    impl std::ops::Drop for HoldLog {
        fn drop(&mut self) {
            if !self.2 {
                return;
            }
            let h = self.0.elapsed();
            if h > std::time::Duration::from_millis(20) {
                eprintln!("[save-lock] held {:?} at {}", h, self.1);
            }
        }
    }
    let _hl = HoldLog(__ht, std::panic::Location::caller(), prof);
    SAVE_GUARD.with(|g| g.set(true));
    struct Reset;
    impl std::ops::Drop for Reset {
        fn drop(&mut self) {
            SAVE_GUARD.with(|g| g.set(false));
        }
    }
    let _reset = Reset;
    f()
}

fn sync_directory(path: &std::path::Path) -> Result<(), String> {
    let dir = if path.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        path
    };
    #[cfg(windows)]
    {
        return std::fs::metadata(dir)
            .and_then(|meta| {
                if meta.is_dir() {
                    Ok(())
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "not a directory",
                    ))
                }
            })
            .map_err(|error| format!("cannot sync save directory {}: {error}", dir.display()));
    }
    #[cfg(not(windows))]
    std::fs::File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("cannot sync save directory {}: {error}", dir.display()))
}

fn sibling_path(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    if suffix.is_empty() {
        return path.to_path_buf();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

fn write_atomic_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = sibling_path(path, ".tmp");
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|error| format!("cannot create {}: {error}", tmp.display()))?;
        if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot write {}: {error}", tmp.display()));
        }
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "cannot install {} from {}: {error}",
            path.display(),
            tmp.display()
        ));
    }
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

/// The advisory lock file a save transaction in `dir` holds.
const WORLD_SESSION_LOCK_FILE: &str = "world_session.lock";

fn world_session_lock_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(WORLD_SESSION_LOCK_FILE)
}

/// Exclusively lock `dir`'s session file for one save transaction.
fn lock_world_save_dir(dir: &std::path::Path) -> Result<std::fs::File, String> {
    let dir = if dir.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        dir
    };
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create save directory {}: {error}", dir.display()))?;
    let path = world_session_lock_path(dir);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("cannot lock {}: {error}", path.display()))?;
    Ok(file)
}

fn resolve_world_seed(requested: Option<u64>, saved: Option<u64>) -> Result<u64, &'static str> {
    match (requested, saved) {
        (Some(requested), Some(saved)) if requested != saved => {
            Err("MEGU_SEED does not match the saved world seed")
        }
        (Some(requested), _) => Ok(requested),
        (None, Some(saved)) => Ok(saved),
        (None, None) => Ok(0),
    }
}

fn rebuild_derived_indexes() {
    let owned = GENERATED_FLUID_OWNER
        .get()
        .map(|owner| owner.lock().unwrap_or_else(|e| e.into_inner()).owned.clone())
        .unwrap_or_default();
    let lamp_on = !plugins().lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    let mut waters_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut water_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut lavas_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut lava_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut hoppers_new: Vec<(i32, i32, i32)> = Vec::new();
    let mut hopper_sched: Vec<(i32, i32, i32)> = Vec::new();
    let mut crops_new: Vec<((DimId, i32, i32, i32), u8)> = Vec::new();
    let mut cells_new: Vec<((DimId, i32, i32), PluginCell)> = Vec::new();
    {
        let w = world().read_all();
        for (&(dim, cx, cz), c) in w.iter() {
            if dim != DimId::Overworld {
                continue;
            }
            for (idx, st) in c.iter() {
                let x = cx * 16 + (*idx & 15) as i32;
                let z = cz * 16 + ((*idx >> 4) & 15) as i32;
                let y = (*idx >> 8) as i32 + MIN_Y;
                if (80..=95).contains(st) {
                    waters_new.push((x, y, z));
                    if !owned.contains(&(x, y, z)) {
                        water_sched.push((x, y, z));
                    }
                }
                if (96..=111).contains(st) {
                    lavas_new.push((x, y, z));
                    if !owned.contains(&(x, y, z)) {
                        lava_sched.push((x, y, z));
                    }
                }
                if (9225..=9234).contains(st) {
                    hoppers_new.push((x, y, z));
                    hopper_sched.push((x, y, z));
                }
                if (4278..=4285).contains(st) {
                    crops_new.push(((DimId::Overworld, x, y, z), (*st - 4278) as u8));
                }
                if lamp_on && *st == ST_GROWTH_LAMP {
                    cells_new.push((
                        (DimId::Overworld, cx, cz),
                        PluginCell {
                            pi: 0,
                            x,
                            y,
                            z,
                            key: 0,
                            warm_ok: true,
                        },
                    ));
                }
            }
        }
    }
    let water_len = {
        let mut wtr = waters().lock().unwrap_or_else(|e| e.into_inner());
        for pos in waters_new {
            wtr.insert(pos);
        }
        wtr.len()
    };
    {
        let mut queue = water_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in water_sched {
            queue.schedule(pos, 1);
        }
    }
    {
        let mut lavas = lavas().lock().unwrap_or_else(|e| e.into_inner());
        for pos in lavas_new {
            lavas.insert(pos);
        }
    }
    {
        let mut queue = lava_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in lava_sched {
            queue.schedule(pos, 1);
        }
    }
    let hopper_len = {
        let mut hh = hoppers().lock().unwrap_or_else(|e| e.into_inner());
        for pos in hoppers_new {
            hh.insert(pos);
        }
        hh.len()
    };
    {
        let mut queue = hopper_queue().lock().unwrap_or_else(|e| e.into_inner());
        for pos in hopper_sched {
            queue.schedule(pos, 1);
        }
    }
    let crop_len = {
        let mut cg = crops().lock().unwrap_or_else(|e| e.into_inner());
        for (key, age) in crops_new {
            cg.insert(key, age);
        }
        cg.len()
    };
    let cell_len = {
        let mut cells = plugin_cells().lock().unwrap_or_else(|e| e.into_inner());
        for (key, cell) in cells_new {
            cells.entry(key).or_default().push(cell);
        }
        cells.len()
    };
    eprintln!(
        "[spine] rebuilt indexes: {} water, {} hoppers, {} crops, {} cells",
        water_len, hopper_len, crop_len, cell_len
    );
}

/// Clear live world stores before importing an Anvil world directory so a
/// reload replaces previous in-memory state cleanly instead of merging into it.
fn clear_live_world_state_for_load() {
    world().clear();
    falling().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    xps().lock().unwrap_or_else(|e| e.into_inner()).clear();
    arrows().lock().unwrap_or_else(|e| e.into_inner()).clear();
    bobbers().lock().unwrap_or_else(|e| e.into_inner()).clear();
    pearls().lock().unwrap_or_else(|e| e.into_inner()).clear();
    primed().lock().unwrap_or_else(|e| e.into_inner()).clear();
    mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drop_dims().lock().unwrap_or_else(|e| e.into_inner()).clear();
    entity_dims().write().unwrap_or_else(|e| e.into_inner()).clear();
    sheared().lock().unwrap_or_else(|e| e.into_inner()).clear();
    tags().lock().unwrap_or_else(|e| e.into_inner()).clear();
    attrs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_mob_states().lock().unwrap_or_else(|e| e.into_inner()).clear();
    sitting_cats().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_villagers().lock().unwrap_or_else(|e| e.into_inner()).clear();
    saved_raids().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()).clear();
    chests().lock().unwrap_or_else(|e| e.into_inner()).clear();
    furnaces().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_brewing_stands()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    signs().lock().unwrap_or_else(|e| e.into_inner()).clear();
    sign_meta().lock().unwrap_or_else(|e| e.into_inner()).clear();
    live_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .clear();
    unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    anvil_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    anvil_lock(anvil_entities()).clear();
    anvil_lock(anvil_entity_chunks()).clear();
    anvil_lock(anvil_entity_tombstones()).clear();
    anvil_lock(anvil_entity_spawns()).clear();
    pending_block_loot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    crops().lock().unwrap_or_else(|e| e.into_inner()).clear();
    *generated_content().lock().unwrap_or_else(|e| e.into_inner()) =
        generated_content::Content::default();
    saved_players()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    player_extra_saves()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    set_end_dragon_fight_save(None);
}

/// Save the live world into `dir` using pure Vanilla 1.21.1 Anvil persistence.
fn save_world_in(dir: &std::path::Path) -> std::io::Result<()> {
    if SAVE_GUARD.with(|guard| guard.get()) {
        return Err(std::io::Error::other(
            "world save called inside an ownership transition",
        ));
    }
    let _writer = SAVE_WRITER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _session_lock = lock_world_save_dir(dir).map_err(std::io::Error::other)?;
    with_save_guard(|| {
        materialize_pending_generation();
        live_anvil_save_dir(dir).map_err(std::io::Error::other)?;
        if let Some(bytes) = live_create_serialize() {
            write_atomic_file(&dir.join("create_factory.bin"), &bytes)
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    })
}

/// Save the live world into [`world_save_dir`], logging any error.
fn save_world() {
    let dir = world_save_dir();
    if let Err(error) = save_world_in(&dir) {
        eprintln!("[spine] WORLD SAVE FAILED ({}): {error}", dir.display());
    }
}

/// Load a Vanilla 1.21.1 Anvil world from `dir` into the live stores.
fn load_world_in(dir: &std::path::Path) -> std::io::Result<()> {
    let _writer = SAVE_WRITER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _session_lock = lock_world_save_dir(dir).map_err(std::io::Error::other)?;
    with_save_guard(|| {
        if anvil_dir_has_data(dir) {
            clear_live_world_state_for_load();
        }
        live_anvil_load_dir(dir).map_err(std::io::Error::other)?;
        materialize_imported_mobs_for_load();
        live_create_load_sidecar(dir).map_err(std::io::Error::other)?;
        rebuild_derived_indexes();
        invalidate_published_columns("world load");
        Ok(())
    })
}

/// Collect every chunk that holds any live or imported block entity so
/// `live_anvil_save_dir` persists block entities even when the chunk has no
/// block-state edits in `world()`.
fn collect_block_entity_chunks() -> Vec<DimChunkKey> {
    let mut out = Vec::new();
    for &(dim, x, _, z) in anvil_lock(anvil_block_entities()).keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    for &(dim, (x, _, z)) in anvil_lock(generated_content()).spawners.keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    for &(dim, x, _, z, _) in anvil_lock(signs()).keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    out.extend(anvil_lock(unified_block_entities()).chunk_keys());
    for &(dim, x, _, z) in anvil_lock(live_block_entities()).entries.keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    for key in anvil_lock(chests()).keys() {
        if let ContainerKey::Block((dim, x, _, z)) = *key {
            out.push((dim, x >> 4, z >> 4));
        }
    }
    for &(dim, x, _, z) in anvil_lock(furnaces()).keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    for &(dim, x, _, z) in anvil_lock(live_brewing_stands()).keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    for &(dim, x, _, z) in anvil_lock(pending_block_loot()).keys() {
        out.push((dim, x >> 4, z >> 4));
    }
    out
}

/// Materialize imported mob records from `anvil_entities()` into live `mobs()`
/// on full world load while keeping the verbatim tags in `anvil_entities()` and
/// recording them in `anvil_entity_spawns()` so death retires them cleanly.
fn materialize_imported_mobs_for_load() {
    let imported: Vec<((DimId, [u8; 16]), AnvilNbt)> = anvil_lock(anvil_entities())
        .iter()
        .map(|(&k, v)| (k, v.clone()))
        .collect();
    let mut spawned_keys = Vec::new();
    let mut restored_mobs = Vec::new();
    let last_action = Instant::now() - Duration::from_secs(10);
    for ((dim, uuid), tag) in imported {
        let Some(id) = anvil_str(&tag, "id") else {
            continue;
        };
        let Some(spec) = entity_spec_by_name(&id) else {
            continue;
        };
        let Some([x, y, z]) = anvil_entity_vec3(&tag, "Pos") else {
            continue;
        };
        let motion = anvil_entity_vec3(&tag, "Motion").unwrap_or([0.0; 3]);
        let (yaw, pitch) = match tag.get("Rotation").and_then(AnvilNbt::list) {
            Some(rot) if rot.len() == 2 => (
                playerdata_f64(&rot[0]).unwrap_or(0.0) as f32,
                playerdata_f64(&rot[1]).unwrap_or(0.0) as f32,
            ),
            _ => (0.0, 0.0),
        };
        let hp = anvil_f32(&tag, "Health").unwrap_or(10.0).max(0.0);
        let fire = anvil_num(&tag, "Fire", 0) as i32;
        let air = anvil_num(&tag, "Air", server_ticks(AIR_SUPPLY_GT) as i64) as i32;
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        let state = LiveMobState::new(spec.id);
        if state.behavior.is_some() {
            live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(eid, state);
        }
        restored_mobs.push(Arc::new(Mob {
            dim,
            eid,
            uuid,
            etype: spec.id,
            pos: Mutex::new((x, y, z, yaw, pitch)),
            hp: Mutex::new(hp),
            last_hit: Mutex::new(last_action),
            hurt_at: Mutex::new(last_action),
            last_hurt_tick: Mutex::new(None),
            vel: Mutex::new(motion),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(fire),
            love: Mutex::new(0),
            air: Mutex::new(air),
        }));
        spawned_keys.push((dim, uuid));
    }
    if !restored_mobs.is_empty() {
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(restored_mobs);
        let mut spawns = anvil_lock(anvil_entity_spawns());
        for key in spawned_keys {
            if spawns.len() >= ANVIL_MAX_ENTITY_SPAWNS {
                break;
            }
            spawns.insert(key);
        }
    }
}

/// Load the Vanilla 1.21.1 Anvil world from [`world_save_dir`].
fn load_world() -> std::io::Result<()> {
    load_world_in(&world_save_dir())
}
