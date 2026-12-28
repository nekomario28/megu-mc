//! Persistence tests run in a fresh process: a loader touches many global stores and
//! derived indexes, so saving only a subset of them is not a reversible fixture.

/// The data files this branch ships in the tree. `tools/vanilla_data/gen_vanilla_data.sh`
/// can rewrite them from a 1.21.1 jar, but they are committed here on purpose: the suite
/// reads them, so a checkout without them is a broken checkout, not a normal state.
#[cfg(megu_vanilla_data)]
const REQUIRED_DATA: &[&str] = &[
    "assets/blocks_1211.json",
    "assets/block_states_1211.json",
    "datapacks/vanilla/multi_noise_biome_tree.json",
    "datapacks/vanilla/data/minecraft/worldgen/noise_settings/overworld.json",
];

/// Fail with a clear message unless the data a world test reads is there.
///
/// Every test that reads it calls this first, before it takes a global lock: a panic
/// while holding one poisons it, and the next test then fails with `PoisonError` instead
/// of the reason, which reads as dozens of unrelated failures.
///
/// The check is anchored at `CARGO_MANIFEST_DIR`, not the process cwd: fixtures that
/// need a synthetic `datapacks/` move the cwd (`std::env::set_current_dir` is
/// process-global), and a relative `exists()` running beside one would report the
/// committed data as missing — a flake that reads like a broken checkout.
#[cfg(megu_vanilla_data)]
pub(crate) fn require_vanilla_data() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if REQUIRED_DATA.iter().any(|p| !root.join(p).exists()) {
        panic!("{}", crate::worldgen::VANILLA_DATA_MISSING);
    }
    // Present is not enough: a `datapacks/vanilla/` copied from an older pack uses another
    // schema (`material_rule`, `aquifers`, no `surface_rule`), loads without an error and
    // then shifts every value the frozen baselines pin, which reads as a code regression.
    let current_schema = std::fs::read_to_string(
        root.join("datapacks/vanilla/data/minecraft/worldgen/noise_settings/overworld.json"),
    )
    .is_ok_and(|s| s.contains("\"surface_rule\""));
    if !current_schema {
        panic!(
            "Stale vanilla data: {} ",
            crate::worldgen::VANILLA_DATA_MISSING
        );
    }
}

/// The one guard every test that touches process-global state must hold: env vars, the
/// working directory, the live world overlay, `TICK`/`TICK_IDX`, the client and mob
/// registries, the delta-WAL arm, connection counters, and every fixture that snapshots
/// one of them. It is the same mutex `world_guard()` and `WORLD_TEST_LOCK` already
/// serialize on, so a fixture added here cannot run beside one added there.
///
/// Poison-tolerant like the lock it wraps: a test that fails while holding it must fail
/// with its own reason, not turn every later test into a `PoisonError`.
pub(crate) fn global_world_test_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::WORLD_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The name libtest gave this test, which is also the selector `--exact` needs.
fn harness_name() -> String {
    std::thread::current()
        .name()
        .expect("test harness thread has a name")
        .to_string()
}

/// Where the child leaves the proof that it entered its body. `--exact` on a name libtest
/// cannot select runs zero tests and exits 0, which would read exactly like a passing fixture,
/// so the parent requires this receipt and not just a zero exit.
fn receipt_path(name: &str) -> std::path::PathBuf {
    let tag: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    std::env::temp_dir().join(format!("megu-receipt-{}-{tag}", std::process::id()))
}

/// True when this process *is* the isolated child for the test it is running. It writes the
/// receipt the parent checks, so "ran and panicked" and "never started" stay distinguishable.
pub(crate) fn is_isolated_child() -> bool {
    let name = harness_name();
    if std::env::var("MEGU_TEST_CHILD").as_deref() != Ok(name.as_str()) {
        return false;
    }
    if let Ok(path) = std::env::var("MEGU_TEST_RECEIPT") {
        let _ = std::fs::write(path, &name);
    }
    true
}

