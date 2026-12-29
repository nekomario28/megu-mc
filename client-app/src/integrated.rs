// SPDX-License-Identifier: LGPL-3.0-or-later
//! Real `--quickPlaySingleplayer <world>` support: resolve the `megu`
//! server binary, launch it on an ephemeral loopback port with the world save
//! rooted at `<gameDir>/saves/<world>`, wait for TCP readiness, and always
//! terminate + reap the child via a `Drop` guard.

use std::env;
use std::fs;
use std::io;
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::CliConfig;
use crate::settings::{ClientSettings, HostMapFairPlaySettings};

/// Upper bound for the integrated server to start listening.
const READY_TIMEOUT: Duration = Duration::from_secs(15);
const READY_POLL: Duration = Duration::from_millis(50);

/// The integrated host binds loopback only — never `0.0.0.0`, so a
/// singleplayer or friend-hosted world is unreachable from the LAN even
/// when a friend relay exposes it to remote guests.
pub const INTEGRATED_BIND_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// The dedicated `megu` server's conventional port. Integrated
/// singleplayer/friend-hosted worlds must never claim it: a player
/// running a dedicated `megu` server on `25565` while playing
/// singleplayer on the same PC would otherwise collide.
pub const DEDICATED_SERVER_PORT: u16 = 25565;

/// Allocate the integrated host's OS-assigned ephemeral port on loopback.
/// Binding port `0` — never a fixed port — is what guarantees an
/// integrated world can never collide with a dedicated `megu` server
/// running on the same machine.
fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind((INTEGRATED_BIND_IP, 0))
        .map_err(|e| format!("cannot allocate loopback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read loopback port: {e}"))?
        .port();
    // Ephemeral allocations never land on 25565 on any platform, but the
    // dedicated-server collision guarantee is worth a fail-closed check.
    if port == DEDICATED_SERVER_PORT {
        return Err(
            "OS assigned the dedicated-server port to the integrated host".to_string(),
        );
    }
    Ok(port)
}

/// The only location an integrated or friend-hosted world may live:
/// `<gameDir>/saves/<world>` after [`validate_world_name`] rejects every
/// separator, traversal segment, dot name and control character — so a
/// world name can never write outside `saves/`.
pub fn world_save_dir(game_dir: &Path, world_name: &str) -> Result<PathBuf, String> {
    validate_world_name(world_name)?;
    Ok(game_dir.join("saves").join(world_name))
}

/// A running integrated `megu` server child. Dropping kills and reaps it.
pub struct SingleplayerServer {
    child: Child,
    pub port: u16,
    stderr: Arc<Mutex<String>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
    /// Last world-pause state written to the child's command stdin, so a frame
    /// loop that re-asserts the same state writes nothing (`None` = nothing
    /// written yet, i.e. "not paused", the server's boot state).
    paused: Option<bool>,
}

impl SingleplayerServer {
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from((INTEGRATED_BIND_IP, self.port))
    }

    /// Vanilla `Minecraft.setScreen` + `IntegratedServer.setDefaultGameType`
    /// pause plumbing: the singleplayer world stops ticking while the pause
    /// menu is up, and resumes when it closes.
    ///
    /// The client owns the pause *screen*; the world tick loop lives in the
    /// integrated `megu` child, which reads one command per line from the
    /// stdin this guard keeps piped. `true` writes `__megu_sp_pause 1`,
    /// `false` writes `__megu_sp_pause 0`, and a repeated state is
    /// deduplicated here so a per-frame caller writes only on transitions.
    ///
    /// Returns `true` only when bytes actually reached the child.
    pub fn set_paused(&mut self, paused: bool) -> bool {
        if self.paused == Some(paused) {
            return false;
        }
        let Some(stdin) = self.child.stdin.as_mut() else {
            return false;
        };
        let line = if paused {
            "__megu_sp_pause 1\n"
        } else {
            "__megu_sp_pause 0\n"
        };
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            // A dead child already lost its world; the pause request is
            // unreachable, so the next poll retries rather than claiming it.
            return false;
        }
        self.paused = Some(paused);
        true
    }

    /// Bounded child-stderr capture, mirrored to this process's stderr while the
    /// server runs. Tests and diagnostics use this to distinguish a successful
    /// vanilla-datapack boot from the explicit flat-generator fallback.
    pub fn stderr_capture(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.stderr)
    }
}

fn spawn_stderr_tee(child: &mut Child) -> (Arc<Mutex<String>>, thread::JoinHandle<()>) {
    let captured = Arc::new(Mutex::new(String::new()));
    let writer = Arc::clone(&captured);
    let mut pipe = child
        .stderr
        .take()
        .expect("integrated server stderr must be piped");
    let thread = thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    let _ = std::io::stderr().write_all(chunk);
                    if let Ok(mut text) = writer.lock() {
                        // Startup diagnostics are small and early. Cap the capture so a
                        // chatty long-running server cannot grow memory without bound.
                        if text.len() < 256 * 1024 {
                            text.push_str(&String::from_utf8_lossy(chunk));
                            if text.len() > 256 * 1024 {
                                text.truncate(256 * 1024);
                            }
                        }
                    }
                }
            }
        }
    });
    (captured, thread)
}

impl Drop for SingleplayerServer {
    fn drop(&mut self) {
        // Prefer a graceful SIGTERM so the server can run its save_world()
        // shutdown path; fall back to kill() if it does not exit promptly.
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            // Give the server up to 10s to finish `save_world()` and exit
            // cleanly on SIGTERM before falling back to SIGKILL (fast exits
            // still return on the first 25 ms poll with zero extra delay).
            let started = Instant::now();
            let deadline = started + Duration::from_secs(10);
            loop {
                match self.child.try_wait() {
                    // Even an already-reaped child must fall through so the stderr
                    // tee is joined and the captured boot diagnostics are complete.
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if Instant::now() >= deadline => break,
                    Ok(None) => {
                        let poll_ms = if started.elapsed() < Duration::from_millis(200) {
                            2
                        } else {
                            10
                        };
                        thread::sleep(Duration::from_millis(poll_ms));
                    }
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }
}

/// The `[anticheat]` anti-xray family toggles the Megu Settings
/// Fair-Play tab owns per hosted world. Persisted in the world's own
/// `server.toml` — the same file the integrated server reads at boot
/// (`server_config_boot`) and re-reads on `/reload` — so the values are
/// per-world by construction, default off, and survive restarts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldHostAntiCheat {
    /// `[anticheat] antixray` — hide buried ores/chests from x-ray clients.
    pub anti_xray: bool,
    /// `[anticheat] hide_underground` — hide deep sections as rock.
    pub hide_underground: bool,
    /// `[anticheat] antifullbright` — hide sealed-cave light.
    pub anti_fullbright: bool,
}

impl WorldHostAntiCheat {
    /// `(toml key, value)` triples in the server's `[anticheat]` table.
    fn keys(self) -> [(&'static str, bool); 3] {
        [
            ("antixray", self.anti_xray),
            ("hide_underground", self.hide_underground),
            ("antifullbright", self.anti_fullbright),
        ]
    }
}

/// `true`/`false` TOML scalar (trailing `#` comments tolerated), else `None`.
fn ac_toml_bool(text: &str) -> Option<bool> {
    let value = text.split('#').next().unwrap_or("").trim();
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `key = value` line matcher: the trimmed line must start with `key`
/// followed by optional whitespace and `=`.
fn ac_key_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(key)?;
    let rest = rest.trim_start();
    rest.strip_prefix('=')
}

/// Read the world's `[anticheat]` toggles from `<world_dir>/server.toml`.
/// Missing file or keys mean off — the server defaults.
pub fn read_world_anticheat(world_dir: &Path) -> WorldHostAntiCheat {
    let mut cfg = WorldHostAntiCheat::default();
    let Ok(text) = fs::read_to_string(world_dir.join("server.toml")) else {
        return cfg;
    };
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed.trim_start_matches('[').trim_end_matches(']') == "anticheat";
            continue;
        }
        if !in_section {
            continue;
        }
        for (key, slot) in [
            ("antixray", &mut cfg.anti_xray),
            ("hide_underground", &mut cfg.hide_underground),
            ("antifullbright", &mut cfg.anti_fullbright),
        ] {
            if let Some(value) = ac_key_value(trimmed, key).and_then(ac_toml_bool) {
                *slot = value;
            }
        }
    }
    cfg
}

