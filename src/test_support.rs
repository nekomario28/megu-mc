//! Persistence tests run in a fresh process: a loader touches many global stores and
//! derived indexes, so saving only a subset of them is not a reversible fixture.

/// The data files this branch ships in the tree. `tools/vanilla_data/gen_vanilla_data.sh`
/// can rewrite them from a 1.21.1 jar, but they are committed here on purpose: the suite
/// reads them, so a checkout without them is a broken checkout, not a normal state.
#[cfg_attr(not(megu_vanilla_data), allow(dead_code))]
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
#[cfg_attr(not(megu_vanilla_data), allow(dead_code))]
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
    "MEGU_BACKUP_MAX_KEEP",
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
