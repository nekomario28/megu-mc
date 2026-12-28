//! Shared process-global test serialization and vanilla-data guards for
//! `megu-worldgen` tests and root `megu` integration fixtures.

use std::sync::{Mutex, MutexGuard, Once};

/// Process-global serialization lock shared by `megu-worldgen` and root `megu`
/// tests whenever global registries, caches, or cwd/env state are mutated.
pub static WORLD_TEST_LOCK: Mutex<()> = Mutex::new(());

static REPO_CWD_ANCHOR: Once = Once::new();

/// Anchor `cargo test -p megu-worldgen` to the workspace root once so relative
/// `assets/` and `datapacks/vanilla/` paths resolve identically whether tests
/// run from `worldgen/` or the repo root.
pub fn ensure_repo_root_cwd() {
    REPO_CWD_ANCHOR.call_once(|| {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = std::path::Path::new(env!("MEGU_REPO_ROOT"));
        if let Ok(cwd) = std::env::current_dir() {
            if cwd == manifest_dir && !cwd.join("assets").is_dir() && root.join("assets").is_dir() {
                let _ = std::env::set_current_dir(root);
            }
        }
    });
}

pub fn global_world_test_guard() -> MutexGuard<'static, ()> {
    ensure_repo_root_cwd();
    WORLD_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn world_guard() -> MutexGuard<'static, ()> {
    global_world_test_guard()
}

#[cfg(megu_vanilla_data)]
const REQUIRED_DATA: &[&str] = &[
    "assets/blocks_1211.json",
    "assets/block_states_1211.json",
    "datapacks/vanilla/multi_noise_biome_tree.json",
    "datapacks/vanilla/data/minecraft/worldgen/noise_settings/overworld.json",
];

#[cfg(megu_vanilla_data)]
pub fn require_vanilla_data() {
    ensure_repo_root_cwd();
    let root = std::path::Path::new(env!("MEGU_REPO_ROOT"));
    if REQUIRED_DATA.iter().any(|p| !root.join(p).exists()) {
        panic!("{}", crate::worldgen::VANILLA_DATA_MISSING);
    }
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

#[cfg(all(test, megu_vanilla_data))]
mod isolated {
    use super::ensure_repo_root_cwd;

    fn harness_name() -> String {
        std::thread::current()
            .name()
            .expect("test harness thread has a name")
            .to_string()
    }

    fn receipt_path(name: &str) -> std::path::PathBuf {
        let tag: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        std::env::temp_dir().join(format!("megu-wg-receipt-{}-{tag}", std::process::id()))
    }

    fn is_isolated_child() -> bool {
        let name = harness_name();
        if std::env::var("MEGU_TEST_CHILD").as_deref() != Ok(name.as_str()) {
            return false;
        }
        if let Ok(path) = std::env::var("MEGU_TEST_RECEIPT") {
            let _ = std::fs::write(path, &name);
        }
        true
    }

    pub fn isolated_world_test() -> bool {
        ensure_repo_root_cwd();
        if is_isolated_child() {
            return false;
        }
        let name = harness_name();
        let receipt = receipt_path(&name);
        let _ = std::fs::remove_file(&receipt);
        let tag: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let child_home =
            std::env::temp_dir().join(format!("megu-wg-child-home-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&child_home);
        std::fs::create_dir_all(&child_home).expect("create isolated child home");
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.current_dir(env!("MEGU_REPO_ROOT"))
            .args(["--exact", &name, "--test-threads=1", "--nocapture"])
            .env("MEGU_TEST_CHILD", &name)
            .env("MEGU_TEST_RECEIPT", &receipt)
            .env("TMPDIR", &child_home)
            .env("HOME", &child_home)
            .env("USERPROFILE", &child_home)
            .env("XDG_DATA_HOME", child_home.join("xdg-data"))
            .env("XDG_CACHE_HOME", child_home.join("xdg-cache"))
            .env("APPDATA", child_home.join("appdata"))
            .env("LOCALAPPDATA", child_home.join("localappdata"));
        let log_path = receipt.with_extension("log");
        let _ = std::fs::remove_file(&log_path);
        if let Ok(log) = std::fs::File::create(&log_path) {
            let log_err = log.try_clone().expect("clone child log handle");
            cmd.stdout(std::process::Stdio::from(log))
                .stderr(std::process::Stdio::from(log_err));
        }
        let mut child = cmd.spawn().expect("start isolated worldgen fixture");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for isolated fixture") {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated worldgen fixture {name} exceeded 180 seconds");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let body = std::fs::read_to_string(&receipt).unwrap_or_default();
        let _ = std::fs::remove_file(&receipt);
        let _ = std::fs::remove_file(&log_path);
        let _ = std::fs::remove_dir_all(&child_home);
        assert_eq!(
            body, name,
            "the isolated fixture process never entered {name}; a child that selects no test exits 0"
        );
        assert!(
            status.success(),
            "isolated worldgen fixture {name} failed: {status}"
        );
        true
    }
}

#[cfg(all(test, megu_vanilla_data))]
pub use isolated::isolated_world_test;