/// Persist the toggles into `<world_dir>/server.toml`, preserving every
/// other line (comments, other tables, other keys). Keys absent from an
/// existing `[anticheat]` table are appended at the end of that table;
/// a missing table is appended at end of file. Returns `Ok(false)` when
/// the file already matched — the caller can skip the `/reload`.
pub fn write_world_anticheat(world_dir: &Path, cfg: &WorldHostAntiCheat) -> Result<bool, String> {
    let path = world_dir.join("server.toml");
    let existed = path.exists();
    let text = if existed {
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?
    } else {
        String::new()
    };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();

    // Locate the `[anticheat]` table: header index and the index of the
    // next table header (or EOF) that closes it.
    let mut span: Option<(usize, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let name = trimmed.trim_start_matches('[').trim_end_matches(']');
        if name == "anticheat" {
            let mut end = lines.len();
            for (j, next) in lines.iter().enumerate().skip(i + 1) {
                if next.trim_start().starts_with('[') {
                    end = j;
                    break;
                }
            }
            span = Some((i, end));
            break;
        }
    }

    let wanted = cfg.keys();
    let mut wrote = false;
    match span {
        Some((start, end)) => {
            let mut found = [false; 3];
            for line in lines.iter_mut().take(end).skip(start + 1) {
                let trimmed = line.trim().to_owned();
                for (k, (key, value)) in wanted.iter().enumerate() {
                    if ac_key_value(&trimmed, key).is_some() {
                        let indent = line.len() - line.trim_start().len();
                        let newline = format!(
                            "{}{} = {}",
                            " ".repeat(indent),
                            key,
                            if *value { "true" } else { "false" }
                        );
                        if *line != newline {
                            *line = newline;
                            wrote = true;
                        }
                        found[k] = true;
                    }
                }
            }
            let missing: Vec<String> = wanted
                .iter()
                .enumerate()
                .filter(|(k, _)| !found[*k])
                .map(|(_, (key, value))| {
                    format!("{key} = {}", if *value { "true" } else { "false" })
                })
                .collect();
            if !missing.is_empty() {
                for (offset, key_line) in missing.iter().enumerate() {
                    lines.insert(end + offset, key_line.clone());
                }
                wrote = true;
            }
        }
        None => {
            if !existed {
                lines.push(
                    "# megu settings. Every key is optional; delete this file to get it back."
                        .into(),
                );
                lines.push("# Environment variables (MEGU_*) override anything set here.".into());
                lines.push(String::new());
            }
            lines.push("[anticheat]".to_string());
            for (key, value) in wanted {
                lines.push(format!("{key} = {}", if value { "true" } else { "false" }));
            }
            wrote = true;
        }
    }

    if !wrote && existed {
        return Ok(false);
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    fs::write(&path, out).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(true)
}

/// Fail-closed world-name validation: the name becomes a single path
/// component under `<gameDir>/saves/`, so separators, traversal segments,
/// dot names, empty strings and control characters are all rejected.
pub fn validate_world_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty --quickPlaySingleplayer world name".to_string());
    }
    if name == "." || name == ".." {
        return Err(format!(
            "invalid --quickPlaySingleplayer world name '{name}'"
        ));
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!(
            "invalid --quickPlaySingleplayer world name '{name}': path separators are not allowed"
        ));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(format!(
            "invalid --quickPlaySingleplayer world name '{name}': control characters are not allowed"
        ));
    }
    Ok(())
}

/// Enqueue the platform server-binary names inside `dir`: `megu`
/// everywhere, plus `megu.exe` — the name the Windows toolchain
/// actually emits — tried first there.
#[cfg(windows)]
fn push_server_bin_candidates(candidates: &mut Vec<PathBuf>, dir: &Path) {
    candidates.push(dir.join("megu.exe"));
    candidates.push(dir.join("megu"));
}

#[cfg(not(windows))]
fn push_server_bin_candidates(candidates: &mut Vec<PathBuf>, dir: &Path) {
    candidates.push(dir.join("megu"));
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn canonicalize_best_effort(path: PathBuf) -> PathBuf {
    fs::canonicalize(&path).unwrap_or(path)
}

fn absolute_path_best_effort(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    canonicalize_best_effort(path)
}

/// Resolve the `megu` server binary (`megu.exe` on Windows).
/// Order: `--server-bin`, `MEGU_SERVER_BIN`, a `megu` sibling of
/// this executable, then `target/{debug,release}/megu` relative to
/// the working directory and to ancestors of the working directory and
/// this executable.
pub fn resolve_server_bin(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        let path = path.to_path_buf();
        if is_executable_file(&path) {
            return Ok(canonicalize_best_effort(path));
        }
        return Err(format!(
            "--server-bin '{}' does not exist or is not a file",
            path.display()
        ));
    }
    if let Ok(env_path) = env::var("MEGU_SERVER_BIN") {
        if !env_path.is_empty() {
            let path = PathBuf::from(&env_path);
            if is_executable_file(&path) {
                return Ok(canonicalize_best_effort(path));
            }
            return Err(format!(
                "MEGU_SERVER_BIN '{}' does not exist or is not a file",
                path.display()
            ));
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_server_bin_candidates(&mut candidates, dir);
        }
    }
    let mut bases: Vec<PathBuf> = vec![env::current_dir().unwrap_or_else(|_| PathBuf::from("."))];
    if let Ok(exe) = env::current_exe() {
        bases.extend(exe.ancestors().skip(1).take(6).map(Path::to_path_buf));
    }
    for base in bases {
        for profile in ["debug", "release"] {
            push_server_bin_candidates(&mut candidates, &base.join("target").join(profile));
        }
        push_server_bin_candidates(&mut candidates, &base);
    }
    for candidate in candidates {
        if is_executable_file(&candidate) {
            return Ok(canonicalize_best_effort(candidate));
        }
    }
    Err(
        "could not locate the megu server binary (set --server-bin <path> or MEGU_SERVER_BIN)"
            .to_string(),
    )
}

/// Return the runtime payload pieces missing from `dir`, in the fixed order
/// used by user-facing diagnostics. `vanilla_graphics_facts_1211.json` is in
/// the list because the tint, dye and mob-effect lanes read it instead of a
/// table of their own: a runtime without it renders wrong colours, so an
/// incomplete root must not be reported as launchable.
const REQUIRED_RUNTIME_ASSETS: [&str; 11] = [
    "block_states_1211.json",
    "blocks_1211.json",
    "block_predicates_1211.bin",
    "block_state_facts_1211.bin",
    "collision_shape_full_1211.bin",
    "mineshaft_support_1211.bin",
    "multiface_support_1211.bin",
    "structure_state_transforms_1211.bin",
    "template_solid_1211.bin",
    "feature_order_1211.json",
    "vanilla_graphics_facts_1211.json",
];

fn missing_runtime_root_parts(dir: &Path) -> Vec<String> {
    let mut missing = Vec::new();
    if !dir.join("config_packets.bin").is_file() {
        missing.push("config_packets.bin".to_string());
    }
    if !dir.join("datapacks").is_dir() {
        missing.push("datapacks/".to_string());
    }
    for name in REQUIRED_RUNTIME_ASSETS {
        let rel = format!("assets/{name}");
        if !dir.join(&rel).is_file() {
            missing.push(rel);
        }
    }
    missing
}

fn push_runtime_root_candidate(candidates: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidates.iter().any(|existing| existing == &candidate) {
        candidates.push(candidate);
    }
}

/// Runtime-root candidates in their deterministic search order. When the
/// server binary lives inside `<gameDir>` (the normal installed layout), only
/// its ancestors through `<gameDir>` are considered before the explicit
/// `<gameDir>/megu-runtime` bundles: an outer source checkout or unrelated
/// parent install must not silently satisfy that game directory. An external
/// server binary keeps the ancestor-first development/bundle fallback, then
/// `<gameDir>/bin`, `<gameDir>`, and sorted direct bundle children.
fn runtime_root_candidates(server_bin: &Path, game_dir: &Path) -> Vec<PathBuf> {
    let explicit = env::var_os("MEGU_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty());
    runtime_root_candidates_with_override(server_bin, game_dir, explicit.as_deref())
}

fn runtime_root_candidates_with_override(
    server_bin: &Path,
    game_dir: &Path,
    explicit_runtime_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let resolved_bin = absolute_path_best_effort(server_bin);
    let game_dir = absolute_path_best_effort(game_dir);
    let mut candidates = Vec::new();
    if let Some(dir) = explicit_runtime_dir {
        push_runtime_root_candidate(&mut candidates, absolute_path_best_effort(dir));
    }
    let bin_inside_game = resolved_bin.starts_with(&game_dir);
    if let Some(dir) = resolved_bin.parent() {
        for ancestor in dir.ancestors().filter(|path| !path.as_os_str().is_empty()) {
            push_runtime_root_candidate(&mut candidates, ancestor.to_path_buf());
            if bin_inside_game && ancestor == game_dir {
                break;
            }
        }
    }
    push_runtime_root_candidate(&mut candidates, game_dir.join("bin"));
    push_runtime_root_candidate(&mut candidates, game_dir.clone());

    let runtime_dir = game_dir.join("megu-runtime");
    push_runtime_root_candidate(&mut candidates, runtime_dir.clone());
    if let Ok(entries) = fs::read_dir(&runtime_dir) {
        let mut bundles: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        bundles.sort();
        for bundle in bundles {
            push_runtime_root_candidate(&mut candidates, bundle);
        }
    }
    candidates
}

/// Locate the server runtime root: a complete directory containing
/// `config_packets.bin`, `datapacks/` and `assets/block_states_1211.json`.
fn find_runtime_root(server_bin: &Path, game_dir: &Path) -> Option<PathBuf> {
    runtime_root_candidates(server_bin, game_dir)
        .into_iter()
        .find(|dir| missing_runtime_root_parts(dir).is_empty())
}

/// Whether an installed oracle pack can launch without zero-setup assets.
pub fn has_complete_runtime(cfg: &CliConfig) -> bool {
    let game_dir = cfg.game_dir.as_deref().unwrap_or_else(|| Path::new("."));
    resolve_server_bin(cfg.server_bin.as_deref())
        .ok()
        .is_some_and(|bin| find_runtime_root(&bin, game_dir).is_some())
}

#[derive(Debug, PartialEq, Eq)]
struct ZeroSetupRuntime {
    blocks_json: PathBuf,
    vanilla_jar: PathBuf,
}

const BLOCKS_JSON: &str = "blocks_1211.json";
const ZERO_SETUP_MARKER: &str = ".megu-zero-setup";

/// Environment roots Megu's per-user cache directory resolves from. Populating
/// it from the process environment is the only OS-dependent part of the lookup.
#[derive(Clone, Debug, Default)]
struct CacheEnv {
    home: Option<PathBuf>,
    xdg_cache_home: Option<PathBuf>,
    localappdata: Option<PathBuf>,
}

impl CacheEnv {
    fn from_process_env() -> Self {
        let get = |key: &str| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty())
        };
        Self {
            home: get("HOME").or_else(|| get("USERPROFILE")),
            xdg_cache_home: get("XDG_CACHE_HOME"),
            localappdata: get("LOCALAPPDATA"),
        }
    }
}