/// Add a line to the receipt. A fixture that destroys process state appends what it saw after
/// writing, so the parent can tell "the child wrote and then panicked" from "the child did not
/// run": both leave the parent's own scene untouched.
pub(crate) fn child_note(note: &str) {
    if let Ok(path) = std::env::var("MEGU_TEST_RECEIPT") {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) {
            let _ = writeln!(file, "{note}");
        }
    }
}

/// `MEGU_*` variables that in-process tests mutate. A child spawned while such a
/// mutation is live inherits it — `MEGU_ONLINE_MODE=1` mid-flip makes the child's own
/// loopback login demand an encryption response — so the child starts from defaults.
///
/// A variable listed here cannot also be pinned below: `Command` records `env` and
/// `env_remove` in order and a later removal wins, so a scrubbed variable that
/// `run_isolated_child` sets would silently arrive unset in the child.
const CHILD_ENV_SCRUB: &[&str] = &[
    "MEGU_ALLOW_CAVE_MAP",
    "MEGU_ALLOW_ENTITY_RADAR",
    "MEGU_ALLOW_PLAYER_ADMIN_COMMANDS",
    "MEGU_ANTI_XRAY",
    "MEGU_ANVIL_WORLD_DIR",
    "MEGU_AUTO_UNLOAD_TICKS",
    "MEGU_CONFIG",
    "MEGU_DATAPACK_CACHE_DIR",
    "MEGU_ENABLE_COMMAND_BLOCK",
    "MEGU_FAIR_PLAY",
    "MEGU_MC_VERSION",
    "MEGU_MODS_DIR",
    "MEGU_ONLINE_MODE",
    "MEGU_RESOURCE_PACK_REQUIRED",
    "MEGU_STRICT_WORLDGEN",
    "MEGU_TARGET_VERSION",
    "MEGU_VANILLA_JAR",
    "MEGU_VELOCITY_FORWARDING",
    "MEGU_VELOCITY_SECRET",
    "MEGU_WAL_PATH",
];

/// The child's overlay directory, inside the per-child home `TMPDIR` already names.
///
/// Sibling children share one cwd, so a cwd-anchored `world_overlay.bin` makes them rotate the
/// same `.bak` siblings: whichever child saves last wins the file, and a rotation can rename
/// another child's live save out from under it. Pinning `MEGU_OVERLAY_DIR` per child moves the
/// whole overlay family (companions, `.bak` generations, the snapshot manifest and its
/// generations) into a directory no other process writes. The cwd stays the parent's: vanilla
/// `assets/` and `datapacks/` reads resolve against it and must keep working, which is why this
/// is a directory pin and not a `chdir`.
fn child_overlay_dir(child_home: &std::path::Path) -> std::path::PathBuf {
    child_home.join("overlay")
}