/// Key of the per-OS cache layout matching the running target.
fn current_os_key() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// Per-user cache root that holds downloaded runtimes and bootstrapped assets:
/// `%LOCALAPPDATA%\megu`, `~/Library/Caches/megu`, or `$XDG_CACHE_HOME/megu`.
fn megu_cache_root_for_os(os: &str, env: &CacheEnv) -> Option<PathBuf> {
    if os == "windows" {
        env.localappdata
            .clone()
            .or_else(|| env.home.as_ref().map(|h| h.join("AppData/Local")))
    } else if os == "macos" {
        env.home.as_ref().map(|h| h.join("Library/Caches"))
    } else {
        env.xdg_cache_home
            .clone()
            .or_else(|| env.home.as_ref().map(|h| h.join(".cache")))
    }
    .map(|base| base.join("megu"))
}

fn megu_cache_root() -> Option<PathBuf> {
    megu_cache_root_for_os(current_os_key(), &CacheEnv::from_process_env())
}

/// `blocks_1211.json` locations inside the Megu cache dir: a staged zero-setup
/// runtime bundle first, then the flat asset a download writes beside it.
fn megu_cache_blocks_candidates(os: &str, env: &CacheEnv) -> Vec<PathBuf> {
    let Some(cache) = megu_cache_root_for_os(os, env) else {
        return Vec::new();
    };
    vec![
        cache
            .join("megu-runtime/zero-setup/assets")
            .join(BLOCKS_JSON),
        cache.join("assets").join(BLOCKS_JSON),
    ]
}

fn local_vanilla_jar_candidates(game_dir: &Path) -> Vec<PathBuf> {
    const VERSION_JAR: &str = "versions/1.21.1/1.21.1.jar";
    const PRISM_JAR: &str =
        "PrismLauncher/libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar";
    let mut jars = vec![game_dir.join(VERSION_JAR), game_dir.join("1.21.1.jar")];
    let get = |key| env::var_os(key).map(PathBuf::from);
    let home = get("HOME").or_else(|| get("USERPROFILE"));
    let (launcher, data) = if cfg!(target_os = "windows") {
        let roaming = get("APPDATA").or_else(|| home.as_ref().map(|h| h.join("AppData/Roaming")));
        (roaming.as_ref().map(|r| r.join(".minecraft")), roaming)
    } else if cfg!(target_os = "macos") {
        let app = home.as_ref().map(|h| h.join("Library/Application Support"));
        (app.as_ref().map(|a| a.join("minecraft")), app)
    } else {
        let data = get("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        if let Some(h) = &home {
            jars.push(
                h.join(".var/app/com.mojang.Minecraft/.minecraft")
                    .join(VERSION_JAR),
            );
            jars.push(
                h.join(".var/app/org.prismlauncher.PrismLauncher/data")
                    .join(PRISM_JAR),
            );
        }
        (home.map(|h| h.join(".minecraft")), data)
    };
    if let Some(launcher) = launcher {
        jars.push(launcher.join(VERSION_JAR));
    }
    if let Some(data) = data {
        jars.push(data.join(PRISM_JAR));
        jars.push(data.join("ModrinthApp/meta").join(VERSION_JAR));
    }
    if let Some(cache) = megu_cache_root() {
        jars.push(cache.join(VERSION_JAR));
    }
    jars
}

fn has_vanilla_jar_data(path: &Path) -> bool {
    // Match the server JAR fallback's required data markers. Inspect the
    // central directory, not the compressed contents; the server owns parsing.
    const MARKERS: [&str; 4] = [
        "data/minecraft/dimension_type/overworld.json",
        "data/minecraft/worldgen/noise_settings/overworld.json",
        "data/minecraft/worldgen/biome/plains.json",
        "data/minecraft/tags/block/mineable/pickaxe.json",
    ];
    const BUNDLER: &str = "META-INF/versions/1.21.1/server-1.21.1.jar";
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024 * 1024)
        && megu_core::zip_archive::LazyZipIndex::open_filtered(path, |name| {
            name == BUNDLER || MARKERS.contains(&name)
        })
        .is_ok_and(|jar| {
            let has = |name| jar.entries().iter().any(|entry| entry.name == name);
            has(BUNDLER) || MARKERS.into_iter().all(has)
        })
}

fn find_zero_setup_runtime(
    server_bin: &Path,
    game_dir: &Path,
    vanilla_jar: Option<&Path>,
    blocks_json: Option<&Path>,
) -> Option<ZeroSetupRuntime> {
    let cache_blocks =
        megu_cache_blocks_candidates(current_os_key(), &CacheEnv::from_process_env());
    find_zero_setup_runtime_with_cache(
        server_bin,
        game_dir,
        vanilla_jar,
        blocks_json,
        &cache_blocks,
    )
}

/// Zero-setup discovery with the Megu cache candidates passed in, so the search
/// order stays testable without touching the process environment. The caller
/// has already ruled out a complete runtime root, so `blocks_1211.json` is
/// looked up in the runtime-root tree first and in the Megu cache dir last.
fn find_zero_setup_runtime_with_cache(
    server_bin: &Path,
    game_dir: &Path,
    vanilla_jar: Option<&Path>,
    blocks_json: Option<&Path>,
    cache_blocks: &[PathBuf],
) -> Option<ZeroSetupRuntime> {
    let blocks_json = if let Some(path) = blocks_json {
        path.is_file().then(|| path.to_path_buf())?
    } else {
        runtime_root_candidates(server_bin, game_dir)
            .into_iter()
            .map(|root| root.join("assets").join(BLOCKS_JSON))
            .chain(cache_blocks.iter().cloned())
            .find(|path| path.is_file())?
    };
    let explicit_jar = vanilla_jar
        .map(Path::to_path_buf)
        .or_else(|| env::var_os("MEGU_VANILLA_JAR").map(PathBuf::from));
    let vanilla_jar = match explicit_jar {
        Some(path) => has_vanilla_jar_data(&path).then_some(path)?,
        None => local_vanilla_jar_candidates(game_dir)
            .into_iter()
            .find(|path| has_vanilla_jar_data(path))?,
    };
    Some(ZeroSetupRuntime {
        blocks_json: absolute_path_best_effort(&blocks_json),
        vanilla_jar: absolute_path_best_effort(&vanilla_jar),
    })
}

fn runtime_root_error(server_bin: &Path, game_dir: &Path) -> String {
    let mut error = format!(
        "could not find a complete megu runtime root for server '{}' in game dir '{}'; required: config_packets.bin, datapacks/, and the complete assets/*_1211 block-registry pack",
        server_bin.display(),
        game_dir.display()
    );
    error.push_str("\nsearched in order:");
    for candidate in runtime_root_candidates(server_bin, game_dir) {
        let missing = missing_runtime_root_parts(&candidate);
        if missing.is_empty() {
            error.push_str(&format!("\n  - {} (complete)", candidate.display()));
        } else {
            error.push_str(&format!(
                "\n  - {} (missing {})",
                candidate.display(),
                missing.join(", ")
            ));
        }
    }
    let bundle_dir = absolute_path_best_effort(game_dir).join("megu-runtime");
    if let Err(err) = fs::read_dir(&bundle_dir) {
        error.push_str(&format!(
            "\ncould not scan release bundle dir {}: {err}",
            bundle_dir.display()
        ));
    }
    error.push_str(&format!(
        "\nstage the generated runtime data in one of these locations or in a direct child of {}; incomplete roots are skipped",
        bundle_dir.display()
    ));
    error.push_str(
        "\nzero-setup instead needs a vanilla 1.21.1.jar plus blocks_1211.json in the game dir, a Minecraft launcher install, or the megu cache dir",
    );
    error
}

#[cfg(unix)]
fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    if let Ok(meta) = dst.symlink_metadata() {
        // Heal broken symlinks (e.g. from an earlier relative-path bug) so the
        // world recovers cleanly on next launch.
        if meta.file_type().is_symlink() && !dst.exists() {
            let _ = fs::remove_file(dst);
        } else {
            return Ok(());
        }
    }
    let abs_src = canonicalize_best_effort(src.to_path_buf());
    match std::os::unix::fs::symlink(&abs_src, dst) {
        Ok(()) => Ok(()),
        Err(_) if abs_src.is_dir() => copy_dir_all(&abs_src, dst),
        Err(_) => fs::copy(&abs_src, dst).map(|_| ()),
    }
}

#[cfg(not(unix))]
fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    if dst.symlink_metadata().is_ok() {
        return Ok(());
    }
    if src.is_dir() {
        copy_dir_all(src, dst)
    } else {
        fs::copy(src, dst).map(|_| ())
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Expose the server runtime assets (`assets/`, `datapacks/vanilla`,
/// `config_packets.bin`) inside the per-world run directory, which doubles as
/// the server's working directory and save location.
///
/// Only `datapacks/vanilla` is linked when present so repository test datapacks
/// (such as `modtest`/`testpack`) are not loaded into player singleplayer worlds.
fn prepare_world_dir(world_dir: &Path, runtime_root: &Path) -> Result<(), String> {
    let runtime_root = canonicalize_best_effort(runtime_root.to_path_buf());
    fs::create_dir_all(world_dir)
        .map_err(|e| format!("cannot create world dir {}: {e}", world_dir.display()))?;
    let assets = world_dir.join("assets");
    let marker = assets.join(ZERO_SETUP_MARKER);
    if assets.symlink_metadata().is_ok_and(|m| m.is_dir()) && marker.is_file() {
        // Upgrade an existing zero-setup world without replacing its save or
        // modifying a shared asset symlink. Reuse the staged directory.
        for name in REQUIRED_RUNTIME_ASSETS {
            let dst = assets.join(name);
            if name == BLOCKS_JSON && dst.symlink_metadata().is_ok() {
                fs::remove_file(&dst)
                    .map_err(|e| format!("cannot replace {}: {e}", dst.display()))?;
            }
            link_or_copy(&runtime_root.join("assets").join(name), &dst)
                .map_err(|e| format!("cannot install {}: {e}", dst.display()))?;
        }
        fs::remove_file(&marker).map_err(|e| format!("cannot remove {}: {e}", marker.display()))?;
    }
    for name in ["assets", "config_packets.bin"] {
        link_or_copy(&runtime_root.join(name), &world_dir.join(name))
            .map_err(|e| format!("cannot link {} into {}: {e}", name, world_dir.display()))?;
    }
    let vanilla_dp = runtime_root.join("datapacks").join("vanilla");
    let world_dp = world_dir.join("datapacks");
    if vanilla_dp.is_dir() {
        // If a previous launch created a broken symlink at `world_dir/datapacks`,
        // clear it before creating the real `datapacks/` directory.
        if let Ok(meta) = world_dp.symlink_metadata() {
            if meta.file_type().is_symlink() && !world_dp.exists() {
                let _ = fs::remove_file(&world_dp);
            }
        }
        let is_symlink = world_dp
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink());
        if !is_symlink && (world_dp.symlink_metadata().is_err() || world_dp.is_dir()) {
            fs::create_dir_all(&world_dp).map_err(|e| {
                format!("cannot create datapacks dir {}: {e}", world_dp.display())
            })?;
            link_or_copy(&vanilla_dp, &world_dp.join("vanilla")).map_err(|e| {
                format!(
                    "cannot link datapacks/vanilla into {}: {e}",
                    world_dir.display()
                )
            })?;
        }
    } else {
        link_or_copy(&runtime_root.join("datapacks"), &world_dp)
            .map_err(|e| format!("cannot link datapacks into {}: {e}", world_dir.display()))?;
    }
    Ok(())
}

impl ZeroSetupRuntime {
    fn prepare_world_dir(&self, world_dir: &Path) -> Result<PathBuf, String> {
        let assets = world_dir.join("assets");
        let dst = assets.join(BLOCKS_JSON);
        let prepare = || -> io::Result<()> {
            fs::create_dir_all(world_dir)?;
            match assets.symlink_metadata() {
                Ok(meta) if meta.is_dir() => {}
                // Never seed an existing asset symlink by writing through it.
                Ok(meta) if meta.file_type().is_symlink() && assets.is_dir() && dst.is_file() => {
                    return Ok(())
                }
                Ok(meta) if meta.file_type().is_symlink() && !assets.exists() => {
                    fs::remove_file(&assets)?;
                    fs::create_dir(&assets)?;
                    fs::write(assets.join(ZERO_SETUP_MARKER), [])?;
                }
                Ok(_) => return Err(io::Error::other("assets is not a writable world directory")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&assets)?;
                    fs::write(assets.join(ZERO_SETUP_MARKER), [])?;
                }
                Err(e) => return Err(e),
            }
            link_or_copy(&self.blocks_json, &dst)?;
            if dst.is_file() {
                Ok(())
            } else {
                Err(io::Error::other("staged block table is not a file"))
            }
        };
        prepare().map_err(|e| {
            format!(
                "cannot stage zero-setup block table in {}: {e}",
                world_dir.display()
            )
        })?;
        // The child changes directory, so pass an absolute version-pack path.
        Ok(absolute_path_best_effort(&assets))
    }

    fn apply_env(&self, command: &mut Command, assets: &Path) {
        command
            .env("MEGU_VANILLA_JAR", &self.vanilla_jar)
            .env("MEGU_VERSION_DIR", assets);
    }
}

/// Resolve `<gameDir>/mods` for the integrated singleplayer server when that
/// directory exists, canonicalized so the child sees a valid absolute path
/// regardless of its `current_dir(&world_dir)`.
pub fn resolve_mods_dir(game_dir: &Path) -> Option<PathBuf> {
    let mods = game_dir.join("mods");
    mods.is_dir().then(|| canonicalize_best_effort(mods))
}

/// The integrated server should stream at least what the client intends to
/// draw: the resolved view distance when a settings source or an explicit
/// `--view-distance` supplied one, otherwise `None` (keep the server
/// default).
pub fn server_view_distance(cfg: &CliConfig) -> Option<i8> {
    (cfg.view_distance_explicit || cfg.settings_source_present).then_some(cfg.view_distance)
}

/// Environment variable carrying the map fair-play master switch.
pub const FAIR_PLAY_ENV_ENABLED: &str = "MEGU_FAIR_PLAY";
/// Environment variable carrying the cave-map permission.
pub const FAIR_PLAY_ENV_ALLOW_CAVE_MAP: &str = "MEGU_FAIR_PLAY_ALLOW_CAVE_MAP";
/// Environment variable carrying the entity-radar permission.
pub const FAIR_PLAY_ENV_ALLOW_ENTITY_RADAR: &str = "MEGU_FAIR_PLAY_ALLOW_ENTITY_RADAR";
/// Environment variable carrying the waypoint-teleport permission.
pub const FAIR_PLAY_ENV_ALLOW_WAYPOINT_TELEPORT: &str =
    "MEGU_FAIR_PLAY_ALLOW_WAYPOINT_TELEPORT";
/// Environment variable carrying the Xaero `§`-coded control signal the
/// hosted server broadcasts to joining map-mod clients.
pub const FAIR_PLAY_ENV_XAERO_SIGNAL: &str = "MEGU_FAIR_PLAY_XAERO_SIGNAL";
/// Environment variable carrying the granular minimap mode
/// (`unrestricted`/`fair_play`/`disabled`), mirroring the server's
/// `minimap-mode` key (OPS-4).
pub const FAIR_PLAY_ENV_MINIMAP_MODE: &str = "MEGU_MINIMAP_MODE";
/// Environment variable carrying the mob/entity-radar permission under
/// the server's `allow-mob-radar` spelling (OPS-4).
pub const FAIR_PLAY_ENV_ALLOW_MOB_RADAR: &str = "MEGU_ALLOW_MOB_RADAR";
/// Environment variable carrying the player-radar scope
/// (`all`/`party_only`/`none`), mirroring the server's
/// `player-radar-scope` key (OPS-4).
pub const FAIR_PLAY_ENV_PLAYER_RADAR_SCOPE: &str = "MEGU_PLAYER_RADAR_SCOPE";

/// Launch policy carried by a world this client hosts — integrated
/// (`--quickPlaySingleplayer`), LAN share, or a `MEGU-XXXX-XXXX` friend
/// relay. Built once from the resolved [`ClientSettings`] so the spawned
/// server receives the exact same map-mod fair-play policy the player's
/// TOML or CLI flags expressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegratedServerConfig {
    /// The resolved map fair-play policy.
    pub map_fair_play: HostMapFairPlaySettings,
    /// The `§`-coded Xaero control signal derived from `map_fair_play`:
    /// `"§f§a§i§r§x§a§e§r§o"` under full fair play, `"§r§e§s§e§t§x§a§e§r§o"`
    /// when the policy is off, or the reset signal plus selective lock
    /// codes for a partial lock (see
    /// [`HostMapFairPlaySettings::xaero_control_string`]).
    pub xaero_control: String,
}

impl IntegratedServerConfig {
    /// Snapshot the fair-play policy from resolved client settings.
    pub fn from_settings(settings: &ClientSettings) -> Self {
        Self {
            map_fair_play: settings.map_fair_play,
            xaero_control: settings.map_fair_play.xaero_control_string(),
        }
    }

    /// Deterministic `(name, value)` env pairs for the spawned server,
    /// always emitted in this fixed order: the master switch, the three
    /// `allow_*` permissions as `true`/`false`, the Xaero control signal,
    /// then the three OPS-4 granular switches (`minimap_mode`,
    /// `allow_mob_radar`, `player_radar_scope`).
    pub fn env_pairs(&self) -> Vec<(&'static str, String)> {
        let fp = &self.map_fair_play;
        vec![
            (FAIR_PLAY_ENV_ENABLED, fp.minimap_fair_play.to_string()),
            (
                FAIR_PLAY_ENV_ALLOW_CAVE_MAP,
                fp.allow_cave_map.to_string(),
            ),
            (
                FAIR_PLAY_ENV_ALLOW_ENTITY_RADAR,
                fp.allow_entity_radar.to_string(),
            ),
            (
                FAIR_PLAY_ENV_ALLOW_WAYPOINT_TELEPORT,
                fp.allow_waypoint_teleport.to_string(),
            ),
            (FAIR_PLAY_ENV_XAERO_SIGNAL, self.xaero_control.clone()),
            (
                FAIR_PLAY_ENV_MINIMAP_MODE,
                fp.minimap_mode.as_str().to_string(),
            ),
            (
                FAIR_PLAY_ENV_ALLOW_MOB_RADAR,
                fp.allow_mob_radar.to_string(),
            ),
            (
                FAIR_PLAY_ENV_PLAYER_RADAR_SCOPE,
                fp.player_radar_scope.as_str().to_string(),
            ),
        ]
    }

    /// Forward every fair-play environment variable onto `command`.
    pub fn apply_env(&self, command: &mut Command) {
        for (name, value) in self.env_pairs() {
            command.env(name, value);
        }
    }
}

/// Marks the spawned child as this client's in-process world host. The server
/// reads it to accept `__megu_sp_pause` lines on stdin, which is the
/// singleplayer pause channel (a dedicated server keeps stdin for its console).
pub const SINGLEPLAYER_INTEGRATED_ENV: &str = "MEGU_SINGLEPLAYER_INTEGRATED";

/// Vanilla `server.properties` `level-type`: the `CreateWorldScreen` World tab's
/// generator. Values are the client's own spellings; the server resolves them
/// through `resolve_overworld_generator`.
pub const WORLD_TYPE_ENV: &str = "MEGU_LEVEL_TYPE";
/// Vanilla `server.properties` `generate-structures`.
pub const GENERATE_STRUCTURES_ENV: &str = "MEGU_GENERATE_STRUCTURES";
/// Vanilla `createWorld`'s bonus chest (`LevelSettings#bonusChest`), which has no
/// `server.properties` key.
pub const BONUS_CHEST_ENV: &str = "MEGU_BONUS_CHEST";