/// Run exactly `name` in a child and return its status with the receipt it left. Bounded: a
/// fixture that hangs is a failure of that fixture, not a hung suite. A caller whose fixture is
/// *expected* to fail decides what the status means; the receipt and the bound are not weaker for it.
pub(crate) fn run_isolated_child(name: &str) -> (std::process::ExitStatus, String) {
    let receipt = receipt_path(name);
    let _ = std::fs::remove_file(&receipt);
    // The child keeps the parent's cwd: vanilla assets and datapacks resolve
    // cwd-relative (`Path::new("assets")`, `Path::new("datapacks")`), so pinning
    // the cwd would break resource loading. Its overlay *writes* are isolated
    // instead: `MEGU_OVERLAY_DIR` is the one place `world_save_dir()` resolves,
    // so every overlay file, `.bak` generation and snapshot generation the child
    // writes lands under its own home and no sibling child can rotate it.
    // TMPDIR is pinned per child: anything resolving through `std::env::temp_dir`
    // (scratch worlds, receipts, anvil fixtures) is genuinely isolated.
    let tag: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let child_home = std::env::temp_dir().join(format!("megu-child-home-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&child_home);
    std::fs::create_dir_all(&child_home).expect("create isolated child home");
    let overlay_dir = child_overlay_dir(&child_home);
    std::fs::create_dir_all(&overlay_dir).expect("create isolated child overlay dir");
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", name, "--test-threads=1", "--nocapture"])
        .env("MEGU_TEST_CHILD", name)
        .env("MEGU_TEST_RECEIPT", &receipt)
        .env("TMPDIR", &child_home)
        // Pin user-home and XDG/AppData roots to the scratch home so
        // zero-setup JAR discovery never leaks the host developer's
        // `~/.minecraft/versions/1.21.1/1.21.1.jar` into isolated datapack tests.
        .env("HOME", &child_home)
        .env("USERPROFILE", &child_home)
        .env("XDG_DATA_HOME", child_home.join("xdg-data"))
        .env("XDG_CACHE_HOME", child_home.join("xdg-cache"))
        .env("APPDATA", child_home.join("appdata"))
        .env("LOCALAPPDATA", child_home.join("localappdata"))
        // Never added to `CHILD_ENV_SCRUB`: a scrubbed variable is removed again
        // below, which would drop the child back onto the shared cwd overlay.
        .env(crate::OVERLAY_DIR_ENV, &overlay_dir);
    for var in CHILD_ENV_SCRUB {
        cmd.env_remove(var);
    }
    // The child's libtest output must not inherit the suite's stdout/stderr: an
    // intentionally panicking fixture prints its own `test result: FAILED` and
    // `failures:` blocks, and interleaving those lines into the parent log makes
    // log-based counting report phantom failures the parent suite never
    // recorded. Redirect both streams into the receipt sibling file — a file
    // cannot deadlock the child the way an unread pipe can.
    let log_path = receipt.with_extension("log");
    let _ = std::fs::remove_file(&log_path);
    if let Ok(log) = std::fs::File::create(&log_path) {
        let log_err = log.try_clone().expect("clone child log handle");
        cmd.stdout(std::process::Stdio::from(log))
            .stderr(std::process::Stdio::from(log_err));
    }
    let mut child = cmd.spawn().expect("start isolated world fixture");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for isolated fixture") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("isolated world fixture {name} exceeded 180 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let body = std::fs::read_to_string(&receipt).unwrap_or_default();
    let _ = std::fs::remove_file(&receipt);
    let _ = std::fs::remove_file(&log_path);
    let _ = std::fs::remove_dir_all(&child_home);
    (status, body)
}

/// Set `MEGU_OVERLAY_DIR` for the duration of `run`, restoring the previous value — including
/// "unset" — even when an assertion panics: a leaked override would redirect every later save in
/// this process into a scratch directory.
///
/// Process-global, so the caller holds [`global_world_test_guard`]. Shared by every fixture that
/// pins or clears the overlay base rather than each one re-deriving the restore.
pub(crate) fn with_overlay_dir_env<R>(value: Option<&str>, run: impl FnOnce() -> R) -> R {
    struct Restore(Option<std::ffi::OsString>);
    impl std::ops::Drop for Restore {
        fn drop(&mut self) {
            match &self.0 {
                Some(value) => std::env::set_var(crate::OVERLAY_DIR_ENV, value),
                None => std::env::remove_var(crate::OVERLAY_DIR_ENV),
            }
        }
    }
    let _restore = Restore(std::env::var_os(crate::OVERLAY_DIR_ENV));
    match value {
        Some(value) => std::env::set_var(crate::OVERLAY_DIR_ENV, value),
        None => std::env::remove_var(crate::OVERLAY_DIR_ENV),
    }
    run()
}

pub(crate) fn isolated_world_test() -> bool {
    if is_isolated_child() {
        return false;
    }
    let name = harness_name();
    let (status, body) = run_isolated_child(&name);
    assert_eq!(
        body, name,
        "the isolated fixture process never entered {name}; a child that selects no test exits 0"
    );
    assert!(
        status.success(),
        "isolated world fixture {name} failed: {status}"
    );
    true
}

/// The process-global state a world-save fixture mutates, parked around the test body and
/// restored through the loader when it drops.
///
/// `persistence_tests`' MET2/MET3/MET4 fixtures drive `save_world_into` / `load_world_from`
/// over the live stores, so they touch far more than the world overlay: the entity pools, the
/// scheduled-tick and generated-fluid queues, the column/leaf backlogs, the pending block-loot
/// table, generated content, the world RNG, crop ages and `NEXT_EID` all move, and the payload
/// rewrite also re-applies every container, advancement, team, bossbar, statistic, recipe and
/// block-entity store it names. Hand-listing that inside each fixture is what the MET group did,
/// and it restored on the straight-line path only — a failing assertion left the fixture world
/// in every later test. The roster is therefore split by owner instead of re-derived:
///
/// * the stores whose save/load pair is asymmetric (drained by the capture, merged instead of
///   replaced by the load, monotonic, or a bare scalar) are parked in the fields below;
/// * everything else is restored by handing `load_world_from` the payload the world had before
///   the test, because `save_v2.rs` is the only owner that knows the whole layout.
///
/// The guard is a field, not a parameter: the snapshot owns the one mutex every world test
/// serializes on, so a caller cannot take it twice and deadlock on the non-reentrant lock.
#[cfg(megu_vanilla_data)]
pub(crate) struct WorldStateSnapshot {
    /// Held for the snapshot's whole lifetime and released last: every store below is
    /// process-global, so the parking and the restore must not interleave with another test.
    _guard: std::sync::MutexGuard<'static, ()>,
    /// The world before the test, captured into a temporary Anvil directory after parking.
    /// Replayed and removed on `drop`.
    baseline_dir: std::path::PathBuf,
    world: std::collections::HashMap<crate::DimChunkKey, std::collections::HashMap<u32, u32>>,
    /// The loader's own parked entity pools ([`WorldOwnedEntityState`]): falling blocks,
    /// drops, XP orbs, arrows, bobbers, pearls, primed TNT, mobs and the entity-keyed side tables.
    /// This is the loader's owner of exactly these stores, so a fixture cannot forget a pool.
    entities: WorldOwnedEntityState,
    clients: Vec<std::sync::Arc<crate::Client>>,
    region: crate::RegionSets,
    forced: std::collections::HashSet<(i32, i32)>,
    scheduled_blocks: crate::scheduled_ticks::ScheduledTicks,
    tick_idx: u64,
    block_tick_order: i64,
    /// The Overworld owner is only parked when a test already forced it into existence: a
    /// snapshot must not initialize a store the suite never touched.
    generated_fluids: Option<crate::GeneratedFluidOwner>,
    dim_generated_fluids:
        Option<std::collections::HashMap<crate::worldgen::DimId, crate::GeneratedFluidOwner>>,
    unified_block_entities: crate::BlockEntityStore,
    entity_containers: std::collections::HashMap<crate::EntityContainerKey, std::collections::HashMap<i16, crate::Stack>>,
    generated_content: crate::generated_content::Content,
    generated_leaves: Vec<crate::worldgen::GeneratedTick>,
    generation_effects: crate::worldgen::GenerationEffectsIsolationSnapshot,
    gen_seq: u64,
    crops: std::collections::HashMap<crate::DimBlockPos, u8>,
    next_eid: i32,
    world_time: u64,
    rng: u64,
}

#[cfg(megu_vanilla_data)]
impl WorldStateSnapshot {
    /// Park every global the save fixtures mutate and capture the payload `drop` replays.
    ///
    /// Caller supplies nothing: the snapshot takes [`crate::world_guard`] itself, so the
    /// calling test must not hold it.
    pub(crate) fn take() -> WorldStateSnapshot {
        use std::sync::atomic::Ordering;
        let guard = crate::world_guard();
        // Parking first is what makes the capture honest: `save_world_into` drains the
        // generation-effect queues and materializes their staged payloads, so a payload
        // captured over live state would both mutate the state it is capturing and
        // serialize a backlog the parked half already owns.
        // One store per statement: a guard written into the struct literal below would live
        // until the whole snapshot is built, parking every store at once. Each store is
        // drained into a local, whose guard is released at the end of that statement.
        let world = crate::world().take_all();
        let entities = WorldOwnedEntityState::take();
        let clients =
            std::mem::take(&mut *crate::clients().lock().unwrap_or_else(|e| e.into_inner()));
        let region = {
            let region = crate::test_region();
            crate::set_test_region(Default::default(), Default::default());
            region
        };
        let forced = std::mem::take(
            &mut *crate::forceloaded()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let scheduled_blocks = std::mem::replace(
            &mut *crate::block_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            crate::scheduled_ticks::ScheduledTicks::new(),
        );
        let tick_idx = crate::TICK_IDX.swap(0, Ordering::Relaxed);
        let block_tick_order = crate::BLOCK_TICK_ORDER.swap(0, Ordering::Relaxed);
        let generated_fluids = crate::GENERATED_FLUID_OWNER.get().map(|owner| {
            std::mem::replace(
                &mut *owner.lock().unwrap_or_else(|e| e.into_inner()),
                crate::GeneratedFluidOwner::new(),
            )
        });
        let dim_generated_fluids = crate::DIM_GENERATED_FLUID_OWNERS.get().map(|owners| {
            std::mem::take(&mut *owners.lock().unwrap_or_else(|e| e.into_inner()))
        });
        let unified_block_entities = std::mem::take(
            &mut *crate::unified_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let entity_containers = std::mem::take(
            &mut *crate::entity_containers()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let generated_content = std::mem::take(
            &mut *crate::generated_content()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let generated_leaves = crate::worldgen::take_generated_leaf_ticks();
        let generation_effects = crate::worldgen::take_generation_effects_for_isolation();
        let gen_seq = crate::worldgen::generation_seq();
        let crops = std::mem::take(&mut *crate::crops().lock().unwrap_or_else(|e| e.into_inner()));
        let next_eid = crate::NEXT_EID.load(Ordering::SeqCst);
        let world_time = crate::WORLD_TIME.swap(0, Ordering::Relaxed);
        let rng = crate::world_rng::saved_state();
        let snapshot = WorldStateSnapshot {
            world,
            entities,
            clients,
            region,
            forced,
            scheduled_blocks,
            tick_idx,
            block_tick_order,
            generated_fluids,
            dim_generated_fluids,
            unified_block_entities,
            entity_containers,
            generated_content,
            generated_leaves,
            generation_effects,
            gen_seq,
            crops,
            next_eid,
            world_time,
            rng,
            baseline_dir: {
                static SNAPSHOT_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                std::env::temp_dir().join(format!(
                    "megu-world-snapshot-{}-{}",
                    std::process::id(),
                    SNAPSHOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                ))
            },
            _guard: guard,
        };
        if let Err(error) = crate::save_world_in(&snapshot.baseline_dir) {
            eprintln!("[test-isolation] world baseline capture failed: {error}");
        }
        snapshot
    }
}

/// Restore on every unwind path, which is the property the hand-written MET restores lacked.
///
/// Poison-tolerant throughout: an assertion that fails while holding one of these mutexes poisons
/// it, and an `unwrap()` here would panic inside a destructor and abort the binary before the rest
/// of the state came back.
#[cfg(megu_vanilla_data)]
impl std::ops::Drop for WorldStateSnapshot {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        // The loader first: replaying the pre-test payload rewrites every store the layout
        // names (containers, advancements, teams, bossbars, statistics, recipes, block
        // entities, world config, gamerules, spawn, saved players) to the state the test
        // found. A failure is reported rather than swallowed — the payload came from this
        // same process, so a decode error is a real defect, not a fixture artifact.
        if let Err(error) = crate::load_world_in(&self.baseline_dir) {
            eprintln!("[test-isolation] world baseline restore failed: {error}");
        }
        let _ = std::fs::remove_dir_all(&self.baseline_dir);
        // Then the asymmetric half the payload can only approximate: overlay entries merge
        // instead of replacing, the tick/leaf/fluid queues and the generation effects are
        // owned per dimension (the capture records the Overworld only), the RNG stream only
        // moves forward, and `NEXT_EID` never decreases.
        crate::world().restore_all(std::mem::take(&mut self.world));
        std::mem::take(&mut self.entities).restore();
        *crate::clients().lock().unwrap_or_else(|e| e.into_inner()) =
            std::mem::take(&mut self.clients);
        crate::set_test_region(self.region.0.clone(), self.region.1.clone());
        *crate::forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.forced);
        *crate::block_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = std::mem::replace(
            &mut self.scheduled_blocks,
            crate::scheduled_ticks::ScheduledTicks::new(),
        );
        crate::TICK_IDX.store(self.tick_idx, Ordering::Relaxed);
        crate::BLOCK_TICK_ORDER.store(self.block_tick_order, Ordering::Relaxed);
        if let Some(owner) = crate::GENERATED_FLUID_OWNER.get() {
            *owner.lock().unwrap_or_else(|e| e.into_inner()) = self
                .generated_fluids
                .take()
                .unwrap_or_else(crate::GeneratedFluidOwner::new);
        }
        if let Some(owners) = crate::DIM_GENERATED_FLUID_OWNERS.get() {
            *owners.lock().unwrap_or_else(|e| e.into_inner()) =
                self.dim_generated_fluids.take().unwrap_or_default();
        }
        *crate::unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.unified_block_entities);
        *crate::entity_containers()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.entity_containers);
        *crate::generated_content()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.generated_content);
        *crate::crops().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.crops);
        crate::NEXT_EID.store(self.next_eid, Ordering::SeqCst);
        crate::WORLD_TIME.store(self.world_time, Ordering::Relaxed);
        crate::world_rng::restore(self.rng);
        // A re-`init` bumps `generation_seq` and swaps the published queues, so leaves parked
        // under a different generator are dropped instead of queued into a world they never
        // belonged to.
        let same_generation = crate::worldgen::generation_seq() == self.gen_seq;
        let leaves = std::mem::take(&mut self.generated_leaves);
        if !leaves.is_empty() && same_generation {
            crate::worldgen::with_gen(|g| g.append_generated_ticks(leaves, vec![]));
        }
        if same_generation {
            crate::worldgen::restore_generation_effects_for_isolation(std::mem::replace(
                &mut self.generation_effects,
                crate::worldgen::GenerationEffectsIsolationSnapshot::empty(),
            ));
        }
    }
}

/// Remove all Vanilla Anvil world artifacts (and sidecars) from `dir`.
pub(crate) fn remove_world_save(dir: &std::path::Path) -> Result<(), String> {
    let files = [
        "level.dat",
        "level.dat_old",
        "level.dat_new",
        "session.lock",
        crate::WORLD_SESSION_LOCK_FILE,
        "create_factory.bin",
    ];
    for name in files {
        let target = dir.join(name);
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot remove {}: {error}", target.display())),
        }
    }
    let subdirs = [
        "region",
        "entities",
        "poi",
        "playerdata",
        "stats",
        "advancements",
        "data",
        "DIM-1",
        "DIM1",
        "dimensions",
    ];
    for name in subdirs {
        let target = dir.join(name);
        match std::fs::remove_dir_all(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot remove {}: {error}", target.display())),
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct WorldOwnedEntityState {
    falling: Vec<crate::Fall>,
    drops: Vec<crate::Drop>,
    xps: Vec<crate::Xp>,
    arrows: Vec<crate::Arrow>,
    bobbers: Vec<crate::Bobber>,
    pearls: Vec<crate::Pearl>,
    primed: Vec<crate::Primed>,
    mobs: Vec<std::sync::Arc<crate::Mob>>,
    drop_dims: std::collections::HashMap<i32, crate::DimId>,
    entity_dims: std::collections::HashMap<i32, crate::DimId>,
    sheared: crate::EntityIntSet,
    tags: std::collections::HashMap<String, std::collections::HashSet<String>>,
    attributes: std::collections::HashMap<String, std::collections::HashMap<String, f64>>,
    mob_states: crate::EntityIntMap<crate::LiveMobState>,
    sitting_cats: crate::EntityIntSet,
    villagers: std::collections::HashMap<i32, crate::Villager>,
    saved_raids: Vec<(crate::DimId, crate::Raid)>,
    live_raid_mobs: std::collections::HashMap<i32, (crate::DimId, crate::BlockPos, crate::RaidRaiderId)>,
    live_raid_captains: std::collections::HashMap<i32, (crate::DimId, crate::BlockPos)>,
    live_raid_wave_totals: std::collections::HashMap<(crate::DimId, crate::BlockPos), i32>,
    anvil_entities: std::collections::HashMap<crate::AnvilEntityKey, crate::AnvilNbt>,
    anvil_entity_chunks: std::collections::HashSet<(crate::DimId, i32, i32)>,
    anvil_entity_tombstones: std::collections::HashSet<[u8; 16]>,
    anvil_entity_spawns: std::collections::HashSet<crate::AnvilEntityKey>,
}

impl WorldOwnedEntityState {
    pub(crate) fn take() -> Self {
        let falling = std::mem::take(&mut *crate::falling().lock().unwrap_or_else(|e| e.into_inner()));
        let drops = std::mem::take(&mut *crate::drops().lock().unwrap_or_else(|e| e.into_inner()));
        let xps = std::mem::take(&mut *crate::xps().lock().unwrap_or_else(|e| e.into_inner()));
        let arrows = std::mem::take(&mut *crate::arrows().lock().unwrap_or_else(|e| e.into_inner()));
        let bobbers = std::mem::take(&mut *crate::bobbers().lock().unwrap_or_else(|e| e.into_inner()));
        let pearls = std::mem::take(&mut *crate::pearls().lock().unwrap_or_else(|e| e.into_inner()));
        let primed = std::mem::take(&mut *crate::primed().lock().unwrap_or_else(|e| e.into_inner()));
        let mobs = std::mem::take(&mut *crate::mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let drop_dims = std::mem::take(&mut *crate::drop_dims().lock().unwrap_or_else(|e| e.into_inner()));
        let entity_dims =
            std::mem::take(&mut *crate::entity_dims().write().unwrap_or_else(|e| e.into_inner()));
        let sheared = std::mem::take(&mut *crate::sheared().lock().unwrap_or_else(|e| e.into_inner()));
        let tags = std::mem::take(&mut *crate::tags().lock().unwrap_or_else(|e| e.into_inner()));
        let attributes = std::mem::take(&mut *crate::attrs().lock().unwrap_or_else(|e| e.into_inner()));
        let mob_states =
            std::mem::take(&mut *crate::live_mob_states().lock().unwrap_or_else(|e| e.into_inner()));
        let sitting_cats =
            std::mem::take(&mut *crate::sitting_cats().lock().unwrap_or_else(|e| e.into_inner()));
        let villagers =
            std::mem::take(&mut *crate::live_villagers().lock().unwrap_or_else(|e| e.into_inner()));
        let saved_raids =
            std::mem::take(&mut *crate::saved_raids().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_mobs =
            std::mem::take(&mut *crate::live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_captains =
            std::mem::take(&mut *crate::live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()));
        let live_raid_wave_totals =
            std::mem::take(&mut *crate::live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()));
        let anvil_entities =
            std::mem::take(&mut *crate::anvil_entities().lock().unwrap_or_else(|e| e.into_inner()));
        let anvil_entity_chunks =
            std::mem::take(&mut *crate::anvil_entity_chunks().lock().unwrap_or_else(|e| e.into_inner()));
        let anvil_entity_tombstones =
            std::mem::take(&mut *crate::anvil_entity_tombstones().lock().unwrap_or_else(|e| e.into_inner()));
        let anvil_entity_spawns =
            std::mem::take(&mut *crate::anvil_entity_spawns().lock().unwrap_or_else(|e| e.into_inner()));
        Self {
            falling,
            drops,
            xps,
            arrows,
            bobbers,
            pearls,
            primed,
            mobs,
            drop_dims,
            entity_dims,
            sheared,
            tags,
            attributes,
            mob_states,
            sitting_cats,
            villagers,
            saved_raids,
            live_raid_mobs,
            live_raid_captains,
            live_raid_wave_totals,
            anvil_entities,
            anvil_entity_chunks,
            anvil_entity_tombstones,
            anvil_entity_spawns,
        }
    }

    pub(crate) fn restore(self) {
        *crate::falling().lock().unwrap_or_else(|e| e.into_inner()) = self.falling;
        *crate::drops().lock().unwrap_or_else(|e| e.into_inner()) = self.drops;
        *crate::xps().lock().unwrap_or_else(|e| e.into_inner()) = self.xps;
        *crate::arrows().lock().unwrap_or_else(|e| e.into_inner()) = self.arrows;
        *crate::bobbers().lock().unwrap_or_else(|e| e.into_inner()) = self.bobbers;
        *crate::pearls().lock().unwrap_or_else(|e| e.into_inner()) = self.pearls;
        *crate::primed().lock().unwrap_or_else(|e| e.into_inner()) = self.primed;
        *crate::mobs().lock().unwrap_or_else(|e| e.into_inner()) = self.mobs;
        *crate::drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = self.drop_dims;
        *crate::entity_dims().write().unwrap_or_else(|e| e.into_inner()) = self.entity_dims;
        *crate::sheared().lock().unwrap_or_else(|e| e.into_inner()) = self.sheared;
        *crate::tags().lock().unwrap_or_else(|e| e.into_inner()) = self.tags;
        *crate::attrs().lock().unwrap_or_else(|e| e.into_inner()) = self.attributes;
        *crate::live_mob_states().lock().unwrap_or_else(|e| e.into_inner()) = self.mob_states;
        *crate::sitting_cats().lock().unwrap_or_else(|e| e.into_inner()) = self.sitting_cats;
        *crate::live_villagers().lock().unwrap_or_else(|e| e.into_inner()) = self.villagers;
        *crate::saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = self.saved_raids;
        *crate::live_raid_mobs().lock().unwrap_or_else(|e| e.into_inner()) = self.live_raid_mobs;
        *crate::live_raid_captains().lock().unwrap_or_else(|e| e.into_inner()) = self.live_raid_captains;
        *crate::live_raid_wave_totals().lock().unwrap_or_else(|e| e.into_inner()) =
            self.live_raid_wave_totals;
        *crate::anvil_entities().lock().unwrap_or_else(|e| e.into_inner()) = self.anvil_entities;
        *crate::anvil_entity_chunks().lock().unwrap_or_else(|e| e.into_inner()) =
            self.anvil_entity_chunks;
        *crate::anvil_entity_tombstones().lock().unwrap_or_else(|e| e.into_inner()) =
            self.anvil_entity_tombstones;
        *crate::anvil_entity_spawns().lock().unwrap_or_else(|e| e.into_inner()) =
            self.anvil_entity_spawns;
    }
}