/// The `Create New World` World-tab environment for a spawned integrated server.
///
/// Every key is optional: an absent CLI value forwards nothing, so the server's
/// own default (`minecraft:normal`, structures on, no bonus chest) stands.
/// Returns `(name, value)` pairs in a fixed order.
pub fn world_generation_env_pairs(cfg: &CliConfig) -> Vec<(&'static str, String)> {
    let mut pairs: Vec<(&'static str, String)> = Vec::with_capacity(3);
    if let Some(world_type) = cfg.world_type.as_deref() {
        pairs.push((WORLD_TYPE_ENV, world_type.to_owned()));
    }
    if let Some(structures) = cfg.generate_structures {
        pairs.push((GENERATE_STRUCTURES_ENV, structures.to_string()));
    }
    if let Some(bonus_chest) = cfg.bonus_chest {
        pairs.push((BONUS_CHEST_ENV, bonus_chest.to_string()));
    }
    pairs
}

fn format_host_operator_uuid(cfg: &CliConfig) -> String {
    if let Some(raw) = cfg.uuid.as_deref() {
        let hex: String = raw
            .chars()
            .filter(|c| *c != '-')
            .collect();
        if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let lower = hex.to_ascii_lowercase();
            return format!(
                "{}-{}-{}-{}-{}",
                &lower[0..8],
                &lower[8..12],
                &lower[12..16],
                &lower[16..20],
                &lower[20..32],
            );
        }
    }
    let id = megu_core::crypto::offline_player_uuid(&cfg.username);
    let uuid = u128::from_be_bytes(id);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        uuid >> 96,
        (uuid >> 80) & 0xffff,
        (uuid >> 64) & 0xffff,
        (uuid >> 48) & 0xffff,
        uuid & 0xffff_ffff_ffff,
    )
}

fn ops_file_is_legacy_default_placeholder(path: &Path) -> bool {
    let default_name = CliConfig::default().username;
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(parsed) = megu_core::json::parse_json(&text) else {
        return false;
    };
    let Some(entries) = parsed.as_array() else {
        return false;
    };
    entries.len() == 1
        && entries[0]
            .get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|name| name == default_name)
}

fn seed_host_operator(cfg: &CliConfig, world_dir: &Path) -> io::Result<()> {
    let allowed = cfg.allow_commands
        .unwrap_or(!cfg.hardcore && cfg.game_mode.as_deref() == Some("creative"));
    if !allowed {
        return Ok(());
    }

    let ops_path = world_dir.join("ops.json");
    let mut ops = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ops_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Heal worlds created by older builds that left `CliConfig::default()`'s
            // placeholder `"SpinePlayer"` in `ops.json` instead of the launcher user.
            if cfg.username != CliConfig::default().username
                && ops_file_is_legacy_default_placeholder(&ops_path)
            {
                fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&ops_path)?
            } else {
                return Ok(());
            }
        }
        Err(error) => return Err(error),
    };
    let uuid_str = format_host_operator_uuid(cfg);
    let name = megu_core::json::quote_json_string(&cfg.username);
    writeln!(
        ops,
        r#"[{{"uuid":"{uuid_str}","name":{name},"level":4,"bypassesPlayerLimit":false}}]"#,
    )
}

/// The compression negotiation the integrated child is spawned with: none.
///
/// The child serves this client over loopback, so zlib deflating every chunk
/// frame and inflating it again on the same machine is pure CPU cost on both
/// ends. `-1` is the value `connection_limits::compression_threshold_env`
/// resolves to "disabled" — it maps there through `usize::try_from(...).ok()`
/// in the session, and it is what vanilla's `SetCompression` carries for "off",
/// so the negotiated login frame stays the vanilla one. `0` would be the wrong
/// constant to write here: the resolver folds it to `-1`, but a reader looking
/// at the spawn env would see the "compress everything" threshold instead.
/// A parent-env override still wins, so a profiling run can re-enable it.
fn loopback_compression_env() -> Option<(&'static str, &'static str)> {
    loopback_compression_env_from(
        env::var_os("MEGU_COMPRESSION_THRESHOLD").map(|v| v.to_string_lossy().into_owned()),
    )
}

/// [`loopback_compression_env`] with the parent's value supplied, so the
/// override rule is testable without mutating this process's environment.
fn loopback_compression_env_from(parent: Option<String>) -> Option<(&'static str, &'static str)> {
    parent
        .is_none()
        .then_some(("MEGU_COMPRESSION_THRESHOLD", "-1"))
}

/// Launch the integrated server for `--quickPlaySingleplayer`. On success the
/// returned guard keeps the child alive until dropped.
pub fn launch(cfg: &CliConfig) -> Result<SingleplayerServer, String> {
    launch_with_runtime_assets(cfg, None, None)
}

/// Launch with optional locally bootstrapped 1.21.1 files. A complete oracle
/// runtime always takes precedence; missing paths fall back to local discovery.
pub fn launch_with_runtime_assets(
    cfg: &CliConfig,
    vanilla_jar: Option<&Path>,
    blocks_json: Option<&Path>,
) -> Result<SingleplayerServer, String> {
    let world = cfg
        .quick_play_singleplayer
        .as_deref()
        .ok_or_else(|| "no --quickPlaySingleplayer world configured".to_string())?;
    validate_world_name(world)?;

    let game_dir = cfg.game_dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let server_bin = resolve_server_bin(cfg.server_bin.as_deref())?;
    let world_dir = world_save_dir(&game_dir, world)?;
    let mut command = Command::new(&server_bin);
    if let Some(runtime_root) = find_runtime_root(&server_bin, &game_dir) {
        prepare_world_dir(&world_dir, &runtime_root)?;
    } else if let Some(runtime) =
        find_zero_setup_runtime(&server_bin, &game_dir, vanilla_jar, blocks_json)
    {
        let assets = runtime.prepare_world_dir(&world_dir)?;
        runtime.apply_env(&mut command, &assets);
    } else {
        return Err(runtime_root_error(&server_bin, &game_dir));
    }

    seed_host_operator(cfg, &world_dir)
        .map_err(|error| format!("cannot initialize ops.json in {}: {error}", world_dir.display()))?;

    // Ephemeral loopback port: bind :0, read the assigned port, release.
    let port = allocate_loopback_port()?;

    command
        .current_dir(&world_dir)
        .env("MEGU_BIND_ADDR", INTEGRATED_BIND_IP.to_string())
        .env("MEGU_PORT", port.to_string())
        .env("MEGU_WORLD_DIR", &world_dir)
        // Marks the child as an in-process world host so it accepts the
        // client's singleplayer pause commands on stdin instead of treating
        // stdin as a dedicated-server console.
        .env(SINGLEPLAYER_INTEGRATED_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (name, value) in world_generation_env_pairs(cfg) {
        command.env(name, value);
    }
    if let Some(view) = server_view_distance(cfg) {
        command.env("MEGU_VIEW_DISTANCE", view.to_string());
    }
    if let Some(seed) = cfg.seed {
        command.env("MEGU_SEED", seed.to_string());
    }
    if let Some(game_mode) = cfg.game_mode.as_deref() {
        command.env("MEGU_DEFAULT_GAMEMODE", game_mode);
    }
    if let Some(difficulty) = cfg.difficulty.as_deref() {
        command.env("MEGU_DIFFICULTY", difficulty);
    }
    if cfg.hardcore {
        command.env("MEGU_HARDCORE", "true");
    }
    if env::var_os("MEGU_MODS_DIR").is_none() {
        if let Some(mods_dir) = resolve_mods_dir(&game_dir) {
            command.env("MEGU_MODS_DIR", mods_dir);
        }
    }
    // The hosted world inherits the resolved map fair-play policy:
    // LAN-opened and friend-relay worlds share this spawn path, so the
    // same MEGU_FAIR_PLAY* env vars and Xaero signal apply to all of
    // them.
    IntegratedServerConfig::from_settings(&cfg.client_settings).apply_env(&mut command);
    if let Some((name, value)) = loopback_compression_env() {
        command.env(name, value);
    }
    let mut child = command.spawn().map_err(|e| {
        format!(
            "failed to spawn megu server '{}': {e}",
            server_bin.display()
        )
    })?;
    // Drain stderr before waiting for readiness: the server binds before some
    // worldgen diagnostics, and a verbose child can otherwise fill the pipe
    // and deadlock before it ever listens.
    let (stderr, stderr_thread) = spawn_stderr_tee(&mut child);

    let addr = SocketAddr::from((INTEGRATED_BIND_IP, port));
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            let _ = stderr_thread.join();
            return Err(format!(
                "megu server exited during startup (status {status}) for world '{world}'"
            ));
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
            // Best-effort instant-resume record: the last world the
            // integrated server actually reached is what a later
            // `resolve_resume` offers — a failed store write must never
            // block a running server.
            let _ = crate::seamless_runtime::InstantResumeStore::new(
                game_dir.join("megu-resume.json"),
            )
            .save(
                crate::seamless_runtime::ResumeTarget::SingleplayerWorld {
                    world_dir: world_dir.clone(),
                    display_name: world.to_string(),
                },
                None,
            );
            return Ok(SingleplayerServer {
                child,
                port,
                stderr,
                stderr_thread: Some(stderr_thread),
                paused: None,
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_thread.join();
            return Err(format!(
                "timed out after {}s waiting for megu server on {addr}",
                READY_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(READY_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The integrated child is on the same machine as this client, so its
    /// chunk frames must be framed with compression disabled. `-1` is the
    /// resolver's "off"; `0` is the threshold form the resolver *folds* to
    /// off, so writing it here would read as "compress everything".
    #[test]
    fn integrated_child_disables_loopback_compression_and_never_writes_zero() {
        assert_eq!(
            loopback_compression_env_from(None),
            Some(("MEGU_COMPRESSION_THRESHOLD", "-1"))
        );
        assert_ne!(
            loopback_compression_env_from(None).map(|(_, value)| value),
            Some("0"),
            "the spawn env carries the disabled value, not the 0 threshold"
        );
        // An explicit parent override is left alone in both directions: a
        // profiling run can turn compression back on, and a test build that
        // already says `-1` keeps it.
        assert_eq!(loopback_compression_env_from(Some("256".into())), None);
        assert_eq!(loopback_compression_env_from(Some("-1".into())), None);
    }

    #[test]
    fn integrated_ops_follow_gamemode_and_preserve_existing_file() {
        let root = synthetic_root("integrated-ops");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("ops.json");
        let mut cfg = CliConfig::default();
        cfg.username = "LocalHost".into();
        for mode in ["survival", "adventure", "spectator"] {
            cfg.game_mode = Some(mode.into());
            seed_host_operator(&cfg, &root).unwrap();
            assert!(!path.exists());
        }
        cfg.game_mode = Some("creative".into());
        cfg.hardcore = true;
        seed_host_operator(&cfg, &root).unwrap();
        assert!(!path.exists());

        cfg.hardcore = false;
        cfg.allow_commands = Some(false);
        seed_host_operator(&cfg, &root).unwrap();
        assert!(!path.exists());

        cfg.game_mode = Some("survival".into());
        cfg.allow_commands = Some(true);
        seed_host_operator(&cfg, &root).unwrap();
        let original = fs::read_to_string(&path).unwrap();
        let parsed = megu_core::json::parse_json(&original).unwrap();
        let entries = parsed.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].get("name").and_then(|j| j.as_str()), Some("LocalHost"));
        assert_eq!(entries[0].get("level").and_then(|j| j.as_i64()), Some(4));

        cfg.username = "OtherHost".into();
        cfg.game_mode = Some("creative".into());
        cfg.allow_commands = None;
        seed_host_operator(&cfg, &root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        fs::remove_file(&path).unwrap();
        seed_host_operator(&cfg, &root).unwrap();
        assert!(path.is_file());

        // A world left with legacy `"SpinePlayer"` placeholder ops.json heals
        // when the real Official Launcher username/uuid launches it.
        fs::write(
            &path,
            r#"[{"uuid":"b02d81a7-4582-38d3-b8b0-f3255211cb62","name":"SpinePlayer","level":4,"bypassesPlayerLimit":false}]"#,
        )
        .unwrap();
        cfg.username = "RealLauncherUser".into();
        cfg.uuid = Some("0123456789abcdef0123456789abcdef".into());
        cfg.allow_commands = Some(true);
        seed_host_operator(&cfg, &root).unwrap();
        let healed = megu_core::json::parse_json(&fs::read_to_string(&path).unwrap()).unwrap();
        let healed_entries = healed.as_array().unwrap();
        assert_eq!(healed_entries.len(), 1);
        assert_eq!(
            healed_entries[0].get("name").and_then(|j| j.as_str()),
            Some("RealLauncherUser")
        );
        assert_eq!(
            healed_entries[0].get("uuid").and_then(|j| j.as_str()),
            Some("01234567-89ab-cdef-0123-456789abcdef")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    fn synthetic_root(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "megu-integrated-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    /// `Create New World`'s World tab reaches the server only through these
    /// three variables, and an untouched tab must forward none of them so the
    /// server's own vanilla defaults stand.
    #[test]
    fn create_world_tab_env_pairs_forward_only_explicit_choices() {
        let mut cfg = CliConfig::default();
        assert!(world_generation_env_pairs(&cfg).is_empty());

        cfg.world_type = Some("amplified".into());
        cfg.generate_structures = Some(false);
        cfg.bonus_chest = Some(true);
        assert_eq!(
            world_generation_env_pairs(&cfg),
            vec![
                (WORLD_TYPE_ENV, "amplified".to_owned()),
                (GENERATE_STRUCTURES_ENV, "false".to_owned()),
                (BONUS_CHEST_ENV, "true".to_owned()),
            ]
        );
        assert_eq!(WORLD_TYPE_ENV, "MEGU_LEVEL_TYPE");
        assert_eq!(GENERATE_STRUCTURES_ENV, "MEGU_GENERATE_STRUCTURES");
        assert_eq!(BONUS_CHEST_ENV, "MEGU_BONUS_CHEST");
        assert_eq!(SINGLEPLAYER_INTEGRATED_ENV, "MEGU_SINGLEPLAYER_INTEGRATED");
    }

    /// The pause screen owns the client, the tick loop lives in the child: the
    /// `__megu_sp_pause` line is the whole contract, and a repeated state must
    /// not write a second line (the frame loop re-asserts it every frame).
    #[cfg(unix)]
    #[test]
    fn singleplayer_pause_writes_once_per_transition() {
        let root = synthetic_root("sp-pause");
        fs::create_dir_all(&root).unwrap();
        let log = root.join("stdin.log");
        let script = format!(
            "while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
            log.display()
        );
        let child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sh must spawn");
        let stdin_ok = child.stdin.is_some();
        let mut server = SingleplayerServer {
            child,
            port: 0,
            stderr: Arc::new(Mutex::new(String::new())),
            stderr_thread: None,
            paused: None,
        };
        assert!(stdin_ok, "launch must pipe the child's stdin");
        assert!(server.set_paused(true));
        assert!(!server.set_paused(true), "repeat state must not write");
        assert!(server.set_paused(false));
        assert!(!server.set_paused(false), "repeat state must not write");

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = fs::read_to_string(&log).unwrap_or_default();
            if text.contains("__megu_sp_pause 0") || Instant::now() >= deadline {
                assert_eq!(
                    text, "__megu_sp_pause 1\n__megu_sp_pause 0\n",
                    "one line per pause transition, and nothing else"
                );
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        drop(server);
        let _ = fs::remove_dir_all(&root);
    }

    fn write_complete_runtime(root: &Path) {
        fs::create_dir_all(root.join("assets")).unwrap();
        for name in REQUIRED_RUNTIME_ASSETS {
            fs::write(root.join("assets").join(name), b"{}").unwrap();
        }
        fs::write(root.join("config_packets.bin"), b"cfg").unwrap();
        fs::create_dir_all(root.join("datapacks").join("vanilla")).unwrap();
        fs::write(
            root.join("datapacks").join("vanilla").join("pack.mcmeta"),
            b"{}",
        )
        .unwrap();
    }

    // A plain stored ZIP with synthetic datapack markers; no Minecraft data.
    fn write_test_jar(path: &Path, names: &[&str]) {
        let mut bytes = Vec::new();
        let mut directory = Vec::new();
        for name in names {
            let offset = bytes.len() as u32;
            let mut local = [0; 30];
            local[..4].copy_from_slice(b"PK\x03\x04");
            local[4..6].copy_from_slice(&20u16.to_le_bytes());
            local[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
            bytes.extend_from_slice(&local);
            bytes.extend_from_slice(name.as_bytes());
            let mut central = [0; 46];
            central[..4].copy_from_slice(b"PK\x01\x02");
            central[4..6].copy_from_slice(&20u16.to_le_bytes());
            central[6..8].copy_from_slice(&20u16.to_le_bytes());
            central[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
            central[42..46].copy_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(&central);
            directory.extend_from_slice(name.as_bytes());
        }
        let mut end = [0; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[8..10].copy_from_slice(&(names.len() as u16).to_le_bytes());
        end[10..12].copy_from_slice(&(names.len() as u16).to_le_bytes());
        end[12..16].copy_from_slice(&(directory.len() as u32).to_le_bytes());
        end[16..20].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        bytes.extend(directory);
        bytes.extend(end);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn zero_setup_stages_only_blocks_and_sets_absolute_child_env() {
        let game = synthetic_root("zero-setup");
        let blocks = game
            .join("megu-runtime/zero-setup/assets")
            .join(BLOCKS_JSON);
        fs::create_dir_all(blocks.parent().unwrap()).unwrap();
        fs::write(&blocks, b"synthetic block metadata").unwrap();
        let jar = game.join("versions/1.21.1/1.21.1.jar");
        write_test_jar(
            &jar,
            &[
                "data/minecraft/dimension_type/overworld.json",
                "data/minecraft/worldgen/noise_settings/overworld.json",
                "data/minecraft/worldgen/biome/plains.json",
                "data/minecraft/tags/block/mineable/pickaxe.json",
            ],
        );
        let bin = game.join("bin/megu");
        assert!(find_runtime_root(&bin, &game).is_none());
        assert!(local_vanilla_jar_candidates(&game)
            .iter()
            .any(|p| p == &jar && has_vanilla_jar_data(p)));
        let runtime = find_zero_setup_runtime(&bin, &game, Some(&jar), None).unwrap();
        assert_eq!(runtime.blocks_json, absolute_path_best_effort(&blocks));
        assert_eq!(runtime.vanilla_jar, absolute_path_best_effort(&jar));
        let world = world_save_dir(&game, "new-world").unwrap();
        let assets = runtime.prepare_world_dir(&world).unwrap();
        assert_eq!(
            fs::read(world.join("assets").join(BLOCKS_JSON)).unwrap(),
            b"synthetic block metadata"
        );
        assert!(!world.join("config_packets.bin").exists());
        assert!(!world.join("datapacks").exists());
        let mut child = Command::new(&bin);
        child.current_dir(&world);
        runtime.apply_env(&mut child, &assets);
        let envs: std::collections::HashMap<_, _> = child.get_envs().collect();
        assert_eq!(
            envs[std::ffi::OsStr::new("MEGU_VANILLA_JAR")],
            Some(runtime.vanilla_jar.as_os_str())
        );
        assert_eq!(
            envs[std::ffi::OsStr::new("MEGU_VERSION_DIR")],
            Some(assets.as_os_str())
        );

        // A later full install must work on this same world and use its own
        // files, without touching source metadata or the player's save.
        fs::write(world.join("player-save"), b"player").unwrap();
        let full = game.join("megu-runtime/full");
        write_complete_runtime(&full);
        let root = find_runtime_root(&bin, &game).unwrap();
        assert_eq!(root, absolute_path_best_effort(&full));
        prepare_world_dir(&world, &root).unwrap();
        for name in REQUIRED_RUNTIME_ASSETS {
            assert_eq!(fs::read(world.join("assets").join(name)).unwrap(), b"{}");
        }
        assert_eq!(fs::read(world.join("config_packets.bin")).unwrap(), b"cfg");
        assert_eq!(
            fs::read(world.join("datapacks/vanilla/pack.mcmeta")).unwrap(),
            b"{}"
        );
        assert_eq!(fs::read(&blocks).unwrap(), b"synthetic block metadata");
        assert_eq!(fs::read(world.join("player-save")).unwrap(), b"player");
        fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn zero_setup_requires_jar_data_not_just_a_jar_filename() {
        let game = synthetic_root("zero-setup-invalid-jar");
        let blocks = game.join("assets").join(BLOCKS_JSON);
        fs::create_dir_all(blocks.parent().unwrap()).unwrap();
        fs::write(&blocks, b"[]").unwrap();
        let jar = game.join("1.21.1.jar");
        write_test_jar(&jar, &["assets/minecraft/textures/placeholder.png"]);
        assert!(find_zero_setup_runtime(&game.join("megu"), &game, Some(&jar), None).is_none());
        assert!(!game.join("saves").exists());
        fs::remove_dir_all(game).unwrap();
    }

    /// A synthetic JAR carrying the data markers the server JAR fallback needs.
    fn write_zero_setup_jar(path: &Path) {
        write_test_jar(
            path,
            &[
                "data/minecraft/dimension_type/overworld.json",
                "data/minecraft/worldgen/noise_settings/overworld.json",
                "data/minecraft/worldgen/biome/plains.json",
                "data/minecraft/tags/block/mineable/pickaxe.json",
            ],
        );
    }

    fn cache_blocks_for(cache_root: &Path) -> Vec<PathBuf> {
        megu_cache_blocks_candidates(
            "linux",
            &CacheEnv {
                xdg_cache_home: Some(cache_root.to_path_buf()),
                ..CacheEnv::default()
            },
        )
    }

    #[test]
    fn megu_cache_blocks_candidates_cover_windows_macos_linux() {
        let windows_home = PathBuf::from(r"C:\Users\player");
        let windows_local = windows_home.join("AppData").join("Local");
        assert_eq!(
            megu_cache_blocks_candidates(
                "windows",
                &CacheEnv {
                    home: Some(windows_home.clone()),
                    localappdata: Some(windows_local.clone()),
                    ..CacheEnv::default()
                }
            ),
            vec![
                windows_local.join("megu/megu-runtime/zero-setup/assets/blocks_1211.json"),
                windows_local.join("megu/assets/blocks_1211.json"),
            ]
        );
        // `%LOCALAPPDATA%` falls back to the documented `%USERPROFILE%` default.
        assert_eq!(
            megu_cache_blocks_candidates(
                "windows",
                &CacheEnv {
                    home: Some(windows_home),
                    ..CacheEnv::default()
                }
            ),
            vec![
                windows_local.join("megu/megu-runtime/zero-setup/assets/blocks_1211.json"),
                windows_local.join("megu/assets/blocks_1211.json"),
            ]
        );

        let macos_cache = Path::new("/Users/player/Library/Caches");
        assert_eq!(
            megu_cache_blocks_candidates(
                "macos",
                &CacheEnv {
                    home: Some(PathBuf::from("/Users/player")),
                    ..CacheEnv::default()
                }
            ),
            vec![
                macos_cache.join("megu/megu-runtime/zero-setup/assets/blocks_1211.json"),
                macos_cache.join("megu/assets/blocks_1211.json"),
            ]
        );

        let linux_cache = Path::new("/var/cache");
        assert_eq!(
            megu_cache_blocks_candidates(
                "linux",
                &CacheEnv {
                    home: Some(PathBuf::from("/home/player")),
                    xdg_cache_home: Some(linux_cache.to_path_buf()),
                    ..CacheEnv::default()
                }
            ),
            vec![
                linux_cache.join("megu/megu-runtime/zero-setup/assets/blocks_1211.json"),
                linux_cache.join("megu/assets/blocks_1211.json"),
            ]
        );
        // Unset XDG cache root resolves to `~/.cache`.
        let home_cache = Path::new("/home/player/.cache/megu");
        assert_eq!(
            megu_cache_blocks_candidates(
                "linux",
                &CacheEnv {
                    home: Some(PathBuf::from("/home/player")),
                    ..CacheEnv::default()
                }
            ),
            vec![
                home_cache.join("megu-runtime/zero-setup/assets/blocks_1211.json"),
                home_cache.join("assets/blocks_1211.json"),
            ]
        );
        assert!(megu_cache_blocks_candidates("linux", &CacheEnv::default()).is_empty());
        // The JAR search reuses the same cache root, so both halves of
        // zero-setup agree on where a downloaded runtime lives.
        assert_eq!(
            megu_cache_root_for_os(
                "linux",
                &CacheEnv {
                    home: Some(PathBuf::from("/home/player")),
                    ..CacheEnv::default()
                }
            ),
            Some(PathBuf::from("/home/player/.cache/megu"))
        );
    }

    #[test]
    fn zero_setup_falls_back_to_megu_cache_blocks_json() {
        let game = synthetic_root("zero-setup-cache");
        let cache_root = game.join("cache");
        let jar = game.join("versions/1.21.1/1.21.1.jar");
        write_zero_setup_jar(&jar);
        let bin = game.join("bin/megu");
        assert!(find_runtime_root(&bin, &game).is_none());

        // No runtime root and an empty cache: nothing to fall back to.
        assert!(find_zero_setup_runtime_with_cache(
            &bin,
            &game,
            Some(&jar),
            None,
            &cache_blocks_for(&cache_root)
        )
        .is_none());

        let flat = cache_root.join("megu/assets").join(BLOCKS_JSON);
        fs::create_dir_all(flat.parent().unwrap()).unwrap();
        fs::write(&flat, b"synthetic cache block metadata").unwrap();
        let runtime = find_zero_setup_runtime_with_cache(
            &bin,
            &game,
            Some(&jar),
            None,
            &cache_blocks_for(&cache_root),
        )
        .expect("cache asset must satisfy zero-setup");
        assert_eq!(runtime.blocks_json, absolute_path_best_effort(&flat));
        assert_eq!(runtime.vanilla_jar, absolute_path_best_effort(&jar));

        // A staged bundle under the same cache wins over the flat asset.
        let bundled = cache_root
            .join("megu/megu-runtime/zero-setup/assets")
            .join(BLOCKS_JSON);
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"synthetic bundle block metadata").unwrap();
        let runtime = find_zero_setup_runtime_with_cache(
            &bin,
            &game,
            Some(&jar),
            None,
            &cache_blocks_for(&cache_root),
        )
        .expect("cached bundle must satisfy zero-setup");
        assert_eq!(runtime.blocks_json, absolute_path_best_effort(&bundled));
        fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn zero_setup_accepts_explicit_blocks_json_with_synthetic_jar() {
        let game = synthetic_root("zero-setup-explicit-blocks");
        let jar = game.join("versions/1.21.1/1.21.1.jar");
        write_zero_setup_jar(&jar);
        let blocks = game.join("downloaded").join(BLOCKS_JSON);
        fs::create_dir_all(blocks.parent().unwrap()).unwrap();
        fs::write(&blocks, b"synthetic block metadata").unwrap();
        let bin = game.join("bin/megu");
        assert!(find_runtime_root(&bin, &game).is_none());

        let runtime = find_zero_setup_runtime(&bin, &game, Some(&jar), Some(&blocks))
            .expect("explicit blocks json plus a valid jar must launch");
        assert_eq!(runtime.blocks_json, absolute_path_best_effort(&blocks));
        assert_eq!(runtime.vanilla_jar, absolute_path_best_effort(&jar));
        // A missing explicit blocks json fails closed instead of searching on.
        assert!(find_zero_setup_runtime(
            &bin,
            &game,
            Some(&jar),
            Some(&game.join("downloaded/missing.json"))
        )
        .is_none());
        fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn runtime_root_discovers_bundle_staged_under_game_dir() {
        let root = synthetic_root("bundle");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();
        let bundle = game_dir.join("megu-runtime").join("megu-0.1-test");
        write_complete_runtime(&bundle);

        let found = find_runtime_root(&server_bin, &game_dir).expect("bundle runtime root");
        assert_eq!(found, canonicalize_best_effort(bundle));
    }

    #[test]
    fn runtime_root_discovers_bin_staged_runtime() {
        let root = synthetic_root("bin");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();
        write_complete_runtime(&bin_dir);

        let found = find_runtime_root(&server_bin, &game_dir).expect("bin runtime root");
        assert_eq!(found, canonicalize_best_effort(bin_dir));
    }

    #[test]
    fn runtime_root_discovers_game_dir_staged_runtime() {
        let root = synthetic_root("game-dir");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();
        write_complete_runtime(&game_dir);

        let found = find_runtime_root(&server_bin, &game_dir).expect("game dir runtime root");
        assert_eq!(found, canonicalize_best_effort(game_dir));
    }

    #[test]
    fn runtime_root_skips_incomplete_roots_and_does_not_recurse_bundles() {
        let root = synthetic_root("incomplete");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();

        fs::write(bin_dir.join("config_packets.bin"), b"cfg").unwrap();
        fs::create_dir_all(game_dir.join("assets")).unwrap();
        fs::write(
            game_dir.join("assets").join("block_states_1211.json"),
            b"{}",
        )
        .unwrap();

        let runtime_dir = game_dir.join("megu-runtime");
        let incomplete_bundle = runtime_dir.join("a-incomplete");
        fs::create_dir_all(incomplete_bundle.join("assets")).unwrap();
        fs::write(
            incomplete_bundle
                .join("assets")
                .join("block_states_1211.json"),
            b"{}",
        )
        .unwrap();
        fs::write(incomplete_bundle.join("config_packets.bin"), b"cfg").unwrap();
        write_complete_runtime(&incomplete_bundle.join("nested-complete"));

        let complete_bundle = runtime_dir.join("b-complete");
        write_complete_runtime(&complete_bundle);

        let found = find_runtime_root(&server_bin, &game_dir).expect("complete bundle root");
        assert_eq!(found, canonicalize_best_effort(complete_bundle));
    }

    #[test]
    fn runtime_root_failure_is_closed_and_actionable() {
        let root = synthetic_root("error");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();
        fs::write(bin_dir.join("config_packets.bin"), b"cfg").unwrap();

        assert!(find_runtime_root(&server_bin, &game_dir).is_none());
        let error = runtime_root_error(&server_bin, &game_dir);
        assert!(error.contains("could not find a complete megu runtime root"));
        assert!(error.contains("config_packets.bin"));
        assert!(error.contains("datapacks/"));
        assert!(error.contains("assets/block_states_1211.json"));
        assert!(error.contains(&bin_dir.display().to_string()));
        assert!(error.contains("megu-runtime"));
        assert!(error.contains("missing datapacks/"));
        assert!(error.contains("incomplete roots are skipped"));
    }

    #[test]
    fn launch_fails_closed_when_runtime_root_is_incomplete() {
        let root = synthetic_root("launch-error");
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();
        fs::write(bin_dir.join("config_packets.bin"), b"cfg").unwrap();

        let mut cfg = CliConfig::default();
        cfg.quick_play_singleplayer = Some("world".to_string());
        cfg.game_dir = Some(game_dir.clone());
        cfg.server_bin = Some(server_bin);
        let error = match launch(&cfg) {
            Ok(_) => panic!("launch must fail closed without a complete runtime root"),
            Err(error) => error,
        };
        assert!(error.contains("could not find a complete megu runtime root"));
        assert!(error.contains("missing datapacks/"));
        assert!(
            !game_dir.join("saves").exists(),
            "launch must fail before creating or spawning in the world directory"
        );
    }

    #[test]
    fn explicit_runtime_dir_override_resolves_out_of_tree_server_binary() {
        let root = synthetic_root("explicit-runtime-dir");
        let runtime_dir = root.join("runtime");
        let game_dir = root.join("game");
        let out_of_tree_bin = root.join("external-target").join("megu");
        write_complete_runtime(&runtime_dir);
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(out_of_tree_bin.parent().unwrap()).unwrap();
        fs::write(&out_of_tree_bin, b"stub").unwrap();

        assert!(
            runtime_root_candidates_with_override(&out_of_tree_bin, &game_dir, None)
                .into_iter()
                .find(|dir| missing_runtime_root_parts(dir).is_empty())
                .is_none(),
            "without MEGU_RUNTIME_DIR, out-of-tree binary must not guess an unrelated sibling dir"
        );
        let found = runtime_root_candidates_with_override(
            &out_of_tree_bin,
            &game_dir,
            Some(&runtime_dir),
        )
        .into_iter()
        .find(|dir| missing_runtime_root_parts(dir).is_empty());
        assert_eq!(found, Some(absolute_path_best_effort(&runtime_dir)));
    }

    #[test]
    fn runtime_root_inside_game_dir_does_not_escape_to_complete_ancestor() {
        let root = synthetic_root("contained");
        write_complete_runtime(&root);
        let game_dir = root.join("game");
        let bin_dir = game_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let server_bin = bin_dir.join("megu");
        fs::write(&server_bin, b"stub").unwrap();

        assert!(find_runtime_root(&server_bin, &game_dir).is_none());
        let candidates = runtime_root_candidates(&server_bin, &game_dir);
        assert!(!candidates.iter().any(|candidate| candidate == &canonicalize_best_effort(root.clone())));
    }

    #[test]
    fn runtime_root_candidate_order_is_deterministic() {
        let root = synthetic_root("order");
        let external_root = root.join("external-runtime");
        let external_bin = external_root.join("bin");
        fs::create_dir_all(&external_bin).unwrap();
        let server_bin = external_bin.join("megu");
        fs::write(&server_bin, b"stub").unwrap();

        let game_dir = root.join("game");
        let game_bin = game_dir.join("bin");
        fs::create_dir_all(&game_bin).unwrap();
        let a_bundle = game_dir.join("megu-runtime").join("a-bundle");
        let z_bundle = game_dir.join("megu-runtime").join("z-bundle");
        fs::create_dir_all(&z_bundle).unwrap();
        fs::create_dir_all(&a_bundle).unwrap();

        let candidates = runtime_root_candidates(&server_bin, &game_dir);
        let position = |path: &Path| {
            let path = canonicalize_best_effort(path.to_path_buf());
            candidates
                .iter()
                .position(|candidate| candidate == &path)
                .unwrap_or_else(|| panic!("{} missing from candidates", path.display()))
        };
        assert!(position(&external_bin) < position(&external_root));
        assert!(position(&external_root) < position(&game_bin));
        assert!(position(&game_bin) < position(&game_dir));
        assert!(position(&game_dir) < position(&a_bundle));
        assert!(position(&a_bundle) < position(&z_bundle));
    }

    #[test]
    fn server_view_distance_follows_resolved_settings() {
        // No settings source and no explicit flag: keep the server default.
        let mut cfg = CliConfig::default();
        assert_eq!(server_view_distance(&cfg), None);

        // A resolved settings source forwards its view distance.
        cfg.view_distance = 16;
        cfg.settings_source_present = true;
        assert_eq!(server_view_distance(&cfg), Some(16));

        // An explicit --view-distance forwards too, even alone.
        let mut cfg = CliConfig::default();
        cfg.view_distance = 9;
        cfg.view_distance_explicit = true;
        assert_eq!(server_view_distance(&cfg), Some(9));
    }

    #[test]
    fn resolve_server_bin_canonicalizes_and_prepare_world_dir_links_only_vanilla_datapack() {
        let root = std::env::temp_dir().join(format!(
            "megu-integrated-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let runtime = root.join("runtime");
        let bin = runtime.join("target").join("release").join("megu");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(&bin, b"stub").unwrap();
        write_complete_runtime(&runtime);
        fs::create_dir_all(runtime.join("datapacks").join("vanilla")).unwrap();
        fs::write(
            runtime.join("datapacks").join("vanilla").join("pack.mcmeta"),
            b"{}",
        )
        .unwrap();
        fs::create_dir_all(runtime.join("datapacks").join("testpack")).unwrap();
        fs::write(
            runtime.join("datapacks").join("testpack").join("pack.mcmeta"),
            b"{}",
        )
        .unwrap();

        let resolved = resolve_server_bin(Some(&bin)).unwrap();
        assert!(resolved.is_absolute());
        let found = find_runtime_root(&resolved, &root).expect("runtime root should be found");
        assert_eq!(found, canonicalize_best_effort(runtime.clone()));

        let world_dir = root.join("saves").join("TestWorld");
        prepare_world_dir(&world_dir, &found).unwrap();
        assert!(world_dir.join("assets").join("block_states_1211.json").is_file());
        assert!(world_dir.join("config_packets.bin").is_file());
        assert!(world_dir.join("datapacks").join("vanilla").join("pack.mcmeta").is_file());
        assert!(
            !world_dir.join("datapacks").join("testpack").exists(),
            "repository test datapacks must not be linked into singleplayer worlds"
        );
        assert_eq!(resolve_mods_dir(&root), None);
        fs::create_dir_all(root.join("mods")).unwrap();
        assert_eq!(
            resolve_mods_dir(&root),
            Some(canonicalize_best_effort(root.join("mods")))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn integrated_host_never_claims_dedicated_port_or_escapes_saves() {
        // Loopback only — never the wildcard — and always an OS-assigned
        // ephemeral port, so an integrated world can never collide with a
        // dedicated `megu` server on 25565 on the same machine.
        assert!(INTEGRATED_BIND_IP.is_loopback());
        assert!(!INTEGRATED_BIND_IP.is_unspecified());
        for _ in 0..16 {
            let port = allocate_loopback_port().unwrap();
            assert_ne!(port, DEDICATED_SERVER_PORT);
        }

        // Worlds live strictly under <gameDir>/saves/<world>; every
        // separator, traversal segment and dot/control name is rejected
        // before the path is ever joined.
        let game_dir = Path::new("megu-game-dir");
        let world_dir = world_save_dir(game_dir, "My World").unwrap();
        assert_eq!(world_dir, game_dir.join("saves").join("My World"));
        assert!(world_dir.starts_with(game_dir.join("saves")));
        for bad in [
            "..",
            ".",
            "",
            "../escape",
            "a/b",
            "a\\b",
            "saves/../outside",
            "nul\0byte",
            "ctrl\u{0007}char",
        ] {
            assert!(
                world_save_dir(game_dir, bad).is_err(),
                "world name {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn world_anticheat_round_trips_through_server_toml() {
        let root = std::env::temp_dir().join(format!(
            "megu-world-ac-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let world = root.join("saves").join("Test World");
        fs::create_dir_all(&world).unwrap();

        // Missing file: all off, and writing only happens on demand.
        assert_eq!(read_world_anticheat(&world), WorldHostAntiCheat::default());

        // First write creates a minimal file the server still parses.
        let on = WorldHostAntiCheat {
            anti_xray: true,
            hide_underground: true,
            anti_fullbright: false,
        };
        assert!(write_world_anticheat(&world, &on).unwrap());
        assert_eq!(read_world_anticheat(&world), on);
        // Idempotent: identical values write nothing.
        assert!(!write_world_anticheat(&world, &on).unwrap());

        // Flip one key off; the others and unrelated content survive.
        fs::write(
            world.join("server.toml"),
            "[server]\nport = 25566\n\n[anticheat]\nenabled = true\nantixray = true # keep me\n\n[other]\nx = 1\n",
        )
        .unwrap();
        let off = WorldHostAntiCheat {
            anti_xray: false,
            hide_underground: true,
            anti_fullbright: true,
        };
        assert!(write_world_anticheat(&world, &off).unwrap());
        let text = fs::read_to_string(world.join("server.toml")).unwrap();
        assert!(text.contains("port = 25566"));
        assert!(text.contains("enabled = true"));
        assert!(text.contains("[other]"));
        assert!(text.contains("antixray = false"));
        assert!(text.contains("hide_underground = true"));
        assert!(text.contains("antifullbright = true"));
        assert_eq!(read_world_anticheat(&world), off);

        let _ = fs::remove_dir_all(&root);
    }
}
