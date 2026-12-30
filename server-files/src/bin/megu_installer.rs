// SPDX-License-Identifier: LGPL-3.0-or-later
//! `megu-installer`: the native installer — Official Launcher,
//! Prism Launcher and dedicated-server lanes.
//!
//! Pure `std` plus `megu-core`: the installer lanes share the crate's
//! zero-dependency contract, so profile/instance setup runs on a Windows box
//! with no Java and broken `.jar` associations exactly like the Fabric `.exe`
//! installer. Explicit integrated-singleplayer runtime-data generation
//! separately uses Python 3 plus Java 21 on the user's pinned official jar.
//!
//! Exit codes: `0` success, `2` bad command line, `1` a file-level
//! failure (unsafe or unreadable target).

#![deny(unsafe_code)]

use megu_core::self_updater::{
    parse_release_list, ReleaseArch, ReleaseLane, ReleaseOs, SemVer, TargetPlatform,
    UpdateComponent,
};
use megu_core::version::TargetVersion;
use megu_server_files::installer::{
    self, ClientInstallOptions, InstallReport, ReportEntry, ServerInstallOptions,
};
use megu_server_files::json::Json;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "megu-installer — Megu installer for Minecraft 1.21.1\n\
\n\
USAGE:\n\
    megu-installer [client|gui|prism|server|portable|uninstall] [options]\n\
    megu-installer --help | --version\n\
\n\
COMMANDS:\n\
    client      Install into the Official Launcher (default)\n\
    gui         Open the graphical installer dialog\n\
    prism       Create a Megu-1.21.1 Prism Launcher instance\n\
    server      Initialize a dedicated server directory (eula.txt starts false)\n\
    portable    Stage Megu binaries into a single folder\n\
    uninstall   Remove the Megu 1.21.1 profile from the Official Launcher\n\
\n\
INTERACTIVE & RUNTIME DATA:\n\
    Running with no arguments opens the graphical installer (or the terminal\n\
    selector on headless terminals) with a live progress bar. Local\n\
    integrated-singleplayer 1.21.1 runtime data is required for client, Prism\n\
    and server installs and needs --accept-eula with --download-vanilla-server\n\
    (or --vanilla-server-jar <path>); pass --no-runtime-data explicitly on the\n\
    CLI only for a deliberate headless multiplayer-only install.\n\
\n\
OPTIONS:\n\
    --minecraft-dir <dir>        Minecraft directory (default: OS standard)\n\
    --instances-dir <dir>        Prism instances directory (default: OS standard)\n\
    --dir <dir>                  Target folder (server, portable, or client alias)\n\
    --mode <mode>                Select mode: client, server, or portable\n\
    --client|--server|--portable Shorthand for --mode <name>\n\
    --mc-version 1.21.1          Minecraft version (1.21.1 only)\n\
    --accept-eula                Accept https://aka.ms/MinecraftEULA for local data capture\n\
    --download-vanilla-server    Download pinned official 1.21.1 jar & mappings\n\
    --vanilla-server-jar <path>  Use a local official 1.21.1 server jar\n\
    --vanilla-client-jar <path>  Use a local official 1.21.1 client jar\n\
    --no-runtime-data            Multiplayer-only install (skip singleplayer data)\n\
    --client-bin <path>          Pin a native client binary\n\
    --client-sha256 <hex>        Expected SHA-256 of --client-bin (64 hex digits)\n\
    --bootstrap-jar <jar>        Stage megu-bootstrapper.jar under libraries/\n\
    --server-bin <path>          Stage a native server binary (server/portable only)\n\
    --no-profile                 Skip launcher_profiles.json edits\n\
    --non-interactive            Never prompt; require explicit mode/dir\n\
    --interactive                Force the terminal selector\n\
    --progress-events            Emit structured progress lines for GUI frontends\n\
    --json                       Print install report as JSON\n";

const VERSION: &str = concat!("megu-installer ", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Client,
    Prism,
    Server,
    Portable,
    Uninstall,
}

impl Command {
    fn name(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Prism => "prism",
            Self::Server => "server",
            Self::Portable => "portable",
            Self::Uninstall => "uninstall",
        }
    }
}

/// The NeoForge/Paper-style install modes the interactive selector and the
/// headless `--mode`/`--client`/`--server`/`--portable` flags share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallMode {
    Client,
    Server,
    Portable,
}

impl InstallMode {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "client" => Some(Self::Client),
            "server" => Some(Self::Server),
            "portable" => Some(Self::Portable),
            _ => None,
        }
    }

    fn command(self) -> Command {
        match self {
            Self::Client => Command::Client,
            Self::Server => Command::Server,
            Self::Portable => Command::Portable,
        }
    }
}

struct Cli {
    command: Command,
    minecraft_dir: Option<PathBuf>,
    instances_dir: Option<PathBuf>,
    dir: Option<PathBuf>,
    mc_version: TargetVersion,
    client_bin: Option<PathBuf>,
    client_sha256: Option<String>,
    bootstrap_jar: Option<PathBuf>,
    server_bin: Option<PathBuf>,
    vanilla_server_jar: Option<PathBuf>,
    vanilla_client_jar: Option<PathBuf>,
    download_vanilla_server: bool,
    accept_eula: bool,
    no_runtime_data: bool,
    no_profile: bool,
    json: bool,
    non_interactive: bool,
    interactive: bool,
    progress_events: bool,
}

const PROGRESS_EVENT_PREFIX: &str = "@@MEGU_PROGRESS|";
const PROGRESS_LOG_PREFIX: &str = "@@MEGU_LOG|";

/// Structured single-line progress reporter consumed by the GUI frontends
/// (Tkinter, Windows Forms, Linux zenity) when `--progress-events` is set.
#[derive(Clone, Copy, Debug, Default)]
struct ProgressReporter {
    emit_events: bool,
}

impl ProgressReporter {
    fn new(emit_events: bool) -> Self {
        Self { emit_events }
    }

    fn is_active(self) -> bool {
        self.emit_events
    }

    fn stage(self, percent: u8, message: &str) {
        if !self.emit_events {
            return;
        }
        let clean = sanitize_progress_line(message);
        println!("{PROGRESS_EVENT_PREFIX}{}|{}", percent.min(100), clean);
        let _ = io::Write::flush(&mut io::stdout());
    }

    fn log(self, message: &str) {
        if !self.emit_events {
            return;
        }
        let clean = sanitize_progress_line(message);
        if !clean.is_empty() {
            println!("{PROGRESS_LOG_PREFIX}{clean}");
            let _ = io::Write::flush(&mut io::stdout());
        }
    }
}

fn sanitize_progress_line(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for c in message.chars() {
        if c == '\r' || c == '\n' || c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

fn parse_installer_mc_version(value: &str) -> Result<TargetVersion, String> {
    match TargetVersion::parse(value) {
        Some(TargetVersion::V1_21_1) => Ok(TargetVersion::V1_21_1),
        _ => Err(format!(
            "unsupported --mc-version: {value} (megu-installer installs Minecraft 1.21.1 only)"
        )),
    }
}

fn path_value(flag: &str, value: &str) -> Result<PathBuf, String> {
    if value.is_empty() || value.contains('\0') || value.starts_with('-') {
        return Err(format!(
            "{flag} requires a nonempty path without NUL bytes or leading '-' (prefix such paths with ./)"
        ));
    }
    Ok(PathBuf::from(value))
}

fn parse(args: &[String]) -> Result<Cli, String> {
    let (mut command, explicit_command, rest) = match args.first().map(String::as_str) {
        Some("client") => (Command::Client, true, &args[1..]),
        Some("prism") => (Command::Prism, true, &args[1..]),
        Some("server") => (Command::Server, true, &args[1..]),
        Some("portable") => (Command::Portable, true, &args[1..]),
        Some("uninstall") => (Command::Uninstall, true, &args[1..]),
        _ => (Command::Client, false, args),
    };
    let mut cli = Cli {
        command,
        minecraft_dir: None,
        instances_dir: None,
        dir: None,
        mc_version: TargetVersion::V1_21_1,
        client_bin: None,
        client_sha256: None,
        bootstrap_jar: None,
        server_bin: None,
        vanilla_server_jar: None,
        vanilla_client_jar: None,
        download_vanilla_server: false,
        accept_eula: false,
        no_runtime_data: false,
        no_profile: false,
        json: false,
        non_interactive: false,
        interactive: false,
        progress_events: false,
    };
    let mut mode_override: Option<InstallMode> = None;
    let mut seen = std::collections::HashSet::new();
    let mut index = 0;
    while index < rest.len() {
        let flag = rest[index].as_str();
        if !seen.insert(flag.to_owned()) {
            return Err(format!("duplicate option {flag}"));
        }
        let allowed = match flag {
            "--minecraft-dir" => matches!(command, Command::Client | Command::Uninstall),
            "--instances-dir" => command == Command::Prism,
            "--dir" => !matches!(command, Command::Prism | Command::Uninstall),
            "--client-bin" | "--client-sha256" | "--bootstrap-jar" => {
                matches!(
                    command,
                    Command::Client | Command::Prism | Command::Portable
                )
            }
            "--server-bin" => matches!(command, Command::Server | Command::Portable),
            "--mode" | "--client" | "--server" | "--portable" | "--non-interactive"
            | "--interactive" => true,
            "--vanilla-server-jar"
            | "--vanilla-client-jar"
            | "--download-vanilla-server"
            | "--accept-eula"
            | "--no-runtime-data" => {
                matches!(command, Command::Client | Command::Prism | Command::Server)
            }
            "--mc-version" | "--json" | "--progress-events" => true,
            "--no-profile" => matches!(command, Command::Client | Command::Uninstall),
            _ => false,
        };
        if !allowed {
            return Err(format!(
                "unrecognized argument {flag:?} for {}",
                command.name()
            ));
        }
        match flag {
            "--minecraft-dir"
            | "--instances-dir"
            | "--dir"
            | "--client-bin"
            | "--client-sha256"
            | "--bootstrap-jar"
            | "--server-bin"
            | "--vanilla-server-jar"
            | "--vanilla-client-jar"
            | "--mc-version"
            | "--mode" => {
                index += 1;
                let value = rest
                    .get(index)
                    .ok_or_else(|| format!("{flag} requires a value"))?;
                match flag {
                    "--minecraft-dir" => cli.minecraft_dir = Some(path_value(flag, value)?),
                    "--instances-dir" => cli.instances_dir = Some(path_value(flag, value)?),
                    "--dir" => cli.dir = Some(path_value(flag, value)?),
                    "--client-bin" => cli.client_bin = Some(path_value(flag, value)?),
                    "--bootstrap-jar" => cli.bootstrap_jar = Some(path_value(flag, value)?),
                    "--server-bin" => cli.server_bin = Some(path_value(flag, value)?),
                    "--vanilla-server-jar" => {
                        cli.vanilla_server_jar = Some(path_value(flag, value)?)
                    }
                    "--vanilla-client-jar" => {
                        cli.vanilla_client_jar = Some(path_value(flag, value)?)
                    }
                    "--client-sha256" => {
                        cli.client_sha256 = Some(
                            installer::normalize_sha256_hex(value)
                                .map_err(|err| err.to_string())?,
                        );
                    }
                    "--mc-version" => {
                        cli.mc_version = parse_installer_mc_version(value)?;
                    }
                    "--mode" => {
                        mode_override = Some(
                            InstallMode::parse(value)
                                .ok_or_else(|| format!("unsupported --mode: {value}"))?,
                        );
                    }
                    _ => unreachable!(),
                }
            }
            "--client" => mode_override = Some(InstallMode::Client),
            "--server" => mode_override = Some(InstallMode::Server),
            "--portable" => mode_override = Some(InstallMode::Portable),
            "--non-interactive" => cli.non_interactive = true,
            "--interactive" => cli.interactive = true,
            "--download-vanilla-server" => cli.download_vanilla_server = true,
            "--accept-eula" => cli.accept_eula = true,
            "--no-runtime-data" => cli.no_runtime_data = true,
            "--no-profile" => cli.no_profile = true,
            "--json" => cli.json = true,
            "--progress-events" => cli.progress_events = true,
            _ => unreachable!(),
        }
        index += 1;
    }
    if let Some(mode) = mode_override {
        let mapped = mode.command();
        if explicit_command && command != mapped {
            return Err(format!(
                "--mode {} conflicts with the {} subcommand",
                mode.command().name(),
                command.name()
            ));
        }
        command = mapped;
        cli.command = mapped;
    }
    if cli.interactive && (explicit_command || mode_override.is_some() || args.len() != 1) {
        return Err("--interactive must be used alone".into());
    }
    if !matches!(command, Command::Client | Command::Uninstall) && cli.minecraft_dir.is_some()
    {
        return Err("--minecraft-dir is only valid for client or uninstall".into());
    }
    if command != Command::Prism && cli.instances_dir.is_some() {
        return Err("--instances-dir is only valid for prism".into());
    }
    if let Some(dir) = cli.dir.take() {
        match command {
            Command::Server | Command::Portable => cli.dir = Some(dir),
            Command::Client => {
                if cli.minecraft_dir.is_some() {
                    return Err("--dir conflicts with --minecraft-dir".into());
                }
                cli.minecraft_dir = Some(dir);
            }
            _ => return Err("--dir is only valid for client, server or portable".into()),
        }
    }
    if command == Command::Server && cli.dir.is_none() {
        return Err("server requires --dir <path>".into());
    }
    if command == Command::Portable && cli.dir.is_none() {
        return Err("portable requires --dir <path>".into());
    }
    if cli.non_interactive && !(explicit_command || mode_override.is_some()) {
        return Err("--non-interactive requires an explicit mode or subcommand".into());
    }
    if cli.non_interactive && cli.interactive {
        return Err("--non-interactive conflicts with --interactive".into());
    }
    if cli.progress_events && cli.json {
        return Err("--progress-events conflicts with --json".into());
    }
    if cli.no_runtime_data
        && (cli.accept_eula
            || cli.download_vanilla_server
            || cli.vanilla_server_jar.is_some()
            || cli.vanilla_client_jar.is_some())
    {
        return Err(
            "--no-runtime-data conflicts with --accept-eula, --download-vanilla-server, --vanilla-server-jar and --vanilla-client-jar"
                .into(),
        );
    }
    Ok(cli)
}

fn report_json(
    command: Command,
    dir: &str,
    mc_version: TargetVersion,
    report: &InstallReport,
) -> Json {
    let actions = report
        .actions
        .iter()
        .map(|entry| {
            Json::Object(vec![
                (
                    "path".into(),
                    Json::String(entry.path.display().to_string()),
                ),
                ("action".into(), Json::String(entry.action.into())),
            ])
        })
        .collect();
    Json::Object(vec![
        ("command".into(), Json::String(command.name().into())),
        ("dir".into(), Json::String(dir.to_owned())),
        ("mc_version".into(), Json::String(mc_version.id().into())),
        ("summary".into(), Json::String(report.summary.clone())),
        ("actions".into(), Json::Array(actions)),
    ])
}

fn emit(cli: &Cli, dir: &str, report: &InstallReport) {
    if cli.json {
        println!(
            "{}",
            report_json(cli.command, dir, cli.mc_version, report).to_json_string()
        );
    } else {
        println!("{}", report.summary);
        for entry in &report.actions {
            println!("  {} {}", entry.action, entry.path.display());
        }
    }
}

fn auto_discover_sibling_in(
    explicit: &Option<PathBuf>,
    stem: &str,
    search_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if explicit.is_some() {
        return explicit.clone();
    }
    let names: Vec<String> = if stem.ends_with(".jar") {
        vec![stem.to_owned()]
    } else if cfg!(windows) {
        vec![format!("{stem}.exe"), stem.to_owned()]
    } else {
        vec![stem.to_owned(), format!("{stem}.exe")]
    };
    for dir in search_dirs {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn auto_discover_sibling(explicit: &Option<PathBuf>, stem: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !dirs.iter().any(|d| d == &cwd) {
            dirs.push(cwd);
        }
    }
    auto_discover_sibling_in(explicit, stem, &dirs)
}

const DEFAULT_RELEASE_TAG: &str = "v0.1.0-beta.22";
const DEFAULT_GITHUB_REPO: &str = "nekomario28/megu-mc";
/// The bootstrapper JAR asset every release publishes alongside its bundles;
/// the install stages it under `libraries/`, so a release without it cannot
/// serve a client install.
const BOOTSTRAPPER_JAR_ASSET: &str = "megu-bootstrapper.jar";

/// The release lane this host auto-fetches, plus whether its archive also
/// carries the GPU client.
///
/// Both facts come from `megu_core::self_updater`'s published matrix, never
/// from a second copy of the asset names here: the four universal bundles are
/// published unversioned (`megu-linux-x64.tar.gz`) and the opt-in lanes keep
/// the versioned `megu-<tag>-<target>.tar.gz` name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReleaseBundle {
    /// Published lane for this host.
    lane: ReleaseLane,
    /// Whether the lane's archive also ships `megu-client-gpu`. The universal
    /// bundles do; the opt-in server lanes do not.
    ships_client: bool,
}

impl ReleaseBundle {
    /// The lane's build-matrix label (`linux-x64`, `freebsd-x86_64`, …) — both
    /// the archive's internal directory prefix and the
    /// `megu-installer-<target>` token, in every lane.
    fn target(self) -> &'static str {
        self.lane.target
    }

    /// Published archive asset name for the release tagged `tag`.
    fn archive_name(self, tag: &str) -> String {
        self.lane.asset_name(tag)
    }
}

/// Maps a host triple onto the release-matrix platform. `env` is `target_env`:
/// `"musl"` only for `*-linux-musl` builds, which take the static lanes.
fn host_platform_for(os: &str, arch: &str, env: &str) -> Option<TargetPlatform> {
    let os = match os {
        "linux" => ReleaseOs::Linux,
        "macos" => ReleaseOs::Macos,
        "windows" => ReleaseOs::Windows,
        "freebsd" => ReleaseOs::FreeBsd,
        _ => return None,
    };
    let arch = match arch {
        "x86_64" => ReleaseArch::X86_64,
        "aarch64" => ReleaseArch::Arm64,
        "riscv64" => ReleaseArch::Riscv64,
        _ => return None,
    };
    Some(TargetPlatform {
        os,
        arch,
        prefer_musl: env == "musl",
    })
}

/// The bundle this host auto-fetches, or `None` when the release matrix ships
/// nothing here — an unknown host must never be handed a foreign binary.
///
/// The installer stages `megu` plus `megu-bootstrapper.jar`, so it follows the
/// **server** lane. `ships_client` is exact rather than a target-name list: the
/// archive carries `megu-client-gpu` iff the client lane resolves to the same
/// target (`-musl-client` is a different target, FreeBSD/RISC-V have none).
fn release_bundle_for(os: &str, arch: &str, env: &str) -> Option<ReleaseBundle> {
    let platform = host_platform_for(os, arch, env)?;
    let lane = platform.release_lane(UpdateComponent::Server)?;
    let ships_client = platform
        .release_lane(UpdateComponent::Client)
        .is_some_and(|client| client.target == lane.target);
    Some(ReleaseBundle { lane, ships_client })
}

fn host_release_bundle() -> Option<ReleaseBundle> {
    // `target_env` is "musl" only for `*-linux-musl` builds; every other
    // target reports a non-musl value ("" or "gnu") and takes the glibc lane.
    let env = if cfg!(target_env = "musl") {
        "musl"
    } else {
        ""
    };
    release_bundle_for(std::env::consts::OS, std::env::consts::ARCH, env)
}

fn parse_expected_sha256(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let digest = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename {
            return installer::normalize_sha256_hex(digest).ok();
        }
    }
    None
}

/// Download `url` to `dest`, preferring curl and falling back to wget so
/// minimal distros (Alpine, Void musl) that ship only BusyBox wget still
/// work. On Windows, `curl` may resolve nothing even though the OS-bundled
/// `curl.exe` exists in System32 (Windows 10 1803+), and PowerShell's
/// `Invoke-WebRequest` is the always-present last resort — both are tried
/// before wget so Windows users are never blocked by a missing PATH entry.
fn download_release_file(url: &str, dest: &std::path::Path) -> Option<()> {
    let curl_ok = std::process::Command::new("curl")
        .args(["-fsSL", url, "-o"])
        .arg(dest)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if curl_ok {
        return Some(());
    }
    #[cfg(windows)]
    {
        // The bundled curl.exe ships in System32 even when it is not on
        // PATH (e.g. older images or stripped environments).
        let curl_exe = std::env::var_os("SystemRoot")
            .map(|root| {
                std::path::Path::new(&root)
                    .join("System32")
                    .join("curl.exe")
            })
            .filter(|path| path.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\System32\curl.exe"));
        if curl_exe.is_file() {
            let ok = std::process::Command::new(&curl_exe)
                .args(["-fsSL", url, "-o"])
                .arg(dest)
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if ok {
                return Some(());
            }
        }
        // PowerShell 5 `Invoke-WebRequest` is present on every supported
        // Windows release; single-quoted literals with ''-escaped quotes
        // keep URL/path interpolation injection-free.
        let script = format!(
            "Invoke-WebRequest -UseBasicParsing -Uri '{}' -OutFile '{}'",
            url.replace('\'', "''"),
            dest.display().to_string().replace('\'', "''")
        );
        for shell in ["powershell", "pwsh"] {
            let ok = std::process::Command::new(shell)
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if ok && dest.is_file() {
                return Some(());
            }
        }
    }
    let wget_ok = std::process::Command::new("wget")
        .arg("-q")
        .arg("-O")
        .arg(dest)
        .arg(url)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    wget_ok.then_some(())
}

/// The `curl.exe` Windows 10 1803+ ships in `System32`, which images that
/// strip `PATH` still carry.
#[cfg(windows)]
fn bundled_curl() -> Option<PathBuf> {
    std::env::var_os("SystemRoot")
        .map(|root| Path::new(&root).join("System32").join("curl.exe"))
        .filter(|path| path.is_file())
}

/// Fetch the GitHub Releases API document into `dest` under a hard deadline.
///
/// Release discovery runs before every standalone install, so it must never
/// hang behind an unreachable host or a rate-limited API: every attempt gives
/// up within seconds and the caller falls back to
/// [`DEFAULT_RELEASE_TAG`].
fn download_api_json(url: &str, dest: &std::path::Path) -> Option<()> {
    let try_curl = |program: &std::ffi::OsStr| -> bool {
        std::process::Command::new(program)
            .args([
                "-fsSL",
                "--connect-timeout",
                "5",
                "--max-time",
                "10",
                "-H",
                "Accept: application/vnd.github+json",
                "-H",
                "User-Agent: megu-installer",
                url,
                "-o",
            ])
            .arg(dest)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
            && dest.is_file()
    };
    if try_curl(std::ffi::OsStr::new("curl")) {
        return Some(());
    }
    #[cfg(windows)]
    {
        if let Some(curl_exe) = bundled_curl() {
            if try_curl(curl_exe.as_os_str()) {
                return Some(());
            }
        }
        let script = format!(
            "Invoke-WebRequest -UseBasicParsing -TimeoutSec 10 \
             -Headers @{{Accept='application/vnd.github+json';'User-Agent'='megu-installer'}} \
             -Uri '{}' -OutFile '{}'",
            url.replace('\'', "''"),
            dest.display().to_string().replace('\'', "''")
        );
        for shell in ["powershell", "pwsh"] {
            let ok = std::process::Command::new(shell)
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if ok && dest.is_file() {
                return Some(());
            }
        }
    }
    let wget_ok = std::process::Command::new("wget")
        .args([
            "-q",
            "--timeout=5",
            "--tries=1",
            "--header=Accept: application/vnd.github+json",
            "--header=User-Agent: megu-installer",
            "-O",
        ])
        .arg(dest)
        .arg(url)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    (wget_ok && dest.is_file()).then_some(())
}

/// The newest published release that can serve this host, or `None` when no
/// release qualifies.
///
/// Drafts never count, a release below `fallback_tag` is never a candidate (an
/// old installer must never downgrade a current install), and a release only
/// qualifies when its asset list carries both this host's archive and the
/// bootstrapper JAR the install stages. Malformed JSON — and a malformed
/// `fallback_tag` — fail closed to `None`, so the caller keeps its fallback.
fn pick_latest_release_tag(
    releases_json: &str,
    bundle: ReleaseBundle,
    fallback_tag: &str,
) -> Option<String> {
    let fallback = SemVer::parse(fallback_tag).ok()?;
    let releases = parse_release_list(releases_json).ok()?;
    let mut best: Option<(SemVer, String)> = None;
    for release in releases {
        if release.draft || release.version < fallback {
            continue;
        }
        let archive = bundle.archive_name(&release.tag);
        let ships_archive = release.assets.iter().any(|asset| asset.name == archive);
        let ships_jar = release
            .assets
            .iter()
            .any(|asset| asset.name == BOOTSTRAPPER_JAR_ASSET);
        if !ships_archive || !ships_jar {
            continue;
        }
        let newer = match &best {
            Some((version, _)) => release.version > *version,
            None => true,
        };
        if newer {
            best = Some((release.version, release.tag));
        }
    }
    best.map(|(_, tag)| tag)
}

/// The release tag this install downloads: `MEGU_RELEASE_TAG` when pinned,
/// otherwise the newest release that ships this host's bundle.
///
/// A standalone `megu-installer` re-run from `Downloads` months later used to
/// reinstall [`DEFAULT_RELEASE_TAG`], so an old installer could never upgrade a
/// current install. The published release list decides instead, and every
/// failure mode (offline host, exhausted rate limit, malformed payload) falls
/// back to that constant instead of failing the install.
fn resolve_release_tag(repo: &str, bundle: ReleaseBundle, scratch_dir: &Path) -> String {
    let pinned = std::env::var("MEGU_RELEASE_TAG")
        .ok()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty());
    if let Some(tag) = pinned {
        return tag;
    }
    let api_path = scratch_dir.join("releases.json");
    let api_url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
    if download_api_json(&api_url, &api_path).is_none() {
        eprintln!(
            "[megu-installer] Release lookup failed: installing {DEFAULT_RELEASE_TAG} \
             (set MEGU_RELEASE_TAG to pin another tag)"
        );
        return DEFAULT_RELEASE_TAG.to_owned();
    }
    let releases_json = match std::fs::read_to_string(&api_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!(
                "[megu-installer] Release lookup failed: cannot read {}: {err}",
                api_path.display()
            );
            return DEFAULT_RELEASE_TAG.to_owned();
        }
    };
    match pick_latest_release_tag(&releases_json, bundle, DEFAULT_RELEASE_TAG) {
        Some(tag) => {
            if tag != DEFAULT_RELEASE_TAG {
                eprintln!("[megu-installer] Newest published release is {tag}");
            }
            tag
        }
        None => {
            eprintln!(
                "[megu-installer] No release newer than {DEFAULT_RELEASE_TAG} ships this host's \
                 bundle; installing {DEFAULT_RELEASE_TAG}"
            );
            DEFAULT_RELEASE_TAG.to_owned()
        }
    }
}

/// Whether a client/prism install should attempt the standalone release
/// download: nothing to gain when `--no-profile` skips binary staging, and
/// nothing to gain once both staged binaries were already discovered next to
/// the installer or supplied on the command line.
///
/// Pure on purpose — this is the gate that used to be `minecraft_dir.is_none()`,
/// which disabled the download for every GUI (each one always passes an
/// explicit folder), so the standalone installer silently staged no client.
/// Unit tests pin it here instead of through the network.
fn should_auto_fetch_release_bundle(
    no_profile: bool,
    has_bootstrap_jar: bool,
    has_client_bin: bool,
) -> bool {
    !no_profile && !(has_bootstrap_jar && has_client_bin)
}

/// Whether the auto-download may target `base_dir`'s install root: the path
/// carries no `..` component, and every existing ancestor is a real directory
/// rather than a symlink.
///
/// The install itself applies the same restrictions, and the download now also
/// runs for caller-supplied folders (every GUI passes one), so it must not
/// write through a link into a location the install would then reject.
fn auto_fetch_root_is_safe(base_dir: &Path) -> bool {
    if installer::reject_traversal(base_dir).is_err() {
        return false;
    }
    !base_dir.ancestors().any(|ancestor| {
        ancestor
            .symlink_metadata()
            .map(|meta| meta.file_type().is_symlink() || !meta.is_dir())
            .unwrap_or(false)
    })
}

/// A fetched release bundle plus the private scratch directory that owns it.
///
/// The unpacked archive used to land in `<install root>/megu-runtime/`, so every
/// upgrade left the previous 70 MB bundle behind, and under a Prism instances
/// root that directory also showed up as a broken game instance tile. The
/// scratch directory is deleted as soon as the install has copied the payloads
/// to their final destinations.
struct FetchedBundle {
    /// Per-run temp directory holding the download and the unpacked bundle.
    scratch_dir: PathBuf,
    /// The unpacked `megu-<tag>-<target>/` directory inside `scratch_dir`.
    bundle_dir: PathBuf,
}

impl Drop for FetchedBundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch_dir);
    }
}

/// A per-run scratch directory, unique to this process.
///
/// The process id is the only identifier available here — the installer keeps
/// no wall clock — so a directory a crashed earlier run with the same id left
/// behind is cleared rather than reused.
fn fetch_scratch_dir() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("megu-fetch-{}", std::process::id()));
    if std::fs::symlink_metadata(&dir).is_ok() {
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!(
                "[megu-installer] Auto-download skipped: cannot clear {}: {err}",
                dir.display()
            );
            return None;
        }
    }
    match std::fs::create_dir(&dir) {
        Ok(()) => Some(dir),
        Err(err) => {
            eprintln!(
                "[megu-installer] Auto-download skipped: cannot create {}: {err}",
                dir.display()
            );
            None
        }
    }
}

/// When `megu-installer` is run as a standalone downloaded executable (no local
/// sibling `megu-client-gpu` / `megu-bootstrapper.jar` next to it),
/// automatically fetch and verify the newest release bundle from GitHub
/// Releases into a per-run temp directory the returned [`FetchedBundle`] owns.
/// The caller decides whether to try via [`should_auto_fetch_release_bundle`];
/// the network is skipped outright when `allow_network` is `false` or when
/// `MEGU_NO_AUTO_FETCH` / `MEGU_OFFLINE` is set.
fn auto_fetch_release_bundle_with_progress(
    base_dir: &Path,
    allow_network: bool,
    progress: ProgressReporter,
) -> Option<FetchedBundle> {
    if !allow_network
        || std::env::var_os("MEGU_NO_AUTO_FETCH").is_some()
        || std::env::var_os("MEGU_OFFLINE").is_some()
    {
        return None;
    }
    if !auto_fetch_root_is_safe(base_dir) {
        eprintln!(
            "[megu-installer] Auto-download skipped: {} is not a safe install root \
             (path traversal or a symlinked ancestor)",
            base_dir.display()
        );
        return None;
    }
    let Some(bundle) = host_release_bundle() else {
        eprintln!(
            "[megu-installer] Auto-download skipped: no GitHub Release bundle for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        return None;
    };
    let repo = std::env::var("MEGU_GITHUB_REPO").unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_owned());
    let scratch_dir = fetch_scratch_dir()?;
    // Armed before the first network call: every early return below (checksum,
    // download or extraction failure) drops the guard and removes the scratch
    // directory with it, and a successful fetch hands ownership to the caller.
    let mut fetched = FetchedBundle {
        scratch_dir,
        bundle_dir: PathBuf::new(),
    };
    let bundle_dir =
        fetch_release_bundle_into(&fetched.scratch_dir, bundle, &repo, progress)?;
    fetched.bundle_dir = bundle_dir;
    Some(fetched)
}

/// Download, verify and unpack `bundle` into `scratch_dir`, returning the
/// unpacked bundle directory.
///
/// `scratch_dir` belongs to the caller's [`FetchedBundle`], so nothing here
/// leaves a cache behind: the pinned release is always fetched fresh, which is
/// what makes a re-run upgrade to the newest published version instead of
/// re-staging a copy left over from an earlier installer.
fn fetch_release_bundle_into(
    scratch_dir: &Path,
    bundle: ReleaseBundle,
    repo: &str,
    progress: ProgressReporter,
) -> Option<PathBuf> {
    let target = bundle.target();
    progress.stage(84, "Checking latest Megu release on GitHub...");
    let tag = resolve_release_tag(repo, bundle, scratch_dir);
    let base_url = format!("https://github.com/{repo}/releases/download/{tag}");
    let archive_name = bundle.archive_name(&tag);
    // New releases publish SHA256SUMS.txt; SHA256SUMS-all.txt remains as the
    // alias older tags used.
    let sums_path = scratch_dir.join("SHA256SUMS.txt");
    let sums_path_legacy = scratch_dir.join("SHA256SUMS-all.txt");
    let archive_path = scratch_dir.join(&archive_name);
    let dl_jar_path = scratch_dir.join(BOOTSTRAPPER_JAR_ASSET);
    // The internal directory prefix stays `megu-<tag>-<target>/` in every lane,
    // including the unversioned universal bundles.
    let bundle_dir = scratch_dir.join(format!("megu-{tag}-{target}"));
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    let client_name = format!("megu-client-gpu{exe_suffix}");

    let dl_msg = format!("Downloading Megu {tag} ({target}) from GitHub Releases...");
    eprintln!("[megu-installer] {dl_msg}");
    progress.stage(87, &dl_msg);
    let sums_remote = if download_release_file(&format!("{base_url}/SHA256SUMS.txt"), &sums_path)
        .is_some()
    {
        "SHA256SUMS.txt"
    } else if download_release_file(
        &format!("{base_url}/SHA256SUMS-all.txt"),
        &sums_path_legacy,
    )
    .is_some()
    {
        "SHA256SUMS-all.txt"
    } else {
        eprintln!(
            "[megu-installer] Auto-download skipped: failed to download checksums \
             (install curl or wget and check network access, or set \
             MEGU_NO_AUTO_FETCH=1 to disable auto-download)"
        );
        return None;
    };
    let sums_path = if sums_remote == "SHA256SUMS.txt" {
        sums_path
    } else {
        sums_path_legacy
    };
    for (remote, local) in [
        (archive_name.as_str(), &archive_path),
        (BOOTSTRAPPER_JAR_ASSET, &dl_jar_path),
    ] {
        let url = format!("{base_url}/{remote}");
        progress.log(&format!("Downloading {remote}..."));
        if download_release_file(&url, local).is_none() {
            eprintln!(
                "[megu-installer] Auto-download skipped: failed to download {url} \
                 (install curl or wget and check network access, or set \
                 MEGU_NO_AUTO_FETCH=1 to disable auto-download)"
            );
            return None;
        }
    }
    progress.stage(92, "Verifying SHA-256 checksums and extracting bundle...");
    let sums_text = match std::fs::read_to_string(&sums_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!(
                "[megu-installer] Auto-download skipped: cannot read {}: {err}",
                sums_path.display()
            );
            return None;
        }
    };
    for (fname, path) in [
        (archive_name.as_str(), &archive_path),
        (BOOTSTRAPPER_JAR_ASSET, &dl_jar_path),
    ] {
        let Some(expected) = parse_expected_sha256(&sums_text, fname) else {
            eprintln!(
                "[megu-installer] Auto-download skipped: {sums_remote} has no entry for {fname}"
            );
            return None;
        };
        let actual = match installer::sha256_file(path) {
            Ok(digest) => digest,
            Err(err) => {
                eprintln!(
                    "[megu-installer] Auto-download skipped: cannot hash {}: {err}",
                    path.display()
                );
                return None;
            }
        };
        if actual != expected {
            eprintln!("[megu-installer] SHA-256 mismatch for {fname}");
            let _ = std::fs::remove_file(path);
            return None;
        }
    }
    if !extract_release_archive(&archive_path, scratch_dir) || !bundle_dir.is_dir() {
        eprintln!(
            "[megu-installer] Auto-download skipped: failed to extract {archive_name} into {}",
            scratch_dir.display()
        );
        return None;
    }
    // Gatekeeper quarantines every binary extracted from a downloaded archive
    // and silently blocks launching a quarantined `megu-client-gpu` from the
    // Minecraft Launcher. Best effort: `xattr` may be absent, and the
    // attribute may simply not be set.
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(&bundle_dir)
            .status();
    }
    let jar_path = bundle_dir.join(BOOTSTRAPPER_JAR_ASSET);
    if let Err(err) = std::fs::copy(&dl_jar_path, &jar_path) {
        eprintln!(
            "[megu-installer] Auto-download skipped: cannot stage {}: {err}",
            jar_path.display()
        );
        return None;
    }
    // A verified archive that still lacks the payload this lane pins is a
    // broken release, not a lane to fall back from silently.
    if bundle.ships_client && !bundle_dir.join(&client_name).is_file() {
        eprintln!(
            "[megu-installer] Auto-download skipped: {archive_name} carries no {client_name}"
        );
        return None;
    }
    Some(bundle_dir)
}

/// Delete what older installer versions left in `<root>/megu-runtime`: the
/// unpacked `megu-v*` bundles plus the checksum and JAR cache files, and then
/// `megu-runtime` itself once it is empty.
///
/// The pinned vanilla artifacts (`server-1.21.1.jar`, `client-1.21.1.jar`,
/// `blocks-1.21.1.json`, `client-mappings-1.21.1.txt`) and `generator/` are
/// inputs the runtime-data lanes reuse, so they are never touched. Best effort:
/// a locked or foreign entry simply survives to the next upgrade.
fn prune_legacy_bundle_caches(root: &Path) {
    let runtime_dir = root.join("megu-runtime");
    let is_real_dir = std::fs::symlink_metadata(&runtime_dir)
        .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        .unwrap_or(false);
    if !is_real_dir {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&runtime_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let stale_bundle = file_type.is_dir() && name.starts_with("megu-v");
        let stale_cache = file_type.is_file()
            && [
                "SHA256SUMS.txt",
                "SHA256SUMS-all.txt",
                BOOTSTRAPPER_JAR_ASSET,
            ]
            .contains(&name);
        if stale_bundle {
            let _ = std::fs::remove_dir_all(entry.path());
        } else if stale_cache {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let empty = std::fs::read_dir(&runtime_dir)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false);
    if empty {
        let _ = std::fs::remove_dir(&runtime_dir);
    }
}

/// Extract a release archive into `dest`, returning whether `dest` should now
/// hold its contents.
///
/// GNU tar auto-detects gzip, and the Zip lane (Windows, macOS) relies on the
/// bsdtar those systems ship. Windows images strip or shadow `tar` often
/// enough that a `.zip` falls back to PowerShell's `Expand-Archive`, whose
/// single-quoted literals (with `'` escaped as `''`) keep a hostile path from
/// becoming script.
fn extract_release_archive(archive_path: &std::path::Path, dest: &std::path::Path) -> bool {
    let tar_ok = std::process::Command::new("tar")
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(dest)
        .status()
        .map(|status| status.success())
        .unwrap_or_else(|err| {
            eprintln!("[megu-installer] cannot run tar: {err}");
            false
        });
    if tar_ok {
        return true;
    }
    let is_zip = archive_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    if !cfg!(windows) || !is_zip {
        return false;
    }
    let script = format!(
        "Expand-Archive -Force -LiteralPath '{}' -DestinationPath '{}'",
        archive_path.display().to_string().replace('\'', "''"),
        dest.display().to_string().replace('\'', "''")
    );
    for shell in ["powershell", "pwsh"] {
        let ok = std::process::Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if ok {
            return true;
        }
    }
    false
}

/// `<dest>` with `suffix` appended to its file name: the staging files live
/// next to their destination, so the final rename stays inside one directory
/// (and therefore atomic on every supported filesystem).
fn sibling_name(dest: &Path, suffix: &str) -> PathBuf {
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "megu".to_owned());
    dest.with_file_name(format!("{name}.{suffix}"))
}

/// Copy `src` over `dest` so a reader only ever sees the old file or the new
/// one, never a partial binary.
///
/// `std::fs::copy` straight onto the destination is not enough: replacing a
/// running executable fails with `ETXTBSY` on Linux/macOS and with a sharing
/// violation on Windows when the old `.exe` is open or read-only. The bytes
/// therefore land in a sibling `<dest>.megu-tmp-<pid>` file (0755 on Unix) that
/// is renamed into place; on Windows a locked destination is moved aside first
/// and restored if the replace still fails, so an upgrade either replaces both
/// binaries or reports why it could not.
fn stage_binary_atomic(src: &Path, dest: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(dest)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(invalid_runtime(format!(
            "refusing to overwrite symlink: {}",
            dest.display()
        )));
    }
    let Some(parent) = dest.parent() else {
        return Err(invalid_runtime(format!(
            "staged binary has no parent directory: {}",
            dest.display()
        )));
    };
    std::fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let tmp = sibling_name(dest, &format!("megu-tmp-{pid}"));
    // A crashed earlier run may have left this process id's temp file behind.
    let _ = std::fs::remove_file(&tmp);
    let copied = (|| -> io::Result<()> {
        let mut input = std::fs::File::open(src)?;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        io::copy(&mut input, &mut output)?;
        Ok(())
    })();
    if let Err(err) = copied {
        let _ = std::fs::remove_file(&tmp);
        return Err(io::Error::new(
            err.kind(),
            format!("cannot stage {}: {err}", dest.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let marked = std::fs::metadata(&tmp).and_then(|meta| {
            let mut permissions = meta.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&tmp, permissions)
        });
        if let Err(err) = marked {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
    }
    match std::fs::rename(&tmp, dest) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(windows)]
            {
                replace_locked_destination(
                    &tmp,
                    dest,
                    &sibling_name(dest, &format!("megu-old-{pid}")),
                    err,
                )
            }
            #[cfg(not(windows))]
            {
                let _ = std::fs::remove_file(&tmp);
                Err(io::Error::new(
                    err.kind(),
                    format!("cannot replace {}: {err}", dest.display()),
                ))
            }
        }
    }
}

/// Replace a destination Windows refused to overwrite in place: the read-only
/// attribute is cleared, the old file is moved aside, the staged file takes its
/// place, and the old one is removed — restored if the replace still fails,
/// which is the case while Megu is running and holds the image open.
#[cfg(windows)]
fn replace_locked_destination(
    tmp: &Path,
    dest: &Path,
    old: &Path,
    rename_err: io::Error,
) -> io::Result<()> {
    if let Ok(meta) = std::fs::metadata(dest) {
        let mut permissions = meta.permissions();
        if permissions.readonly() {
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(dest, permissions);
        }
    }
    let _ = std::fs::remove_file(old);
    let moved_aside = std::fs::rename(dest, old).is_ok();
    match std::fs::rename(tmp, dest) {
        Ok(()) => {
            if moved_aside {
                let _ = std::fs::remove_file(old);
            }
            Ok(())
        }
        Err(err) => {
            if moved_aside {
                let _ = std::fs::rename(old, dest);
            }
            let _ = std::fs::remove_file(tmp);
            Err(io::Error::new(
                err.kind(),
                format!(
                    "cannot replace {}: {err} (original error: {rename_err}; close Megu if it is running)",
                    dest.display()
                ),
            ))
        }
    }
}

/// Stage `megu-client-gpu(.exe)` and sibling `megu(.exe)` into `<mc_dir>/bin/`
/// so the Official Launcher (including Flatpak on Linux, macOS Dock, and
/// Windows Store Launcher) and integrated singleplayer always find them inside
/// `--gameDir/bin/` even after the user cleans their `Downloads` folder.
///
/// Fails loudly. Staging used to collapse every error into `None`, which left
/// the caller pinning a downloaded temp path that was deleted moments later —
/// the launcher then pointed at a binary that no longer existed.
fn stage_into_mc_bin_dir(mc_dir: &Path, client_bin: &Path) -> io::Result<PathBuf> {
    let bin_dir = mc_dir.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let Some(file_name) = client_bin.file_name() else {
        return Err(invalid_runtime(format!(
            "native client has no file name: {}",
            client_bin.display()
        )));
    };
    let dest_client = bin_dir.join(file_name);
    if client_bin != dest_client {
        stage_binary_atomic(client_bin, &dest_client)?;
    }
    if let Some(parent) = client_bin.parent() {
        let srv_name = if cfg!(windows) { "megu.exe" } else { "megu" };
        let sibling_srv = parent.join(srv_name);
        let dest_srv = bin_dir.join(srv_name);
        if sibling_srv.is_file() && sibling_srv != dest_srv {
            stage_binary_atomic(&sibling_srv, &dest_srv)?;
        }
    }
    Ok(dest_client)
}

// ---------------------------------------------------------------------------
// Integrated-singleplayer runtime data (fail closed, clean-room local inputs)
// ---------------------------------------------------------------------------

const VANILLA_SERVER_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const VANILLA_SERVER_URL: &str =
    "https://piston-data.mojang.com/v1/objects/59353fb40c36d304f2035d51e7d6e6baa98dc05c/server.jar";
const BLOCKS_JSON_SHA256: &str =
    "7d1d95c4e0255f9f269293e8077c7923c9ec0ff902a9a475ed131da8b26bc654";
const BLOCKS_JSON_URL: &str = "https://raw.githubusercontent.com/PrismarineJS/minecraft-data/d56346a4e32defcd28d9ba6750957c12001e78d6/data/pc/1.21.1/blocks.json";

// The client graphics/world facts extractors read the pinned official CLIENT
// jar (a different artifact than the dedicated server jar above) plus the
// official client mappings, which Mojang does not redistribute: they are a
// user-supplied or explicitly-downloaded input and only their sha256 is
// pinned. Both extractors embed their own jar/mappings contract; the values
// here are the same pins `tools/vanilla_{graphics,world}_facts.py` enforce.
const VANILLA_CLIENT_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
const VANILLA_CLIENT_JAR_URL: &str =
    "https://piston-data.mojang.com/v1/objects/30c73b1c5da787909b2f73340419fdf13b9def88/client.jar";
const VANILLA_CLIENT_MAPPINGS_SHA256: &str =
    "140c47931cccc8fc9e4c22d7603e2d714d1a953a146f51ea7397d95c955536ec";
const VANILLA_CLIENT_MAPPINGS_URL: &str = "https://piston-data.mojang.com/v1/objects/2244b6f072256667bcd9a73df124d6c58de77992/client.txt";
const VANILLA_GRAPHICS_FACTS_PY: &str =
    include_str!("../../../tools/vanilla_graphics_facts.py");
const VANILLA_WORLD_FACTS_PY: &str = include_str!("../../../tools/vanilla_world_facts.py");
/// Runtime-root-relative paths of the two client facts artifacts. They are
/// deliberately NOT in `RUNTIME_REQUIRED`: a server-only install must not
/// fail when no client jar exists, so generation is best-effort and the
/// artifacts are installed only when they validate.
const CLIENT_FACTS_ARTIFACTS: [&str; 2] = [
    "assets/vanilla_graphics_facts_1211.json",
    "assets/vanilla_world_facts_1211.json",
];

// These are Megu's own clean-room generator/checker sources, embedded by
// reference (not copied) so the installer remains usable from a bare release
// binary. They contain no Mojang assets; at runtime they read only the user's
// pinned official server jar and write generated data into that user's game
// directory.
const GEN_VANILLA_DATA_PY: &str = include_str!("../../../tools/vanilla_data/gen_vanilla_data.py");
const VERSION_PACK_PY: &str = include_str!("../../../tools/vanilla_data/version_pack.py");
const CAPTURE_CONFIG_PACKETS_PY: &str =
    include_str!("../../../tools/vanilla_data/capture_config_packets.py");
const BUILD_VANILLA_DATA_PY: &str =
    include_str!("../../../tools/vanilla_data/build_vanilla_data.py");
const VERIFY_PACK_PY: &str = include_str!("../../../tools/vanilla_data/verify_pack.py");
const VANILLA_JAVA_PY: &str = include_str!("../../../tools/vanilla_java.py");
const VANILLA_STRUCTURE_ASSETS_PY: &str = include_str!("../../../tools/vanilla_structure_assets.py");
const BIOME_TREE_FROM_JAR_PY: &str = include_str!("../../../tools/biome_tree_from_jar.py");
const BIOME_TREE_EXPORT_JAVA: &str = include_str!("../../../tools/biome-tree/ExportBiomeTree.java");
const EXTRACT_JAVA: &str = include_str!("../../../tools/vanilla_data/Extract.java");
const EXPORT_BLOCK_REGISTRY_ASSETS_PY: &str =
    include_str!("../../../tools/vanilla_data/export_block_registry_assets.py");
const BLOCK_PREDICATE_ORACLE_PY: &str = include_str!("../../../tools/block_predicate_oracle.py");
const BLOCK_STATE_FACTS_FROM_JAR_PY: &str = include_str!("../../../tools/block_state_facts_from_jar.py");
const BLOCK_BEHAVIOUR_FACTS_PY: &str = include_str!("../../../tools/block_behaviour_facts.py");
/// The tracked protocol item table the behaviour-facts extractor cross-checks
/// the jar's `Item.getId` order against. The installer has no crate source
/// tree beside its staged tools, so the same tracked file is embedded and
/// written next to them instead of the extractor reading a second copy of the
/// item registry order.
const PROTO_DATA_V767_RS: &str = include_str!("../../../proto/src/data_v767.rs");
const STRUCTURE_TRANSFORM_ORACLE_PY: &str = include_str!("../../../tools/structure_transform_oracle.py");
const BLOCK_PREDICATE_ORACLE_JAVA: &str =
    include_str!("../../../tools/block-predicate-oracle/BlockPredicateOracle.java");
const BLOCK_STATE_FACTS_ORACLE_JAVA: &str =
    include_str!("../../../tools/block-state-facts-oracle/BlockStateFactsOracle.java");
const BLOCK_BEHAVIOUR_FACTS_ORACLE_JAVA: &str =
    include_str!("../../../tools/block-behaviour-facts-oracle/BlockBehaviourFactsOracle.java");
const BLOCK_ENTITY_FACTS_FROM_JAR_PY: &str =
    include_str!("../../../tools/block_entity_facts_from_jar.py");
const BLOCK_ENTITY_FACTS_ORACLE_JAVA: &str =
    include_str!("../../../tools/block-entity-facts-oracle/BlockEntityFactsOracle.java");
const VILLAGER_TYPE_FACTS_PY: &str = include_str!("../../../tools/villager_type_facts.py");
const VILLAGER_TYPE_FACTS_ORACLE_JAVA: &str =
    include_str!("../../../tools/villager-type-facts-oracle/VillagerTypeFactsOracle.java");
const MINESHAFT_SUPPORT_ORACLE_JAVA: &str =
    include_str!("../../../tools/structure-oracle/MineshaftSupportOracle.java");
const NATIVE_HARNESS_JAVA: &str = include_str!("../../../tools/structure-oracle/NativeHarness.java");
const STRUCTURE_TEMPLATE_ORACLE_JAVA: &str =
    include_str!("../../../tools/structure-oracle/StructureTemplateOracle.java");
const STRUCTURE_TRANSFORM_ORACLE_JAVA: &str =
    include_str!("../../../tools/structure-oracle/StructureTransformOracle.java");
const FEATURE_ORDER_ORACLE_JAVA: &str =
    include_str!("../../../tools/structure-oracle/FeatureOrderOracle.java");

const RUNTIME_REQUIRED: [&str; 28] = [
    "config_packets.bin",
    "assets/block_states_1211.json",
    "assets/blocks_1211.json",
    "assets/item_facts_1211.json",
    "assets/potion_facts_1211.json",
    "assets/sound_facts_1211.json",
    "assets/block_predicates_1211.bin",
    "assets/block_state_facts_1211.bin",
    "assets/block_behaviour_facts_1211.json",
    "assets/block_entity_facts_1211.json",
    "assets/villager_type_facts_1211.json",
    "assets/collision_shape_full_1211.bin",
    "assets/mineshaft_support_1211.bin",
    "assets/multiface_support_1211.bin",
    "assets/structure_state_transforms_1211.bin",
    "assets/template_solid_1211.bin",
    "assets/feature_order_1211.json",
    "datapacks/vanilla/pack.mcmeta",
    "datapacks/vanilla/multi_noise_biome_tree.json",
    "datapacks/vanilla/structure-provenance.json",
    "datapacks/vanilla/data",
    "datapacks/vanilla/data/minecraft",
    "datapacks/vanilla/data/minecraft/worldgen",
    "datapacks/vanilla/data/minecraft/worldgen/biome",
    "datapacks/vanilla/data/minecraft/dimension_type",
    "datapacks/vanilla/data/minecraft/tags/block",
    "datapacks/vanilla/data/minecraft/tags/worldgen",
    "datapacks/vanilla/data/minecraft/structure",
];

fn invalid_runtime(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

const BLOCK_COUNT: usize = 1_060;
const BLOCK_STATE_COUNT: usize = 26_684;
const ITEM_COUNT: usize = 1_333;
const INSTRUMENT_COUNT: usize = 8;
const POTION_COUNT: usize = 46;
const MOB_EFFECT_COUNT: usize = 39;
const SOUND_EVENT_COUNT: usize = 1_611;
const GAME_EVENT_FREQUENCY_COUNT: usize = 55;
/// The only producer whose artifact is read as data (`src/datapack.rs` rejects
/// any other `generated_by`), recorded in the header.
const BEHAVIOUR_FACTS_GENERATOR: &str = "tools/block_behaviour_facts.py";
/// Pinned extractor versions checked by runtime validators and unit tests.
const BEHAVIOUR_FACTS_EXTRACTOR_VERSION: u64 = 8;
const GRAPHICS_FACTS_EXTRACTOR_VERSION: u64 = 4;
const WORLD_FACTS_EXTRACTOR_VERSION: u64 = 6;
/// The `BLOCK_ENTITY_TYPE` registry size and the number of protocol states that
/// carry a block-entity row in the pinned 1.21.1 build. `src/block_registry.rs`
/// reads the same table, and a short one installs and silently drops block
/// entities from every chunk packet, which is the defect class the artifact
/// exists to remove.
const BLOCK_ENTITY_TYPE_COUNT: usize = 44;
const BLOCK_ENTITY_STATE_COUNT: usize = 3_455;
/// The only producer `src/block_registry.rs` accepts, recorded in the header.
const BLOCK_ENTITY_FACTS_GENERATOR: &str = "tools/block_entity_facts_from_jar.py";
/// The `VILLAGER_TYPE` / `VILLAGER_PROFESSION` registry sizes and the number of
/// biomes `VillagerType.BY_BIOME` names in the pinned 1.21.1 build.
/// `src/entity_synched_data.rs` reads the same table for the `VillagerData` kind
/// it sends at spawn, so a truncated one installs and sends the plains default
/// (id 2) for every villager of a missing biome, which is the defect class the
/// artifact exists to remove.
const VILLAGER_TYPE_COUNT: usize = 7;
const VILLAGER_PROFESSION_COUNT: usize = 15;
const VILLAGER_TYPE_BIOME_COUNT: usize = 29;
/// The only producer the villager artifact's header may name.
const VILLAGER_TYPE_FACTS_GENERATOR: &str = "tools/villager_type_facts.py";
/// `NbtIo.writeTag`'s compound type byte: the first byte of every deduplicated
/// `getUpdateTag` payload (an empty compound is that byte followed by `TAG_End`).
const NBT_TAG_COMPOUND: u8 = 10;

fn json_u64(value: &Json) -> Option<u64> {
    let n = value.as_f64()?;
    (n.is_finite() && n.fract() == 0.0 && n >= 0.0 && n <= u64::MAX as f64)
        .then_some(n as u64)
}

fn json_number(value: &Json) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

fn valid_minecraft_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.')
        })
}

fn valid_namespaced_name(name: &str) -> bool {
    name.strip_prefix("minecraft:").is_some_and(valid_minecraft_name)
}

fn canonical_block_state_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let limits = megu_core::json::JsonLimits {
        max_nodes: 1_000_000,
        max_bytes: 64 * 1024 * 1024,
        ..Default::default()
    };
    let Ok(asset) = megu_core::json::parse_json_with_limits(&text, limits, false) else {
        return false;
    };
    // The report-only generator index has `blocks` but none of the physical-facts
    // columns. The server registry consumes those columns for lighting, collision,
    // occlusion and state ordering, so they are part of the install contract.
    let numeric_column = |key| {
        asset
            .get(key)
            .and_then(Json::as_array)
            .filter(|values| !values.is_empty() && values.iter().all(|v| v.as_f64().is_some()))
    };
    let flags = numeric_column("flags");
    let luminance = numeric_column("luminance");
    let light_block = numeric_column("light_block");
    let full_sides = numeric_column("full_sides");
    let collision_shapes = asset.get("collision_shapes").and_then(Json::as_array);
    let shapes_valid = asset
        .get("shapes")
        .and_then(Json::as_array)
        .is_some_and(|shapes| {
            !shapes.is_empty()
                && shapes.iter().all(|shape| {
                    shape
                        .get("min")
                        .and_then(Json::as_array)
                        .is_some_and(|v| v.len() == 3)
                        && shape
                            .get("max")
                            .and_then(Json::as_array)
                            .is_some_and(|v| v.len() == 3)
                })
        });
    let blocks_valid = asset
        .get("blocks")
        .and_then(Json::as_array)
        .is_some_and(|blocks| {
            !blocks.is_empty()
                && blocks.iter().all(|row| {
                    row.as_array().is_some_and(|fields| {
                        fields.len() == 3
                            && fields[0].as_str().is_some()
                            && fields[1].as_f64().is_some()
                            && fields[2].as_f64().is_some()
                    })
                })
        });
    let column_len = flags.map(|v| v.len());
    blocks_valid
        && shapes_valid
        && column_len.is_some()
        && luminance.is_some_and(|v| Some(v.len()) == column_len)
        && light_block.is_some_and(|v| Some(v.len()) == column_len)
        && full_sides.is_some_and(|v| Some(v.len()) == column_len)
        && collision_shapes.is_some_and(|v| {
            Some(v.len()) == column_len
                && v.iter().all(|entry| {
                    entry
                        .as_array()
                        .is_some_and(|indexes| indexes.iter().all(|index| index.as_f64().is_some()))
                })
        })
}

fn pack_mcmeta_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(meta) = megu_server_files::json::parse(&text) else {
        return false;
    };
    meta.get("pack")
        .and_then(|pack| pack.get("pack_format"))
        .and_then(Json::as_f64)
        .is_some_and(|format| format == 48.0)
}

fn sha256_file(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = megu_core::crypto::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

fn canonical_blocks_asset_semantics_valid(blocks: &[Json]) -> bool {
    if blocks.len() != BLOCK_COUNT {
        return false;
    }
    let mut expected_state = 0u64;
    let mut names = std::collections::HashSet::new();
    for (index, block) in blocks.iter().enumerate() {
        let required = [
            "id",
            "name",
            "hardness",
            "resistance",
            "stackSize",
            "defaultState",
            "minStateId",
            "maxStateId",
            "states",
            "drops",
        ];
        if required.iter().any(|key| block.get(key).is_none()) {
            return false;
        }
        if block.get("id").and_then(json_u64) != Some(index as u64) {
            return false;
        }
        let Some(name) = block.get("name").and_then(Json::as_str) else {
            return false;
        };
        if !valid_minecraft_name(name) || !names.insert(name.to_owned()) {
            return false;
        }
        if block.get("hardness").and_then(json_number).is_none()
            || block.get("resistance").and_then(json_number).is_none()
            || !matches!(block.get("stackSize").and_then(json_u64), Some(1 | 16 | 64))
        {
            return false;
        }
        let (Some(lo), Some(hi), Some(default)) = (
            block.get("minStateId").and_then(json_u64),
            block.get("maxStateId").and_then(json_u64),
            block.get("defaultState").and_then(json_u64),
        ) else {
            return false;
        };
        if lo != expected_state || hi < lo || default < lo || default > hi {
            return false;
        }
        let range_len = hi - lo + 1;
        let Some(states) = block.get("states").and_then(Json::as_array) else {
            return false;
        };
        let mut cardinality = 1u64;
        for property in states {
            let Some(prop_name) = property.get("name").and_then(Json::as_str) else {
                return false;
            };
            if !valid_minecraft_name(prop_name) {
                return false;
            }
            let values_len = match property.get("values").and_then(Json::as_array) {
                Some(values) => {
                    if values.is_empty()
                        || values.len() > 64
                        || !values.iter().all(|v| {
                            v.as_str().is_some_and(valid_minecraft_name)
                        })
                    {
                        return false;
                    }
                    values.len() as u64
                }
                None => 2,
            };
            if let Some(num_values) = property.get("num_values").and_then(json_u64) {
                if num_values != values_len {
                    return false;
                }
            }
            cardinality = cardinality.saturating_mul(values_len);
        }
        if cardinality != range_len {
            return false;
        }
        if !block.get("drops").and_then(Json::as_array).is_some_and(|drops| {
            drops
                .iter()
                .all(|drop| json_u64(drop).is_some())
        }) {
            return false;
        }
        expected_state = hi + 1;
    }
    if expected_state != BLOCK_STATE_COUNT as u64 {
        return false;
    }
    // Registry anchors reject the vacuous synthetic block0..block1059 shape
    // even when its ranges and property arithmetic are internally consistent.
    blocks
        .first()
        .and_then(|block| block.get("name"))
        .and_then(Json::as_str)
        == Some("air")
        && blocks
            .get(1)
            .and_then(|block| block.get("name"))
            .and_then(Json::as_str)
            == Some("stone")
        && blocks
            .last()
            .and_then(|block| block.get("name"))
            .and_then(Json::as_str)
            == Some("heavy_core")
}

fn canonical_blocks_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(blocks) = megu_server_files::json::parse(&text) else {
        return false;
    };
    let Some(blocks) = blocks.as_array() else {
        return false;
    };
    canonical_blocks_asset_semantics_valid(blocks)
}

fn feature_order_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(order) = megu_server_files::json::parse(&text) else {
        return false;
    };
    for (dimension, biome_count, step_count, feature_count) in [
        ("overworld", 53usize, 11usize, 151usize),
        ("nether", 5, 10, 37),
        ("end", 5, 11, 5),
    ] {
        let Some(dim) = order.get(dimension) else {
            return false;
        };
        let Some(biomes) = dim.get("biomes").and_then(Json::as_array) else {
            return false;
        };
        if biomes.len() != biome_count
            || !biomes.iter().all(|biome| {
                biome.as_str().is_some_and(valid_namespaced_name)
            })
        {
            return false;
        }
        let mut unique_biomes = std::collections::HashSet::new();
        if !biomes.iter().all(|biome| {
            unique_biomes.insert(biome.as_str().unwrap_or_default())
        }) {
            return false;
        }
        let Some(steps) = dim.get("steps").and_then(Json::as_array) else {
            return false;
        };
        if steps.len() != step_count {
            return false;
        }
        let mut features = std::collections::HashSet::new();
        for step in steps {
            let Some(list) = step.as_array() else {
                return false;
            };
            for feature in list {
                let Some(name) = feature.as_str() else {
                    return false;
                };
                if !valid_namespaced_name(name) || !features.insert(name) {
                    return false;
                }
            }
        }
        if features.len() != feature_count {
            return false;
        }
        if dimension == "overworld"
            && biomes.first().and_then(Json::as_str) != Some("minecraft:mushroom_fields")
        {
            return false;
        }
        if dimension == "end"
            && !features.contains("minecraft:end_island_decorated")
        {
            return false;
        }
    }
    true
}

/// `assets/block_behaviour_facts_1211.json`: the pinned per-block/item registry
/// facts the server reads for push reaction, note-block instrument, container
/// size, redstone participation, food, compost and furnace fuel.
///
/// The header is provenance, not decoration: an artifact from another generator
/// or another jar is not read as data. Both sections and their required columns
/// are checked because a truncated section would otherwise install and silently
/// drop every consumer to its registry default, which is the defect class the
/// artifact exists to remove.
fn behaviour_facts_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let limits = megu_core::json::JsonLimits {
        max_nodes: 4_000_000,
        max_bytes: 64 * 1024 * 1024,
        ..Default::default()
    };
    let Ok(asset) = megu_core::json::parse_json_with_limits(&text, limits, false) else {
        return false;
    };
    if asset.get("format").and_then(Json::as_f64) != Some(1.0)
        || asset.get("extractor_version").and_then(Json::as_f64)
            != Some(BEHAVIOUR_FACTS_EXTRACTOR_VERSION as f64)
        || asset.get("generated_by").and_then(Json::as_str) != Some(BEHAVIOUR_FACTS_GENERATOR)
        || asset.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
    {
        return false;
    }
    let Some(blocks) = asset.get("blocks").and_then(Json::as_array) else {
        return false;
    };
    if blocks.len() != BLOCK_COUNT {
        return false;
    }
    let mut block_names = std::collections::HashSet::new();
    for block in blocks {
        let Some(name) = block.get("name").and_then(Json::as_str) else {
            return false;
        };
        if !valid_minecraft_name(name) || !block_names.insert(name) {
            return false;
        }
        let column = |key: &str| {
            block
                .get(key)
                .and_then(Json::as_str)
                .is_some_and(|value| !value.is_empty())
        };
        let slots = block.get("containerSlots").and_then(Json::as_f64);
        let friction = block.get("friction").and_then(Json::as_f64);
        if !column("pushReaction")
            || !column("instrument")
            || slots.is_none_or(|slots| !(0.0..=64.0).contains(&slots) || slots.fract() != 0.0)
            || friction.is_none_or(|friction| !(0.0..=1.0).contains(&friction))
            || block.get("redstoneComponent").and_then(Json::as_bool).is_none()
        {
            return false;
        }
        // The `v8` class columns: five required per-block booleans.
        for key in [
            "blocksMotion",
            "shapeCheckBlock",
            "overridesUpdateShape",
            "randomizableContainer",
            "legacyIronGolemFloorBlocked",
        ] {
            if block.get(key).and_then(Json::as_bool).is_none() {
                return false;
            }
        }
        match block.get("blockEntityType") {
            Some(megu_core::json::JsonValue::Null) | None => {}
            Some(value) if value.as_str().is_some_and(valid_namespaced_name) => {}
            Some(_) => return false,
        }
        let open_sound = match block.get("openSound") {
            Some(megu_core::json::JsonValue::Null) => None,
            Some(value) => match value.as_str() {
                Some(s) if s.starts_with("block.") => Some(s),
                _ => return false,
            },
            None => return false,
        };
        let close_sound = match block.get("closeSound") {
            Some(megu_core::json::JsonValue::Null) => None,
            Some(value) => match value.as_str() {
                Some(s) if s.starts_with("block.") => Some(s),
                _ => return false,
            },
            None => return false,
        };
        if open_sound.is_some() != close_sound.is_some() {
            return false;
        }
    }
    fn bare_block_id(value: &Json) -> Option<&str> {
        let text = value.as_str()?;
        let bare = text.strip_prefix("minecraft:").unwrap_or(text);
        valid_minecraft_name(bare).then_some(bare)
    }
    // The four `v8` document tables must each be present, non-empty and free of duplicates.
    let Some(basalt) = asset
        .get("basalt_columns_cannot_place_on")
        .and_then(Json::as_array)
    else {
        return false;
    };
    if basalt.is_empty() {
        return false;
    }
    let mut seen_basalt = std::collections::HashSet::new();
    for entry in basalt {
        let Some(bare) = bare_block_id(entry) else {
            return false;
        };
        if !block_names.contains(bare) || !seen_basalt.insert(bare) {
            return false;
        }
    }
    let Some(blackstone) = asset
        .get("blackstone_replacements")
        .and_then(Json::as_object)
    else {
        return false;
    };
    if blackstone.is_empty() {
        return false;
    }
    let mut replaced = std::collections::HashSet::new();
    for (source, target) in blackstone {
        if !replaced.insert(source.as_str()) {
            return false;
        }
        let Some(bare_target) = bare_block_id(target) else {
            return false;
        };
        if !block_names.contains(bare_target) {
            return false;
        }
    }
    for key in ["boss_bar_colors", "chat_formattings"] {
        let Some(names) = asset.get(key).and_then(Json::as_array) else {
            return false;
        };
        if names.is_empty() {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        for name in names {
            let Some(text) = name.as_str() else {
                return false;
            };
            if text.is_empty() || !seen.insert(text) {
                return false;
            }
        }
    }
    let Some(items) = asset.get("items").and_then(Json::as_array) else {
        return false;
    };
    if items.len() != ITEM_COUNT {
        return false;
    }
    let mut item_names = std::collections::HashSet::new();
    for item in items {
        let Some(name) = item.get("name").and_then(Json::as_str) else {
            return false;
        };
        if !valid_minecraft_name(name) || !item_names.insert(name) {
            return false;
        }
        if item.get("nutrition").and_then(Json::as_f64).is_none()
            || item.get("saturation").and_then(Json::as_f64).is_none()
            || item.get("burnTicks").and_then(Json::as_f64).is_none()
        {
            return false;
        }
        match item.get("composterChance") {
            Some(megu_core::json::JsonValue::Null) | None => {}
            Some(value) => {
                if value
                    .as_f64()
                    .is_none_or(|chance| !(0.0..=1.0).contains(&chance))
                {
                    return false;
                }
            }
        }
    }
    true
}

/// `assets/block_entity_facts_1211.json`: the pinned per-state block-entity
/// wire facts (`src/block_registry.rs`): the `BLOCK_ENTITY_TYPE` registry order,
/// the deduplicated `getUpdateTag` payloads and one `(type index, tag index)`
/// pair per protocol state whose block has a block entity.
///
/// The header is provenance, not decoration: an artifact from another generator
/// or another jar is not read as data. The registry and state row counts, and the
/// index ranges inside every row, are checked because a truncated section would
/// otherwise install and silently drop block entities from every chunk packet.
fn block_entity_facts_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let limits = megu_core::json::JsonLimits {
        max_nodes: 2_000_000,
        max_bytes: 64 * 1024 * 1024,
        ..Default::default()
    };
    let Ok(asset) = megu_core::json::parse_json_with_limits(&text, limits, false) else {
        return false;
    };
    if asset.get("extractor_version").and_then(Json::as_f64) != Some(1.0)
        || asset.get("extractor").and_then(Json::as_str) != Some(BLOCK_ENTITY_FACTS_GENERATOR)
        || asset.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
    {
        return false;
    }
    let Some(types) = asset.get("types").and_then(Json::as_array) else {
        return false;
    };
    if types.len() != BLOCK_ENTITY_TYPE_COUNT {
        return false;
    }
    let mut type_names = std::collections::HashSet::new();
    for name in types {
        let Some(name) = name.as_str() else {
            return false;
        };
        if !valid_namespaced_name(name) || !type_names.insert(name) {
            return false;
        }
    }
    let Some(tags) = asset.get("tags").and_then(Json::as_array) else {
        return false;
    };
    for tag in tags {
        let Some(payload) = tag.as_str() else {
            return false;
        };
        if base64_first_byte(payload) != Some(NBT_TAG_COMPOUND) {
            return false;
        }
    }
    let Some(states) = asset.get("states").and_then(Json::as_object) else {
        return false;
    };
    if states.len() != BLOCK_ENTITY_STATE_COUNT {
        return false;
    }
    for (key, value) in states {
        // The key is a protocol state id in the block pack's numbering.
        let Ok(state) = key.parse::<usize>() else {
            return false;
        };
        if state >= BLOCK_STATE_COUNT {
            return false;
        }
        let Some(pair) = value.as_array() else {
            return false;
        };
        if pair.len() != 2 {
            return false;
        }
        let (Some(type_index), Some(tag_index)) =
            (json_u64(&pair[0]), pair[1].as_f64())
        else {
            return false;
        };
        // -1 is the empty `getUpdateTag` compound; any other index names a row
        // of the base64 table.
        if type_index >= BLOCK_ENTITY_TYPE_COUNT as u64
            || tag_index < -1.0
            || tag_index >= tags.len() as f64
            || (tag_index != -1.0 && tag_index.fract() != 0.0)
        {
            return false;
        }
    }
    let Some(blocks) = asset.get("blocks").and_then(Json::as_array) else {
        return false;
    };
    let mut previous: Option<&str> = None;
    for block in blocks {
        let Some(name) = block.as_str() else {
            return false;
        };
        // Sorted and unique: `BlockEntityFacts::block_has_block_entity` binary
        // searches this list, so an unsorted one answers wrongly.
        if !valid_minecraft_name(name) || previous.is_some_and(|last| last >= name) {
            return false;
        }
        previous = Some(name);
    }
    true
}

/// `assets/villager_type_facts_1211.json`: the pinned `VillagerData` registry
/// ids and the `VillagerType.byBiome` table `src/entity_synched_data.rs` reads
/// when a villager spawns.
///
/// The header is provenance, not decoration: an artifact from another generator
/// or another jar is not read as data. Both registry row counts, the default's
/// membership and the biome table size are checked because a truncated table
/// installs and silently sends every villager of the missing biomes as the
/// plains default, which is the defect class the artifact exists to remove.
fn villager_type_facts_asset_valid(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let limits = megu_core::json::JsonLimits {
        max_nodes: 100_000,
        max_bytes: 8 * 1024 * 1024,
        ..Default::default()
    };
    let Ok(asset) = megu_core::json::parse_json_with_limits(&text, limits, false) else {
        return false;
    };
    if asset.get("format").and_then(Json::as_f64) != Some(1.0)
        || asset.get("extractor_version").and_then(Json::as_f64) != Some(1.0)
        || asset.get("extractor").and_then(Json::as_str) != Some(VILLAGER_TYPE_FACTS_GENERATOR)
        || asset.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
    {
        return false;
    }
    let Some(types) = asset.get("villager_type_order").and_then(Json::as_array) else {
        return false;
    };
    if types.len() != VILLAGER_TYPE_COUNT {
        return false;
    }
    let mut type_names = std::collections::HashSet::new();
    for name in types {
        let Some(name) = name.as_str() else {
            return false;
        };
        if !valid_minecraft_name(name) || !type_names.insert(name) {
            return false;
        }
    }
    let Some(professions) = asset
        .get("villager_profession_order")
        .and_then(Json::as_array)
    else {
        return false;
    };
    if professions.len() != VILLAGER_PROFESSION_COUNT {
        return false;
    }
    let mut profession_names = std::collections::HashSet::new();
    for name in professions {
        let Some(name) = name.as_str() else {
            return false;
        };
        if !valid_minecraft_name(name) || !profession_names.insert(name) {
            return false;
        }
    }
    let Some(default) = asset.get("default_villager_type").and_then(Json::as_str) else {
        return false;
    };
    // The default is a registry id like any other, so a value outside the table
    // would send a kind the client cannot resolve.
    if !type_names.contains(default) {
        return false;
    }
    let Some(biomes) = asset
        .get("biome_to_villager_type")
        .and_then(Json::as_object)
    else {
        return false;
    };
    if biomes.len() != VILLAGER_TYPE_BIOME_COUNT {
        return false;
    }
    for (biome, kind) in biomes {
        let Some(kind) = kind.as_str() else {
            return false;
        };
        if !valid_namespaced_name(biome) || !type_names.contains(kind) {
            return false;
        }
    }
    true
}

fn runtime_json_asset(path: &Path, max_nodes: usize) -> Option<Json> {
    let text = std::fs::read_to_string(path).ok()?;
    let limits = megu_core::json::JsonLimits {
        max_nodes,
        max_bytes: 64 * 1024 * 1024,
        ..Default::default()
    };
    megu_core::json::parse_json_with_limits(&text, limits, false).ok()
}

fn unique_object_entries(value: &Json) -> Option<Vec<(&str, &Json)>> {
    let entries = value.as_object()?;
    let mut seen = std::collections::HashSet::new();
    for (key, _) in entries {
        if !seen.insert(key.as_str()) {
            return None;
        }
    }
    Some(
        entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect(),
    )
}

fn finite_number(value: Option<&Json>) -> Option<f64> {
    value
        .and_then(Json::as_f64)
        .filter(|number| number.is_finite())
}

fn integer_number(value: Option<&Json>) -> Option<f64> {
    finite_number(value).filter(|number| number.fract() == 0.0)
}

fn namespaced_field(row: &Json, key: &str) -> bool {
    row.get(key)
        .and_then(Json::as_str)
        .is_some_and(valid_namespaced_name)
}

fn valid_block_selector(selector: &str) -> bool {
    let body = selector.strip_prefix('#').unwrap_or(selector);
    body.strip_prefix("minecraft:").is_some_and(|path| {
        !path.is_empty()
            && path.chars().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '_' | '-' | '.' | '/')
            })
    })
}

fn item_fact_section<'a>(asset: &'a Json, section: &str) -> Option<Vec<(&'a str, &'a Json)>> {
    unique_object_entries(asset.get(section)?)
}

fn item_facts_asset_valid(path: &Path) -> bool {
    let Some(asset) = runtime_json_asset(path, 4_000_000) else {
        return false;
    };
    if asset.get("format").and_then(Json::as_f64) != Some(1.0)
        || asset.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
        || asset.get("extractor").and_then(Json::as_str)
            != Some("tools/vanilla_data/Extract.java")
        || asset.get("generated_by").and_then(Json::as_str)
            != Some("tools/vanilla_data/gen_vanilla_data.sh")
    {
        return false;
    }
    let Some(items) = asset.get("items").and_then(Json::as_array) else {
        return false;
    };
    if items.len() != ITEM_COUNT {
        return false;
    }
    let mut item_names = std::collections::HashSet::new();
    for (expected, row) in items.iter().enumerate() {
        let Some(fields) = row.as_array() else {
            return false;
        };
        if fields.len() != 5 || fields[0].as_f64() != Some(expected as f64) {
            return false;
        }
        let Some(name) = fields[1].as_str() else {
            return false;
        };
        let max_count = integer_number(fields.get(2));
        let max_damage = integer_number(fields.get(3));
        let enchantability = integer_number(fields.get(4));
        if !valid_namespaced_name(name)
            || !item_names.insert(name)
            || max_count.is_none_or(|value| !(1.0..=99.0).contains(&value))
            || max_damage.is_none_or(|value| !(0.0..=65535.0).contains(&value))
            || enchantability.is_none_or(|value| !(0.0..=100.0).contains(&value))
        {
            return false;
        }
    }
    let Some(instruments) = asset.get("instruments").and_then(Json::as_array) else {
        return false;
    };
    if instruments.len() != INSTRUMENT_COUNT {
        return false;
    }
    let mut instrument_names = std::collections::HashSet::new();
    for (expected, row) in instruments.iter().enumerate() {
        let Some(fields) = row.as_array() else {
            return false;
        };
        if fields.len() != 2 || fields[0].as_f64() != Some(expected as f64) {
            return false;
        }
        let Some(name) = fields[1].as_str() else {
            return false;
        };
        if !valid_namespaced_name(name) || !instrument_names.insert(name) {
            return false;
        }
    }

    let Some(attribute_modifiers) = item_fact_section(&asset, "attribute_modifiers") else {
        return false;
    };
    if attribute_modifiers.is_empty() {
        return false;
    }
    for (name, rows) in attribute_modifiers {
        let Some(rows) = rows.as_array() else {
            return false;
        };
        if !valid_namespaced_name(name) || !item_names.contains(name) || rows.is_empty() {
            return false;
        }
        for row in rows {
            if !namespaced_field(row, "attribute")
                || !namespaced_field(row, "id")
                || finite_number(row.get("amount")).is_none()
                || !matches!(
                    row.get("operation").and_then(Json::as_str),
                    Some("add_value" | "add_multiplied_base" | "add_multiplied_total")
                )
                || !matches!(
                    row.get("slot").and_then(Json::as_str),
                    Some(
                        "any" | "mainhand" | "offhand" | "hand" | "feet" | "legs" | "chest"
                            | "head" | "armor" | "body"
                    )
                )
            {
                return false;
            }
        }
    }

    let Some(food_effects) = item_fact_section(&asset, "food_effects") else {
        return false;
    };
    if food_effects.is_empty() {
        return false;
    }
    for (name, rows) in food_effects {
        let Some(rows) = rows.as_array() else {
            return false;
        };
        if !valid_namespaced_name(name) || !item_names.contains(name) || rows.is_empty() {
            return false;
        }
        for row in rows {
            let duration = integer_number(row.get("duration_ticks"));
            let amplifier = integer_number(row.get("amplifier"));
            let probability = finite_number(row.get("probability"));
            if !namespaced_field(row, "effect_id")
                || duration.is_none_or(|value| value < 0.0)
                || amplifier.is_none_or(|value| value < 0.0)
                || probability.is_none_or(|value| !(0.0..=1.0).contains(&value))
                || row.get("ambient").and_then(Json::as_bool).is_none()
                || row.get("show_particles").and_then(Json::as_bool).is_none()
                || row.get("show_icon").and_then(Json::as_bool).is_none()
            {
                return false;
            }
        }
    }

    let Some(tools) = item_fact_section(&asset, "tools") else {
        return false;
    };
    if tools.is_empty() {
        return false;
    }
    for (name, spec) in tools {
        if !valid_namespaced_name(name) || !item_names.contains(name) {
            return false;
        }
        let default_speed = finite_number(spec.get("default_mining_speed"));
        let damage = integer_number(spec.get("damage_per_block"));
        if default_speed.is_none_or(|value| value < 0.0)
            || damage.is_none_or(|value| value < 0.0)
        {
            return false;
        }
        let Some(rules) = spec.get("rules").and_then(Json::as_array) else {
            return false;
        };
        for rule in rules {
            let Some(blocks) = rule.get("blocks").and_then(Json::as_array) else {
                return false;
            };
            if blocks.is_empty()
                || !blocks.iter().all(|selector| {
                    selector.as_str().is_some_and(valid_block_selector)
                })
            {
                return false;
            }
            match rule.get("speed") {
                None | Some(megu_core::json::JsonValue::Null) => {}
                Some(value) if finite_number(Some(value)).is_some_and(|speed| speed >= 0.0) => {}
                Some(_) => return false,
            }
            match rule.get("correct_for_drops") {
                None | Some(megu_core::json::JsonValue::Null) => {}
                Some(megu_core::json::JsonValue::Bool(_)) => {}
                Some(_) => return false,
            }
        }
    }

    for (section, values_are_names) in [
        ("block_attack", false),
        ("equipment_slots", true),
    ] {
        let Some(entries) = item_fact_section(&asset, section) else {
            return false;
        };
        if entries.is_empty() {
            return false;
        }
        for (name, value) in entries {
            let valid_value = if values_are_names {
                matches!(
                    value.as_str(),
                    Some("head" | "chest" | "legs" | "feet" | "offhand" | "body")
                )
            } else {
                matches!(value.as_str(), Some("not_creative" | "never"))
            };
            if !valid_namespaced_name(name) || !item_names.contains(name) || !valid_value {
                return false;
            }
        }
    }
    true
}

fn potion_facts_asset_valid(path: &Path) -> bool {
    let Some(asset) = runtime_json_asset(path, 500_000) else {
        return false;
    };
    if asset.get("schema").and_then(Json::as_str) != Some("megu.potion_facts.v1")
        || asset.get("format").and_then(Json::as_f64) != Some(1.0)
        || asset.get("minecraft_version").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("protocol_version").and_then(Json::as_f64) != Some(767.0)
    {
        return false;
    }
    let Some(provenance) = asset.get("provenance") else {
        return false;
    };
    if provenance.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
        || provenance.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || provenance.get("extractor").and_then(Json::as_str)
            != Some("tools/vanilla_data/Extract.java")
        || provenance.get("generated_by").and_then(Json::as_str)
            != Some("tools/vanilla_data/gen_vanilla_data.sh")
    {
        return false;
    }
    let Some(mob_effects) = asset.get("mob_effects").and_then(Json::as_array) else {
        return false;
    };
    if mob_effects.len() != MOB_EFFECT_COUNT {
        return false;
    }
    let mut effect_names = std::collections::HashSet::new();
    for (expected, row) in mob_effects.iter().enumerate() {
        if integer_number(row.get("registry_id")) != Some(expected as f64) {
            return false;
        }
        let Some(name) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        let color = integer_number(row.get("color"));
        if !valid_namespaced_name(name)
            || !effect_names.insert(name)
            || color.is_none_or(|value| !(0.0..=16777215.0).contains(&value))
            || row.get("is_instantenous").and_then(Json::as_bool).is_none()
            || row.get("category").and_then(Json::as_str).is_none_or(str::is_empty)
        {
            return false;
        }
    }
    let Some(potions) = asset.get("potions").and_then(Json::as_array) else {
        return false;
    };
    if potions.len() != POTION_COUNT {
        return false;
    }
    let mut potion_names = std::collections::HashSet::new();
    for (expected, row) in potions.iter().enumerate() {
        if integer_number(row.get("registry_id")) != Some(expected as f64) {
            return false;
        }
        let Some(name) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(name) || !potion_names.insert(name) {
            return false;
        }
    }
    for row in potions {
        if let Some(base_name) = row.get("base_name") {
            let Some(base_name) = base_name.as_str() else {
                return false;
            };
            if !valid_minecraft_name(base_name)
                || !potion_names.contains(format!("minecraft:{base_name}").as_str())
            {
                return false;
            }
        }
        let Some(effects) = row.get("effects").and_then(Json::as_array) else {
            return false;
        };
        for effect in effects {
            let effect_id = effect.get("effect_id").and_then(Json::as_str);
            let effect_registry_id = integer_number(effect.get("effect_registry_id"));
            let duration = integer_number(effect.get("duration_ticks"));
            let amplifier = integer_number(effect.get("amplifier"));
            if effect_id.is_none_or(|name| {
                !valid_namespaced_name(name) || !effect_names.contains(name)
            }) || effect_registry_id
                .is_none_or(|value| !(0.0..MOB_EFFECT_COUNT as f64).contains(&value))
                || duration.is_none_or(|value| value < 0.0)
                || amplifier.is_none_or(|value| value < 0.0)
                || effect.get("ambient").and_then(Json::as_bool).is_none()
                || effect.get("visible").and_then(Json::as_bool).is_none()
                || effect.get("show_icon").and_then(Json::as_bool).is_none()
            {
                return false;
            }
        }
    }
    true
}

fn sound_facts_asset_valid(path: &Path) -> bool {
    let Some(asset) = runtime_json_asset(path, 500_000) else {
        return false;
    };
    if asset.get("format").and_then(Json::as_f64) != Some(1.0)
        || asset.get("minecraft").and_then(Json::as_str) != Some("1.21.1")
        || asset.get("jar_sha1").and_then(Json::as_str) != Some(VANILLA_SERVER_SHA1)
        || asset.get("extractor").and_then(Json::as_str)
            != Some("tools/vanilla_data/Extract.java")
        || asset.get("generated_by").and_then(Json::as_str)
            != Some("tools/vanilla_data/gen_vanilla_data.sh")
    {
        return false;
    }
    let Some(events) = asset.get("sound_events").and_then(Json::as_array) else {
        return false;
    };
    if events.len() != SOUND_EVENT_COUNT {
        return false;
    }
    let mut names = std::collections::HashSet::new();
    for event in events {
        let Some(name) = event.as_str() else {
            return false;
        };
        if !valid_minecraft_name(name) || !names.insert(name) {
            return false;
        }
    }
    let Some(frequencies) = asset
        .get("game_event_frequencies")
        .and_then(unique_object_entries)
    else {
        return false;
    };
    if frequencies.len() != GAME_EVENT_FREQUENCY_COUNT {
        return false;
    }
    for (name, frequency) in frequencies {
        let frequency = integer_number(Some(frequency));
        if !valid_minecraft_name(name)
            || frequency.is_none_or(|value| !(1.0..=15.0).contains(&value))
        {
            return false;
        }
    }
    true
}

/// The first decoded byte of a base64 payload, after the charset and padding
/// rules every `NbtIo.writeTag` payload in this artifact satisfies.
fn base64_first_byte(text: &str) -> Option<u8> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let value = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let padding = bytes.iter().rev().take_while(|&&c| c == b'=').count();
    if padding > 2 || bytes[..bytes.len() - padding].contains(&b'=') {
        return None;
    }
    Some(((value(bytes[0])? << 2) | (value(bytes[1])? >> 4)) as u8)
}

fn binary_runtime_asset_valid(path: &Path, rel: &str) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let expected = match rel {
        "assets/block_predicates_1211.bin"
        | "assets/collision_shape_full_1211.bin"
        | "assets/mineshaft_support_1211.bin"
        | "assets/multiface_support_1211.bin"
        | "assets/template_solid_1211.bin" => BLOCK_STATE_COUNT,
        "assets/block_state_facts_1211.bin" => BLOCK_STATE_COUNT * 6,
        "assets/structure_state_transforms_1211.bin" => BLOCK_STATE_COUNT * 12 * 4,
        _ => return false,
    };
    if data.len() != expected || data.len() < 2 {
        return false;
    }
    let distinct = data.iter().copied().collect::<std::collections::BTreeSet<_>>().len();
    match rel {
        "assets/block_predicates_1211.bin" => {
            data[0] == 0 && data[1] == 31 && distinct > 2
        }
        "assets/multiface_support_1211.bin" => {
            data.iter().all(|byte| *byte < 64) && data[0] == 0 && data[1] == 63 && distinct > 1
        }
        "assets/mineshaft_support_1211.bin" => data[0] == 0 && data[1] == 127 && distinct > 2,
        "assets/collision_shape_full_1211.bin" | "assets/template_solid_1211.bin" => {
            data.iter().all(|byte| matches!(*byte, 0 | 1))
                && data[0] == 0
                && data[1] == 1
                && distinct == 2
        }
        "assets/block_state_facts_1211.bin" => {
            data[0..6] == [161, 0, 0, 0, 0, 0]
                && data[6..12] == [220, 15, 255, 255, 3, 0]
                && distinct > 8
        }
        "assets/structure_state_transforms_1211.bin" => {
            data[..48].iter().all(|byte| *byte == 0)
                && data[48..96]
                    .as_chunks::<4>().0
                    .iter()
                    .all(|word| *word == [0, 0, 0, 1])
                && distinct > 8
        }
        _ => false,
    }
}

/// `#RRGGBB`/`#RRGGBBAA`-style hex colour literal the facts artifacts carry.
fn valid_hex_color(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|body| {
        (body.len() == 6 || body.len() == 8)
            && body.chars().all(|c| c.is_ascii_hexdigit())
    })
}

fn graphics_facts_header_valid(asset: &Json, generator: &str, version: f64) -> bool {
    asset.get("format").and_then(Json::as_f64) == Some(1.0)
        && asset.get("minecraft").and_then(Json::as_str) == Some("1.21.1")
        && asset.get("generated_by").and_then(Json::as_str) == Some(generator)
        && asset.get("extractor_version").and_then(Json::as_f64) == Some(version)
        && asset.get("jar_sha1").and_then(Json::as_str) == Some(VANILLA_CLIENT_JAR_SHA1)
        && asset.get("mappings_sha256").and_then(Json::as_str)
            == Some(VANILLA_CLIENT_MAPPINGS_SHA256)
}

/// `assets/vanilla_graphics_facts_1211.json`: the pinned client-jar visual
/// facts `client-app/src/visual_facts.rs` reads — atlas sources, sprite
/// animations, fluid sprites, mob-effect icons, dye order, dyed entity
/// textures, block/item tint providers, item-use durations, firework shapes
/// and the redstone wire tint.
///
/// Provenance pins the CLIENT jar sha1 and the official client mappings
/// sha256 (not the server jar the other facts artifacts carry): the
/// bytecode tier read exactly those inputs. Section counts and ordering
/// invariants mirror `tools/vanilla_graphics_facts.py::validate`, so a
/// truncated, reordered or hand-edited artifact fails closed instead of
/// installing and silently degrading client visuals.
fn graphics_facts_asset_valid(path: &Path) -> bool {
    let Some(asset) = runtime_json_asset(path, 500_000) else {
        return false;
    };
    if !graphics_facts_header_valid(
        &asset,
        "tools/vanilla_graphics_facts.py",
        GRAPHICS_FACTS_EXTRACTOR_VERSION as f64,
    ) {
        return false;
    }

    let Some(dyes) = asset.get("dyes") else {
        return false;
    };
    let Some(order) = dyes.get("order").and_then(Json::as_array) else {
        return false;
    };
    let Some(entries) = dyes.get("entries").and_then(Json::as_array) else {
        return false;
    };
    if order.len() != 16 || entries.len() != 16 {
        return false;
    }
    let mut dye_names = Vec::with_capacity(16);
    let mut dye_ids = std::collections::HashSet::new();
    for row in entries {
        let Some(id) = integer_number(row.get("id")) else {
            return false;
        };
        let Some(name) = row.get("name").and_then(Json::as_str) else {
            return false;
        };
        // `firework`/`sRGB` are the two dye colours every DyeColor constant
        // carries; `text` is the optional chat colour (blue and black have
        // none) and serializes as null.
        let text_ok = match row.get("text") {
            None | Some(megu_core::json::JsonValue::Null) => true,
            Some(value) => value.as_str().is_some_and(valid_hex_color),
        };
        if !valid_minecraft_name(name)
            || !dye_ids.insert(id as u64)
            || row
                .get("firework")
                .and_then(Json::as_str)
                .is_none_or(|color| !valid_hex_color(color))
            || row
                .get("sRGB")
                .and_then(Json::as_str)
                .is_none_or(|color| !valid_hex_color(color))
            || !text_ok
        {
            return false;
        }
        dye_names.push(name);
    }
    // `order` is the same dye sequence the entries carry, in declaration order.
    if order
        .iter()
        .zip(dye_names.iter())
        .any(|(expected, actual)| expected.as_str() != Some(*actual))
    {
        return false;
    }

    let Some(effects) = asset.get("mob_effects") else {
        return false;
    };
    let Some(effect_entries) = effects.get("entries").and_then(Json::as_array) else {
        return false;
    };
    if effect_entries.len() != 39 {
        return false;
    }
    let Some(categories) = effects.get("category_order").and_then(Json::as_array) else {
        return false;
    };
    let mut category_names: Vec<&str> = categories.iter().filter_map(Json::as_str).collect();
    category_names.sort_unstable();
    if category_names != ["BENEFICIAL", "HARMFUL", "NEUTRAL"] {
        return false;
    }
    let mut effect_ids = std::collections::HashSet::new();
    for row in effect_entries {
        let (Some(id), Some(sprite)) = (
            row.get("id").and_then(Json::as_str),
            row.get("sprite").and_then(Json::as_str),
        ) else {
            return false;
        };
        if !valid_minecraft_name(id)
            || sprite.is_empty()
            || !effect_ids.insert(id)
            || !matches!(
                row.get("category").and_then(Json::as_str),
                Some("BENEFICIAL" | "HARMFUL" | "NEUTRAL")
            )
            || row
                .get("rgb")
                .and_then(Json::as_str)
                .is_none_or(|color| !valid_hex_color(color))
        {
            return false;
        }
    }

    let Some(wire) = asset.get("redstone_wire_tint") else {
        return false;
    };
    let Some(rgb) = wire.get("rgb").and_then(Json::as_array) else {
        return false;
    };
    if rgb.len() != 16
        || rgb.iter().any(|color| {
            color
                .as_str()
                .is_none_or(|text| !valid_hex_color(text))
        })
    {
        return false;
    }

    let Some(providers) = asset.get("block_tint_providers").and_then(Json::as_array) else {
        return false;
    };
    if providers.len() != 12 {
        return false;
    }
    for row in providers {
        for key in ["blocks", "calls", "constants", "fields", "kinds", "unresolved"] {
            if row.get(key).and_then(Json::as_array).is_none() {
                return false;
            }
        }
        if row.get("returns_missing").and_then(Json::as_bool).is_none()
            || row.get("tint_index_gate").and_then(Json::as_bool).is_none()
        {
            return false;
        }
    }

    let Some(materials) = asset.get("model_materials") else {
        return false;
    };
    let Some(material_entries) = materials.as_object() else {
        return false;
    };
    if material_entries.is_empty()
        || !material_entries
            .iter()
            .any(|(key, _)| key == "fire_0")
        || !material_entries
            .iter()
            .any(|(key, _)| key == "fire_1")
    {
        return false;
    }
    for (_, material) in material_entries {
        if material
            .get("sprite")
            .and_then(Json::as_str)
            .is_none_or(str::is_empty)
            || material
                .get("atlas")
                .and_then(Json::as_str)
                .is_none_or(str::is_empty)
        {
            return false;
        }
    }

    let Some(animated) = asset.get("animated_sprites") else {
        return false;
    };
    let Some(animated_entries) = animated.as_object() else {
        return false;
    };
    for (_, animation) in animated_entries {
        let frames = integer_number(animation.get("frame_count"));
        if frames.is_none_or(|count| count < 1.0)
            || animation
                .get("frametime")
                .is_some_and(|value| integer_number(Some(value)).is_none_or(|t| t < 1.0))
            || animation
                .get("interpolate")
                .is_some_and(|value| value.as_bool().is_none())
        {
            return false;
        }
    }

    let Some(fluids) = asset.get("fluid_sprites") else {
        return false;
    };
    for fluid in ["water", "lava"] {
        let Some(sprites) = fluids.get(fluid).and_then(|entry| entry.get("sprites")) else {
            return false;
        };
        for key in ["still", "flow"] {
            if sprites
                .get(key)
                .and_then(Json::as_str)
                .is_none_or(str::is_empty)
            {
                return false;
            }
        }
    }

    let Some(use_facts) = asset.get("item_use") else {
        return false;
    };
    let Some(food) = use_facts.get("food") else {
        return false;
    };
    let default_eat = finite_number(food.get("default_eat_seconds"));
    let fast_eat = finite_number(food.get("fast_eat_seconds"));
    if default_eat.is_none_or(|value| value <= 0.0)
        || fast_eat.is_none_or(|value| value <= 0.0)
        || default_eat <= fast_eat
    {
        return false;
    }
    let Some(crossbow) = use_facts.get("crossbow") else {
        return false;
    };
    if finite_number(crossbow.get("charge_seconds")).is_none_or(|value| value <= 0.0)
        || integer_number(crossbow.get("charge_ticks")).is_none_or(|ticks| ticks < 1.0)
    {
        return false;
    }
    const USE_ANIMS: [&str; 9] = [
        "EAT", "DRINK", "BLOCK", "BOW", "SPEAR", "CROSSBOW", "SPYGLASS", "TOOT_HORN", "BRUSH",
    ];
    let Some(use_entries) = use_facts.get("entries").and_then(Json::as_array) else {
        return false;
    };
    let mut use_ids: Vec<&str> = Vec::with_capacity(use_entries.len());
    for row in use_entries {
        let Some(id) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(id)
            || !USE_ANIMS.contains(&row.get("use_anim").and_then(Json::as_str).unwrap_or(""))
            || integer_number(row.get("use_ticks")).is_none_or(|ticks| ticks < 1.0)
            || row.get("source").and_then(Json::as_str).is_none_or(str::is_empty)
        {
            return false;
        }
        use_ids.push(id);
    }
    if use_ids.is_empty() || use_ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return false;
    }
    let Some(dependent) = use_facts.get("stack_dependent").and_then(Json::as_array) else {
        return false;
    };
    let mut dependent_ids: Vec<&str> = Vec::with_capacity(dependent.len());
    for row in dependent {
        let Some(id) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(id)
            || row.get("source").and_then(Json::as_str).is_none_or(str::is_empty)
            || !USE_ANIMS.contains(&row.get("use_anim").and_then(Json::as_str).unwrap_or(""))
        {
            return false;
        }
        dependent_ids.push(id);
    }
    if dependent_ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return false;
    }

    let Some(enchantments) = asset
        .get("crossbow_charge_enchantments")
        .and_then(Json::as_array)
    else {
        return false;
    };
    if enchantments.is_empty() {
        return false;
    }
    for row in enchantments {
        if !namespaced_field(row, "enchantment")
            || !namespaced_field(row, "effect")
            || finite_number(row.get("base")).is_none()
            || finite_number(row.get("per_level_above_first")).is_none()
            || integer_number(row.get("max_level")).is_none_or(|level| level < 1.0)
            || !namespaced_field(row, "operation")
            || !namespaced_field(row, "value_type")
        {
            return false;
        }
    }

    let Some(shapes) = asset
        .get("firework")
        .and_then(|firework| firework.get("shapes"))
        .and_then(Json::as_array)
    else {
        return false;
    };
    if shapes.is_empty() {
        return false;
    }
    let mut shape_ids: Vec<f64> = Vec::with_capacity(shapes.len());
    let mut shape_names = std::collections::HashSet::new();
    for row in shapes {
        let Some(id) = finite_number(row.get("id")) else {
            return false;
        };
        let Some(name) = row.get("name").and_then(Json::as_str) else {
            return false;
        };
        if !shape_names.insert(name) {
            return false;
        }
        match row.get("spawn").and_then(Json::as_str) {
            Some("ball") => {
                if finite_number(row.get("radius")).is_none_or(|radius| radius <= 0.0)
                    || integer_number(row.get("steps")).is_none_or(|steps| steps < 1.0)
                {
                    return false;
                }
            }
            Some("shape") => {
                let coords_valid = row
                    .get("coords")
                    .and_then(Json::as_array)
                    .is_some_and(|coords| {
                        coords.len() >= 2
                            && coords.iter().all(|point| {
                                point
                                    .as_array()
                                    .is_some_and(|pair| pair.len() == 2)
                            })
                    });
                if finite_number(row.get("scale")).is_none_or(|scale| scale <= 0.0)
                    || !coords_valid
                {
                    return false;
                }
            }
            Some("burst") => {}
            _ => return false,
        }
        shape_ids.push(id);
    }
    if shape_ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return false;
    }

    let Some(color_rows) = asset.get("item_color_providers").and_then(Json::as_array) else {
        return false;
    };
    const ITEM_COLOR_KINDS: [&str; 9] = [
        "dyed",
        "wolf_armor",
        "potion",
        "map",
        "firework",
        "spawn_egg",
        "block_tint",
        "grass",
        "foliage",
    ];
    const REQUIRED_ITEM_COLOR_KINDS: [&str; 6] = [
        "dyed",
        "potion",
        "map",
        "firework",
        "spawn_egg",
        "block_tint",
    ];
    let mut seen_kinds = std::collections::HashSet::new();
    let mut provider_items = std::collections::HashSet::new();
    for row in color_rows {
        let Some(kind) = row.get("kind").and_then(Json::as_str) else {
            return false;
        };
        if !ITEM_COLOR_KINDS.contains(&kind) {
            return false;
        }
        seen_kinds.insert(kind);
        match row.get("gate") {
            None | Some(megu_core::json::JsonValue::Null) => {}
            Some(value) => {
                let gate = integer_number(Some(value));
                if gate.is_none_or(|value| value != 0.0 && value != 1.0) {
                    return false;
                }
            }
        }
        // `highlight` is the optional hovered-state colour and serializes as
        // null for the providers that have none.
        let highlight_ok = match row.get("highlight") {
            None | Some(megu_core::json::JsonValue::Null) => true,
            Some(value) => value.as_str().is_some_and(valid_hex_color),
        };
        if row
            .get("default")
            .and_then(Json::as_str)
            .is_none_or(|color| !valid_hex_color(color))
            || !highlight_ok
        {
            return false;
        }
        if row.get("source").and_then(Json::as_str).is_none_or(str::is_empty) {
            return false;
        }
        let Some(items) = row.get("items").and_then(Json::as_array) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        for item in items {
            let Some(name) = item.as_str() else {
                return false;
            };
            if !valid_namespaced_name(name) || !provider_items.insert(name) {
                return false;
            }
        }
    }
    if !REQUIRED_ITEM_COLOR_KINDS
        .iter()
        .all(|kind| seen_kinds.contains(kind))
    {
        return false;
    }

    // The resource-tier sections the client also reads: presence plus the
    // container shape, since their rows are jar-member facts rather than
    // registry tables.
    let Some(atlases) = asset.get("atlas_sources") else {
        return false;
    };
    let Some(atlas_entries) = atlases.as_object() else {
        return false;
    };
    if atlas_entries.len() != 14
        || atlas_entries.iter().any(|(_, atlas)| {
            atlas
                .get("sources")
                .and_then(Json::as_array)
                .is_none_or(|sources| sources.is_empty())
        })
    {
        return false;
    }
    let Some(tint_models) = asset.get("block_tint_models") else {
        return false;
    };
    let Some(tint_model_entries) = tint_models.as_object() else {
        return false;
    };
    if tint_model_entries.len() != 23
        || tint_model_entries.iter().any(|(_, model)| {
            model
                .get("models")
                .and_then(Json::as_array)
                .is_none_or(|models| models.is_empty())
                || model
                    .get("tintindexes")
                    .and_then(Json::as_array)
                    .is_none_or(|indexes| indexes.is_empty())
        })
    {
        return false;
    }
    let Some(dyed) = asset.get("dyed_entity_textures") else {
        return false;
    };
    let Some(dyed_entries) = dyed.as_object() else {
        return false;
    };
    if dyed_entries.len() != 3
        || dyed_entries.iter().any(|(_, family)| {
            let Some(pattern) = family.get("pattern").and_then(Json::as_str) else {
                return true;
            };
            let Some(dyes) = family
                .get("by_dye")
                .and_then(|table| table.as_object())
            else {
                return true;
            };
            // `by_dye` is keyed by the dye order names and each texture is the
            // family's `{dye}` pattern with that dye substituted in.
            pattern.is_empty()
                || !pattern.contains("{dye}")
                || dyes.len() != 16
                || dyes.iter().any(|(dye, texture)| {
                    let expected = pattern.replace("{dye}", dye);
                    !dye_names.contains(&dye.as_str())
                        || texture.as_str() != Some(expected.as_str())
                })
        })
    {
        return false;
    }
    asset.get("derivation").and_then(Json::as_object).is_some_and(|d| {
        [
            "dyes",
            "mob_effects",
            "dyed_entity_textures",
            "redstone_wire_tint",
            "block_tint_providers",
            "item_use",
            "crossbow_charge_enchantments",
            "model_materials",
            "firework",
        ]
        .iter()
        .all(|section| d.iter().any(|(key, _)| key == section))
    })
}

/// `assets/vanilla_world_facts_1211.json`: the pinned client/server-jar world
/// facts both `client-app/src/visual_facts.rs` and the server's entity,
/// spawner and variant readers consume — biome visuals, map decorations,
/// entity types and renderer facts, mob variants, creative tabs, spawn
/// placements and `finalizeSpawn` overrides.
///
/// Same provenance contract as the graphics artifact (client jar sha1 +
/// pinned mappings sha256, extractor version 4). Counts mirror
/// `tools/vanilla_world_facts.py`'s `EXPECTED` table and its `validate()`
/// ordering invariants, so a truncated or reordered artifact fails closed.
fn world_facts_asset_valid(path: &Path) -> bool {
    let Some(asset) = runtime_json_asset(path, 500_000) else {
        return false;
    };
    if !graphics_facts_header_valid(
        &asset,
        "tools/vanilla_world_facts.py",
        WORLD_FACTS_EXTRACTOR_VERSION as f64,
    ) {
        return false;
    }

    let Some(biomes) = asset.get("biome_visuals") else {
        return false;
    };
    let Some(biome_entries) = biomes.get("entries").and_then(|table| table.as_object()) else {
        return false;
    };
    if biomes.get("count").and_then(json_u64) != Some(64)
        || biome_entries.len() != 64
    {
        return false;
    }
    for (identifier, entry) in biome_entries {
        if !identifier.starts_with("minecraft:") {
            return false;
        }
        for field in [
            "sky_color",
            "fog_color",
            "water_color",
            "water_fog_color",
        ] {
            if integer_number(entry.get(field)).is_none() {
                return false;
            }
        }
        for field in ["grass_color_override", "foliage_color_override"] {
            match entry.get(field) {
                None | Some(megu_core::json::JsonValue::Null) => {}
                Some(value) if integer_number(Some(value)).is_some() => {}
                Some(_) => return false,
            }
        }
        if entry
            .get("grass_color_modifier")
            .and_then(Json::as_str)
            .is_none()
        {
            return false;
        }
        for field in ["temperature", "downfall"] {
            if finite_number(entry.get(field)).is_none() {
                return false;
            }
        }
        if entry.get("has_precipitation").and_then(Json::as_bool).is_none() {
            return false;
        }
    }

    let Some(decorations) = asset.get("map_decorations").and_then(Json::as_array) else {
        return false;
    };
    if decorations.len() != 35 {
        return false;
    }
    let mut decoration_ids = std::collections::HashSet::new();
    for row in decorations {
        let Some(id) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(id)
            || !decoration_ids.insert(id)
            || row.get("constant").and_then(Json::as_str).is_none_or(str::is_empty)
            || row
                .get("sprite")
                .and_then(Json::as_str)
                .is_none_or(|sprite| sprite.is_empty() || sprite.contains('/'))
            || integer_number(row.get("map_color")).is_none()
            || row.get("show_on_item_frame").and_then(Json::as_bool).is_none()
            || row.get("track_count").and_then(Json::as_bool).is_none()
            || row.get("exploration_map_element").and_then(Json::as_bool).is_none()
        {
            return false;
        }
    }

    let Some(entities) = asset.get("entity_types").and_then(Json::as_array) else {
        return false;
    };
    if entities.len() != 130 {
        return false;
    }
    const REMOVAL_POLICIES: [&str; 3] = ["always", "never", "conditional"];
    const PICK_UP_LOOT_POLICIES: [&str; 4] = ["always", "spawn_roll", "self_copy", "never"];
    let mut entity_ids: Vec<&str> = Vec::with_capacity(entities.len());
    let mut behaviour_counts = [0usize; 5];
    for row in entities {
        let Some(id) = row.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(id) || entity_ids.contains(&id) {
            return false;
        }
        for field in ["width", "height"] {
            if finite_number(row.get(field)).is_none_or(|value| value < 0.0) {
                return false;
            }
        }
        if row.get("category").and_then(Json::as_str).is_none_or(str::is_empty)
            || row.get("fire_immune").and_then(Json::as_bool).is_none()
            || integer_number(row.get("client_tracking_range"))
                .is_none_or(|range| range < 0.0)
            || integer_number(row.get("update_interval")).is_none_or(|ticks| ticks <= 0.0)
            || [
                "is_monster_subclass",
                "implements_enemy",
                "persists_from_bucket",
                "can_pick_up_loot",
            ]
            .iter()
            .any(|field| row.get(field).and_then(Json::as_bool).is_none())
            || row.get("entity_class").and_then(Json::as_str).is_none_or(str::is_empty)
        {
            return false;
        }
        match row.get("should_despawn_in_peaceful") {
            None | Some(megu_core::json::JsonValue::Null) => {}
            Some(value) if value.as_bool().is_some() => {}
            Some(_) => return false,
        }
        let removal = row.get("remove_when_far_away").and_then(Json::as_str);
        if removal.is_some_and(|policy| !REMOVAL_POLICIES.contains(&policy)) {
            return false;
        }
        let pickup_site = row.get("can_pick_up_loot_site").and_then(Json::as_str);
        if pickup_site.is_none_or(|site| !PICK_UP_LOOT_POLICIES.contains(&site)) {
            return false;
        }
        let can_pick_up = row.get("can_pick_up_loot").and_then(Json::as_bool) == Some(true);
        if can_pick_up != matches!(pickup_site, Some("always" | "spawn_roll")) {
            return false;
        }
        match row.get("max_health") {
            None | Some(megu_core::json::JsonValue::Null) => {
                if removal.is_some() {
                    return false;
                }
            }
            Some(value) if finite_number(Some(value)).is_some_and(|health| health > 0.0) => {}
            Some(_) => return false,
        }
        if row.get("persists_from_bucket").and_then(Json::as_bool) == Some(true)
            && row
                .get("requires_custom_persistence")
                .and_then(Json::as_array)
                .is_none()
        {
            return false;
        }
        entity_ids.push(id);
        if row.get("should_despawn_in_peaceful").and_then(Json::as_bool) == Some(true) {
            behaviour_counts[0] += 1;
        }
        if removal == Some("never") {
            behaviour_counts[1] += 1;
        }
        if removal == Some("conditional") {
            behaviour_counts[2] += 1;
        }
        if can_pick_up {
            behaviour_counts[3] += 1;
        }
        if row.get("persists_from_bucket").and_then(Json::as_bool) == Some(true) {
            behaviour_counts[4] += 1;
        }
    }
    // The class-hierarchy histogram the extractor pins: a moved hierarchy
    // changes these counts before any single row looks wrong.
    if behaviour_counts != [33, 32, 18, 16, 6] {
        return false;
    }

    let Some(variants) = asset.get("mob_variants") else {
        return false;
    };
    let Some(variant_entries) = variants.as_object() else {
        return false;
    };
    const VARIANT_COUNTS: [(&str, u64); 9] = [
        ("wolf", 9),
        ("cat", 11),
        ("frog", 3),
        ("parrot", 5),
        ("fox", 2),
        ("rabbit", 7),
        ("axolotl", 5),
        ("horse", 7),
        ("boat", 9),
    ];
    if variant_entries.len() != VARIANT_COUNTS.len() {
        return false;
    }
    for (family, expected) in VARIANT_COUNTS {
        let Some(table) = variants.get(family) else {
            return false;
        };
        let Some(rows) = table.get("entries").and_then(Json::as_array) else {
            return false;
        };
        if table.get("count").and_then(json_u64) != Some(expected)
            || rows.len() as u64 != expected
            || table.get("class").and_then(Json::as_str).is_none_or(str::is_empty)
        {
            return false;
        }
        let mut variant_ids = std::collections::HashSet::new();
        let mut ordinals = Vec::new();
        for row in rows {
            let Some(id) = row.get("id").and_then(Json::as_str) else {
                return false;
            };
            if !valid_namespaced_name(id) || !variant_ids.insert(id) {
                return false;
            }
            if let Some(ordinal) = integer_number(row.get("ordinal")) {
                ordinals.push(ordinal as u64);
            }
        }
        if !ordinals.is_empty() && ordinals != (0..ordinals.len() as u64).collect::<Vec<_>>() {
            return false;
        }
    }

    for section in ["entity_shadow_radii", "entity_default_textures"] {
        let Some(rows) = asset.get(section).and_then(Json::as_array) else {
            return false;
        };
        if rows.len() != 130 || rows.iter().zip(entity_ids.iter()).any(|(row, id)| {
            row.get("id").and_then(Json::as_str) != Some(*id)
        }) {
            return false;
        }
        for row in rows {
            if row
                .get("renderer")
                .and_then(Json::as_str)
                .is_none_or(|class| !class.starts_with("net.minecraft."))
            {
                return false;
            }
        }
        if section == "entity_shadow_radii" {
            for row in rows {
                if finite_number(row.get("radius")).is_none_or(|radius| radius < 0.0)
                    || row.get("origin").and_then(Json::as_str).is_none_or(str::is_empty)
                {
                    return false;
                }
            }
        } else {
            for row in rows {
                let source = row.get("source").and_then(Json::as_str);
                let texture = row.get("texture");
                let is_null = matches!(texture, None | Some(megu_core::json::JsonValue::Null));
                // `constant` is the one answer the method returns; `choice`
                // selects between candidate paths and `state` has no constant
                // at all — both report `texture: null`.
                match source {
                    Some("constant") if !is_null => {}
                    Some("choice") if is_null => {
                        let candidates = row
                            .get("candidates")
                            .and_then(Json::as_array)
                            .is_some_and(|list| list.len() >= 2);
                        if !candidates {
                            return false;
                        }
                    }
                    Some("state") if is_null => {
                        if row.get("candidates").and_then(Json::as_array).is_some_and(|list| {
                            !list.is_empty()
                        }) {
                            return false;
                        }
                    }
                    _ => return false,
                }
                let candidates = row.get("candidates").and_then(Json::as_array);
                for value in std::iter::once(texture).chain(
                    candidates
                        .into_iter()
                        .flat_map(|list| list.iter().map(Some)),
                ) {
                    if let Some(text) = value.and_then(Json::as_str) {
                        if text.is_empty()
                            || !text
                                .chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '/')
                        {
                            return false;
                        }
                    }
                }
            }
        }
    }

    let Some(tabs) = asset.get("creative_tabs") else {
        return false;
    };
    let Some(tab_rows) = tabs.get("tabs").and_then(Json::as_array) else {
        return false;
    };
    if tabs.get("count").and_then(json_u64) != Some(14) || tab_rows.len() != 14 {
        return false;
    }
    let mut tab_ids = std::collections::HashSet::new();
    for tab in tab_rows {
        let Some(id) = tab.get("id").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(id) || !tab_ids.insert(id) {
            return false;
        }
        let Some(items) = tab.get("items").and_then(Json::as_array) else {
            return false;
        };
        let count = integer_number(tab.get("count"));
        if count.is_none_or(|value| value != items.len() as f64)
            || items.iter().any(|item| {
                item.as_str()
                    .is_none_or(|name| !valid_namespaced_name(name))
            })
            || tab.get("title").and_then(Json::as_str).is_none_or(|title| {
                !title.starts_with("itemGroup.")
            })
            || integer_number(tab.get("column")).is_none_or(|column| column < 0.0)
        {
            return false;
        }
        let Some(generators) = tab.get("generators").and_then(Json::as_array) else {
            return false;
        };
        let mut positions = Vec::with_capacity(generators.len());
        for marker in generators {
            if marker
                .get("generator")
                .and_then(Json::as_str)
                .is_none_or(str::is_empty)
            {
                return false;
            }
            let Some(position) = integer_number(marker.get("after")) else {
                return false;
            };
            if position < 0.0 || position > items.len() as f64 {
                return false;
            }
            positions.push(position as u64);
        }
        if positions.windows(2).any(|pair| pair[0] > pair[1]) {
            return false;
        }
    }

    let Some(placements) = asset.get("spawn_placements") else {
        return false;
    };
    let Some(placement_rows) = placements.get("rows").and_then(Json::as_array) else {
        return false;
    };
    if placements.get("count").and_then(json_u64) != Some(74) || placement_rows.len() != 74 {
        return false;
    }
    let mut placed_entities = std::collections::HashSet::new();
    for row in placement_rows {
        let Some(entity) = row.get("entity").and_then(Json::as_str) else {
            return false;
        };
        if !valid_namespaced_name(entity) || !placed_entities.insert(entity) {
            return false;
        }
        for field in [
            "entity",
            "placement_type",
            "heightmap",
            "predicate_owner",
            "predicate_method",
        ] {
            if row.get(field).and_then(Json::as_str).is_none_or(str::is_empty) {
                return false;
            }
        }
        for field in ["placement_type", "heightmap"] {
            let value = row.get(field).and_then(Json::as_str).unwrap_or("");
            if value.is_empty()
                || !value
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                || !value.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            {
                return false;
            }
        }
        if row
            .get("predicate_owner")
            .and_then(Json::as_str)
            .is_none_or(|owner| !owner.starts_with("net.minecraft."))
        {
            return false;
        }
    }

    let Some(finalise) = asset.get("finalize_spawn") else {
        return false;
    };
    let Some(overrides) = finalise.get("overrides").and_then(Json::as_array) else {
        return false;
    };
    if overrides.len() != 46
        || finalise.get("override_count").and_then(json_u64) != Some(46)
        || overrides.iter().any(|row| {
            row.get("class")
                .and_then(Json::as_str)
                .is_none_or(|class| !class.starts_with("net.minecraft."))
                || row.get("calls_super").and_then(Json::as_bool).is_none()
        })
    {
        return false;
    }
    let Some(mobs) = finalise.get("mobs").and_then(|table| table.as_object()) else {
        return false;
    };
    const BABY_RULES: [&str; 4] = ["group_data", "size_threshold", "flat_roll", "own_roll"];
    for (entity, row) in mobs {
        if !entity.starts_with("minecraft:") {
            return false;
        }
        let Some(chain) = row.get("finalize_chain").and_then(Json::as_array) else {
            return false;
        };
        let chain_valid = !chain.is_empty()
            && chain.first().is_some_and(|step| {
                step.get("class").and_then(Json::as_str)
                    == row.get("declaring_class").and_then(Json::as_str)
            })
            && chain.iter().all(|step| {
                step.get("class")
                    .and_then(Json::as_str)
                    .is_some_and(|class| class.starts_with("net.minecraft."))
                    && BABY_RULES.contains(&step.get("baby_rule").and_then(Json::as_str).unwrap_or(""))
            });
        if !chain_valid {
            return false;
        }
        if !BABY_RULES.contains(&row.get("baby_rule").and_then(Json::as_str).unwrap_or("")) {
            return false;
        }
    }
    let Some(variants) = finalise.get("tropical_fish_common_variants").and_then(Json::as_array) else { return false; };
    let orb_ok = asset.get("experience_orb_icon_thresholds").and_then(Json::as_array).is_some_and(|a| a.len() == 10 && a.iter().all(|v| json_u64(v).is_some_and(|n| n > 0)));
    let armor_ok = finalise.get("zombie_baby_odds").and_then(json_number).is_some_and(|v| v > 0.0 && v < 1.0)
        && finalise.get("mob_armor_equipment").and_then(|a| a.get("slots")).and_then(Json::as_object).is_some_and(|s| s.len() == 4);
    variants.len() == 22 && orb_ok && armor_ok
        && asset.get("obf").and_then(|table| table.as_object()).is_some()
        && asset.get("derivation").and_then(|table| table.as_object()).is_some()
}

fn runtime_asset_file_valid(path: &Path, rel: &str) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return false;
    }
    match rel {
        "assets/blocks_1211.json" => canonical_blocks_asset_valid(path),
        "assets/feature_order_1211.json" => feature_order_asset_valid(path),
        "assets/item_facts_1211.json" => item_facts_asset_valid(path),
        "assets/potion_facts_1211.json" => potion_facts_asset_valid(path),
        "assets/sound_facts_1211.json" => sound_facts_asset_valid(path),
        "assets/block_behaviour_facts_1211.json" => behaviour_facts_asset_valid(path),
        "assets/block_entity_facts_1211.json" => block_entity_facts_asset_valid(path),
        "assets/villager_type_facts_1211.json" => villager_type_facts_asset_valid(path),
        "assets/vanilla_graphics_facts_1211.json" => graphics_facts_asset_valid(path),
        "assets/vanilla_world_facts_1211.json" => world_facts_asset_valid(path),
        _ => binary_runtime_asset_valid(path, rel),
    }
}

fn config_packets_valid(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() >= 1024)
        .unwrap_or(false)
}

fn runtime_path_present(root: &Path, rel: &str) -> bool {
    let path = root.join(rel);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => false,
        Ok(meta) if rel == "assets/block_states_1211.json" => {
            meta.is_file() && canonical_block_state_asset_valid(&path)
        }
        Ok(_) if rel == "config_packets.bin" => config_packets_valid(&path),
        Ok(meta) if rel == "datapacks/vanilla/pack.mcmeta" => {
            meta.is_file() && pack_mcmeta_valid(&path)
        }
        Ok(meta) if rel.starts_with("assets/") && (rel.ends_with(".json") || rel.ends_with(".bin")) => {
            meta.is_file() && runtime_asset_file_valid(&path, rel)
        }
        Ok(meta) if rel.ends_with(".json") || rel.ends_with(".bin") => meta.is_file(),
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    }
}

fn missing_runtime_data(root: &Path) -> Vec<&'static str> {
    RUNTIME_REQUIRED
        .iter()
        .copied()
        .filter(|rel| !runtime_path_present(root, rel))
        .collect()
}

fn runtime_data_partially_present(root: &Path) -> bool {
    RUNTIME_REQUIRED
        .iter()
        .any(|rel| std::fs::symlink_metadata(root.join(rel)).is_ok())
}

fn prepare_runtime_root(root: &Path) -> io::Result<()> {
    installer::reject_traversal(root)?;
    for ancestor in root.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(invalid_runtime(format!(
                    "{} has an unsafe or incompatible file type",
                    ancestor.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    std::fs::create_dir_all(root)?;
    ensure_real_directory(root)
}

fn ensure_real_directory(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(invalid_runtime(
            format!("{} has an unsafe or incompatible file type", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(path)?;
            ensure_real_directory(path)
        }
        Err(err) => Err(err),
    }
}

fn sha1_file(path: &Path) -> io::Result<String> {
    use std::io::Read;
    match std::fs::symlink_metadata(path)? {
        meta if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(invalid_runtime(format!(
                "{} has an unsafe or incompatible file type",
                path.display()
            )));
        }
        _ => {}
    }
    let mut file = std::fs::File::open(path)?;
    let mut hasher = megu_core::crypto::Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

fn verified_vanilla_server_jar(path: &Path) -> io::Result<PathBuf> {
    let digest = sha1_file(path)?;
    if digest != VANILLA_SERVER_SHA1 {
        return Err(invalid_runtime(format!(
            "{} is not the pinned official 1.21.1 server jar (sha1 {}, expected {})",
            path.display(),
            digest,
            VANILLA_SERVER_SHA1
        )));
    }
    Ok(path.to_path_buf())
}

fn acquire_vanilla_server_jar(cli: &Cli, runtime_cache: &Path) -> io::Result<PathBuf> {
    if let Some(path) = cli
        .vanilla_server_jar
        .clone()
        .or_else(|| std::env::var_os("MEGU_VANILLA_SERVER_JAR").map(PathBuf::from))
    {
        return verified_vanilla_server_jar(&path);
    }

    let cache_jar = runtime_cache.join("server-1.21.1.jar");
    if cache_jar.is_file() {
        return verified_vanilla_server_jar(&cache_jar);
    }
    if !cli.download_vanilla_server {
        return Err(invalid_runtime(
            "integrated-singleplayer runtime data is missing. Provide the official 1.21.1 server jar with --vanilla-server-jar <path> (or MEGU_VANILLA_SERVER_JAR), or explicitly opt in with --download-vanilla-server; use --no-runtime-data only for a deliberate multiplayer-only install",
        ));
    }

    ensure_real_directory(runtime_cache)?;
    let part = runtime_cache.join(format!("server-1.21.1.jar.part-{}", std::process::id()));
    if download_release_file(VANILLA_SERVER_URL, &part).is_none() {
        let _ = std::fs::remove_file(&part);
        return Err(invalid_runtime(
            "failed to download the official Mojang 1.21.1 server jar",
        ));
    }
    match verified_vanilla_server_jar(&part) {
        Ok(_) => {
            if cache_jar.exists() {
                return Err(invalid_runtime(format!(
                    "refusing to replace existing cached jar {}",
                    cache_jar.display()
                )));
            }
            std::fs::rename(&part, &cache_jar)?;
            Ok(cache_jar)
        }
        Err(err) => {
            let _ = std::fs::remove_file(&part);
            Err(err)
        }
    }
}

fn acquire_blocks_json(cli: &Cli, runtime_cache: &Path) -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("MEGU_BLOCKS_JSON").map(PathBuf::from) {
        let digest = sha256_file(&path)?;
        if digest != BLOCKS_JSON_SHA256 {
            return Err(invalid_runtime(format!(
                "{} is not the pinned minecraft-data 1.21.1 blocks.json (sha256 {}, expected {})",
                path.display(), digest, BLOCKS_JSON_SHA256
            )));
        }
        return Ok(path);
    }
    let cache = runtime_cache.join("blocks-1.21.1.json");
    if cache.is_file() {
        if sha256_file(&cache)? == BLOCKS_JSON_SHA256 {
            return Ok(cache);
        }
        return Err(invalid_runtime(format!(
            "cached {} has the wrong sha256; remove/repair it explicitly",
            cache.display()
        )));
    }
    if !cli.download_vanilla_server {
        return Err(invalid_runtime(
            "pinned minecraft-data blocks.json is required for block-registry generation. Provide it with MEGU_BLOCKS_JSON or explicitly opt in with --download-vanilla-server",
        ));
    }
    let part = runtime_cache.join(format!("blocks-1.21.1.json.part-{}", std::process::id()));
    if download_release_file(BLOCKS_JSON_URL, &part).is_none() {
        let _ = std::fs::remove_file(&part);
        return Err(invalid_runtime("failed to download pinned minecraft-data blocks.json"));
    }
    let digest = sha256_file(&part)?;
    if digest != BLOCKS_JSON_SHA256 {
        let _ = std::fs::remove_file(&part);
        return Err(invalid_runtime(format!(
            "downloaded blocks.json sha256 {digest}, expected {BLOCKS_JSON_SHA256}"
        )));
    }
    std::fs::rename(&part, &cache)?;
    Ok(cache)
}

// --- client graphics/world facts (best-effort) ------------------------------
//
// `assets/vanilla_graphics_facts_1211.json` and
// `assets/vanilla_world_facts_1211.json` are client-required runtime data:
// `client-app/src/visual_facts.rs` loads both and the server's entity,
// spawner and variant readers consume the world table. Unlike
// RUNTIME_REQUIRED they are generated best-effort — a missing pinned client
// jar, mappings file or JDK warns and skips rather than failing an install
// whose server payload is otherwise complete, and the installed files are
// only moved into place after passing the same strict validators
// `runtime_path_present` applies to every other `assets/*.json`.

fn verified_vanilla_client_jar(path: &Path) -> io::Result<PathBuf> {
    let digest = sha1_file(path)?;
    if digest != VANILLA_CLIENT_JAR_SHA1 {
        return Err(invalid_runtime(format!(
            "{} is not the pinned official 1.21.1 client jar (sha1 {}, expected {})",
            path.display(),
            digest,
            VANILLA_CLIENT_JAR_SHA1
        )));
    }
    Ok(path.to_path_buf())
}

/// Jar locations probed under each "minecraft-style" game dir — the same
/// coverage `client-app/src/integrated.rs::local_vanilla_jar_candidates`
/// uses, plus the `versions/megu-1.21.1/` profile jar the launcher stages
/// (byte-identical to the vanilla client) and the root-level legacy name.
const CLIENT_VERSION_JAR: &str = "versions/1.21.1/1.21.1.jar";
const CLIENT_MEGU_JAR: &str = "versions/megu-1.21.1/megu-1.21.1.jar";
const CLIENT_PRISM_JAR: &str =
    "libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar";
const CLIENT_MODRINTH_JAR: &str = "ModrinthApp/meta/versions/1.21.1/1.21.1.jar";
const CLIENT_CACHE_JAR: &str = "megu/versions/1.21.1/1.21.1.jar";

/// Pure, testable candidate list mirroring the client-side discovery:
/// `minecraft_dirs` are game dirs (install roots, `~/.minecraft`, Flatpak)
/// probed for `versions/...` jars; `prism_instances_dirs` are Prism
/// `instances/` dirs whose parent holds `libraries/` and whose grandparent
/// holds `ModrinthApp/meta/`. OS-standard dirs are appended inside so tests
/// only inject the environment, never the filesystem.
/// The OS path environment the client-jar discovery probes, bundled so the
/// candidate walk reads as one input instead of a positional argument list.
struct JarSearchEnv<'a> {
    os: installer::OsKind,
    home: &'a Path,
    appdata: Option<&'a Path>,
    localappdata: Option<&'a Path>,
    xdg_data_home: Option<&'a Path>,
    xdg_cache_home: Option<&'a Path>,
    minecraft_dirs: &'a [PathBuf],
    prism_instances_dirs: &'a [PathBuf],
}

fn client_jar_candidates_for_os(env: &JarSearchEnv<'_>) -> Vec<PathBuf> {
    let JarSearchEnv {
        os,
        home,
        appdata,
        localappdata,
        xdg_data_home,
        xdg_cache_home,
        minecraft_dirs,
        prism_instances_dirs,
    } = *env;
    let mut jars = Vec::new();
    let mut minecraft_dirs: Vec<PathBuf> = minecraft_dirs.to_vec();
    minecraft_dirs.push(installer::detect_minecraft_dir_for_os(os, home, appdata));
    if os == installer::OsKind::Linux {
        minecraft_dirs.push(home.join(installer::FLATPAK_MINECRAFT_DIR));
    }
    for dir in &minecraft_dirs {
        jars.push(dir.join(CLIENT_VERSION_JAR));
        jars.push(dir.join(CLIENT_MEGU_JAR));
        jars.push(dir.join("1.21.1.jar"));
    }

    let mut instances_dirs = prism_instances_dirs.to_vec();
    instances_dirs.push(installer::detect_prism_instances_dir_for_os(
        os,
        home,
        appdata,
        xdg_data_home,
    ));
    if os == installer::OsKind::Linux {
        instances_dirs.push(
            home.join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher/instances"),
        );
    }
    for instances in &instances_dirs {
        if let Some(prism) = instances.parent() {
            jars.push(prism.join(CLIENT_PRISM_JAR));
        }
        if let Some(data) = instances.parent().and_then(Path::parent) {
            jars.push(data.join(CLIENT_MODRINTH_JAR));
        }
    }

    let cache = match os {
        installer::OsKind::Windows => localappdata
            .map(Path::to_path_buf)
            .or_else(|| Some(home.join("AppData").join("Local"))),
        installer::OsKind::MacOs => Some(home.join("Library").join("Caches")),
        installer::OsKind::Linux => xdg_cache_home
            .map(Path::to_path_buf)
            .or_else(|| Some(home.join(".cache"))),
    };
    if let Some(cache) = cache {
        jars.push(cache.join(CLIENT_CACHE_JAR));
    }

    let mut seen = std::collections::HashSet::new();
    jars.retain(|path| seen.insert(path.clone()));
    jars
}

fn client_jar_candidates(
    minecraft_dirs: &[PathBuf],
    prism_instances_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let env_path = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let Some(home) = installer::home_dir() else {
        return minecraft_dirs
            .iter()
            .flat_map(|dir| {
                [
                    dir.join(CLIENT_VERSION_JAR),
                    dir.join(CLIENT_MEGU_JAR),
                    dir.join("1.21.1.jar"),
                ]
            })
            .collect();
    };
    client_jar_candidates_for_os(&JarSearchEnv {
        os: installer::host_os_kind(),
        home: &home,
        appdata: env_path("APPDATA").as_deref(),
        localappdata: env_path("LOCALAPPDATA").as_deref(),
        xdg_data_home: env_path("XDG_DATA_HOME").as_deref(),
        xdg_cache_home: env_path("XDG_CACHE_HOME").as_deref(),
        minecraft_dirs,
        prism_instances_dirs,
    })
}

/// Locate the pinned official 1.21.1 client jar for the facts extractors.
/// Every source is sha1-verified, so a wrong jar is skipped with a warning
/// rather than failing the install. Returns `None` (after warning) when no
/// source produces the pinned jar and downloading was not opted into.
fn acquire_vanilla_client_jar(
    cli: &Cli,
    runtime_cache: &Path,
    minecraft_dirs: &[PathBuf],
    prism_instances_dirs: &[PathBuf],
) -> Option<PathBuf> {
    for explicit in [
        cli.vanilla_client_jar.clone(),
        std::env::var_os("MEGU_VANILLA_CLIENT_JAR").map(PathBuf::from),
        std::env::var_os("MEGU_VANILLA_JAR").map(PathBuf::from),
    ]
    .into_iter()
    .flatten()
    {
        match verified_vanilla_client_jar(&explicit) {
            Ok(jar) => return Some(jar),
            Err(err) => eprintln!("megu-installer: warning: {err}; trying other client-jar sources"),
        }
    }

    let cache_jar = runtime_cache.join("client-1.21.1.jar");
    if cache_jar.is_file() {
        match verified_vanilla_client_jar(&cache_jar) {
            Ok(jar) => return Some(jar),
            Err(err) => {
                eprintln!("megu-installer: warning: {err}; falling through to rediscovery")
            }
        }
    }
    for candidate in client_jar_candidates(minecraft_dirs, prism_instances_dirs) {
        if !candidate.is_file() {
            continue;
        }
        if let Ok(jar) = verified_vanilla_client_jar(&candidate) {
            return Some(jar);
        }
    }

    if cli.download_vanilla_server {
        match ensure_real_directory(runtime_cache)
            .and_then(|_| download_verified_client_jar(runtime_cache))
        {
            Ok(Some(jar)) => return Some(jar),
            Ok(None) => {}
            Err(err) => eprintln!("megu-installer: warning: client jar download failed: {err}"),
        }
    }
    eprintln!(
        "megu-installer: warning: no pinned vanilla 1.21.1 client jar found; client graphics/world facts will be missing and the client will use its observable fallbacks{}",
        if cli.download_vanilla_server {
            ""
        } else {
            " (rerun with --download-vanilla-server, --vanilla-client-jar <path>, or MEGU_VANILLA_CLIENT_JAR to provide it)"
        }
    );
    None
}

fn download_verified_client_jar(runtime_cache: &Path) -> io::Result<Option<PathBuf>> {
    let cache_jar = runtime_cache.join("client-1.21.1.jar");
    let part = runtime_cache.join(format!("client-1.21.1.jar.part-{}", std::process::id()));
    if download_release_file(VANILLA_CLIENT_JAR_URL, &part).is_none() {
        let _ = std::fs::remove_file(&part);
        eprintln!("megu-installer: warning: failed to download the official Mojang 1.21.1 client jar");
        return Ok(None);
    }
    match verified_vanilla_client_jar(&part) {
        Ok(_) => {
            if cache_jar.exists() {
                let _ = std::fs::remove_file(&part);
                eprintln!(
                    "megu-installer: warning: refusing to replace existing cached client jar {}",
                    cache_jar.display()
                );
                return Ok(None);
            }
            match std::fs::rename(&part, &cache_jar) {
                Ok(()) => Ok(Some(cache_jar)),
                Err(err) => {
                    let _ = std::fs::remove_file(&part);
                    Err(err)
                }
            }
        }
        Err(err) => {
            let _ = std::fs::remove_file(&part);
            eprintln!("megu-installer: warning: {err}");
            Ok(None)
        }
    }
}

/// Locate the pinned official client mappings the extractors' bytecode tier
/// resolves obfuscated names through. Every candidate is sha256-verified; the
/// extractor records only the digest, never the file.
fn acquire_vanilla_client_mappings(cli: &Cli, runtime_cache: &Path) -> Option<PathBuf> {
    let mut candidates = vec![runtime_cache.join("client-mappings-1.21.1.txt")];
    if let Some(path) = std::env::var_os("MEGU_VANILLA_MAPPINGS").map(PathBuf::from) {
        candidates.push(path);
    }
    if let Some(home) = installer::home_dir() {
        candidates.push(home.join(".cache/megu-audit/client-1.21.1.txt"));
    }
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        match sha256_file(&path) {
            Ok(digest) if digest == VANILLA_CLIENT_MAPPINGS_SHA256 => return Some(path),
            Ok(digest) => eprintln!(
                "megu-installer: warning: {} has sha256 {}, expected the pinned client mappings {}",
                path.display(),
                digest,
                VANILLA_CLIENT_MAPPINGS_SHA256
            ),
            Err(err) => {
                eprintln!("megu-installer: warning: cannot hash {}: {err}", path.display())
            }
        }
    }
    if cli.download_vanilla_server {
        let cache = runtime_cache.join("client-mappings-1.21.1.txt");
        let part = runtime_cache.join(format!(
            "client-mappings-1.21.1.txt.part-{}",
            std::process::id()
        ));
        if ensure_real_directory(runtime_cache).is_ok()
            && download_release_file(VANILLA_CLIENT_MAPPINGS_URL, &part).is_some()
        {
            match sha256_file(&part) {
                Ok(digest) if digest == VANILLA_CLIENT_MAPPINGS_SHA256 => {
                    if cache.exists() {
                        let _ = std::fs::remove_file(&part);
                    } else if std::fs::rename(&part, &cache).is_ok() {
                        return Some(cache);
                    }
                }
                Ok(digest) => {
                    let _ = std::fs::remove_file(&part);
                    eprintln!(
                        "megu-installer: warning: downloaded client mappings sha256 {}, expected {}",
                        digest, VANILLA_CLIENT_MAPPINGS_SHA256
                    );
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&part);
                    eprintln!("megu-installer: warning: cannot hash downloaded client mappings: {err}");
                }
            }
        } else {
            let _ = std::fs::remove_file(&part);
            eprintln!("megu-installer: warning: failed to download the pinned client mappings");
        }
    }
    eprintln!(
        "megu-installer: warning: no pinned client mappings found; client graphics/world facts will be missing{}",
        if cli.download_vanilla_server {
            ""
        } else {
            " (rerun with --download-vanilla-server or MEGU_VANILLA_MAPPINGS to provide them)"
        }
    );
    None
}

/// The extractors' `--write` path always runs the bytecode tier, which shells
/// out to `javap`; without a JDK both runs are guaranteed to fail, so probe
/// once and say so plainly instead of surfacing two extractor errors.
fn javap_available() -> bool {
    match std::process::Command::new("javap").output() {
        Ok(_) => true,
        Err(err) => err.kind() != io::ErrorKind::NotFound,
    }
}

/// Write the two facts extractors into `dir`. They must live in a `tools/`
/// subdirectory of the stage root: each resolves `ROOT` as its parent's
/// parent and reads `assets/blocks_1211.json` / `datapacks/vanilla` beside it.
fn write_client_facts_tools(dir: &Path) -> io::Result<()> {
    ensure_real_directory(dir)?;
    for (name, source) in [
        ("vanilla_graphics_facts.py", VANILLA_GRAPHICS_FACTS_PY),
        ("vanilla_world_facts.py", VANILLA_WORLD_FACTS_PY),
    ] {
        let path = dir.join(name);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_runtime(format!(
                    "{} has an unsafe or incompatible file type",
                    path.display()
                )));
            }
        }
        let current = std::fs::read(&path).unwrap_or_default();
        if current != source.as_bytes() {
            std::fs::write(&path, source)?;
        }
    }
    Ok(())
}

/// Run both pinned extractors against `stage` (`--write` lands the artifacts
/// in `stage/assets/`). `pack` is the vanilla datapack the world extractor
/// cross-checks biomes against — the freshly generated `stage/datapacks/
/// vanilla` during full generation, the installed `root/datapacks/vanilla`
/// on the facts-only path. Every failure warns and continues.
fn generate_client_facts_in_stage(
    cli: &Cli,
    runtime_cache: &Path,
    stage: &Path,
    minecraft_dirs: &[PathBuf],
    prism_instances_dirs: &[PathBuf],
    pack: &Path,
) -> io::Result<()> {
    if !javap_available() {
        // `--write` always runs the bytecode tier, which shells out to
        // `javap`; without a JDK both extractor runs are guaranteed to fail,
        // so skip them (and the jar/mappings acquisition) entirely.
        eprintln!(
            "megu-installer: warning: javap was not found; the extractors' bytecode tier cannot run, so client graphics/world facts cannot be generated — install a JDK to produce them"
        );
        return Ok(());
    }
    let Some(jar) =
        acquire_vanilla_client_jar(cli, runtime_cache, minecraft_dirs, prism_instances_dirs)
    else {
        return Ok(());
    };
    let Some(mappings) = acquire_vanilla_client_mappings(cli, runtime_cache) else {
        return Ok(());
    };
    write_client_facts_tools(&stage.join("tools"))?;
    let jar_arg = jar.to_string_lossy().into_owned();
    let mappings_arg = mappings.to_string_lossy().into_owned();
    let pack_arg = pack.to_string_lossy().into_owned();
    let tools = stage.join("tools");
    let graphics = tools.join("vanilla_graphics_facts.py");
    let graphics_args = [
        "--write".to_owned(),
        "--jar".to_owned(),
        jar_arg.clone(),
        "--mappings".to_owned(),
        mappings_arg.clone(),
    ];
    let graphics_arg_refs = graphics_args.iter().map(String::as_str).collect::<Vec<_>>();
    if let Err(err) = run_python_script(&graphics, &graphics_arg_refs) {
        eprintln!("megu-installer: warning: vanilla graphics facts generation failed: {err}");
    }
    let world = tools.join("vanilla_world_facts.py");
    let world_args = [
        "--write".to_owned(),
        "--jar".to_owned(),
        jar_arg,
        "--mappings".to_owned(),
        mappings_arg,
        "--pack".to_owned(),
        pack_arg,
    ];
    let world_arg_refs = world_args.iter().map(String::as_str).collect::<Vec<_>>();
    if let Err(err) = run_python_script(&world, &world_arg_refs) {
        eprintln!("megu-installer: warning: vanilla world facts generation failed: {err}");
    }
    Ok(())
}

/// Move whichever facts artifacts the stage produced and that pass the strict
/// validators into `root/assets/`. Best-effort: absent or invalid outputs are
/// skipped with a warning, never an error — the client degrades observably.
fn install_client_facts_artifacts(stage: &Path, root: &Path) {
    for rel in CLIENT_FACTS_ARTIFACTS {
        let from = stage.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&from) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            eprintln!(
                "megu-installer: warning: generated {rel} has an unsafe file type; skipping install"
            );
            continue;
        }
        if !runtime_asset_file_valid(&from, rel) {
            eprintln!(
                "megu-installer: warning: generated {rel} failed validation; skipping install (the client will use its observable fallbacks)"
            );
            continue;
        }
        let to = root.join(rel);
        if std::fs::symlink_metadata(&to).is_ok() {
            // A present-but-invalid file is why regeneration ran; the
            // no-replace contract still applies, so say so instead of
            // silently leaving the corrupt artifact in place.
            if !runtime_asset_file_valid(&to, rel) {
                eprintln!(
                    "megu-installer: warning: existing {rel} failed validation and will not be overwritten; remove it to regenerate"
                );
            }
            continue;
        }
        let result = (|| -> io::Result<()> {
            validate_existing_components_below_root(root, rel)?;
            if let Some(parent) = to.parent() {
                let parent_rel = parent.strip_prefix(root).map_err(|_| {
                    invalid_runtime(format!(
                        "runtime-data parent {} escapes {}",
                        parent.display(),
                        root.display()
                    ))
                })?;
                ensure_real_directory_below_root(root, parent_rel)?;
            }
            validate_existing_components_below_root(root, rel)?;
            move_file_no_replace(&from, &to)
        })();
        if let Err(err) = result {
            eprintln!("megu-installer: warning: could not install {rel}: {err}");
        }
    }
}

fn missing_client_facts(root: &Path) -> Vec<&'static str> {
    CLIENT_FACTS_ARTIFACTS
        .iter()
        .copied()
        .filter(|rel| !runtime_path_present(root, rel))
        .collect()
}

/// Game dirs and Prism `instances/` dirs the client-jar discovery probes:
/// the install root itself (a client game dir or a Prism instance's
/// `.minecraft`) plus the Prism instances dir when the command knows it.
fn client_facts_probe_dirs(cli: &Cli, root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let minecraft_dirs = vec![root.to_path_buf()];
    let mut prism_instances_dirs: Vec<PathBuf> = cli.instances_dir.iter().cloned().collect();
    if cli.command == Command::Prism {
        // runtime_root is `<instances>/<name>/.minecraft`.
        if let Some(instances) = root.parent().and_then(Path::parent) {
            prism_instances_dirs.push(instances.to_path_buf());
        }
    }
    (minecraft_dirs, prism_instances_dirs)
}

/// Stage the inputs the facts extractors resolve relative to their own
/// location: `tools/` for the scripts and `assets/blocks_1211.json` for the
/// graphics registry cross-check. `datapacks/vanilla` is passed to the world
/// extractor explicitly instead of being copied.
fn prepare_client_facts_stage(stage: &Path, root: &Path) -> io::Result<()> {
    ensure_real_directory(&stage.join("tools"))?;
    ensure_real_directory(&stage.join("assets"))?;
    let blocks = root.join("assets/blocks_1211.json");
    if blocks.is_file() {
        std::fs::copy(&blocks, stage.join("assets/blocks_1211.json"))?;
    } else {
        eprintln!(
            "megu-installer: warning: {} is missing; graphics facts generation will fail its registry cross-check",
            blocks.display()
        );
    }
    Ok(())
}

/// Facts-only regeneration for an install whose RUNTIME_REQUIRED payload is
/// already complete: stage a minimal `tools/` + `assets/` layout, run the
/// extractors and move whatever validates into `root/assets/`. Fully
/// best-effort — every failure warns and returns.
fn ensure_client_facts(cli: &Cli, root: &Path) {
    let missing = missing_client_facts(root);
    if missing.is_empty() {
        return;
    }
    if cli.no_runtime_data {
        return;
    }
    eprintln!(
        "megu-installer: note: client facts artifacts missing ({}) — attempting best-effort generation",
        missing.join(", ")
    );
    let runtime_cache = root.join("megu-runtime");
    let runtime_cache_existed = std::fs::symlink_metadata(&runtime_cache).is_ok();
    if let Err(err) = ensure_real_directory(&runtime_cache) {
        eprintln!("megu-installer: warning: cannot prepare {}: {err}", runtime_cache.display());
        return;
    }
    let stage = runtime_cache.join(format!("facts-stage-{}", std::process::id()));
    if stage.exists() || std::fs::symlink_metadata(&stage).is_ok() {
        eprintln!(
            "megu-installer: warning: refusing to reuse existing facts staging directory {}",
            stage.display()
        );
        return;
    }
    if let Err(err) = std::fs::create_dir_all(&stage) {
        eprintln!("megu-installer: warning: cannot create facts staging dir: {err}");
        return;
    }

    let (minecraft_dirs, prism_instances_dirs) = client_facts_probe_dirs(cli, root);
    let pack = root.join("datapacks/vanilla");
    let result = prepare_client_facts_stage(&stage, root).and_then(|()| {
        generate_client_facts_in_stage(
            cli,
            &runtime_cache,
            &stage,
            &minecraft_dirs,
            &prism_instances_dirs,
            &pack,
        )
    });
    install_client_facts_artifacts(&stage, root);
    let _ = std::fs::remove_dir_all(&stage);
    if !runtime_cache_existed {
        let _ = std::fs::remove_dir(&runtime_cache);
    }
    if let Err(err) = result {
        eprintln!("megu-installer: warning: client facts generation failed: {err}");
    }
}

fn write_embedded_python_tools(dir: &Path) -> io::Result<PathBuf> {
    ensure_real_directory(dir)?;
    for (name, source) in [
        ("gen_vanilla_data.py", GEN_VANILLA_DATA_PY),
        ("version_pack.py", VERSION_PACK_PY),
        ("capture_config_packets.py", CAPTURE_CONFIG_PACKETS_PY),
        ("build_vanilla_data.py", BUILD_VANILLA_DATA_PY),
        ("verify_pack.py", VERIFY_PACK_PY),
        ("vanilla_java.py", VANILLA_JAVA_PY),
        ("vanilla_structure_assets.py", VANILLA_STRUCTURE_ASSETS_PY),
        ("biome_tree_from_jar.py", BIOME_TREE_FROM_JAR_PY),
        ("ExportBiomeTree.java", BIOME_TREE_EXPORT_JAVA),
        ("Extract.java", EXTRACT_JAVA),
        ("export_block_registry_assets.py", EXPORT_BLOCK_REGISTRY_ASSETS_PY),
        ("block_predicate_oracle.py", BLOCK_PREDICATE_ORACLE_PY),
        ("block_state_facts_from_jar.py", BLOCK_STATE_FACTS_FROM_JAR_PY),
        ("block_behaviour_facts.py", BLOCK_BEHAVIOUR_FACTS_PY),
        ("block_entity_facts_from_jar.py", BLOCK_ENTITY_FACTS_FROM_JAR_PY),
        ("villager_type_facts.py", VILLAGER_TYPE_FACTS_PY),
        ("data_v767.rs", PROTO_DATA_V767_RS),
        ("structure_transform_oracle.py", STRUCTURE_TRANSFORM_ORACLE_PY),
        ("BlockPredicateOracle.java", BLOCK_PREDICATE_ORACLE_JAVA),
        ("BlockStateFactsOracle.java", BLOCK_STATE_FACTS_ORACLE_JAVA),
        (
            "BlockBehaviourFactsOracle.java",
            BLOCK_BEHAVIOUR_FACTS_ORACLE_JAVA,
        ),
        (
            "BlockEntityFactsOracle.java",
            BLOCK_ENTITY_FACTS_ORACLE_JAVA,
        ),
        (
            "VillagerTypeFactsOracle.java",
            VILLAGER_TYPE_FACTS_ORACLE_JAVA,
        ),
        ("MineshaftSupportOracle.java", MINESHAFT_SUPPORT_ORACLE_JAVA),
        ("NativeHarness.java", NATIVE_HARNESS_JAVA),
        ("StructureTemplateOracle.java", STRUCTURE_TEMPLATE_ORACLE_JAVA),
        ("StructureTransformOracle.java", STRUCTURE_TRANSFORM_ORACLE_JAVA),
        ("FeatureOrderOracle.java", FEATURE_ORDER_ORACLE_JAVA),
    ] {
        let path = dir.join(name);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_runtime(format!(
                    "{} has an unsafe or incompatible file type",
                    path.display()
                )));
            }
        }
        let current = std::fs::read(&path).unwrap_or_default();
        if current != source.as_bytes() {
            std::fs::write(&path, source)?;
        }
    }
    Ok(dir.join("gen_vanilla_data.py"))
}

fn truncate_lossy_log(mut text: String, max_bytes: usize) -> String {
    if text.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("...");
    }
    text
}

fn command_output_lossy(output: &std::process::Output) -> String {
    let mut text = String::new();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stdout.trim().is_empty() {
        text.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }
    truncate_lossy_log(text, 1200)
}

fn run_python_script(script: &Path, args: &[&str]) -> io::Result<()> {
    run_python_script_with_progress(script, args, ProgressReporter::default())
}

fn run_python_script_with_progress(
    script: &Path,
    args: &[&str],
    progress: ProgressReporter,
) -> io::Result<()> {
    use std::io::BufRead;
    let candidates: Vec<(&str, Vec<&str>)> = if cfg!(windows) {
        vec![("py", vec!["-3"]), ("python", vec![]), ("python3", vec![])]
    } else {
        vec![("python3", vec![]), ("python", vec![])]
    };
    let mut not_found = Vec::new();
    for (program, prefix) in candidates {
        let mut command = std::process::Command::new(program);
        command.args(prefix).arg(script).args(args);
        if !progress.is_active() {
            match command.output() {
                Ok(output) if output.status.success() => return Ok(()),
                Ok(output) => {
                    return Err(invalid_runtime(format!(
                        "{} failed while generating runtime data: {}",
                        script.display(),
                        command_output_lossy(&output)
                    )));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    not_found.push(program.to_owned());
                }
                Err(err) => return Err(err),
            }
            continue;
        }
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                not_found.push(program.to_owned());
                continue;
            }
            Err(err) => return Err(err),
        };
        let stderr_handle = child.stderr.take().map(|stderr| {
            std::thread::spawn(move || {
                let mut buf = String::new();
                for line in io::BufReader::new(stderr).lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        progress.log(trimmed);
                        if buf.len() < 4096 {
                            if !buf.is_empty() {
                                buf.push('\n');
                            }
                            buf.push_str(trimmed);
                        }
                    }
                }
                buf
            })
        });
        let mut out_buf = String::new();
        if let Some(stdout) = child.stdout.take() {
            for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    progress.log(trimmed);
                    if out_buf.len() < 4096 {
                        if !out_buf.is_empty() {
                            out_buf.push('\n');
                        }
                        out_buf.push_str(trimmed);
                    }
                }
            }
        }
        let status = child.wait()?;
        let err_buf = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        if status.success() {
            return Ok(());
        }
        let mut combined = out_buf;
        if !err_buf.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&err_buf);
        }
        return Err(invalid_runtime(format!(
            "{} failed while generating runtime data: {}",
            script.display(),
            truncate_lossy_log(combined, 1200)
        )));
    }
    Err(invalid_runtime(format!(
        "Python 3 is required for first-run vanilla-data generation but none of [{}] was found",
        not_found.join(", ")
    )))
}

const RUNTIME_OUTPUT_MAPPINGS: [(&str, &str); 18] = [
    ("datapacks/vanilla", "datapacks/vanilla"),
    (
        "assets/block_states_1211.json",
        "assets/block_states_1211.json",
    ),
    ("config_packets.bin", "config_packets.bin"),
    ("assets/blocks_1211.json", "assets/blocks_1211.json"),
    ("assets/item_facts_1211.json", "assets/item_facts_1211.json"),
    ("assets/potion_facts_1211.json", "assets/potion_facts_1211.json"),
    ("assets/sound_facts_1211.json", "assets/sound_facts_1211.json"),
    ("assets/block_predicates_1211.bin", "assets/block_predicates_1211.bin"),
    ("assets/block_state_facts_1211.bin", "assets/block_state_facts_1211.bin"),
    (
        "assets/block_behaviour_facts_1211.json",
        "assets/block_behaviour_facts_1211.json",
    ),
    (
        "assets/block_entity_facts_1211.json",
        "assets/block_entity_facts_1211.json",
    ),
    (
        "assets/villager_type_facts_1211.json",
        "assets/villager_type_facts_1211.json",
    ),
    ("assets/collision_shape_full_1211.bin", "assets/collision_shape_full_1211.bin"),
    ("assets/mineshaft_support_1211.bin", "assets/mineshaft_support_1211.bin"),
    ("assets/multiface_support_1211.bin", "assets/multiface_support_1211.bin"),
    (
        "assets/structure_state_transforms_1211.bin",
        "assets/structure_state_transforms_1211.bin",
    ),
    ("assets/template_solid_1211.bin", "assets/template_solid_1211.bin"),
    ("assets/feature_order_1211.json", "assets/feature_order_1211.json"),
];

fn unsafe_runtime_path(path: &Path) -> io::Error {
    invalid_runtime(format!(
        "{} has an unsafe or incompatible file type",
        path.display()
    ))
}

/// Validate every existing component below the runtime root with lstat
/// semantics. In particular, a pre-existing `datapacks -> outside` symlink is
/// rejected before generation starts and again before any output is moved.
fn validate_existing_components_below_root(root: &Path, rel: &str) -> io::Result<()> {
    let parts = Path::new(rel)
        .components()
        .map(|component| match component {
            std::path::Component::Normal(part) => Ok(part.to_owned()),
            _ => Err(invalid_runtime(format!(
                "runtime-data path {} is not a safe relative path",
                rel
            ))),
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut current = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(unsafe_runtime_path(&current)),
            Ok(meta) if index + 1 < parts.len() && !meta.is_dir() => {
                return Err(unsafe_runtime_path(&current));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn validate_runtime_output_components(root: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(root) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(unsafe_runtime_path(root));
        }
        Ok(_) => {}
        Err(err) => return Err(err),
    }
    for (_, rel) in RUNTIME_OUTPUT_MAPPINGS {
        validate_existing_components_below_root(root, rel)?;
    }
    Ok(())
}

/// Create `rel` below `root` one component at a time without ever using
/// create_dir_all through an unchecked intermediate. Concurrent creation of the
/// same real directory is fine; a symlink or non-directory never is.
fn ensure_real_directory_below_root(root: &Path, rel: &Path) -> io::Result<()> {
    let mut current = root.to_path_buf();
    for component in rel.components() {
        let std::path::Component::Normal(part) = component else {
            return Err(invalid_runtime(format!(
                "runtime-data directory {} is not a safe relative path",
                rel.display()
            )));
        };
        current.push(part);
        loop {
            match std::fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                    return Err(unsafe_runtime_path(&current));
                }
                Ok(_) => break,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    match std::fs::create_dir(&current) {
                        Ok(()) => break,
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => return Err(err),
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

struct RuntimeOutputLock {
    path: PathBuf,
    _file: std::fs::File,
}

impl RuntimeOutputLock {
    fn acquire(runtime_cache: &Path) -> io::Result<Self> {
        let path = runtime_cache.join("runtime-output.lock");
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(invalid_runtime(format!(
                    "another runtime-data move holds {}; refusing to race it",
                    path.display()
                )));
            }
            Err(err) => return Err(err),
        };
        use std::io::Write;
        let _ = writeln!(file, "pid {}", std::process::id());
        Ok(Self { path, _file: file })
    }
}

impl Drop for RuntimeOutputLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn move_file_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(from)? {
        meta if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(unsafe_runtime_path(from));
        }
        _ => {}
    }
    match std::fs::hard_link(from, to) {
        Ok(()) => return std::fs::remove_file(from),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            return Err(invalid_runtime(format!(
                "refusing to overwrite existing runtime-data path {}",
                to.display()
            )));
        }
        Err(_) => {}
    }
    // Some target filesystems do not support hard links. Exclusive creation
    // still provides the required no-replace kernel check; the source remains
    // in the installer-owned stage if a partial copy fails closed.
    let mut input = std::fs::File::open(from)?;
    let mut output = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            return Err(invalid_runtime(format!(
                "refusing to overwrite existing runtime-data path {}",
                to.display()
            )));
        }
        Err(err) => return Err(err),
    };
    io::copy(&mut input, &mut output)?;
    drop(output);
    std::fs::remove_file(from)
}

fn move_directory_no_replace(source: &Path, target: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(source)? {
        meta if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(unsafe_runtime_path(source));
        }
        _ => {}
    }
    match std::fs::create_dir(target) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            return Err(invalid_runtime(format!(
                "refusing to overwrite existing runtime-data path {}",
                target.display()
            )));
        }
        Err(err) => return Err(err),
    }
    let mut pending = vec![(source.to_path_buf(), target.to_path_buf())];
    while let Some((src_dir, dst_dir)) = pending.pop() {
        let mut entries = std::fs::read_dir(&src_dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let src = entry.path();
            let dst = dst_dir.join(entry.file_name());
            let meta = std::fs::symlink_metadata(&src)?;
            if meta.file_type().is_symlink() {
                return Err(unsafe_runtime_path(&src));
            }
            if meta.is_dir() {
                match std::fs::create_dir(&dst) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(invalid_runtime(format!(
                            "refusing to overwrite existing runtime-data path {}",
                            dst.display()
                        )));
                    }
                    Err(err) => return Err(err),
                }
                pending.push((src, dst));
            } else if meta.is_file() {
                move_file_no_replace(&src, &dst)?;
            } else {
                return Err(unsafe_runtime_path(&src));
            }
        }
    }
    std::fs::remove_dir_all(source)
}

fn replace_file_atomic(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(from)? {
        meta if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(unsafe_runtime_path(from));
        }
        _ => {}
    }
    match std::fs::symlink_metadata(to) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(unsafe_runtime_path(to));
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return move_file_no_replace(from, to);
        }
        Err(err) => return Err(err),
    }
    let parent = to.parent().ok_or_else(|| unsafe_runtime_path(to))?;
    let name = to
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| unsafe_runtime_path(to))?;
    let tmp = parent.join(format!(".{name}.megu-tmp-{}", std::process::id()));
    let mut input = std::fs::File::open(from)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    if let Err(err) = io::copy(&mut input, &mut output) {
        drop(output);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(output);
    match std::fs::symlink_metadata(to) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            let _ = std::fs::remove_file(&tmp);
            return Err(unsafe_runtime_path(to));
        }
        Ok(_) | Err(_) => {}
    }
    if let Err(err) = std::fs::rename(&tmp, to) {
        // On Windows `rename` fails when the destination exists; remove the
        // verified regular file and retry once.
        let retried = if cfg!(windows) {
            match std::fs::symlink_metadata(to) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                    std::fs::remove_file(to).and_then(|()| std::fs::rename(&tmp, to))
                }
                _ => Err(err),
            }
        } else {
            Err(err)
        };
        if let Err(err) = retried {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
    }
    std::fs::remove_file(from)
}

fn replace_directory_atomic(source: &Path, target: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(source)? {
        meta if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(unsafe_runtime_path(source));
        }
        _ => {}
    }
    match std::fs::symlink_metadata(target) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(unsafe_runtime_path(target));
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return move_directory_no_replace(source, target);
        }
        Err(err) => return Err(err),
    }
    let parent = target.parent().ok_or_else(|| unsafe_runtime_path(target))?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| unsafe_runtime_path(target))?;
    let staged = parent.join(format!(".{name}.megu-new-{}", std::process::id()));
    let backup = parent.join(format!(".{name}.megu-old-{}", std::process::id()));
    if std::fs::symlink_metadata(&staged).is_ok() {
        return Err(unsafe_runtime_path(&staged));
    }
    if std::fs::symlink_metadata(&backup).is_ok() {
        return Err(unsafe_runtime_path(&backup));
    }
    if let Err(err) = move_directory_no_replace(source, &staged) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(target, &backup) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&staged, target) {
        let _ = std::fs::rename(&backup, target);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(err);
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(())
}

fn move_runtime_output(stage: &Path, root: &Path) -> io::Result<()> {
    let runtime_cache = root.join("megu-runtime");
    let _lock = RuntimeOutputLock::acquire(&runtime_cache)?;
    validate_runtime_output_components(root)?;
    for (from_rel, to_rel) in RUNTIME_OUTPUT_MAPPINGS {
        let from = stage.join(from_rel);
        let to = root.join(to_rel);
        if std::fs::symlink_metadata(&from).is_err() {
            return Err(invalid_runtime(format!(
                "generator did not produce required runtime-data path {}",
                from_rel
            )));
        }
        if let Some(parent) = to.parent() {
            let parent_rel = parent.strip_prefix(root).map_err(|_| {
                invalid_runtime(format!(
                    "runtime-data parent {} escapes {}",
                    parent.display(),
                    root.display()
                ))
            })?;
            ensure_real_directory_below_root(root, parent_rel)?;
        }
        // Parent creation can be concurrent with another writer even when that
        // writer does not cooperate with the lock, so re-lstat this output path
        // immediately before replacing or creating the installer-owned target.
        validate_existing_components_below_root(root, to_rel)?;
        let meta = std::fs::symlink_metadata(&from)?;
        if meta.is_dir() {
            replace_directory_atomic(&from, &to)?;
        } else if meta.is_file() {
            replace_file_atomic(&from, &to)?;
        } else {
            return Err(unsafe_runtime_path(&from));
        }
    }
    Ok(())
}

fn prune_abandoned_data_stages(runtime_cache: &Path) {
    let Ok(entries) = std::fs::read_dir(runtime_cache) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        if file_type.is_dir() && name.to_string_lossy().starts_with("data-stage-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn generate_runtime_data(
    cli: &Cli,
    root: &Path,
    progress: ProgressReporter,
) -> io::Result<()> {
    prepare_runtime_root(root)?;
    let runtime_cache = root.join("megu-runtime");
    ensure_real_directory(&runtime_cache)?;
    validate_runtime_output_components(root)?;
    let tools_dir = runtime_cache.join("generator");
    let stage = runtime_cache.join(format!("data-stage-{}", std::process::id()));
    if stage.exists() || std::fs::symlink_metadata(&stage).is_ok() {
        return Err(invalid_runtime(format!(
            "refusing to reuse existing runtime-data staging directory {}",
            stage.display()
        )));
    }
    std::fs::create_dir_all(&stage)?;

    progress.stage(12, "Preparing official Minecraft 1.21.1 server jar...");
    let jar = acquire_vanilla_server_jar(cli, &runtime_cache)?;
    let generator = write_embedded_python_tools(&tools_dir)?;
    let stage_string = stage.to_string_lossy().into_owned();
    let jar_string = jar.to_string_lossy().into_owned();
    let mappings_dir = std::env::var_os("MEGU_FABRIC_MAPPINGS")
        .map(PathBuf::from)
        .unwrap_or_else(|| runtime_cache.join("mappings"));
    if mappings_dir.exists() {
        ensure_real_directory(&mappings_dir)?;
    }
    let mappings_string = mappings_dir.to_string_lossy().into_owned();
    let mut generator_args = vec![
        "--jar".to_owned(),
        jar_string.clone(),
        "--out-dir".to_owned(),
        stage_string,
        "--full-runtime".to_owned(),
        "--mappings-dir".to_owned(),
        mappings_string,
    ];
    if cli.download_vanilla_server {
        generator_args.push("--fetch-mappings".to_owned());
    }
    let generator_arg_refs = generator_args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    progress.stage(
        22,
        "Extracting vanilla 1.21.1 registries and datapack (Java)...",
    );
    run_python_script_with_progress(&generator, &generator_arg_refs, progress)?;

    progress.stage(45, "Preparing block registry metadata (blocks.json)...");
    let blocks_json = acquire_blocks_json(cli, &runtime_cache)?;
    let block_exporter = tools_dir.join("export_block_registry_assets.py");
    let stage_assets = stage.join("assets");
    let stage_assets_string = stage_assets.to_string_lossy().into_owned();
    let blocks_string = blocks_json.to_string_lossy().into_owned();
    progress.stage(50, "Exporting block, item, and behaviour facts...");
    run_python_script_with_progress(
        &block_exporter,
        &[
            "--jar",
            &jar_string,
            "--blocks-json",
            &blocks_string,
            "--out-dir",
            &stage_assets_string,
        ],
        progress,
    )?;
    let missing_before_capture = missing_runtime_data(&stage)
        .into_iter()
        .filter(|rel| *rel != "config_packets.bin")
        .collect::<Vec<_>>();
    if !missing_before_capture.is_empty() {
        return Err(invalid_runtime(format!(
            "generated runtime data is incomplete before packet capture; missing {}",
            missing_before_capture.join(", ")
        )));
    }

    let capture = tools_dir.join("capture_config_packets.py");
    let config_out = stage.join("config_packets.bin");
    let config_string = config_out.to_string_lossy().into_owned();
    progress.stage(66, "Capturing Minecraft 1.21.1 protocol config packets...");
    run_python_script_with_progress(
        &capture,
        &[&jar_string, &config_string, "--accept-eula"],
        progress,
    )?;

    let missing = missing_runtime_data(&stage);
    if !missing.is_empty() {
        return Err(invalid_runtime(format!(
            "generated runtime data is incomplete; missing {}",
            missing.join(", ")
        )));
    }
    progress.stage(75, "Installing validated 1.21.1 runtime data...");
    move_runtime_output(&stage, root)?;
    // Client graphics/world facts are best-effort: move_runtime_output has
    // already relocated blocks_1211.json and datapacks/vanilla, so restage
    // the extractor inputs and let the world extractor cross-check biomes
    // against the freshly installed pack.
    progress.stage(79, "Generating client graphics and world facts...");
    let (minecraft_dirs, prism_instances_dirs) = client_facts_probe_dirs(cli, root);
    let facts_result = prepare_client_facts_stage(&stage, root).and_then(|()| {
        generate_client_facts_in_stage(
            cli,
            &runtime_cache,
            &stage,
            &minecraft_dirs,
            &prism_instances_dirs,
            &root.join("datapacks/vanilla"),
        )
    });
    if let Err(err) = facts_result {
        eprintln!("megu-installer: warning: client facts generation failed: {err}");
    }
    install_client_facts_artifacts(&stage, root);
    // The stage is installer-owned scratch space. Keep it on failure for
    // diagnostics, but remove it (and any abandoned stages from earlier
    // failed runs) once the validated outputs have moved into place.
    let _ = std::fs::remove_dir_all(&stage);
    prune_abandoned_data_stages(&runtime_cache);
    Ok(())
}

fn ensure_runtime_data_with_progress(
    cli: &Cli,
    root: &Path,
    progress: ProgressReporter,
) -> io::Result<bool> {
    progress.stage(5, "Checking existing Minecraft 1.21.1 runtime data...");
    let missing = missing_runtime_data(root);
    if missing.is_empty() {
        progress.stage(55, "Minecraft 1.21.1 runtime data is already up to date.");
        progress.stage(78, "Checking client graphics and world facts...");
        ensure_client_facts(cli, root);
        return Ok(false);
    }
    if cli.no_runtime_data {
        progress.stage(55, "Skipping runtime data (--no-runtime-data).");
        return Ok(false);
    }
    if !cli.accept_eula {
        if runtime_data_partially_present(root) {
            return Err(invalid_runtime(format!(
                "integrated-singleplayer runtime data at {} is incomplete (missing {}). Rerun with --accept-eula --download-vanilla-server (or --vanilla-server-jar <1.21.1-server.jar>) to repair/upgrade, or pass --no-runtime-data for multiplayer-only",
                root.display(),
                missing.join(", ")
            )));
        }
        return Err(invalid_runtime(format!(
            "integrated-singleplayer runtime data is missing ({}). Rerun with --accept-eula --download-vanilla-server (or --vanilla-server-jar <1.21.1-server.jar>), or pass --no-runtime-data for multiplayer-only",
            missing.join(", ")
        )));
    }
    generate_runtime_data(cli, root, progress)?;
    let remaining = missing_runtime_data(root);
    if remaining.is_empty() {
        Ok(true)
    } else {
        Err(invalid_runtime(format!(
            "runtime-data generation finished but validation still misses {}",
            remaining.join(", ")
        )))
    }
}

// ---------------------------------------------------------------------------
// Server extras, portable staging and the interactive install selector
// ---------------------------------------------------------------------------

/// Starter `server.properties` written only when the file is absent — an
/// existing operator file is never touched. Keys omitted here read as the
/// same defaults a vanilla dedicated server applies.
const SERVER_PROPERTIES_STARTER: &str = "# megu server.properties — starter file.\n\
# Edit and restart the server to apply. Keys not listed keep the vanilla\n\
# dedicated-server defaults.\n\
server-port=25565\n\
motd=Megu Server\n\
max-players=20\n\
online-mode=true\n\
white-list=false\n\
enforce-whitelist=false\n\
view-distance=10\n\
simulation-distance=10\n\
difficulty=easy\n\
gamemode=survival\n\
level-name=world\n\
level-seed=\n\
spawn-protection=16\n";

const START_SH: &str = "#!/bin/sh\nexec \"$(dirname \"$0\")/run.sh\" \"$@\"\n";
const START_BAT: &str = "@echo off\r\ncall \"%~dp0run.bat\" %*\r\n";
const PORTABLE_README: &str = "Megu portable install\n\
=======================\n\
\n\
This folder holds the megu binaries only — nothing was written outside it.\n\
\n\
  megu(.exe)              dedicated server (run.sh / run.bat launch it)\n\
  megu-client-gpu(.exe)   native wgpu client\n\
  megu-installer(.exe)    this installer; run it again for client/server setup\n\
  megu-bootstrapper.jar   optional launcher bootstrapper, when staged\n\
\n\
Accept the Minecraft EULA yourself (eula=true in eula.txt) before serving.\n";

#[cfg(unix)]
fn portable_mark_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
}

#[cfg(not(unix))]
fn portable_mark_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Same contract as the library's private `prepare_install_root`: no `..`
/// components, every existing component a real directory (never a symlink),
/// then create what is missing. Portable staging writes only inside `dir`.
fn portable_prepare_root(dir: &Path) -> io::Result<()> {
    installer::reject_traversal(dir)?;
    for ancestor in dir.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(invalid_runtime(format!(
                    "unsafe path component: {}",
                    ancestor.display()
                )))
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    std::fs::create_dir_all(dir)?;
    Ok(())
}

/// Copy `source` to `dest` only when the source is a real regular file and
/// the destination is not a planted symlink; staged copies get 0755.
fn portable_stage(source: &Path, dest: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(source) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(invalid_runtime(format!(
                "staged file is not a regular file: {}",
                source.display()
            )))
        }
        Ok(_) => {}
        Err(err) => return Err(err),
    }
    if let Ok(meta) = std::fs::symlink_metadata(dest) {
        if meta.file_type().is_symlink() {
            return Err(invalid_runtime(format!(
                "refusing to overwrite symlink: {}",
                dest.display()
            )));
        }
    }
    std::fs::copy(source, dest)?;
    portable_mark_executable(dest)
}

/// The file name a portable bundle stages a binary under. Windows keeps the
/// `.exe` suffix the shell and the launcher resolve, every other OS stages the
/// bare stem. One owner for the rule: the staging loop and the tests that pin
/// the bundle's contents derive the names from here instead of each spelling
/// out their own `cfg!(windows)`.
fn portable_staged_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_owned()
    }
}

/// `InstallMode::Portable`: stage the end-user binaries into the chosen
/// directory and nothing else — no launcher profiles, no runtime data.
fn install_portable(dir: &Path, cli: &Cli) -> io::Result<InstallReport> {
    portable_prepare_root(dir)?;
    let mut actions = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        let dest = dir.join(portable_staged_name("megu-installer"));
        portable_stage(&exe, &dest)?;
        actions.push(ReportEntry {
            path: dest,
            action: "staged",
        });
    }

    let staged = [
        ("megu", cli.server_bin.clone(), portable_staged_name("megu")),
        (
            "megu-client-gpu",
            cli.client_bin.clone(),
            portable_staged_name("megu-client-gpu"),
        ),
        (
            "megu-bootstrapper.jar",
            cli.bootstrap_jar.clone(),
            "megu-bootstrapper.jar".to_owned(),
        ),
    ];
    for (stem, explicit, dest_name) in staged {
        match auto_discover_sibling(&explicit, stem) {
            Some(source) => {
                let dest = dir.join(&dest_name);
                portable_stage(&source, &dest)?;
                actions.push(ReportEntry {
                    path: dest,
                    action: "staged",
                });
            }
            None => {
                eprintln!("[megu-installer] warning: {stem} not found next to the installer; portable bundle will lack it");
            }
        }
    }

    let readme = dir.join("README.txt");
    if std::fs::symlink_metadata(&readme)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(invalid_runtime(format!(
            "refusing to overwrite symlink: {}",
            readme.display()
        )));
    }
    megu_server_files::write_atomic(&readme, PORTABLE_README.as_bytes())?;
    actions.push(ReportEntry {
        path: readme,
        action: "created",
    });

    Ok(InstallReport {
        summary: format!("Staged portable Megu install into {}", dir.display()),
        actions,
    })
}

/// Server-install extras layered on `installer::install_server`: a starter
/// `server.properties` (created only when absent) and `start.sh`/`start.bat`
/// convenience wrappers around the canonical `run.sh`/`run.bat`.
fn stage_server_extras(dir: &Path) -> io::Result<Vec<ReportEntry>> {
    let mut actions = Vec::new();
    let props = dir.join("server.properties");
    if !props.exists() {
        megu_server_files::write_atomic(&props, SERVER_PROPERTIES_STARTER.as_bytes())?;
        actions.push(ReportEntry {
            path: props,
            action: "created",
        });
    } else {
        actions.push(ReportEntry {
            path: props,
            action: "kept",
        });
    }
    for (name, contents) in [("start.sh", START_SH), ("start.bat", START_BAT)] {
        let path = dir.join(name);
        if path.exists() {
            actions.push(ReportEntry {
                path,
                action: "kept",
            });
            continue;
        }
        if std::fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(invalid_runtime(format!(
                "refusing to overwrite symlink: {}",
                path.display()
            )));
        }
        megu_server_files::write_atomic(&path, contents.as_bytes())?;
        portable_mark_executable(&path)?;
        actions.push(ReportEntry {
            path,
            action: "created",
        });
    }
    Ok(actions)
}

// ------------------------------------------------------------- folder pick

/// Ask the OS for a directory with a zero-dependency native dialog:
/// zenity/kdialog on Linux, osascript on macOS, the WinForms
/// FolderBrowserDialog on Windows. Returns `None` when no picker is
/// available or the user cancels — the caller falls back to the terminal.
fn native_pick_directory(prompt: &str, default: &Path) -> Option<PathBuf> {
    let default_text = default.display().to_string();
    let _ = &default_text;
    #[cfg(target_os = "linux")]
    {
        // zenity first (widest coverage), then kdialog's getexistingdir.
        if let Ok(out) = std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                &format!("--filename={default_text}"),
                &format!("--title={prompt}"),
            ])
            .output()
        {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !picked.is_empty() {
                    return Some(PathBuf::from(picked));
                }
            }
        }
        if let Ok(out) = std::process::Command::new("kdialog")
            .args(["--getexistingdir", &default_text])
            .output()
        {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !picked.is_empty() {
                    return Some(PathBuf::from(picked));
                }
            }
        }
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        // An AppleScript string literal escapes exactly what a JSON string
        // does (`\"`, `\\`, the short control forms), so the prompt is quoted
        // with the crate's canonical escaper instead of a local one.
        let script = format!(
            "POSIX path of (choose folder with prompt {})",
            megu_server_files::json::quote(prompt)
        );
        if let Ok(out) = std::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
        {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                let picked = picked.trim_end_matches('/');
                if !picked.is_empty() {
                    return Some(PathBuf::from(picked));
                }
            }
        }
        return None;
    }
    #[cfg(windows)]
    {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = '{}'; $d.SelectedPath = '{}'; \
             if ($d.ShowDialog() -eq 'OK') {{ [Console]::Out.Write($d.SelectedPath) }}",
            prompt.replace('\'', "''"),
            default_text.replace('\'', "''")
        );
        for shell in ["powershell", "pwsh"] {
            if let Ok(out) = std::process::Command::new(shell)
                .args(["-NoProfile", "-STA", "-Command", &script])
                .output()
            {
                if out.status.success() {
                    let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !picked.is_empty() {
                        return Some(PathBuf::from(picked));
                    }
                }
            }
        }
        return None;
    }
    #[allow(unreachable_code)]
    {
        let _ = (prompt, default_text);
        None
    }
}

fn prompt_line(prompt: &str) -> io::Result<String> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

fn prompt_yes_no_default(prompt: &str, default: bool) -> io::Result<bool> {
    let suffix = if default { "[Y/n]" } else { "[y/N]" };
    loop {
        let answer = prompt_line(&format!("{prompt} {suffix}: "))?;
        match answer.to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("Please answer y or n."),
        }
    }
}

fn prompt_yes_no_default_yes(prompt: &str) -> io::Result<bool> {
    prompt_yes_no_default(prompt, true)
}

/// Interactive directory prompt: the native OS folder picker runs first;
/// when it is unavailable or cancelled the user types a path (empty input
/// keeps `default`). The result is validated like any `--dir` value.
fn prompt_directory(prompt: &str, default: &Path) -> io::Result<PathBuf> {
    if let Some(picked) = native_pick_directory(prompt, default) {
        return Ok(picked);
    }
    loop {
        let answer = prompt_line(&format!("{prompt} [{}]: ", default.display()))?;
        if answer.is_empty() {
            return Ok(default.to_path_buf());
        }
        if answer.contains('\0') {
            eprintln!("Path must not contain NUL bytes.");
            continue;
        }
        return Ok(PathBuf::from(answer));
    }
}

fn default_server_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("megu-server")
}

fn default_portable_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("megu-portable")
}

/// The NeoForge/Paper-style terminal selector shown for a bare
/// `megu-installer` run on an interactive terminal (and for the lone
/// `--interactive` flag). Returns the chosen [`Cli`] or `None` on quit.
fn run_interactive_selector() -> Result<Option<Cli>, String> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return Err("no interactive terminal available".into());
    }
    let base_cli = || Cli {
        command: Command::Client,
        minecraft_dir: None,
        instances_dir: None,
        dir: None,
        mc_version: TargetVersion::V1_21_1,
        client_bin: None,
        client_sha256: None,
        bootstrap_jar: None,
        server_bin: None,
        vanilla_server_jar: None,
        vanilla_client_jar: None,
        download_vanilla_server: false,
        accept_eula: false,
        no_runtime_data: false,
        no_profile: false,
        json: false,
        non_interactive: false,
        interactive: false,
        progress_events: false,
    };
    loop {
        println!("Megu Installer (Minecraft 1.21.1)");
        println!("  1) Install client    (Official Launcher)");
        println!("  2) Install client    (Prism Launcher)");
        println!("  3) Install server    (Dedicated server folder)");
        println!("  4) Portable bundle   (Single folder)");
        println!("  q) Quit");
        let choice = match prompt_line("Choice [1/2/3/4/q]: ") {
            Ok(line) => line,
            Err(err) => return Err(format!("cannot read selection: {err}")),
        };
        let mut cli = base_cli();
        match choice.as_str() {
            "1" | "client" => {
                let detected = installer::detect_minecraft_dir()
                    .unwrap_or_else(|_| PathBuf::from(".minecraft"));
                let dir = prompt_directory("Minecraft folder", &detected)
                    .map_err(|err| format!("cannot pick folder: {err}"))?;
                let accept = prompt_yes_no_default_yes(
                    "Accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download & generate required local 1.21.1 data (requires Python 3 + Java 21)?",
                )
                .map_err(|err| format!("cannot read EULA answer: {err}"))?;
                if !accept {
                    println!(
                        "Install cancelled: local 1.21.1 runtime data is required for singleplayer \
                         (use `megu-installer client --no-runtime-data` explicitly for multiplayer-only)."
                    );
                    return Ok(None);
                }
                // Accepting the detected default keeps auto-discovery and
                // the release-bundle auto-fetch enabled.
                if dir != detected {
                    cli.minecraft_dir = Some(dir);
                }
                cli.command = Command::Client;
                cli.accept_eula = true;
                cli.download_vanilla_server = true;
                cli.no_runtime_data = false;
            }
            "2" | "prism" => {
                let detected = installer::detect_prism_instances_dir()
                    .unwrap_or_else(|_| PathBuf::from("instances"));
                let dir = prompt_directory("Prism instances folder", &detected)
                    .map_err(|err| format!("cannot pick folder: {err}"))?;
                let accept = prompt_yes_no_default_yes(
                    "Accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download & generate required local 1.21.1 data (requires Python 3 + Java 21)?",
                )
                .map_err(|err| format!("cannot read EULA answer: {err}"))?;
                if !accept {
                    println!(
                        "Install cancelled: local 1.21.1 runtime data is required for singleplayer \
                         (use `megu-installer prism --no-runtime-data` explicitly for multiplayer-only)."
                    );
                    return Ok(None);
                }
                if dir != detected {
                    cli.instances_dir = Some(dir);
                }
                cli.command = Command::Prism;
                cli.accept_eula = true;
                cli.download_vanilla_server = true;
                cli.no_runtime_data = false;
            }
            "3" | "server" => {
                let dir = prompt_directory("Server folder", &default_server_dir())
                    .map_err(|err| format!("cannot pick folder: {err}"))?;
                let accept = prompt_yes_no_default_yes(
                    "Accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download & generate required 1.21.1 server data (requires Python 3 + Java 21)?",
                )
                .map_err(|err| format!("cannot read EULA answer: {err}"))?;
                if !accept {
                    println!("Install cancelled: Minecraft 1.21.1 runtime data is required.");
                    return Ok(None);
                }
                cli.command = Command::Server;
                cli.dir = Some(dir);
                cli.accept_eula = true;
                cli.download_vanilla_server = true;
                cli.no_runtime_data = false;
            }
            "4" | "portable" => {
                let dir = prompt_directory("Portable folder", &default_portable_dir())
                    .map_err(|err| format!("cannot pick folder: {err}"))?;
                cli.command = Command::Portable;
                cli.dir = Some(dir);
            }
            "q" | "quit" | "" => return Ok(None),
            other => {
                println!("Unknown choice {other:?}; pick 1, 2, 3, 4, or q.");
                continue;
            }
        }
        return Ok(Some(cli));
    }
}

enum GuiOutcome {
    /// The GUI already ran the install inline with its live progress bar.
    Handled(ExitCode),
    /// A fallback dialog (zenity/kdialog/osascript) returned a selection for Rust to run.
    RunCli(Box<Cli>),
    /// The user cancelled the dialog.
    Cancelled,
}

fn gui_completion_message(cli: &Cli) -> String {
    match cli.command {
        Command::Uninstall => format!(
            "Uninstalled Megu for Minecraft {}.",
            cli.mc_version.id()
        ),
        Command::Client => format!(
            "Installed Megu for Minecraft {}.\n\nOpen the Minecraft Launcher (close and reopen it \
             if already open), pick the version \"Megu ({})\" and press Play.",
            cli.mc_version.id(),
            cli.mc_version.id()
        ),
        Command::Prism => format!(
            "Installed Megu for Minecraft {}.\n\nOpen Prism Launcher, pick the instance \
             \"{}\" and press Launch.",
            cli.mc_version.id(),
            installer::prism_instance_name(cli.mc_version)
        ),
        _ => format!(
            "Installed Megu ({}) for Minecraft {}.",
            cli.command.name(),
            cli.mc_version.id()
        ),
    }
}

#[cfg(target_os = "linux")]
fn run_with_zenity_progress(cli: &Cli) -> Option<Result<(), String>> {
    use std::io::{BufRead, Write};
    let exe = std::env::current_exe().ok()?;
    let mut args = vec![cli.command.name().to_owned()];
    match cli.command {
        Command::Client | Command::Uninstall => {
            if let Some(dir) = &cli.minecraft_dir {
                args.push("--minecraft-dir".to_owned());
                args.push(dir.display().to_string());
            }
        }
        Command::Prism => {
            if let Some(dir) = &cli.instances_dir {
                args.push("--instances-dir".to_owned());
                args.push(dir.display().to_string());
            }
        }
        Command::Server | Command::Portable => {
            if let Some(dir) = &cli.dir {
                args.push("--dir".to_owned());
                args.push(dir.display().to_string());
            }
        }
    }
    if cli.accept_eula {
        args.push("--accept-eula".to_owned());
    }
    if cli.download_vanilla_server {
        args.push("--download-vanilla-server".to_owned());
    }
    if cli.no_runtime_data {
        args.push("--no-runtime-data".to_owned());
    }
    args.push("--progress-events".to_owned());

    let mut zenity = std::process::Command::new("zenity")
        .args([
            "--progress",
            "--title=Megu Installer — Minecraft 1.21.1",
            "--text=Starting Megu 1.21.1 installation...",
            "--percentage=0",
            "--auto-close",
            "--width=480",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut z_in = zenity.stdin.take();
    let mut child = match std::process::Command::new(&exe)
        .args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            drop(z_in);
            let _ = zenity.kill();
            let _ = zenity.wait();
            return Some(Err(err.to_string()));
        }
    };
    let stderr_handle = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            let mut last = String::new();
            for line in io::BufReader::new(stderr).lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    last = trimmed.to_owned();
                }
            }
            last
        })
    });
    if let Some(stdout) = child.stdout.take() {
        for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix(PROGRESS_EVENT_PREFIX) {
                if let Some((pct, msg)) = rest.split_once('|') {
                    if let Some(stdin) = z_in.as_mut() {
                        if writeln!(stdin, "{pct}\n# {msg}").is_err() || stdin.flush().is_err() {
                            // User cancelled the zenity progress dialog.
                            let _ = child.kill();
                            break;
                        }
                    }
                }
            }
        }
    }
    let status = child.wait();
    if let Some(mut stdin) = z_in {
        let _ = writeln!(stdin, "100");
        let _ = stdin.flush();
    }
    let _ = zenity.wait();
    let last_err = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    match status {
        Ok(st) if st.success() => Some(Ok(())),
        Ok(st) => Some(Err(if last_err.is_empty() {
            format!("installer exited with status {st}")
        } else {
            last_err
        })),
        Err(err) => Some(Err(err.to_string())),
    }
}

fn finish_gui_run(cli: &Cli) -> ExitCode {
    #[cfg(target_os = "linux")]
    let run_result: Result<(), String> = match run_with_zenity_progress(cli) {
        Some(res) => res,
        None => run(cli).map_err(|err| err.to_string()),
    };
    #[cfg(not(target_os = "linux"))]
    let run_result: Result<(), String> = run(cli).map_err(|err| err.to_string());

    match run_result {
        Ok(()) => {
            show_gui_message("Megu Installer", &gui_completion_message(cli), false);
            ExitCode::SUCCESS
        }
        Err(err) => {
            show_gui_message("Megu Installer — Error", &format!("Install failed:\n\n{err}"), true);
            eprintln!("megu-installer: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Bare-invocation flow on a real terminal: GUI first where the platform
/// has one, then the text selector, then the historical silent client
/// default for non-interactive callers.
fn run_empty_args() -> ExitCode {
    if should_autolaunch_gui() {
        match launch_gui_dialog() {
            Ok(GuiOutcome::Handled(code)) => return code,
            Ok(GuiOutcome::RunCli(cli)) => return finish_gui_run(&cli),
            Ok(GuiOutcome::Cancelled) => return ExitCode::SUCCESS,
            Err(_) => {
                // No GUI toolkit: fall through to the terminal selector.
            }
        }
    }
    let interactive_allowed = std::env::var_os("MEGU_HEADLESS").is_none()
        && std::env::var_os("MEGU_NO_INTERACTIVE").is_none()
        && std::env::var_os("CI").is_none();
    if interactive_allowed {
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() {
            match run_interactive_selector() {
                Ok(Some(cli)) => match run(&cli) {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(err) => {
                        eprintln!("megu-installer: {err}");
                        return ExitCode::FAILURE;
                    }
                },
                Ok(None) => return ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("megu-installer: {err}");
                    return ExitCode::from(2);
                }
            }
        }
    }
    // Non-interactive fallback: the historical default client install.
    let cli = match parse(&[]) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("megu-installer: {err}");
            return ExitCode::from(2);
        }
    };
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("megu-installer: {err}");
            ExitCode::FAILURE
        }
    }
}

fn auto_fetch_network_enabled(allow_auto_fetch: bool) -> bool {
    allow_auto_fetch
        && std::env::var_os("MEGU_NO_AUTO_FETCH").is_none()
        && std::env::var_os("MEGU_OFFLINE").is_none()
}

fn run(cli: &Cli) -> std::io::Result<()> {
    run_with_auto_fetch(cli, true)
}

fn run_with_auto_fetch(cli: &Cli, allow_auto_fetch: bool) -> std::io::Result<()> {
    debug_assert!(!(cli.interactive && cli.non_interactive));
    let progress = ProgressReporter::new(cli.progress_events);
    progress.stage(0, "Starting Megu 1.21.1 installation...");
    match cli.command {
        Command::Client => {
            let mc_dir = match &cli.minecraft_dir {
                Some(dir) => dir.clone(),
                None => installer::detect_minecraft_dir()?,
            };
            progress.log(&format!("Target launcher folder: {}", mc_dir.display()));
            ensure_runtime_data_with_progress(cli, &mc_dir, progress)?;
            let mut bootstrap_jar =
                auto_discover_sibling(&cli.bootstrap_jar, "megu-bootstrapper.jar");
            let mut client_bin = auto_discover_sibling(&cli.client_bin, "megu-client-gpu");
            // Holds the per-run download scratch directory; it must outlive the
            // install below so the staged JAR and client binary are copied out
            // of it before its `Drop` deletes it.
            let mut fetched = None;
            let needs_fetch = should_auto_fetch_release_bundle(
                cli.no_profile,
                bootstrap_jar.is_some(),
                client_bin.is_some(),
            );
            if needs_fetch {
                fetched =
                    auto_fetch_release_bundle_with_progress(&mc_dir, allow_auto_fetch, progress);
                if let Some(bundle) = &fetched {
                    let dirs = vec![bundle.bundle_dir.clone()];
                    if bootstrap_jar.is_none() {
                        bootstrap_jar = auto_discover_sibling_in(
                            &cli.bootstrap_jar,
                            "megu-bootstrapper.jar",
                            &dirs,
                        );
                    }
                    if client_bin.is_none() {
                        client_bin =
                            auto_discover_sibling_in(&cli.client_bin, "megu-client-gpu", &dirs);
                    }
                } else if auto_fetch_network_enabled(allow_auto_fetch)
                    && (cli.progress_events || cli.download_vanilla_server)
                {
                    return Err(io::Error::other(
                        "failed to download and verify the Megu release bundle from GitHub Releases; \
                         check network access (curl/wget) or pass --client-bin and --bootstrap-jar explicitly",
                    ));
                }
            }
            if !cli.no_profile {
                progress.stage(95, "Staging native client and server binaries...");
                if let Some(ref src_client) = client_bin {
                    client_bin = Some(stage_into_mc_bin_dir(&mc_dir, src_client)?);
                }
            }
            let options = ClientInstallOptions {
                mc_version: cli.mc_version,
                bootstrap_jar,
                client_bin,
                client_sha256: cli.client_sha256.clone(),
            };
            progress.stage(98, "Registering Minecraft Launcher profile...");
            let report = installer::install_client(
                &mc_dir,
                &options,
                !cli.no_profile,
                &installer::iso_utc_now(),
            )?;
            drop(fetched);
            prune_legacy_bundle_caches(&mc_dir);
            progress.stage(100, "Installation complete!");
            emit(cli, &mc_dir.display().to_string(), &report);
            Ok(())
        }
        Command::Prism => {
            let instances = match &cli.instances_dir {
                Some(dir) => dir.clone(),
                None => installer::detect_prism_instances_dir()?,
            };
            let runtime_root = instances
                .join(installer::prism_instance_name(cli.mc_version))
                .join(".minecraft");
            ensure_runtime_data_with_progress(cli, &runtime_root, progress)?;
            let mut bootstrap_jar =
                auto_discover_sibling(&cli.bootstrap_jar, "megu-bootstrapper.jar");
            let mut client_bin = auto_discover_sibling(&cli.client_bin, "megu-client-gpu");
            // Held past `install_prism`, exactly like the client lane: the
            // instance copies the JAR and the native client before the scratch
            // directory disappears.
            let mut fetched = None;
            let needs_fetch = should_auto_fetch_release_bundle(
                cli.no_profile,
                bootstrap_jar.is_some(),
                client_bin.is_some(),
            );
            if needs_fetch {
                fetched = auto_fetch_release_bundle_with_progress(
                    &instances,
                    allow_auto_fetch,
                    progress,
                );
                if let Some(bundle) = &fetched {
                    let dirs = vec![bundle.bundle_dir.clone()];
                    if bootstrap_jar.is_none() {
                        bootstrap_jar = auto_discover_sibling_in(
                            &cli.bootstrap_jar,
                            "megu-bootstrapper.jar",
                            &dirs,
                        );
                    }
                    if client_bin.is_none() {
                        client_bin =
                            auto_discover_sibling_in(&cli.client_bin, "megu-client-gpu", &dirs);
                    }
                } else if auto_fetch_network_enabled(allow_auto_fetch)
                    && (cli.progress_events || cli.download_vanilla_server)
                {
                    return Err(io::Error::other(
                        "failed to download and verify the Megu release bundle from GitHub Releases; \
                         check network access (curl/wget) or pass --client-bin and --bootstrap-jar explicitly",
                    ));
                }
            }
            // Mirror the client lane: pin the native client to a copy inside the
            // instance, so cleaning `Downloads` never breaks the Prism instance.
            if !cli.no_profile {
                progress.stage(95, "Staging native client and server binaries...");
                if let Some(ref src_client) = client_bin {
                    client_bin = Some(stage_into_mc_bin_dir(&runtime_root, src_client)?);
                }
            }
            let options = ClientInstallOptions {
                mc_version: cli.mc_version,
                bootstrap_jar,
                client_bin,
                client_sha256: cli.client_sha256.clone(),
            };
            progress.stage(98, "Creating Prism Launcher instance...");
            let report = installer::install_prism(&instances, &options)?;
            drop(fetched);
            prune_legacy_bundle_caches(&instances);
            progress.stage(100, "Installation complete!");
            emit(cli, &instances.display().to_string(), &report);
            Ok(())
        }
        Command::Server => {
            let dir = cli.dir.clone().unwrap_or_default();
            ensure_runtime_data_with_progress(cli, &dir, progress)?;
            progress.stage(88, "Creating dedicated server files and launch scripts...");
            let options = ServerInstallOptions {
                mc_version: cli.mc_version,
                server_bin: auto_discover_sibling(&cli.server_bin, "megu"),
            };
            let mut report = installer::install_server(&dir, &options)?;
            report
                .actions
                .extend(stage_server_extras(&dir)?);
            progress.stage(100, "Installation complete!");
            emit(cli, &dir.display().to_string(), &report);
            if !cli.json {
                println!("Next steps:");
                println!("  1. Review eula.txt and set eula=true to accept the Minecraft EULA.");
                println!("  2. Tune server.properties (an existing file is never overwritten).");
                println!("  3. Start the server with ./start.sh (Linux/macOS) or start.bat (Windows).");
            }
            Ok(())
        }
        Command::Portable => {
            let dir = cli.dir.clone().unwrap_or_default();
            progress.stage(40, "Staging portable Megu binaries...");
            let report = install_portable(&dir, cli)?;
            progress.stage(100, "Portable bundle ready!");
            emit(cli, &dir.display().to_string(), &report);
            if !cli.json {
                println!("Portable install ready in {}", dir.display());
                println!("  Run ./megu (server), ./megu-client-gpu (client) or ./megu-installer again here.");
            }
            Ok(())
        }
        Command::Uninstall => {
            let mc_dir = match &cli.minecraft_dir {
                Some(dir) => dir.clone(),
                None => installer::detect_minecraft_dir()?,
            };
            progress.stage(50, "Removing Megu 1.21.1 launcher profile...");
            let report = installer::uninstall_client(
                &mc_dir,
                cli.mc_version,
                !cli.no_profile,
                &installer::iso_utc_now(),
            )?;
            progress.stage(100, "Uninstall complete!");
            emit(cli, &mc_dir.display().to_string(), &report);
            Ok(())
        }
    }
}

fn parse_gui_selection(raw: &str) -> Result<Option<Cli>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "CANCEL" {
        return Ok(None);
    }
    let (base, accept_eula, no_runtime_data) = match trimmed.rsplit_once('|') {
        Some((head, "0")) => (head, false, false),
        Some((head, "1")) => (head, true, false),
        Some((head, "mp")) => (head, false, true),
        _ => (trimmed, false, false),
    };
    let mut parts = base.splitn(3, '|');
    let mode = parts.next().unwrap_or("client").trim();
    let ver_str = parts.next().unwrap_or("1.21.1").trim();
    let target_dir = parts.next().unwrap_or("").trim();
    let mc_version = parse_installer_mc_version(ver_str)?;
    let path_opt = if target_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(target_dir))
    };
    let cli = match mode {
        "client" => Cli {
            command: Command::Client,
            minecraft_dir: path_opt,
            instances_dir: None,
            dir: None,
            mc_version,
            client_bin: None,
            client_sha256: None,
            bootstrap_jar: None,
            server_bin: None,
            vanilla_server_jar: None,
            vanilla_client_jar: None,
            download_vanilla_server: accept_eula,
            accept_eula,
            no_runtime_data,
            no_profile: false,
            json: false,
            non_interactive: false,
            interactive: false,
            progress_events: false,
        },
        "prism" => Cli {
            command: Command::Prism,
            minecraft_dir: None,
            instances_dir: path_opt,
            dir: None,
            mc_version,
            client_bin: None,
            client_sha256: None,
            bootstrap_jar: None,
            server_bin: None,
            vanilla_server_jar: None,
            vanilla_client_jar: None,
            download_vanilla_server: accept_eula,
            accept_eula,
            no_runtime_data,
            no_profile: false,
            json: false,
            non_interactive: false,
            interactive: false,
            progress_events: false,
        },
        "server" => Cli {
            command: Command::Server,
            minecraft_dir: None,
            instances_dir: None,
            dir: Some(path_opt.unwrap_or_else(|| PathBuf::from("./megu-server"))),
            mc_version,
            client_bin: None,
            client_sha256: None,
            bootstrap_jar: None,
            server_bin: None,
            vanilla_server_jar: None,
            vanilla_client_jar: None,
            download_vanilla_server: accept_eula,
            accept_eula,
            no_runtime_data,
            no_profile: false,
            json: false,
            non_interactive: false,
            interactive: false,
            progress_events: false,
        },
        "portable" => Cli {
            command: Command::Portable,
            minecraft_dir: None,
            instances_dir: None,
            dir: Some(path_opt.unwrap_or_else(|| PathBuf::from("./megu-portable"))),
            mc_version,
            client_bin: None,
            client_sha256: None,
            bootstrap_jar: None,
            server_bin: None,
            vanilla_server_jar: None,
            vanilla_client_jar: None,
            download_vanilla_server: false,
            accept_eula: false,
            no_runtime_data: false,
            no_profile: false,
            json: false,
            non_interactive: false,
            interactive: false,
            progress_events: false,
        },
        "uninstall" => Cli {
            command: Command::Uninstall,
            minecraft_dir: path_opt,
            instances_dir: None,
            dir: None,
            mc_version,
            client_bin: None,
            client_sha256: None,
            bootstrap_jar: None,
            server_bin: None,
            vanilla_server_jar: None,
            vanilla_client_jar: None,
            download_vanilla_server: accept_eula,
            accept_eula,
            no_runtime_data,
            no_profile: false,
            json: false,
            non_interactive: false,
            interactive: false,
            progress_events: false,
        },
        other => return Err(format!("unknown GUI mode: {other}")),
    };
    Ok(Some(cli))
}

fn parse_gui_outcome(raw: &str) -> Result<GuiOutcome, String> {
    let last_line = raw
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if last_line == "GUI_HANDLED|0" {
        return Ok(GuiOutcome::Handled(ExitCode::SUCCESS));
    }
    if last_line.starts_with("GUI_HANDLED|") {
        return Ok(GuiOutcome::Handled(ExitCode::FAILURE));
    }
    match parse_gui_selection(last_line)? {
        Some(cli) => Ok(GuiOutcome::RunCli(Box::new(cli))),
        None => Ok(GuiOutcome::Cancelled),
    }
}

const TKINTER_GUI_SCRIPT: &str = r#"
import queue, subprocess, sys, threading, tkinter as tk
from tkinter import ttk, filedialog, messagebox

mc_dir, prism_dir, srv_dir, portable_dir, installer_exe = (
    sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
)
root = tk.Tk()
root.title("Megu Installer — Minecraft 1.21.1")
root.resizable(True, True)

pad = {"padx": 14, "pady": 5}
ttk.Label(root, text="Megu Installer", font=("Sans", 13, "bold")).pack(anchor="w", padx=14, pady=(12, 0))
ttk.Label(root, text="Minecraft 1.21.1").pack(anchor="w", padx=14, pady=(0, 4))

mode_var = tk.StringVar(value="client")
dir_var = tk.StringVar(value=mc_dir)
# Required for client/prism/server: singleplayer runtime data is mandatory and
# needs explicit Minecraft EULA acceptance before the Install button unlocks.
eula_var = tk.BooleanVar(value=False)

modes = [
    ("Install Megu 1.21.1 — Official Launcher", "client"),
    ("Install Megu 1.21.1 — Prism Launcher", "prism"),
    ("Install Megu 1.21.1 — Dedicated Server", "server"),
    ("Portable bundle", "portable"),
    ("Uninstall", "uninstall"),
]
frame_m = ttk.LabelFrame(root, text="Install Mode", padding=(10, 6))
frame_m.pack(fill="x", **pad)
mode_buttons = []
for label, val in modes:
    rb = ttk.Radiobutton(frame_m, text=label, variable=mode_var, value=val)
    rb.pack(anchor="w", pady=1)
    mode_buttons.append(rb)

frame_d = ttk.LabelFrame(root, text="Install Folder", padding=(10, 6))
frame_d.pack(fill="x", **pad)
entry_dir = ttk.Entry(frame_d, textvariable=dir_var, width=48)
entry_dir.pack(side="left", fill="x", expand=True)
def browse():
    p = filedialog.askdirectory(initialdir=dir_var.get() or ".")
    if p:
        dir_var.set(p)
btn_browse = ttk.Button(frame_d, text="Browse...", command=browse)
btn_browse.pack(side="left", padx=(6, 0))

frame_req = ttk.LabelFrame(root, text="Required — Minecraft 1.21.1 Runtime Data", padding=(10, 6))
frame_req.pack(fill="x", **pad)
chk_eula = ttk.Checkbutton(
    frame_req,
    text="I accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download &\n"
         "generate required local 1.21.1 game data (requires Python 3 + Java 21)",
    variable=eula_var,
)
chk_eula.pack(anchor="w", pady=1)

frame_b = ttk.Frame(root)
frame_b.pack(side="bottom", fill="x", padx=14, pady=(6, 12))
btn_cancel = ttk.Button(frame_b, text="Cancel")
btn_cancel.pack(side="right", padx=(6, 0))
btn_install = ttk.Button(frame_b, text="Install")
btn_install.pack(side="right")

frame_p = ttk.LabelFrame(root, text="Progress", padding=(10, 6))
frame_p.pack(fill="both", expand=True, **pad)
row_status = ttk.Frame(frame_p)
row_status.pack(fill="x")
status_var = tk.StringVar(value="Accept the Minecraft EULA above to install.")
pct_var = tk.StringVar(value="0%")
ttk.Label(row_status, textvariable=status_var).pack(side="left", anchor="w")
ttk.Label(row_status, textvariable=pct_var, width=5, anchor="e").pack(side="right")

progress_var = tk.DoubleVar(value=0.0)
progress_bar = ttk.Progressbar(
    frame_p, orient="horizontal", mode="determinate", maximum=100.0, variable=progress_var
)
progress_bar.pack(fill="x", pady=(4, 6))

log_wrap = ttk.Frame(frame_p)
log_wrap.pack(fill="both", expand=True)
log_text = tk.Text(log_wrap, height=4, state="disabled", wrap="word", font=("TkFixedFont", 8))
log_scroll = ttk.Scrollbar(log_wrap, orient="vertical", command=log_text.yview)
log_text.configure(yscrollcommand=log_scroll.set)
log_text.pack(side="left", fill="both", expand=True)
log_scroll.pack(side="right", fill="y")

def append_log(line):
    log_text.configure(state="normal")
    log_text.insert("end", line + "\n")
    log_text.see("end")
    log_text.configure(state="disabled")

result = ["CANCEL"]
state = {"proc": None, "running": False, "q": queue.Queue(), "last_err": ""}

def needs_eula():
    return mode_var.get() in ("client", "prism", "server")

def update_controls():
    if state["running"]:
        for rb in mode_buttons:
            rb.configure(state="disabled")
        entry_dir.configure(state="disabled")
        btn_browse.configure(state="disabled")
        chk_eula.configure(state="disabled")
        btn_install.configure(state="disabled")
        return
    for rb in mode_buttons:
        rb.configure(state="normal")
    entry_dir.configure(state="normal")
    btn_browse.configure(state="normal")
    req = needs_eula()
    chk_eula.configure(state="normal" if req else "disabled")
    ready = (not req) or eula_var.get()
    btn_install.configure(state="normal" if ready else "disabled")
    if progress_var.get() == 0.0:
        status_var.set(
            "Ready to install." if ready else "Accept the Minecraft EULA above to install."
        )

def on_mode_change():
    m = mode_var.get()
    if m in ("client", "uninstall"):
        dir_var.set(mc_dir)
    elif m == "prism":
        dir_var.set(prism_dir)
    elif m == "server":
        dir_var.set(srv_dir)
    elif m == "portable":
        dir_var.set(portable_dir)
    update_controls()

for rb in mode_buttons:
    rb.configure(command=on_mode_change)
chk_eula.configure(command=update_controls)

def completion_text(m, target):
    folder = f"\n\nInstall folder: {target}" if target else ""
    if m == "uninstall":
        return f"Uninstalled Megu for Minecraft 1.21.1.{folder}"
    if m == "client":
        return (
            f"Installed Megu for Minecraft 1.21.1.{folder}\n\n"
            "Open the Minecraft Launcher (close and reopen it if it is already open), "
            'pick the version "Megu (1.21.1)" and press Play.'
        )
    if m == "prism":
        return (
            f"Installed Megu for Minecraft 1.21.1.{folder}\n\n"
            'Open Prism Launcher, pick the instance "Megu-1.21.1" and press Launch.'
        )
    return f"Installed Megu ({m}) for Minecraft 1.21.1.{folder}"

def poll_install():
    q = state["q"]
    done_code = None
    while True:
        try:
            kind, payload = q.get_nowait()
        except queue.Empty:
            break
        if kind == "line":
            line = payload
            if line.startswith("@@MEGU_PROGRESS|"):
                parts = line.split("|", 2)
                if len(parts) == 3:
                    try:
                        pct = max(0, min(100, int(parts[1])))
                    except ValueError:
                        pct = int(progress_var.get())
                    progress_var.set(float(pct))
                    pct_var.set(f"{pct}%")
                    status_var.set(parts[2])
                    append_log(f"[{pct}%] {parts[2]}")
            elif line.startswith("@@MEGU_LOG|"):
                append_log(line[len("@@MEGU_LOG|"):])
            else:
                append_log(line)
                if line.startswith("megu-installer:"):
                    state["last_err"] = line[len("megu-installer:"):].strip()
                elif line.strip():
                    state["last_err"] = line.strip()
        elif kind == "done":
            done_code = payload
    if done_code is not None:
        state["running"] = False
        state["proc"] = None
        m = mode_var.get()
        if done_code == 0:
            progress_var.set(100.0)
            pct_var.set("100%")
            status_var.set("Installation complete!")
            result[0] = "GUI_HANDLED|0"
            btn_cancel.configure(text="Close")
            btn_install.configure(text="Installed", state="disabled")
            messagebox.showinfo("Megu Installer", completion_text(m, dir_var.get().strip()))
            root.destroy()
            return
        else:
            status_var.set("Install failed.")
            result[0] = "GUI_HANDLED|1"
            btn_install.configure(text="Retry")
            update_controls()
            err_msg = state["last_err"] or f"Installer exited with code {done_code}."
            messagebox.showerror("Megu Installer — Error", f"Install failed:\n\n{err_msg}")
            return
    if state["running"]:
        root.after(50, poll_install)

def do_install():
    if state["running"]:
        return
    m = mode_var.get()
    if needs_eula() and not eula_var.get():
        messagebox.showerror(
            "Megu Installer",
            "Local 1.21.1 runtime data is required. Accept the Minecraft EULA to continue.",
        )
        return
    target = dir_var.get().strip()
    cmd = [installer_exe, m]
    if target:
        if m in ("client", "uninstall"):
            cmd += ["--minecraft-dir", target]
        elif m == "prism":
            cmd += ["--instances-dir", target]
        else:
            cmd += ["--dir", target]
    if m in ("client", "prism", "server"):
        cmd += ["--accept-eula", "--download-vanilla-server"]
    cmd += ["--progress-events"]

    log_text.configure(state="normal")
    log_text.delete("1.0", "end")
    log_text.configure(state="disabled")
    progress_var.set(2.0)
    pct_var.set("2%")
    status_var.set("Starting Megu 1.21.1 installation...")
    state["last_err"] = ""
    state["running"] = True
    btn_install.configure(text="Installing...")
    update_controls()

    def worker():
        try:
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
            )
            state["proc"] = proc
            if proc.stdout is not None:
                for raw in proc.stdout:
                    state["q"].put(("line", raw.rstrip("\r\n")))
            rc = proc.wait()
            state["q"].put(("done", rc))
        except Exception as exc:
            state["q"].put(("line", f"megu-installer: {exc}"))
            state["q"].put(("done", 1))

    threading.Thread(target=worker, daemon=True).start()
    root.after(50, poll_install)

def do_cancel():
    proc = state["proc"]
    if proc is not None and proc.poll() is None:
        try:
            proc.terminate()
        except Exception:
            pass
    root.destroy()

root.protocol("WM_DELETE_WINDOW", do_cancel)
btn_cancel.configure(command=do_cancel)
btn_install.configure(command=do_install)

update_controls()
root.update_idletasks()
req_w = max(580, root.winfo_reqwidth() + 24)
req_h = max(620, root.winfo_reqheight() + 16)
root.minsize(req_w, req_h)
root.geometry(f"{req_w}x{req_h}")
root.mainloop()
print(result[0])
"#;

const POWERSHELL_GUI_SCRIPT: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$mcDir = $args[0]; $prismDir = $args[1]; $srvDir = $args[2]; $portableDir = $args[3]; $installerExe = $args[4]

function Quote-WinArg([string]$Arg) {
    if ($Arg -eq "") { return '""' }
    if ($Arg -notmatch '[\s"]') { return $Arg }
    $escaped = $Arg -replace '(\\*)"', '$1$1\"'
    $escaped = $escaped -replace '(\\+)$', '$1$1'
    return '"' + $escaped + '"'
}

$form = New-Object System.Windows.Forms.Form
$form.Text = "Megu Installer — Minecraft 1.21.1"
$form.ClientSize = New-Object System.Drawing.Size(544, 530)
$form.StartPosition = "CenterScreen"
$form.FormBorderStyle = "FixedDialog"
$form.MaximizeBox = $false

$lbl = New-Object System.Windows.Forms.Label
$lbl.Text = "Megu Installer"
$lbl.Font = New-Object System.Drawing.Font("Segoe UI", 12, [System.Drawing.FontStyle]::Bold)
$lbl.Location = New-Object System.Drawing.Point(16, 10)
$lbl.AutoSize = $true
$form.Controls.Add($lbl)

$lblSub = New-Object System.Windows.Forms.Label
$lblSub.Text = "Minecraft 1.21.1"
$lblSub.Location = New-Object System.Drawing.Point(18, 34)
$lblSub.AutoSize = $true
$form.Controls.Add($lblSub)

$grpMode = New-Object System.Windows.Forms.GroupBox
$grpMode.Text = "Install Mode"
$grpMode.Location = New-Object System.Drawing.Point(16, 56)
$grpMode.Size = New-Object System.Drawing.Size(512, 144)
$form.Controls.Add($grpMode)

$rbClient = New-Object System.Windows.Forms.RadioButton
$rbClient.Text = "Install Megu 1.21.1 — Official Launcher"
$rbClient.Location = New-Object System.Drawing.Point(12, 20)
$rbClient.AutoSize = $true; $rbClient.Checked = $true
$grpMode.Controls.Add($rbClient)

$rbPrism = New-Object System.Windows.Forms.RadioButton
$rbPrism.Text = "Install Megu 1.21.1 — Prism Launcher"
$rbPrism.Location = New-Object System.Drawing.Point(12, 44)
$rbPrism.AutoSize = $true
$grpMode.Controls.Add($rbPrism)

$rbServer = New-Object System.Windows.Forms.RadioButton
$rbServer.Text = "Install Megu 1.21.1 — Dedicated Server"
$rbServer.Location = New-Object System.Drawing.Point(12, 68)
$rbServer.AutoSize = $true
$grpMode.Controls.Add($rbServer)

$rbPortable = New-Object System.Windows.Forms.RadioButton
$rbPortable.Text = "Portable bundle"
$rbPortable.Location = New-Object System.Drawing.Point(12, 92)
$rbPortable.AutoSize = $true
$grpMode.Controls.Add($rbPortable)

$rbUninstall = New-Object System.Windows.Forms.RadioButton
$rbUninstall.Text = "Uninstall"
$rbUninstall.Location = New-Object System.Drawing.Point(12, 116)
$rbUninstall.AutoSize = $true
$grpMode.Controls.Add($rbUninstall)

$grpDir = New-Object System.Windows.Forms.GroupBox
$grpDir.Text = "Install Folder"
$grpDir.Location = New-Object System.Drawing.Point(16, 206)
$grpDir.Size = New-Object System.Drawing.Size(512, 52)
$form.Controls.Add($grpDir)

$txtDir = New-Object System.Windows.Forms.TextBox
$txtDir.Location = New-Object System.Drawing.Point(12, 20)
$txtDir.Width = 402
$txtDir.Text = $mcDir
$grpDir.Controls.Add($txtDir)

$btnBrowse = New-Object System.Windows.Forms.Button
$btnBrowse.Text = "Browse..."
$btnBrowse.Location = New-Object System.Drawing.Point(420, 18)
$btnBrowse.Width = 80
$btnBrowse.Add_Click({
    $fbd = New-Object System.Windows.Forms.FolderBrowserDialog
    $fbd.SelectedPath = $txtDir.Text
    if ($fbd.ShowDialog() -eq "OK") { $txtDir.Text = $fbd.SelectedPath }
})
$grpDir.Controls.Add($btnBrowse)

# Required for client/prism/server: singleplayer runtime data is mandatory and
# needs explicit Minecraft EULA acceptance before Install unlocks.
$grpReq = New-Object System.Windows.Forms.GroupBox
$grpReq.Text = "Required — Minecraft 1.21.1 Runtime Data"
$grpReq.Location = New-Object System.Drawing.Point(16, 264)
$grpReq.Size = New-Object System.Drawing.Size(512, 62)
$form.Controls.Add($grpReq)

$chkEula = New-Object System.Windows.Forms.CheckBox
$chkEula.Text = "I accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download & generate required local 1.21.1 game data (requires Python 3 + Java 21)"
$chkEula.Location = New-Object System.Drawing.Point(12, 18)
$chkEula.Size = New-Object System.Drawing.Size(488, 38)
$chkEula.AutoSize = $false
$grpReq.Controls.Add($chkEula)

$grpProg = New-Object System.Windows.Forms.GroupBox
$grpProg.Text = "Progress"
$grpProg.Location = New-Object System.Drawing.Point(16, 332)
$grpProg.Size = New-Object System.Drawing.Size(512, 140)
$form.Controls.Add($grpProg)

$lblStatus = New-Object System.Windows.Forms.Label
$lblStatus.Text = "Accept the Minecraft EULA above to install."
$lblStatus.Location = New-Object System.Drawing.Point(12, 20)
$lblStatus.Size = New-Object System.Drawing.Size(430, 18)
$grpProg.Controls.Add($lblStatus)

$lblPct = New-Object System.Windows.Forms.Label
$lblPct.Text = "0%"
$lblPct.TextAlign = [System.Drawing.ContentAlignment]::TopRight
$lblPct.Location = New-Object System.Drawing.Point(446, 20)
$lblPct.Size = New-Object System.Drawing.Size(52, 18)
$grpProg.Controls.Add($lblPct)

$progressBar = New-Object System.Windows.Forms.ProgressBar
$progressBar.Location = New-Object System.Drawing.Point(12, 42)
$progressBar.Size = New-Object System.Drawing.Size(486, 18)
$progressBar.Minimum = 0
$progressBar.Maximum = 100
$progressBar.Value = 0
$progressBar.Style = [System.Windows.Forms.ProgressBarStyle]::Continuous
$grpProg.Controls.Add($progressBar)

$txtLog = New-Object System.Windows.Forms.TextBox
$txtLog.Location = New-Object System.Drawing.Point(12, 66)
$txtLog.Size = New-Object System.Drawing.Size(486, 64)
$txtLog.Multiline = $true
$txtLog.ReadOnly = $true
$txtLog.ScrollBars = "Vertical"
$txtLog.Font = New-Object System.Drawing.Font("Consolas", 8)
$grpProg.Controls.Add($txtLog)

$btnOk = New-Object System.Windows.Forms.Button
$btnOk.Text = "Install"
$btnOk.Location = New-Object System.Drawing.Point(362, 484)
$btnOk.Size = New-Object System.Drawing.Size(80, 28)
$form.Controls.Add($btnOk)

$btnCancel = New-Object System.Windows.Forms.Button
$btnCancel.Text = "Cancel"
$btnCancel.Location = New-Object System.Drawing.Point(448, 484)
$btnCancel.Size = New-Object System.Drawing.Size(80, 28)
$form.Controls.Add($btnCancel)

$script:guiExit = "CANCEL"
$script:running = $false
$script:proc = $null
$script:lastErr = ""
$script:lineQueue = New-Object 'System.Collections.Concurrent.ConcurrentQueue[string]'

$getMode = {
    if ($rbPrism.Checked) { "prism" }
    elseif ($rbServer.Checked) { "server" }
    elseif ($rbPortable.Checked) { "portable" }
    elseif ($rbUninstall.Checked) { "uninstall" }
    else { "client" }
}

$updateState = {
    if ($script:running) {
        $grpMode.Enabled = $false
        $grpDir.Enabled = $false
        $chkEula.Enabled = $false
        $btnOk.Enabled = $false
        return
    }
    $grpMode.Enabled = $true
    $grpDir.Enabled = $true
    $m = & $getMode
    $req = ($m -eq "client" -or $m -eq "prism" -or $m -eq "server")
    $chkEula.Enabled = $req
    $ready = (-not $req) -or $chkEula.Checked
    $btnOk.Enabled = $ready
    if ($progressBar.Value -eq 0) {
        $lblStatus.Text = if ($ready) { "Ready to install." } else { "Accept the Minecraft EULA above to install." }
    }
}

$rbClient.Add_CheckedChanged({ if ($rbClient.Checked) { $txtDir.Text = $mcDir; & $updateState } })
$rbUninstall.Add_CheckedChanged({ if ($rbUninstall.Checked) { $txtDir.Text = $mcDir; & $updateState } })
$rbPrism.Add_CheckedChanged({ if ($rbPrism.Checked) { $txtDir.Text = $prismDir; & $updateState } })
$rbServer.Add_CheckedChanged({ if ($rbServer.Checked) { $txtDir.Text = $srvDir; & $updateState } })
$rbPortable.Add_CheckedChanged({ if ($rbPortable.Checked) { $txtDir.Text = $portableDir; & $updateState } })
$chkEula.Add_CheckedChanged({ & $updateState })

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 50
$timer.Add_Tick({
    $line = $null
    while ($script:lineQueue.TryDequeue([ref]$line)) {
        if ($line.StartsWith("@@MEGU_PROGRESS|")) {
            $parts = $line.Split("|", 3)
            if ($parts.Length -eq 3) {
                $pct = 0
                if ([int]::TryParse($parts[1], [ref]$pct)) {
                    $pct = [Math]::Max(0, [Math]::Min(100, $pct))
                    $progressBar.Value = $pct
                    $lblPct.Text = "$pct%"
                }
                $lblStatus.Text = $parts[2]
                $txtLog.AppendText("[$($progressBar.Value)%] $($parts[2])`r`n")
            }
        } elseif ($line.StartsWith("@@MEGU_LOG|")) {
            $txtLog.AppendText($line.Substring(11) + "`r`n")
        } elseif ($line -ne "") {
            $txtLog.AppendText($line + "`r`n")
            if ($line.StartsWith("megu-installer:")) {
                $script:lastErr = $line.Substring(15).Trim()
            } else {
                $script:lastErr = $line.Trim()
            }
        }
    }
    if ($script:running -and $script:proc -ne $null -and $script:proc.HasExited) {
        $script:proc.WaitForExit()
        while ($script:lineQueue.TryDequeue([ref]$line)) {
            if ($line -ne "" -and -not $line.StartsWith("@@MEGU_")) {
                $txtLog.AppendText($line + "`r`n")
                if ($line.StartsWith("megu-installer:")) {
                    $script:lastErr = $line.Substring(15).Trim()
                } else {
                    $script:lastErr = $line.Trim()
                }
            }
        }
        $code = $script:proc.ExitCode
        $script:proc.Dispose()
        $script:proc = $null
        $script:running = $false
        $timer.Stop()
        $m = & $getMode
        if ($code -eq 0) {
            $progressBar.Value = 100
            $lblPct.Text = "100%"
            $lblStatus.Text = "Installation complete!"
            $script:guiExit = "GUI_HANDLED|0"
            $targetDir = $txtDir.Text.Trim()
            $folderNote = if ($targetDir) { "`n`nInstall folder: $targetDir" } else { "" }
            $msg = if ($m -eq "uninstall") {
                "Uninstalled Megu for Minecraft 1.21.1.$folderNote"
            } elseif ($m -eq "client") {
                "Installed Megu for Minecraft 1.21.1.$folderNote`n`nOpen the Minecraft Launcher (close and reopen it if it is already open), pick the version `"Megu (1.21.1)`" and press Play."
            } elseif ($m -eq "prism") {
                "Installed Megu for Minecraft 1.21.1.$folderNote`n`nOpen Prism Launcher, pick the instance `"Megu-1.21.1`" and press Launch."
            } else {
                "Installed Megu ($m) for Minecraft 1.21.1.$folderNote"
            }
            [System.Windows.Forms.MessageBox]::Show($msg, "Megu Installer", "OK", "Information") | Out-Null
            $form.Close()
        } else {
            $lblStatus.Text = "Install failed."
            $script:guiExit = "GUI_HANDLED|1"
            $btnOk.Text = "Retry"
            & $updateState
            $errText = if ($script:lastErr) { $script:lastErr } else { "Installer exited with code $code." }
            [System.Windows.Forms.MessageBox]::Show("Install failed:`n`n$errText", "Megu Installer — Error", "OK", "Error") | Out-Null
        }
    }
})

$btnOk.Add_Click({
    if ($script:running) { return }
    $m = & $getMode
    $req = ($m -eq "client" -or $m -eq "prism" -or $m -eq "server")
    if ($req -and -not $chkEula.Checked) {
        [System.Windows.Forms.MessageBox]::Show("Local 1.21.1 runtime data is required. Accept the Minecraft EULA to continue.", "Megu Installer", "OK", "Error") | Out-Null
        return
    }
    $argList = @($m)
    $target = $txtDir.Text.Trim()
    if ($target) {
        if ($m -eq "client" -or $m -eq "uninstall") { $argList += @("--minecraft-dir", $target) }
        elseif ($m -eq "prism") { $argList += @("--instances-dir", $target) }
        else { $argList += @("--dir", $target) }
    }
    if ($req) { $argList += @("--accept-eula", "--download-vanilla-server") }
    $argList += "--progress-events"

    $txtLog.Clear()
    $progressBar.Value = 2
    $lblPct.Text = "2%"
    $lblStatus.Text = "Starting Megu 1.21.1 installation..."
    $script:lastErr = ""
    $script:running = $true
    $btnOk.Text = "Installing..."
    & $updateState

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $installerExe
    $psi.Arguments = (($argList | ForEach-Object { Quote-WinArg $_ }) -join " ")
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true

    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    $queueRef = $script:lineQueue
    $handler = {
        param($sender, $eventArgs)
        if ($eventArgs.Data -ne $null) { $queueRef.Enqueue($eventArgs.Data) }
    }
    $proc.add_OutputDataReceived($handler)
    $proc.add_ErrorDataReceived($handler)
    $null = $proc.Start()
    $proc.BeginOutputReadLine()
    $proc.BeginErrorReadLine()
    $script:proc = $proc
    $timer.Start()
})

$btnCancel.Add_Click({
    if ($script:proc -ne $null -and -not $script:proc.HasExited) {
        try { $script:proc.Kill() } catch {}
    }
    $form.Close()
})
$form.Add_FormClosing({
    $timer.Stop()
    if ($script:proc -ne $null -and -not $script:proc.HasExited) {
        try { $script:proc.Kill() } catch {}
    }
})

& $updateState
[void]$form.ShowDialog()
Write-Output $script:guiExit
"#;

#[cfg(target_os = "linux")]
fn launch_linux_native_gui(
    mc_dir: &str,
    prism_dir: &str,
    srv_dir: &str,
    portable_dir: &str,
) -> Option<Result<GuiOutcome, String>> {
    // 1. zenity (GTK / GNOME / Wayland)
    if let Ok(mode_out) = std::process::Command::new("zenity")
        .args([
            "--list",
            "--radiolist",
            "--title=Megu Installer — Minecraft 1.21.1",
            "--text=Select install mode:",
            "--width=460",
            "--height=280",
            "--column=Pick",
            "--column=Mode",
            "--column=Description",
            "--print-column=2",
            "TRUE",
            "client",
            "Install Megu 1.21.1 — Official Launcher",
            "FALSE",
            "prism",
            "Install Megu 1.21.1 — Prism Launcher",
            "FALSE",
            "server",
            "Install Megu 1.21.1 — Dedicated Server",
            "FALSE",
            "portable",
            "Portable bundle",
            "FALSE",
            "uninstall",
            "Uninstall",
        ])
        .output()
    {
        if !mode_out.status.success() {
            return Some(Ok(GuiOutcome::Cancelled));
        }
        let mode = String::from_utf8_lossy(&mode_out.stdout).trim().to_string();
        if mode.is_empty() {
            return Some(Ok(GuiOutcome::Cancelled));
        }
        let default_dir = match mode.as_str() {
            "prism" => prism_dir,
            "server" => srv_dir,
            "portable" => portable_dir,
            _ => mc_dir,
        };
        let picked_dir = native_pick_directory("Select install folder", Path::new(default_dir))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| default_dir.to_string());
        let rt = if mode == "portable" || mode == "uninstall" {
            "mp"
        } else if std::process::Command::new("zenity")
            .args([
                "--question",
                "--title=Megu Installer — Required Minecraft 1.21.1 Data",
                "--text=Megu requires local Minecraft 1.21.1 runtime data (Python 3 + Java 21).\nAccept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download and generate it?",
                "--ok-label=Accept & Install",
                "--cancel-label=Cancel",
                "--width=500",
            ])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
        {
            "1"
        } else {
            return Some(Ok(GuiOutcome::Cancelled));
        };
        return Some(parse_gui_outcome(&format!("{mode}|1.21.1|{picked_dir}|{rt}")));
    }

    // 2. kdialog (KDE Plasma / Qt)
    if let Ok(mode_out) = std::process::Command::new("kdialog")
        .args([
            "--title",
            "Megu Installer — Minecraft 1.21.1",
            "--radiolist",
            "Select install mode:",
            "client",
            "Install Megu 1.21.1 — Official Launcher",
            "on",
            "prism",
            "Install Megu 1.21.1 — Prism Launcher",
            "off",
            "server",
            "Install Megu 1.21.1 — Dedicated Server",
            "off",
            "portable",
            "Portable bundle",
            "off",
            "uninstall",
            "Uninstall",
            "off",
        ])
        .output()
    {
        if !mode_out.status.success() {
            return Some(Ok(GuiOutcome::Cancelled));
        }
        let mode = String::from_utf8_lossy(&mode_out.stdout).trim().to_string();
        if mode.is_empty() {
            return Some(Ok(GuiOutcome::Cancelled));
        }
        let default_dir = match mode.as_str() {
            "prism" => prism_dir,
            "server" => srv_dir,
            "portable" => portable_dir,
            _ => mc_dir,
        };
        let picked_dir = native_pick_directory("Select install folder", Path::new(default_dir))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| default_dir.to_string());
        let rt = if mode == "portable" || mode == "uninstall" {
            "mp"
        } else if std::process::Command::new("kdialog")
            .args([
                "--title",
                "Megu Installer — Required Minecraft 1.21.1 Data",
                "--yesno",
                "Megu requires local Minecraft 1.21.1 runtime data (Python 3 + Java 21).\nAccept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download and generate it?",
                "--yes-label",
                "Accept & Install",
                "--no-label",
                "Cancel",
            ])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
        {
            "1"
        } else {
            return Some(Ok(GuiOutcome::Cancelled));
        };
        return Some(parse_gui_outcome(&format!("{mode}|1.21.1|{picked_dir}|{rt}")));
    }
    None
}

#[cfg(target_os = "macos")]
fn launch_macos_native_gui(
    mc_dir: &str,
    prism_dir: &str,
    srv_dir: &str,
    portable_dir: &str,
) -> Option<Result<GuiOutcome, String>> {
    let mode_script = r#"choose from list {"client — Install Megu 1.21.1 (Official Launcher)", "prism — Install Megu 1.21.1 (Prism Launcher)", "server — Install Megu 1.21.1 (Dedicated Server)", "portable — Portable bundle", "uninstall — Uninstall"} with title "Megu Installer — Minecraft 1.21.1" with prompt "Select install mode:" default items {"client — Install Megu 1.21.1 (Official Launcher)"}"#;
    let out = std::process::Command::new("osascript")
        .args(["-e", mode_script])
        .output()
        .ok()?;
    if !out.status.success() {
        return Some(Ok(GuiOutcome::Cancelled));
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() || raw == "false" {
        return Some(Ok(GuiOutcome::Cancelled));
    }
    let mode = raw.split_whitespace().next().unwrap_or("client");
    let default_dir = match mode {
        "prism" => prism_dir,
        "server" => srv_dir,
        "portable" => portable_dir,
        _ => mc_dir,
    };
    let picked_dir = native_pick_directory("Select install folder", Path::new(default_dir))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| default_dir.to_string());
    let rt = if mode == "portable" || mode == "uninstall" {
        "mp"
    } else {
        let rt_script = r#"display dialog "Megu requires local Minecraft 1.21.1 runtime data (Python 3 + Java 21). Accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to download and generate it?" with title "Megu Installer — Required" buttons {"Cancel", "Accept & Install"} default button "Accept & Install" cancel button "Cancel""#;
        match std::process::Command::new("osascript")
            .args(["-e", rt_script])
            .output()
        {
            Ok(rt_out) if rt_out.status.success() => {
                if String::from_utf8_lossy(&rt_out.stdout).contains("Accept & Install") {
                    "1"
                } else {
                    return Some(Ok(GuiOutcome::Cancelled));
                }
            }
            _ => return Some(Ok(GuiOutcome::Cancelled)),
        }
    };
    Some(parse_gui_outcome(&format!("{mode}|1.21.1|{picked_dir}|{rt}")))
}

fn launch_gui_dialog() -> Result<GuiOutcome, String> {
    let mc_dir = installer::detect_minecraft_dir()
        .unwrap_or_else(|_| PathBuf::from(".minecraft"))
        .display()
        .to_string();
    let prism_dir = installer::detect_prism_instances_dir()
        .unwrap_or_else(|_| PathBuf::from("instances"))
        .display()
        .to_string();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let srv_dir = cwd.join("megu-server").display().to_string();
    let portable_dir = cwd.join("megu-portable").display().to_string();
    let installer_exe = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("megu-installer"))
        .display()
        .to_string();

    if cfg!(windows) {
        if let Ok(out) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-STA",
                "-Command",
                POWERSHELL_GUI_SCRIPT,
                &mc_dir,
                &prism_dir,
                &srv_dir,
                &portable_dir,
                &installer_exe,
            ])
            .output()
        {
            if out.status.success() {
                return parse_gui_outcome(&String::from_utf8_lossy(&out.stdout));
            }
        }
    }

    for py in ["python3", "python"] {
        if let Ok(out) = std::process::Command::new(py)
            .args([
                "-c",
                TKINTER_GUI_SCRIPT,
                &mc_dir,
                &prism_dir,
                &srv_dir,
                &portable_dir,
                &installer_exe,
            ])
            .output()
        {
            if out.status.success() {
                return parse_gui_outcome(&String::from_utf8_lossy(&out.stdout));
            }
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(res) = launch_linux_native_gui(&mc_dir, &prism_dir, &srv_dir, &portable_dir) {
        return res;
    }

    #[cfg(target_os = "macos")]
    if let Some(res) = launch_macos_native_gui(&mc_dir, &prism_dir, &srv_dir, &portable_dir) {
        return res;
    }

    Err("no GUI toolkit available (use CLI flags such as `megu-installer client`)".into())
}

fn should_autolaunch_gui() -> bool {
    if std::env::var_os("MEGU_HEADLESS").is_some() || std::env::var_os("CI").is_some() {
        return false;
    }
    if std::env::var_os("MEGU_GUI").is_some() {
        return true;
    }
    if cfg!(windows) || cfg!(target_os = "macos") {
        return true;
    }
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn show_gui_message(title: &str, message: &str, is_error: bool) {
    if cfg!(windows) {
        let icon = if is_error { "Error" } else { "Information" };
        let _ = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-STA",
                "-Command",
                "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show($args[1], $args[0], 'OK', $args[2]) | Out-Null",
                title,
                message,
                icon,
            ])
            .status();
        return;
    }
    let py_script = "import sys, tkinter as tk; from tkinter import messagebox; r=tk.Tk(); r.withdraw(); (messagebox.showerror if sys.argv[3]=='1' else messagebox.showinfo)(sys.argv[1], sys.argv[2]); r.destroy()";
    for py in ["python3", "python"] {
        if let Ok(st) = std::process::Command::new(py)
            .args([
                "-c",
                py_script,
                title,
                message,
                if is_error { "1" } else { "0" },
            ])
            .status()
        {
            if st.success() {
                return;
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let zflag = if is_error { "--error" } else { "--info" };
        if let Ok(st) = std::process::Command::new("zenity")
            .args([zflag, &format!("--title={title}"), &format!("--text={message}")])
            .status()
        {
            if st.success() {
                return;
            }
        }
        let kflag = if is_error { "--error" } else { "--msgbox" };
        let _ = std::process::Command::new("kdialog")
            .args(["--title", title, kflag, message])
            .status();
    }
    #[cfg(target_os = "macos")]
    {
        let script = "on run argv\ndisplay dialog (item 1 of argv) with title (item 2 of argv) buttons {\"OK\"} default button \"OK\"\nend run";
        let _ = std::process::Command::new("osascript")
            .args(["-e", script, "--", message, title])
            .status();
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if matches!(args.as_slice(), [flag] if flag == "--version" || flag == "-V") {
        println!("{VERSION}");
        return ExitCode::SUCCESS;
    }
    if matches!(args.as_slice(), [flag] if flag == "gui" || flag == "--gui") {
        return match launch_gui_dialog() {
            Ok(GuiOutcome::Handled(code)) => code,
            Ok(GuiOutcome::RunCli(cli)) => finish_gui_run(&cli),
            Ok(GuiOutcome::Cancelled) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("megu-installer: {err}");
                ExitCode::FAILURE
            }
        };
    }
    if args.is_empty() {
        return run_empty_args();
    }
    let cli = match parse(&args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("megu-installer: {err}");
            return ExitCode::from(2);
        }
    };
    if cli.interactive {
        return match run_interactive_selector() {
            Ok(Some(selected)) => match run(&selected) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("megu-installer: {err}");
                    ExitCode::FAILURE
                }
            },
            Ok(None) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("megu-installer: {err}");
                ExitCode::from(2)
            }
        };
    }
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("megu-installer: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_fetch_release_bundle(base_dir: &Path, allow_network: bool) -> Option<FetchedBundle> {
        auto_fetch_release_bundle_with_progress(
            base_dir,
            allow_network,
            ProgressReporter::default(),
        )
    }

    fn ensure_runtime_data(cli: &Cli, root: &Path) -> io::Result<bool> {
        ensure_runtime_data_with_progress(cli, root, ProgressReporter::default())
    }

    /// `release.yml` publishes exactly four unversioned universal bundles and
    /// keeps the versioned `megu-<tag>-<target>.tar.gz` name for the opt-in
    /// lanes; the installer has to ask for the name that actually exists.
    #[test]
    fn release_bundle_names_match_the_published_matrix() {
        // (os, arch, target_env, lane label, published archive, ships client)
        let cases = [
            (
                "linux",
                "x86_64",
                "gnu",
                "linux-x64",
                "megu-linux-x64.tar.gz",
                true,
            ),
            (
                "linux",
                "aarch64",
                "gnu",
                "linux-arm64",
                "megu-linux-arm64.tar.gz",
                true,
            ),
            (
                "windows",
                "x86_64",
                "",
                "windows-x64",
                "megu-windows-x64.zip",
                true,
            ),
            (
                "macos",
                "aarch64",
                "",
                "macos-universal",
                "megu-macos-universal.tar.gz",
                true,
            ),
            (
                "macos",
                "x86_64",
                "",
                "macos-universal",
                "megu-macos-universal.tar.gz",
                true,
            ),
            // Opt-in lanes keep the versioned per-target name.
            (
                "linux",
                "x86_64",
                "musl",
                "linux-x86_64-musl",
                "megu-v0.1.0-beta.3-linux-x86_64-musl.tar.gz",
                false,
            ),
            (
                "linux",
                "aarch64",
                "musl",
                "linux-arm64-musl",
                "megu-v0.1.0-beta.3-linux-arm64-musl.tar.gz",
                false,
            ),
            (
                "freebsd",
                "x86_64",
                "",
                "freebsd-x86_64",
                "megu-v0.1.0-beta.3-freebsd-x86_64.tar.gz",
                false,
            ),
            (
                "linux",
                "riscv64",
                "gnu",
                "linux-riscv64",
                "megu-v0.1.0-beta.3-linux-riscv64.tar.gz",
                false,
            ),
            // Windows ARM64 is a desktop lane: its archive carries the client.
            (
                "windows",
                "aarch64",
                "",
                "windows-arm64",
                "megu-v0.1.0-beta.3-windows-arm64.tar.gz",
                true,
            ),
        ];
        for (os, arch, env, target, archive, ships_client) in cases {
            let bundle = release_bundle_for(os, arch, env)
                .unwrap_or_else(|| panic!("{os}/{arch}/{env} must resolve a bundle"));
            assert_eq!(bundle.target(), target, "{os}/{arch}/{env}");
            assert_eq!(
                bundle.archive_name("v0.1.0-beta.3"),
                archive,
                "{os}/{arch}/{env}"
            );
            assert_eq!(bundle.ships_client, ships_client, "{os}/{arch}/{env}");
        }
        // No published artifact: never hand the host a foreign binary.
        assert_eq!(release_bundle_for("linux", "riscv64", "musl"), None);
        assert_eq!(release_bundle_for("solaris", "x86_64", ""), None);
        assert_eq!(release_bundle_for("linux", "mips64", "gnu"), None);
    }

    /// The auto-fetch regression: the universal lanes used to ask for
    /// `megu-<tag>-<target>.tar.gz`, which no tag ever publishes, silently
    /// breaking auto-download on every primary platform.
    #[test]
    fn universal_bundles_never_carry_the_version_in_the_asset_name() {
        let tag = "v0.1.0-beta.3";
        for (os, arch) in [
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
            ("macos", "aarch64"),
            ("macos", "x86_64"),
        ] {
            let bundle = release_bundle_for(os, arch, "").expect("universal lane");
            let name = bundle.archive_name(tag);
            assert!(
                !name.contains(tag),
                "{os}/{arch} must fetch the unversioned bundle, got {name}"
            );
            assert!(name.starts_with("megu-"), "{name}");
            assert_eq!(
                name,
                release_bundle_for(os, arch, "").unwrap().archive_name(tag),
                "the asset name must not depend on the process environment"
            );
        }
        // The opt-in lanes are the only versioned names.
        let extra = release_bundle_for("freebsd", "x86_64", "").expect("freebsd lane");
        assert_eq!(
            extra.archive_name(tag),
            "megu-v0.1.0-beta.3-freebsd-x86_64.tar.gz"
        );
    }

    #[test]
    fn parser_rejects_bad_input() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse(&args(&["server"])).is_err()); // missing --dir
        assert!(parse(&args(&["server", "--dir", "x", "--client-bin", "b"])).is_err());
        assert!(parse(&args(&["--mc-version", "1.20.4"])).is_err());
        assert!(parse(&args(&["client", "--no-profile", "--no-profile"])).is_err());
        assert!(parse(&args(&["--client-sha256", "nothex"])).is_err());
        assert!(parse(&args(&["uninstall", "--instances-dir", "x"])).is_err());
        let err_263 = parse(&args(&["prism", "--mc-version", "26.3", "--json"]))
            .err()
            .expect("26.3 must be rejected by megu-installer");
        assert!(err_263.contains("1.21.1 only"), "{err_263}");
        let cli = parse(&args(&["prism", "--mc-version", "1.21.1", "--json"])).unwrap();
        assert_eq!(cli.command, Command::Prism);
        assert_eq!(cli.mc_version, TargetVersion::V1_21_1);
        assert!(cli.json);
        // No subcommand at all means the Official Launcher lane.
        let cli = parse(&args(&["--json"])).unwrap();
        assert_eq!(cli.command, Command::Client);
        // Bare `megu-installer` installs for the Official Launcher too.
        let cli = parse(&args(&[])).unwrap();
        assert_eq!(cli.command, Command::Client);

        assert!(parse_gui_selection("CANCEL").unwrap().is_none());
        let g = parse_gui_selection("client|1.21.1|/tmp/mc")
            .unwrap()
            .unwrap();
        assert_eq!(g.command, Command::Client);
        assert_eq!(g.mc_version, TargetVersion::V1_21_1);
        assert_eq!(g.minecraft_dir, Some(PathBuf::from("/tmp/mc")));
        let g2 = parse_gui_selection("server|1.21.1|/tmp/srv")
            .unwrap()
            .unwrap();
        assert_eq!(g2.command, Command::Server);
        assert_eq!(g2.mc_version, TargetVersion::V1_21_1);
        assert_eq!(g2.dir, Some(PathBuf::from("/tmp/srv")));
        assert!(parse_gui_selection("server|26.3|/tmp/srv").is_err());
    }

    #[test]
    fn auto_discovers_sibling_binaries_and_respects_explicit_override() {
        let dir =
            std::env::temp_dir().join(format!("megu-installer-discover-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let gpu = dir.join("megu-client-gpu");
        let jar = dir.join("megu-bootstrapper.jar");
        std::fs::write(&gpu, b"fake").unwrap();
        std::fs::write(&jar, b"fake").unwrap();

        let search = vec![dir.clone()];
        assert_eq!(
            auto_discover_sibling_in(&None, "megu-client-gpu", &search),
            Some(gpu.clone())
        );
        assert_eq!(
            auto_discover_sibling_in(&None, "megu-bootstrapper.jar", &search),
            Some(jar.clone())
        );
        let explicit = Some(PathBuf::from("/custom/path"));
        assert_eq!(
            auto_discover_sibling_in(&explicit, "megu-client-gpu", &search),
            explicit
        );
        let _ = std::fs::remove_file(&gpu);
        let _ = std::fs::remove_file(&jar);
        let _ = std::fs::remove_dir(&dir);
    }

    fn parse_cli(items: &[&str]) -> Cli {
        parse(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    fn scratch_dir(name: &str) -> PathBuf {
        // Canonicalize first: on macOS `temp_dir()` is under `/var`, which is
        // itself a symlink to `/private/var`, and the portable installer's
        // fail-closed symlink guard rejects every scratch path built on it.
        // The guard is correct for user-supplied paths; the fixture must
        // simply start from the real filesystem layout.
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir());
        let dir = base.join(format!(
            "megu-installer-runtime-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn values_json(prefix: &str, count: usize) -> String {
        format!(
            "[{}]",
            (0..count)
                .map(|index| format!("\"{prefix}{index}\""))
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    fn runtime_blocks_json(synthetic_names: bool) -> String {
        let mut blocks = String::from("[");
        let mut first = 0u32;
        for id in 0..1_060u32 {
            let count = if id == 0 { 25_625 } else { 1 };
            if id != 0 {
                blocks.push(',');
            }
            let name = if synthetic_names {
                format!("block{id}")
            } else {
                match id {
                    0 => "air".to_owned(),
                    1 => "stone".to_owned(),
                    1059 => "heavy_core".to_owned(),
                    _ => format!("block{id}"),
                }
            };
            let states = if id == 0 {
                format!(
                    "[{{\"name\":\"p41\",\"type\":\"enum\",\"num_values\":41,\"values\":{p41}}},{{\"name\":\"p5a\",\"type\":\"enum\",\"num_values\":5,\"values\":{p5}}},{{\"name\":\"p5b\",\"type\":\"enum\",\"num_values\":5,\"values\":{p5}}},{{\"name\":\"p5c\",\"type\":\"enum\",\"num_values\":5,\"values\":{p5}}},{{\"name\":\"p5d\",\"type\":\"enum\",\"num_values\":5,\"values\":{p5}}}]",
                    p41 = values_json("v", 41),
                    p5 = values_json("w", 5),
                )
            } else {
                "[]".to_owned()
            };
            blocks.push_str(&format!(
                "{{\"id\":{id},\"name\":\"{name}\",\"hardness\":1.0,\"resistance\":1.0,\"stackSize\":64,\"defaultState\":{first},\"minStateId\":{first},\"maxStateId\":{},\"states\":{states},\"drops\":[]}}",
                first + count - 1
            ));
            first += count;
        }
        blocks.push(']');
        blocks
    }

    fn write_block_states_asset(path: &Path) {
        let mut rows = String::new();
        let mut start = 0u32;
        for id in 0..1_060u32 {
            let count = match id {
                0 | 1 => 1,
                2 => 25_624,
                1_059 => 2,
                _ => 1,
            };
            if id != 0 {
                rows.push(',');
            }
            let name = match id {
                0 => "minecraft:air".to_owned(),
                1 => "minecraft:stone".to_owned(),
                1_059 => "minecraft:heavy_core".to_owned(),
                _ => format!("minecraft:block{id}"),
            };
            rows.push_str(&format!("[\"{name}\",{start},{count}]"));
            start += count;
        }
        assert_eq!(start, 26_684);
        let mut flags = vec![8u32; 26_684];
        flags[0] = 3;
        let mut luminance = vec![0u32; 26_684];
        luminance[1] = 1;
        let mut light_block = vec![0u32; 26_684];
        light_block[1] = 1;
        let full_sides = vec![63u32; 26_684];
        let mut collision = vec!["[0]".to_owned(); 26_684];
        collision[0] = "[]".to_owned();
        let join = |values: &[u32]| {
            values
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        let asset = format!(
            "{{\"format\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"{VANILLA_SERVER_SHA1}\",\"blocks\":[{rows}],\"luminance\":[{}],\"light_block\":[{}],\"flags\":[{}],\"full_sides\":[{}],\"shapes\":[{{\"min\":[0.0,0.0,0.0],\"max\":[1.0,1.0,1.0]}}],\"collision_shapes\":[{}]}}",
            join(&luminance),
            join(&light_block),
            join(&flags),
            join(&full_sides),
            collision.join(",")
        );
        std::fs::write(path, asset).unwrap();
    }

    fn feature_order_json() -> String {
        let mut out = String::from("{");
        for (dim_index, (dimension, biome_count, step_count, feature_count)) in [
            ("overworld", 53usize, 11usize, 151usize),
            ("nether", 5, 10, 37),
            ("end", 5, 11, 5),
        ]
        .iter()
        .enumerate()
        {
            if dim_index != 0 {
                out.push(',');
            }
            let mut biomes = Vec::new();
            for index in 0..*biome_count {
                let name = if dimension == &"overworld" && index == 0 {
                    "minecraft:mushroom_fields".to_owned()
                } else {
                    format!("minecraft:{dimension}_biome{index}")
                };
                biomes.push(format!("\"{name}\""));
            }
            let mut features = Vec::new();
            for index in 0..*feature_count {
                let name = if dimension == &"end" && index == 0 {
                    "minecraft:end_island_decorated".to_owned()
                } else {
                    format!("minecraft:{dimension}_feature{index}")
                };
                features.push(format!("\"{name}\""));
            }
            let mut steps = vec![Vec::new(); *step_count];
            for (index, feature) in features.iter().enumerate() {
                steps[index % *step_count].push(feature.clone());
            }
            let steps_json = steps
                .iter()
                .map(|step| format!("[{}]", step.join(",")))
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&format!(
                "\"{dimension}\":{{\"biomes\":[{}],\"steps\":[{steps_json}]}}",
                biomes.join(",")
            ));
        }
        out.push('}');
        out
    }

    /// A structurally valid behaviour-facts artifact: the header pins the
    /// generator and jar, and every v8 column and top-level table is present.
    fn behaviour_facts_json() -> String {
        let mut out = String::from(
            "{\"format\":1,\"extractor_version\":8,\"generated_by\":\
             \"tools/block_behaviour_facts.py\",\"minecraft\":\"1.21.1\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str("\",\"blocks\":[");
        for index in 0..BLOCK_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":\"block{index}\",\"pushReaction\":\"normal\",\
                 \"instrument\":\"harp\",\"blockEntityType\":null,\"containerSlots\":0,\
                 \"friction\":0.6,\"openSound\":null,\"closeSound\":null,\
                 \"redstoneComponent\":false,\"blocksMotion\":true,\
                 \"shapeCheckBlock\":false,\"overridesUpdateShape\":false,\
                 \"randomizableContainer\":false,\"legacyIronGolemFloorBlocked\":false}}"
            ));
        }
        out.push_str(
            "],\"basalt_columns_cannot_place_on\":[\"minecraft:block0\"],\
             \"blackstone_replacements\":{\"minecraft:block0\":\"minecraft:block1\"},\
             \"boss_bar_colors\":[\"pink\",\"white\"],\
             \"chat_formattings\":[\"black\",\"white\",\"reset\"],\"items\":[",
        );
        for index in 0..ITEM_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":\"item{index}\",\"nutrition\":0,\"saturation\":0.0,\
                 \"composterChance\":null,\"burnTicks\":0}}"
            ));
        }
        out.push_str("]}");
        out
    }

    fn item_facts_json() -> String {
        let mut out = String::from(
            "{\"format\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str(
            "\",\"extractor\":\"tools/vanilla_data/Extract.java\",\"generated_by\":\"tools/vanilla_data/gen_vanilla_data.sh\",\"items\":[",
        );
        for index in 0..ITEM_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "[{index},\"minecraft:item{index}\",64,0,1]"
            ));
        }
        out.push_str("],\"instruments\":[");
        for index in 0..INSTRUMENT_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("[{index},\"minecraft:instrument{index}\"]"));
        }
        out.push_str(
            "],\"attribute_modifiers\":{\"minecraft:item0\":[{\"attribute\":\"minecraft:generic.attack_damage\",\"id\":\"minecraft:base_attack_damage\",\"amount\":1.0,\"operation\":\"add_value\",\"slot\":\"mainhand\"}]},\
             \"food_effects\":{\"minecraft:item0\":[{\"effect_id\":\"minecraft:effect0\",\"duration_ticks\":1,\"amplifier\":0,\"probability\":1.0,\"ambient\":false,\"show_particles\":true,\"show_icon\":true}]},\
             \"tools\":{\"minecraft:item0\":{\"default_mining_speed\":1.0,\"damage_per_block\":1,\"rules\":[{\"blocks\":[\"#minecraft:mineable/pickaxe\"],\"speed\":1.0,\"correct_for_drops\":true}]}},\
             \"block_attack\":{\"minecraft:item0\":\"not_creative\"},\
             \"equipment_slots\":{\"minecraft:item0\":\"head\"}}",
        );
        out
    }

    fn potion_facts_json() -> String {
        let mut out = String::from(
            "{\"schema\":\"megu.potion_facts.v1\",\"format\":1,\"minecraft_version\":\"1.21.1\",\"protocol_version\":767,\"provenance\":{\"extractor\":\"tools/vanilla_data/Extract.java\",\"generated_by\":\"tools/vanilla_data/gen_vanilla_data.sh\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str("\",\"minecraft\":\"1.21.1\"},\"mob_effects\":[");
        for index in 0..MOB_EFFECT_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"registry_id\":{index},\"id\":\"minecraft:effect{index}\",\"color\":0,\"is_instantenous\":false,\"category\":\"beneficial\"}}"
            ));
        }
        out.push_str("],\"potions\":[");
        for index in 0..POTION_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"registry_id\":{index},\"id\":\"minecraft:potion{index}\",\"effects\":[]}}"
            ));
        }
        out.push_str("]}");
        out
    }

    fn sound_facts_json() -> String {
        let mut out = String::from(
            "{\"format\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str(
            "\",\"extractor\":\"tools/vanilla_data/Extract.java\",\"generated_by\":\"tools/vanilla_data/gen_vanilla_data.sh\",\"sound_events\":[",
        );
        for index in 0..SOUND_EVENT_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"entity.event{index}\""));
        }
        out.push_str("],\"game_event_frequencies\":{");
        for index in 0..GAME_EVENT_FREQUENCY_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"event{index}\":{}", index % 15 + 1));
        }
        out.push_str("}}");
        out
    }

    /// A structurally valid block-entity-facts artifact: the header pins the
    /// generator and jar, the type table carries the registry size and every
    /// state row indexes inside both tables.
    fn block_entity_facts_json() -> String {
        let mut out = String::from(
            "{\"extractor\":\"tools/block_entity_facts_from_jar.py\",\
             \"extractor_version\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str("\",\"types\":[");
        for index in 0..BLOCK_ENTITY_TYPE_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"minecraft:type{index}\""));
        }
        // The one deduplicated `getUpdateTag` payload: `TAG_Compound` + `TAG_End`.
        out.push_str("],\"tags\":[\"CgA=\"],\"states\":{");
        for index in 0..BLOCK_ENTITY_STATE_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"{}\":[0,-1]", index * 7 + 1));
        }
        out.push_str("},\"blocks\":[\"chest\",\"furnace\"]}");
        out
    }

    /// A structurally valid villager-type-facts artifact: the header pins the
    /// generator and jar, both registries carry their bootstrap row counts and
    /// the biome table carries one row per biome `VillagerType.BY_BIOME` names.
    fn villager_type_facts_json() -> String {
        let mut out = String::from(
            "{\"format\":1,\"extractor\":\"tools/villager_type_facts.py\",\
             \"extractor_version\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_SERVER_SHA1);
        out.push_str("\",\"villager_type_order\":[");
        for index in 0..VILLAGER_TYPE_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"type{index}\""));
        }
        out.push_str("],\"villager_profession_order\":[");
        for index in 0..VILLAGER_PROFESSION_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!("\"profession{index}\""));
        }
        out.push_str("],\"biome_to_villager_type\":{");
        for index in 0..VILLAGER_TYPE_BIOME_COUNT {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"minecraft:biome{index}\":\"type{}\"",
                index % VILLAGER_TYPE_COUNT
            ));
        }
        out.push_str("},\"default_villager_type\":\"type0\"}");
        out
    }

    /// A structurally valid client graphics-facts artifact: the header pins
    /// the CLIENT jar sha1 and the official client mappings sha256, and every
    /// section carries the counts, ordering and cross-references the pinned
    /// extractor emits.
    fn graphics_facts_json() -> String {
        let mut out = String::from(
            "{\"format\":1,\"minecraft\":\"1.21.1\",\"generated_by\":\
             \"tools/vanilla_graphics_facts.py\",\"extractor_version\":4,\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_CLIENT_JAR_SHA1);
        out.push_str("\",\"mappings_sha256\":\"");
        out.push_str(VANILLA_CLIENT_MAPPINGS_SHA256);
        out.push_str("\",\"dyes\":{\"order\":[");
        let dye_names = (0..16)
            .map(|index| format!("\"dye{index}\""))
            .collect::<Vec<_>>()
            .join(",");
        out.push_str(&dye_names);
        out.push_str("],\"entries\":[");
        for index in 0..16 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":{index},\"name\":\"dye{index}\",\"firework\":\"#FFFFFF\",\"sRGB\":\"#FFFFFF\",\"text\":\"#FFFFFF\"}}"
            ));
        }
        out.push_str("]},\"mob_effects\":{\"category_order\":[\"BENEFICIAL\",\"HARMFUL\",\"NEUTRAL\"],\"entries\":[");
        for index in 0..39 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":\"effect{index}\",\"sprite\":\"effect{index}\",\"category\":\"{}\",\"rgb\":\"#FFFFFF\"}}",
                ["BENEFICIAL", "HARMFUL", "NEUTRAL"][index % 3]
            ));
        }
        out.push_str("],\"unused_icons\":[]},\"redstone_wire_tint\":{\"rgb\":[");
        out.push_str(
            &vec!["\"#FFFFFF\""; 16]
                .join(","),
        );
        out.push_str("]},\"block_tint_providers\":[");
        for index in 0..12 {
            if index != 0 {
                out.push(',');
            }
            out.push_str("{\"blocks\":[],\"calls\":[],\"constants\":[],\"fields\":[],\"kinds\":[],\"returns_missing\":false,\"tint_index_gate\":false,\"unresolved\":[]}");
        }
        out.push_str("],\"model_materials\":{\"fire_0\":{\"sprite\":\"fire_0\",\"atlas\":\"blocks\"},\"fire_1\":{\"sprite\":\"fire_1\",\"atlas\":\"blocks\"}},\"animated_sprites\":{\"anim0\":{\"frame_count\":2,\"frametime\":10,\"interpolate\":true}},\"fluid_sprites\":{\"water\":{\"sprites\":{\"still\":\"block/water_still\",\"flow\":\"block/water_flow\"}},\"lava\":{\"sprites\":{\"still\":\"block/lava_still\",\"flow\":\"block/lava_flow\"}}},\"item_use\":{\"food\":{\"default_eat_seconds\":1.6,\"fast_eat_seconds\":0.8},\"crossbow\":{\"charge_seconds\":1.25,\"charge_ticks\":25},\"entries\":[{\"id\":\"minecraft:apple\",\"use_anim\":\"EAT\",\"use_ticks\":32,\"source\":\"test\"},{\"id\":\"minecraft:bow\",\"use_anim\":\"BOW\",\"use_ticks\":40,\"source\":\"test\"}],\"stack_dependent\":[]},\"crossbow_charge_enchantments\":[{\"enchantment\":\"minecraft:quick_charge\",\"effect\":\"minecraft:crossbow_charge_time\",\"base\":-0.25,\"per_level_above_first\":-0.25,\"max_level\":3,\"operation\":\"minecraft:add\",\"value_type\":\"minecraft:linear\"}],\"firework\":{\"shapes\":[{\"id\":0,\"name\":\"small_ball\",\"spawn\":\"ball\",\"radius\":0.25,\"steps\":2},{\"id\":1,\"name\":\"burst\",\"spawn\":\"burst\"}]},\"item_color_providers\":[");
        for (index, kind) in [
            "dyed",
            "potion",
            "map",
            "firework",
            "spawn_egg",
            "block_tint",
        ]
        .iter()
        .enumerate()
        {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"kind\":\"{kind}\",\"gate\":null,\"default\":\"#FF000000\",\"items\":[\"minecraft:item{index}\"],\"source\":\"test\"}}"
            ));
        }
        out.push_str("],\"atlas_sources\":{");
        for index in 0..14 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"atlas{index}\":{{\"sources\":[{{\"type\":\"directory\",\"source\":\"textures/atlas{index}\"}}]}}"
            ));
        }
        out.push_str("},\"block_tint_models\":{");
        for index in 0..23 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"model{index}\":{{\"models\":[\"block/model{index}\"],\"tintindexes\":[0]}}"
            ));
        }
        out.push_str("},\"dyed_entity_textures\":{");
        for (index, family) in ["bed", "llama", "shulker"].iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            let mut dyes = String::new();
            for dye in 0..16 {
                if dye != 0 {
                    dyes.push(',');
                }
                dyes.push_str(&format!("\"dye{dye}\":\"entity/{family}/dye{dye}\""));
            }
            out.push_str(&format!(
                "\"{family}\":{{\"pattern\":\"entity/{family}/{{dye}}\",\"by_dye\":{{{dyes}}}}}"
            ));
        }
        out.push_str("},\"derivation\":{\"dyes\":{},\"mob_effects\":{},\"dyed_entity_textures\":{},\"redstone_wire_tint\":{},\"block_tint_providers\":{},\"item_use\":{},\"crossbow_charge_enchantments\":{},\"model_materials\":{},\"firework\":{}}}");
        out
    }

    /// The 130 entity ids the world fixture's three aligned tables share, in
    /// registry order.
    fn world_entity_ids() -> Vec<String> {
        (0..130)
            .map(|index| format!("minecraft:entity{index}"))
            .collect()
    }

    /// A structurally valid world-facts artifact: the header pins the CLIENT
    /// jar sha1 and the official client mappings sha256, and every section
    /// carries the pinned registry counts, the entity behaviour histogram and
    /// the aligned id orderings the extractor emits.
    fn world_facts_json() -> String {
        const VARIANT_COUNTS: [(&str, usize); 9] = [
            ("wolf", 9),
            ("cat", 11),
            ("frog", 3),
            ("parrot", 5),
            ("fox", 2),
            ("rabbit", 7),
            ("axolotl", 5),
            ("horse", 7),
            ("boat", 9),
        ];
        let entity_ids = world_entity_ids();
        let mut out = String::from(
            "{\"format\":1,\"minecraft\":\"1.21.1\",\"generated_by\":\
             \"tools/vanilla_world_facts.py\",\"extractor_version\":6,\"jar_sha1\":\"",
        );
        out.push_str(VANILLA_CLIENT_JAR_SHA1);
        out.push_str("\",\"mappings_sha256\":\"");
        out.push_str(VANILLA_CLIENT_MAPPINGS_SHA256);
        out.push_str("\",\"biome_visuals\":{\"count\":64,\"entries\":{");
        for index in 0..64 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"minecraft:biome{index}\":{{\"sky_color\":1,\"fog_color\":2,\"water_color\":3,\"water_fog_color\":4,\"grass_color_override\":null,\"foliage_color_override\":null,\"grass_color_modifier\":\"none\",\"temperature\":0.5,\"downfall\":0.5,\"has_precipitation\":false}}"
            ));
        }
        out.push_str("}},\"map_decorations\":[");
        for index in 0..35 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":\"minecraft:deco{index}\",\"constant\":\"DECO{index}\",\"sprite\":\"deco{index}\",\"map_color\":-1,\"show_on_item_frame\":false,\"track_count\":true,\"exploration_map_element\":false}}"
            ));
        }
        out.push_str("],\"entity_types\":[");
        for (index, id) in entity_ids.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            // The pinned class-hierarchy histogram: 33 peaceful despawns,
            // 32 never / 18 conditional removals, 16 pickups, 6
            // bucket-persistent mobs.
            let despawn = index < 33;
            let removal = if index < 32 {
                Some("never")
            } else if index < 50 {
                Some("conditional")
            } else {
                None
            };
            let pickup = index < 16;
            let persists = index < 6;
            let mut row = format!(
                "{{\"id\":\"{id}\",\"width\":0.6,\"height\":1.8,\"category\":\"MONSTER\",\
                 \"fire_immune\":false,\"client_tracking_range\":8,\"update_interval\":2,\
                 \"is_monster_subclass\":false,\"implements_enemy\":false,\
                 \"persists_from_bucket\":{persists},\"can_pick_up_loot\":{pickup},\
                 \"entity_class\":\"net.minecraft.world.entity.Entity\",\
                 \"should_despawn_in_peaceful\":{despawn},"
            );
            if let Some(policy) = removal {
                row.push_str(&format!(
                    "\"remove_when_far_away\":\"{policy}\",\"max_health\":20.0,"
                ));
            } else {
                row.push_str("\"max_health\":null,");
            }
            row.push_str(&format!(
                "\"can_pick_up_loot_site\":\"{}\",\"requires_custom_persistence\":{}}}",
                if pickup { "always" } else { "never" },
                if persists {
                    "[\"isPassenger\"]"
                } else {
                    "null"
                }
            ));
            out.push_str(&row);
        }
        out.push_str("],\"mob_variants\":{");
        for (family_index, (family, count)) in VARIANT_COUNTS.iter().enumerate() {
            if family_index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"{family}\":{{\"kind\":\"enum\",\"class\":\"net.minecraft.world.entity.Variant\",\"count\":{count},\"entries\":["
            ));
            for index in 0..*count {
                if index != 0 {
                    out.push(',');
                }
                out.push_str(&format!(
                    "{{\"id\":\"minecraft:{family}{index}\",\"ordinal\":{index}}}"
                ));
            }
            out.push_str("]}");
        }
        out.push_str("},\"entity_shadow_radii\":[");
        for (index, id) in entity_ids.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":\"{id}\",\"origin\":\"LivingEntityRenderer\",\"radius\":0.5,\"renderer\":\"net.minecraft.client.renderer.entity.Entity{index}Renderer\"}}"
            ));
        }
        out.push_str("],\"entity_default_textures\":[");
        for (index, id) in entity_ids.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":\"{id}\",\"constant\":\"net.minecraft.client.renderer.entity.Entity{index}Renderer\",\"renderer\":\"net.minecraft.client.renderer.entity.Entity{index}Renderer\",\"source\":\"constant\",\"texture\":\"entity/texture{index}\"}}"
            ));
        }
        out.push_str("],\"creative_tabs\":{\"count\":14,\"tabs\":[");
        for index in 0..14 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":\"minecraft:tab{index}\",\"items\":[\"minecraft:item{index}\"],\"count\":1,\"title\":\"itemGroup.tab{index}\",\"column\":0,\"generators\":[]}}"
            ));
        }
        out.push_str("]},\"spawn_placements\":{\"count\":74,\"rows\":[");
        for index in 0..74 {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"entity\":\"minecraft:spawn{index}\",\"placement_type\":\"on_ground\",\"heightmap\":\"motion_blocking\",\"predicate_owner\":\"net.minecraft.world.entity.Entity\",\"predicate_method\":\"checkSpawn\"}}"
            ));
        }
        out.push_str("]},\"finalize_spawn\":{\"override_count\":46,\"overrides\":[");
        for index in 0..46 {
            if index != 0 {
                out.push(',');
            }
            out.push_str("{\"class\":\"net.minecraft.world.entity.Mob\",\"calls_super\":true}");
        }
        out.push_str("],\"mobs\":{\"minecraft:zombie\":{\"baby_rule\":\"own_roll\",\"declaring_class\":\"net.minecraft.world.entity.Mob\",\"finalize_chain\":[{\"class\":\"net.minecraft.world.entity.Mob\",\"baby_rule\":\"own_roll\"}]}},\"tropical_fish_common_variants\":[");
        out.push_str(&vec!["0"; 22].join(","));
        out.push_str("],\"zombie_baby_odds\":0.05,\"mob_armor_equipment\":{\"slots\":{\"head\":[],\"chest\":[],\"legs\":[],\"feet\":[]}}},\"experience_orb_icon_thresholds\":[2477,1237,617,307,149,73,37,17,7,3],\"obf\":{},\"derivation\":{}}");
        out
    }

    fn write_valid_binary_assets(root: &Path) {
        let assets = root.join("assets");
        let mut predicates = vec![31u8; 26_684];
        predicates[0] = 0;
        predicates[2] = 30;
        std::fs::write(assets.join("block_predicates_1211.bin"), predicates).unwrap();

        let mut facts = vec![0u8; 26_684 * 6];
        for (index, byte) in facts.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        facts[0..6].copy_from_slice(&[161, 0, 0, 0, 0, 0]);
        facts[6..12].copy_from_slice(&[220, 15, 255, 255, 3, 0]);
        std::fs::write(assets.join("block_state_facts_1211.bin"), facts).unwrap();

        let mut collision = vec![1u8; 26_684];
        collision[0] = 0;
        std::fs::write(assets.join("collision_shape_full_1211.bin"), collision).unwrap();
        let mut mineshaft = vec![127u8; 26_684];
        mineshaft[0] = 0;
        mineshaft[2] = 1;
        std::fs::write(assets.join("mineshaft_support_1211.bin"), mineshaft).unwrap();
        let mut multiface = vec![63u8; 26_684];
        multiface[0] = 0;
        multiface[2] = 1;
        std::fs::write(assets.join("multiface_support_1211.bin"), multiface).unwrap();
        let mut transforms = vec![0u8; 26_684 * 12 * 4];
        for (index, byte) in transforms.iter_mut().enumerate().skip(96) {
            *byte = (index % 251) as u8;
        }
        for offset in (48..96).step_by(4) {
            transforms[offset..offset + 4].copy_from_slice(&[0, 0, 0, 1]);
        }
        std::fs::write(
            assets.join("structure_state_transforms_1211.bin"),
            transforms,
        )
        .unwrap();
        let mut template = vec![1u8; 26_684];
        template[0] = 0;
        std::fs::write(assets.join("template_solid_1211.bin"), template).unwrap();
    }

    fn write_minimal_runtime_tree(root: &Path) {
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft/worldgen/biome"))
            .unwrap();
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft/dimension_type"))
            .unwrap();
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft/tags/block")).unwrap();
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft/tags/worldgen"))
            .unwrap();
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft/structure")).unwrap();
        std::fs::write(root.join("config_packets.bin"), vec![1u8; 1024]).unwrap();
        std::fs::write(
            root.join("datapacks/vanilla/multi_noise_biome_tree.json"),
            br#"{"overworld":{"_type":"leaf","biome":"minecraft:plains","parameters":[]},"nether":{"_type":"leaf","biome":"minecraft:nether_wastes","parameters":[]}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("datapacks/vanilla/structure-provenance.json"),
            br#"{"minecraft":"1.21.1"}"#,
        )
        .unwrap();
        write_block_states_asset(&root.join("assets/block_states_1211.json"));
        std::fs::write(
            root.join("assets/blocks_1211.json"),
            runtime_blocks_json(false),
        )
        .unwrap();
        write_valid_binary_assets(root);
        std::fs::write(
            root.join("assets/feature_order_1211.json"),
            feature_order_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/item_facts_1211.json"),
            item_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/potion_facts_1211.json"),
            potion_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/sound_facts_1211.json"),
            sound_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/block_behaviour_facts_1211.json"),
            behaviour_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/block_entity_facts_1211.json"),
            block_entity_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/villager_type_facts_1211.json"),
            villager_type_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("datapacks/vanilla/pack.mcmeta"),
            br#"{"pack":{"pack_format":48,"description":"test"}}"#,
        )
        .unwrap();
    }

    #[test]
    fn runtime_data_detection_requires_the_integrated_singleplayer_layout() {
        let root = scratch_dir("detect");
        assert_eq!(missing_runtime_data(&root), RUNTIME_REQUIRED.to_vec());
        write_minimal_runtime_tree(&root);
        assert!(missing_runtime_data(&root).is_empty(), "missing {:?}", missing_runtime_data(&root));

        // A directory with the right file name is not a usable packet capture or asset.
        std::fs::remove_file(root.join("config_packets.bin")).unwrap();
        std::fs::create_dir(root.join("config_packets.bin")).unwrap();
        assert_eq!(missing_runtime_data(&root), vec!["config_packets.bin"]);
    }

    #[test]
    fn report_only_block_state_index_is_not_accepted_as_runtime_data() {
        let root = scratch_dir("schema");
        write_minimal_runtime_tree(&root);
        assert!(missing_runtime_data(&root).is_empty(), "missing {:?}", missing_runtime_data(&root));
        std::fs::write(
            root.join("assets/block_states_1211.json"),
            br#"{
              "format":1,
              "source_reports":{"blocks.json":"deadbeef"},
              "blocks":[["minecraft:stone",1,1]],
              "block_index":{"minecraft:stone":{"first_state_id":1,"state_count":1}}
            }"#,
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_states_1211.json"]
        );
    }

    #[test]
    fn runtime_data_detection_rejects_zeroed_tables_and_shapeless_feature_order() {
        let root = scratch_dir("semantic");
        write_minimal_runtime_tree(&root);
        assert!(missing_runtime_data(&root).is_empty(), "missing {:?}", missing_runtime_data(&root));

        let table = root.join("assets/block_predicates_1211.bin");
        std::fs::write(&table, vec![0u8; 26_684]).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_predicates_1211.bin"]
        );

        write_minimal_runtime_tree(&root);
        std::fs::write(root.join("assets/feature_order_1211.json"), br#"{"overworld":{}}"#).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/feature_order_1211.json"]
        );
    }

    #[test]
    fn runtime_data_detection_rejects_a_foreign_behaviour_facts_artifact() {
        let root = scratch_dir("behaviour-facts");
        write_minimal_runtime_tree(&root);
        assert!(
            missing_runtime_data(&root).is_empty(),
            "missing {:?}",
            missing_runtime_data(&root)
        );

        // A hand-written table is not data: the header names the only producer
        // `src/datapack.rs` accepts.
        let path = root.join("assets/block_behaviour_facts_1211.json");
        let hand_written = behaviour_facts_json().replacen(
            "tools/block_behaviour_facts.py",
            "a hand-written table",
            1,
        );
        std::fs::write(&path, hand_written).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_behaviour_facts_1211.json"]
        );

        // A truncated item section installs and silently degrades every item
        // fact, so the row count is part of the install contract.
        std::fs::write(
            &path,
            behaviour_facts_json().replace(
                ",{\"name\":\"item1332\",\"nutrition\":0,\"saturation\":0.0,\
             \"composterChance\":null,\"burnTicks\":0}",
                "",
            ),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_behaviour_facts_1211.json"]
        );

        // Extractor version 5 always emits the friction and redstoneComponent
        // columns (1,060 of 1,060 blocks in the pinned artifact), so a
        // version-5 artifact without one is foreign or truncated, not
        // additive.
        std::fs::write(
            &path,
            behaviour_facts_json().replace(",\"friction\":0.6", ""),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_behaviour_facts_1211.json"],
            "extractor version 5 without the friction column"
        );
        std::fs::write(
            &path,
            behaviour_facts_json().replace(",\"redstoneComponent\":false", ""),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_behaviour_facts_1211.json"],
            "extractor version 5 without the redstoneComponent column"
        );

        for (name, broken) in [
            (
                "stale extractor",
                behaviour_facts_json().replacen(
                    "\"extractor_version\":8",
                    "\"extractor_version\":7",
                    1,
                ),
            ),
            (
                "missing v8 blocksMotion",
                behaviour_facts_json().replacen(",\"blocksMotion\":true", "", 1),
            ),
            (
                "missing v8 basalt table",
                behaviour_facts_json().replacen(
                    "\"basalt_columns_cannot_place_on\":[\"minecraft:block0\"],",
                    "",
                    1,
                ),
            ),
            (
                "empty v8 boss_bar_colors",
                behaviour_facts_json().replacen(
                    "\"boss_bar_colors\":[\"pink\",\"white\"]",
                    "\"boss_bar_colors\":[]",
                    1,
                ),
            ),
            (
                "out-of-range friction",
                behaviour_facts_json().replacen("\"friction\":0.6", "\"friction\":1.5", 1),
            ),
            (
                "unpaired openSound",
                behaviour_facts_json().replacen(
                    "\"openSound\":null",
                    "\"openSound\":\"block.wooden_door.open\"",
                    1,
                ),
            ),
            (
                "non-boolean redstoneComponent",
                behaviour_facts_json().replacen(
                    "\"redstoneComponent\":false",
                    "\"redstoneComponent\":\"no\"",
                    1,
                ),
            ),
        ] {
            std::fs::write(&path, broken).unwrap();
            assert_eq!(
                missing_runtime_data(&root),
                vec!["assets/block_behaviour_facts_1211.json"],
                "{name}"
            );
        }
    }

    #[test]
    fn embedded_extractor_versions_match_installer_validators() {
        let parse_py_version = |source: &str, name: &str| -> u64 {
            for line in source.lines() {
                if let Some(rest) = line.trim().strip_prefix("EXTRACTOR_VERSION") {
                    if let Some(rhs) = rest.trim().strip_prefix('=') {
                        if let Ok(value) = rhs.trim().parse::<u64>() {
                            return value;
                        }
                    }
                }
            }
            panic!("{name} must declare EXTRACTOR_VERSION = <int>");
        };
        assert_eq!(
            BEHAVIOUR_FACTS_EXTRACTOR_VERSION,
            parse_py_version(BLOCK_BEHAVIOUR_FACTS_PY, "tools/block_behaviour_facts.py"),
            "megu_installer behaviour_facts validator drifted from embedded block_behaviour_facts.py"
        );
        assert_eq!(
            GRAPHICS_FACTS_EXTRACTOR_VERSION,
            parse_py_version(VANILLA_GRAPHICS_FACTS_PY, "tools/vanilla_graphics_facts.py"),
            "megu_installer graphics_facts validator drifted from embedded vanilla_graphics_facts.py"
        );
        assert_eq!(
            WORLD_FACTS_EXTRACTOR_VERSION,
            parse_py_version(VANILLA_WORLD_FACTS_PY, "tools/vanilla_world_facts.py"),
            "megu_installer world_facts validator drifted from embedded vanilla_world_facts.py"
        );
    }

    #[test]
    fn runtime_data_detection_requires_item_potion_and_sound_facts() {
        let root = scratch_dir("component-facts");
        write_minimal_runtime_tree(&root);
        assert!(
            missing_runtime_data(&root).is_empty(),
            "missing {:?}",
            missing_runtime_data(&root)
        );

        for rel in [
            "assets/item_facts_1211.json",
            "assets/potion_facts_1211.json",
            "assets/sound_facts_1211.json",
        ] {
            let path = root.join(rel);
            let saved = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            assert_eq!(missing_runtime_data(&root), vec![rel]);
            std::fs::write(&path, saved).unwrap();
            assert!(missing_runtime_data(&root).is_empty(), "{rel}");
        }

        let item = root.join("assets/item_facts_1211.json");
        std::fs::write(
            &item,
            item_facts_json().replacen(",[1332,\"minecraft:item1332\",64,0,1]", "", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/item_facts_1211.json"]
        );
        std::fs::write(&item, item_facts_json()).unwrap();
        assert!(missing_runtime_data(&root).is_empty());

        let potion = root.join("assets/potion_facts_1211.json");
        std::fs::write(
            &potion,
            potion_facts_json().replacen(",{\"registry_id\":45,\"id\":\"minecraft:potion45\",\"effects\":[]}", "", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/potion_facts_1211.json"]
        );
        std::fs::write(&potion, potion_facts_json()).unwrap();
        assert!(missing_runtime_data(&root).is_empty());

        let sound = root.join("assets/sound_facts_1211.json");
        std::fs::write(
            &sound,
            sound_facts_json().replacen(",\"entity.event1610\"", "", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/sound_facts_1211.json"]
        );
    }

    #[test]
    fn runtime_data_detection_rejects_a_foreign_block_entity_facts_artifact() {
        let root = scratch_dir("block-entity-facts");
        write_minimal_runtime_tree(&root);
        assert!(
            missing_runtime_data(&root).is_empty(),
            "missing {:?}",
            missing_runtime_data(&root)
        );

        // A hand-written table is not data: the header names the only producer
        // `src/block_registry.rs` accepts.
        let path = root.join("assets/block_entity_facts_1211.json");
        let hand_written = block_entity_facts_json().replacen(
            "tools/block_entity_facts_from_jar.py",
            "a hand-written table",
            1,
        );
        std::fs::write(&path, hand_written).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_entity_facts_1211.json"]
        );

        // A state row naming a tag index past the payload table cannot be
        // encoded into a chunk packet, so the index range is checked too.
        std::fs::write(
            &path,
            block_entity_facts_json().replacen("\"8\":[0,-1]", "\"8\":[0,3]", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_entity_facts_1211.json"]
        );

        // A truncated state table installs and then silently omits the missing
        // block entities from every chunk packet, so the count is part of the
        // install contract.
        std::fs::write(
            &path,
            block_entity_facts_json().replacen("\"1\":[0,-1],", "", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/block_entity_facts_1211.json"]
        );
    }

    #[test]
    fn runtime_data_detection_rejects_a_foreign_villager_type_facts_artifact() {
        let root = scratch_dir("villager-type-facts");
        write_minimal_runtime_tree(&root);
        assert!(
            missing_runtime_data(&root).is_empty(),
            "missing {:?}",
            missing_runtime_data(&root)
        );

        // A hand-written table is not data: the header names the only producer.
        let path = root.join("assets/villager_type_facts_1211.json");
        let hand_written = villager_type_facts_json().replacen(
            "tools/villager_type_facts.py",
            "a hand-written table",
            1,
        );
        std::fs::write(&path, hand_written).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/villager_type_facts_1211.json"]
        );

        // A truncated biome table installs and sends every villager of the
        // missing biomes as the plains default, so the row count is part of the
        // install contract.
        std::fs::write(
            &path,
            villager_type_facts_json().replacen(",\"minecraft:biome28\":\"type0\"", "", 1),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/villager_type_facts_1211.json"]
        );

        // A biome row naming a type outside the registry would send a kind id
        // the client cannot resolve.
        std::fs::write(
            &path,
            villager_type_facts_json().replacen(
                "\"minecraft:biome1\":\"type1\"",
                "\"minecraft:biome1\":\"type9\"",
                1,
            ),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/villager_type_facts_1211.json"]
        );
    }

    #[test]
    fn runtime_data_detection_rejects_synthetic_or_inconsistent_block_registry() {
        let root = scratch_dir("block-semantics");
        write_minimal_runtime_tree(&root);
        assert!(
            missing_runtime_data(&root).is_empty(),
            "missing {:?}",
            missing_runtime_data(&root)
        );

        std::fs::write(
            root.join("assets/blocks_1211.json"),
            runtime_blocks_json(true),
        )
        .unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/blocks_1211.json"]
        );

        let inconsistent = runtime_blocks_json(false).replacen(
            "\"num_values\":5",
            "\"num_values\":4",
            1,
        );
        std::fs::write(root.join("assets/blocks_1211.json"), inconsistent).unwrap();
        assert_eq!(
            missing_runtime_data(&root),
            vec!["assets/blocks_1211.json"]
        );
    }

    #[test]
    fn runtime_data_defaults_fail_closed_and_explicit_opt_out_is_distinct() {
        let root = scratch_dir("fail-closed").join("fresh-mc");
        let cli = parse_cli(&["client", "--minecraft-dir", root.to_str().unwrap()]);
        let err = ensure_runtime_data(&cli, &root).expect_err("fresh install must fail closed");
        assert!(err.to_string().contains("--accept-eula"), "{err}");
        assert!(err.to_string().contains("--no-runtime-data"), "{err}");
        assert!(!root.join("versions").exists());

        let cli = parse_cli(&[
            "client",
            "--minecraft-dir",
            root.to_str().unwrap(),
            "--no-runtime-data",
        ]);
        assert!(!ensure_runtime_data(&cli, &root).unwrap());

        assert!(
            parse(&[
                "client".to_owned(),
                "--no-runtime-data".to_owned(),
                "--accept-eula".to_owned(),
            ])
            .is_err()
        );
    }

    #[test]
    fn runtime_data_partial_install_fails_closed_without_eula_and_repairs_with_eula() {
        let root = scratch_dir("partial");
        std::fs::create_dir_all(root.join("datapacks/vanilla/data/minecraft")).unwrap();
        let cli = parse_cli(&["client", "--minecraft-dir", root.to_str().unwrap()]);
        let err = ensure_runtime_data(&cli, &root)
            .expect_err("partial data without --accept-eula must fail closed");
        assert!(err.to_string().contains("incomplete"), "{err}");
        assert!(!root.join("megu-runtime").exists());

        // With explicit --accept-eula (e.g. upgrading an older beta install or
        // clicking Full Install in the GUI), the installer proceeds into
        // generation instead of dead-ending on the partial-data guard.
        let missing_jar = root.join("nonexistent-server.jar");
        let repair_cli = parse_cli(&[
            "client",
            "--minecraft-dir",
            root.to_str().unwrap(),
            "--accept-eula",
            "--vanilla-server-jar",
            missing_jar.to_str().unwrap(),
        ]);
        let err = ensure_runtime_data(&repair_cli, &root)
            .expect_err("missing jar should fail inside jar acquisition, not the partial guard");
        assert!(
            !err.to_string().contains("incomplete"),
            "explicit --accept-eula must enter repair/upgrade instead of refusing partial data: {err}"
        );
    }

    #[test]
    fn runtime_output_move_upgrades_existing_targets_atomically_and_preserves_user_files() {
        let base = scratch_dir("move");
        let stage = base.join("stage");
        let root = base.join("root");
        write_minimal_runtime_tree(&stage);
        std::fs::create_dir_all(root.join("megu-runtime")).unwrap();
        std::fs::create_dir_all(root.join("assets/objects")).unwrap();
        std::fs::write(root.join("assets/objects/vanilla-keep"), b"keep").unwrap();
        move_runtime_output(&stage, &root).unwrap();
        assert!(root.join("config_packets.bin").is_file());
        assert!(root.join("assets/block_states_1211.json").is_file());
        assert!(root.join("assets/item_facts_1211.json").is_file());
        assert!(root.join("assets/potion_facts_1211.json").is_file());
        assert!(root.join("assets/sound_facts_1211.json").is_file());
        assert!(root.join("datapacks/vanilla/data/minecraft").is_dir());
        assert!(!stage.join("datapacks/vanilla").exists());

        // Simulate upgrading an older beta install (partial runtime assets +
        // older datapacks/vanilla) by removing the 6 newly added facts files
        // and running move_runtime_output again.
        for rel in [
            "assets/item_facts_1211.json",
            "assets/potion_facts_1211.json",
            "assets/sound_facts_1211.json",
            "assets/block_behaviour_facts_1211.json",
            "assets/block_entity_facts_1211.json",
            "assets/villager_type_facts_1211.json",
        ] {
            std::fs::remove_file(root.join(rel)).unwrap();
        }
        write_minimal_runtime_tree(&stage);
        move_runtime_output(&stage, &root).unwrap();
        assert!(missing_runtime_data(&root).is_empty());
        assert_eq!(
            std::fs::read(root.join("assets/objects/vanilla-keep")).unwrap(),
            b"keep"
        );

        // Mismatched file type (directory where a file belongs) must still fail closed.
        std::fs::remove_file(root.join("assets/item_facts_1211.json")).unwrap();
        std::fs::create_dir(root.join("assets/item_facts_1211.json")).unwrap();
        write_minimal_runtime_tree(&stage);
        let err = move_runtime_output(&stage, &root)
            .expect_err("directory at a file target must fail closed");
        assert!(err.to_string().contains("unsafe or incompatible"), "{err}");
    }

    #[test]
    fn gui_scripts_require_runtime_data_and_include_progress_bar() {
        for (name, script) in [
            ("tkinter", TKINTER_GUI_SCRIPT),
            ("powershell", POWERSHELL_GUI_SCRIPT),
        ] {
            assert!(
                !script.contains("26.3"),
                "{name} GUI script must not offer 26.3"
            );
            assert!(
                script.contains("1.21.1"),
                "{name} GUI script must target 1.21.1"
            );
            // Zero bloat: a version install must never drop a Desktop shortcut,
            // a Start Menu entry or a `.desktop` launcher.
            assert!(
                !script.contains(".desktop"),
                "{name} GUI script must not write .desktop files"
            );
            assert!(
                !script.to_ascii_lowercase().contains("desktop shortcut"),
                "{name} GUI script must not offer Desktop shortcuts"
            );
            assert!(
                !script.contains("Start Menu"),
                "{name} GUI script must not offer Start Menu entries"
            );
            // Local singleplayer data is REQUIRED (never an "Optional" checkbox
            // that silently skips runtime data).
            assert!(
                !script.contains("text=\"Optional\"") && !script.contains("Text = \"Optional\""),
                "{name} GUI script must not mark runtime data Optional"
            );
            assert!(
                script.contains("Required — Minecraft 1.21.1 Runtime Data"),
                "{name} GUI script must label runtime data as Required"
            );
            assert!(
                script.contains("--accept-eula") && script.contains("--download-vanilla-server"),
                "{name} GUI script must always request runtime data for client/prism/server"
            );
            assert!(
                !script.contains("--no-runtime-data"),
                "{name} GUI script must never emit --no-runtime-data"
            );
            // NeoForge-style progress bar wired to structured progress events.
            assert!(
                script.contains("--progress-events")
                    && script.contains(PROGRESS_EVENT_PREFIX)
                    && script.contains(PROGRESS_LOG_PREFIX),
                "{name} GUI script must stream structured progress events"
            );
        }
        // Tkinter: client preselected, EULA unchecked until user explicitly
        // accepts, Install button disabled until accepted, ttk.Progressbar present,
        // and the bottom button bar is packed before the expanding progress pane
        // with dynamic sizing so Install/Cancel can never be clipped off-screen.
        assert!(TKINTER_GUI_SCRIPT.contains("mode_var = tk.StringVar(value=\"client\")"));
        assert!(TKINTER_GUI_SCRIPT.contains("eula_var = tk.BooleanVar(value=False)"));
        assert!(TKINTER_GUI_SCRIPT.contains("ttk.Progressbar"));
        let btn_pack = TKINTER_GUI_SCRIPT
            .find("frame_b.pack(side=\"bottom\"")
            .expect("Tkinter button bar must be packed on bottom");
        let prog_pack = TKINTER_GUI_SCRIPT
            .find("frame_p.pack(fill=\"both\", expand=True")
            .expect("Tkinter progress pane must expand");
        assert!(
            btn_pack < prog_pack,
            "Tkinter button bar must be packed before the expanding progress pane so Install/Cancel never clip"
        );
        assert!(TKINTER_GUI_SCRIPT.contains("root.update_idletasks()"));
        assert!(TKINTER_GUI_SCRIPT.contains("root.winfo_reqheight()"));
        // PowerShell: same required EULA gate + WinForms ProgressBar + ClientSize
        // so window titlebar/borders cannot clip Install/Cancel.
        assert!(POWERSHELL_GUI_SCRIPT.contains("$rbClient.Checked = $true"));
        assert!(!POWERSHELL_GUI_SCRIPT.contains("$chkEula.Checked = $true"));
        assert!(POWERSHELL_GUI_SCRIPT.contains("System.Windows.Forms.ProgressBar"));
        assert!(POWERSHELL_GUI_SCRIPT.contains("$form.ClientSize = New-Object System.Drawing.Size(544, 530)"));
    }

    #[test]
    fn progress_events_flag_outcome_and_sanitizer_work() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cli = parse(&args(&["client", "--progress-events", "--no-runtime-data"])).unwrap();
        assert!(cli.progress_events);
        assert!(parse(&args(&["client", "--progress-events", "--json"])).is_err());
        assert_eq!(sanitize_progress_line("line1\nline2\r\t"), "line1 line2");
        assert!(matches!(
            parse_gui_outcome("noise\nGUI_HANDLED|0\n").unwrap(),
            GuiOutcome::Handled(code) if code == ExitCode::SUCCESS
        ));
        assert!(matches!(
            parse_gui_outcome("GUI_HANDLED|1\n").unwrap(),
            GuiOutcome::Handled(code) if code == ExitCode::FAILURE
        ));
        assert!(matches!(
            parse_gui_outcome("CANCEL\n").unwrap(),
            GuiOutcome::Cancelled
        ));
    }

    #[cfg(unix)]
    #[test]
    fn runtime_output_move_rejects_symlinked_intermediate_parent() {
        let base = scratch_dir("move-symlink");
        let stage = base.join("stage");
        let root = base.join("root");
        let outside = base.join("outside");
        write_minimal_runtime_tree(&stage);
        std::fs::create_dir_all(root.join("megu-runtime")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("assets")).unwrap();

        let err = move_runtime_output(&stage, &root).expect_err("symlinked parent must fail");
        assert!(err.to_string().contains("unsafe or incompatible"), "{err}");
        assert!(!outside.join("blocks_1211.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn runtime_output_upgrade_rejects_symlinked_file_and_directory_targets() {
        let base = scratch_dir("upgrade-symlink-target");
        let stage = base.join("stage");
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("victim.json");
        std::fs::write(&outside_file, b"untouched").unwrap();

        write_minimal_runtime_tree(&stage);
        std::fs::create_dir_all(root.join("megu-runtime")).unwrap();
        move_runtime_output(&stage, &root).unwrap();

        // Symlinked file target must fail closed without touching the outside file.
        std::fs::remove_file(root.join("assets/item_facts_1211.json")).unwrap();
        std::os::unix::fs::symlink(&outside_file, root.join("assets/item_facts_1211.json"))
            .unwrap();
        write_minimal_runtime_tree(&stage);
        let err = move_runtime_output(&stage, &root)
            .expect_err("symlinked file target must fail closed");
        assert!(err.to_string().contains("unsafe or incompatible"), "{err}");
        assert_eq!(std::fs::read(&outside_file).unwrap(), b"untouched");

        // Symlinked directory target must fail closed without touching the outside dir.
        std::fs::remove_file(root.join("assets/item_facts_1211.json")).unwrap();
        std::fs::remove_dir_all(root.join("datapacks/vanilla")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("datapacks/vanilla")).unwrap();
        write_minimal_runtime_tree(&stage);
        let err = move_runtime_output(&stage, &root)
            .expect_err("symlinked directory target must fail closed");
        assert!(err.to_string().contains("unsafe or incompatible"), "{err}");
        assert_eq!(std::fs::read(&outside_file).unwrap(), b"untouched");
    }

    #[test]
    fn vanilla_server_jar_pin_rejects_other_bytes() {
        let root = scratch_dir("jar-pin");
        let jar = root.join("server.jar");
        std::fs::write(&jar, b"not the official server").unwrap();
        let err = verified_vanilla_server_jar(&jar).expect_err("wrong jar must fail");
        assert!(
            err.to_string()
                .contains("not the pinned official 1.21.1 server jar"),
            "{err}"
        );
    }

    #[test]
    fn gui_selection_consent_suffix_is_explicit_and_backward_compatible() {
        let old = parse_gui_selection("client|1.21.1|/tmp/mc")
            .unwrap()
            .unwrap();
        assert!(!old.accept_eula);
        assert!(!old.download_vanilla_server);
        let yes = parse_gui_selection("client|1.21.1|/tmp/mc|1")
            .unwrap()
            .unwrap();
        assert!(yes.accept_eula);
        assert!(yes.download_vanilla_server);
        let no = parse_gui_selection("client|1.21.1|/tmp/mc|0")
            .unwrap()
            .unwrap();
        assert!(!no.accept_eula);
        assert!(!no.download_vanilla_server);
        assert!(!no.no_runtime_data);
        let mp = parse_gui_selection("server|1.21.1|/tmp/srv|mp")
            .unwrap()
            .unwrap();
        assert_eq!(mp.command, Command::Server);
        assert!(!mp.accept_eula);
        assert!(!mp.download_vanilla_server);
        assert!(mp.no_runtime_data);
        let portable = parse_gui_selection("portable|1.21.1|/tmp/port|mp")
            .unwrap()
            .unwrap();
        assert_eq!(portable.command, Command::Portable);
        assert_eq!(portable.dir.as_deref(), Some(Path::new("/tmp/port")));
    }

    #[test]
    fn explicit_minecraft_dir_still_stages_client_binaries_for_the_profile() {
        let base = scratch_dir("explicit-client-stage");
        let mc = base.join("mc");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let client = src.join("megu-client-gpu");
        std::fs::write(&client, b"fake client").unwrap();
        let cli = parse_cli(&[
            "client",
            "--minecraft-dir",
            mc.to_str().unwrap(),
            "--client-bin",
            client.to_str().unwrap(),
            "--no-runtime-data",
        ]);
        run_with_auto_fetch(&cli, false).unwrap();
        let staged = mc.join("bin/megu-client-gpu").canonicalize().unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"fake client");
        let version = mc.join("versions/megu-1.21.1/megu-1.21.1.json");
        let json = std::fs::read_to_string(version).unwrap();
        assert!(json.contains("-Dmegu.clientBin="), "{json}");
        // Compare the JSON-encoded form: a Windows path's backslashes are
        // escaped in valid JSON, so the raw `display()` string can never
        // appear verbatim in the file even when the paths are identical.
        let encoded = staged.display().to_string().replace('\\', "\\\\");
        assert!(json.contains(&encoded), "{json}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn no_profile_still_skips_client_binary_staging() {
        let base = scratch_dir("no-profile-client-stage");
        let mc = base.join("mc");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let client = src.join("megu-client-gpu");
        std::fs::write(&client, b"fake client").unwrap();
        let cli = parse_cli(&[
            "client",
            "--minecraft-dir",
            mc.to_str().unwrap(),
            "--client-bin",
            client.to_str().unwrap(),
            "--no-runtime-data",
            "--no-profile",
        ]);
        run_with_auto_fetch(&cli, false).unwrap();
        assert!(!mc.join("bin/megu-client-gpu").exists());
        assert!(!mc.join("launcher_profiles.json").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn default_release_tag_matches_the_published_release() {
        // A stale tag makes a standalone installer download 404 archives for
        // the version it claims to install.
        assert_eq!(DEFAULT_RELEASE_TAG, "v0.1.0-beta.22");
    }

    #[test]
    fn auto_fetch_gate_keys_on_missing_binaries_not_the_directory_source() {
        // Every GUI passes an explicit folder, so the gate must not look at
        // where the directory came from: a missing payload with an explicit
        // folder still downloads.
        assert!(should_auto_fetch_release_bundle(false, false, false));
        assert!(should_auto_fetch_release_bundle(false, true, false));
        assert!(should_auto_fetch_release_bundle(false, false, true));
        // A complete pair has nothing left to download.
        assert!(!should_auto_fetch_release_bundle(false, true, true));
        // --no-profile stages no binaries at all.
        assert!(!should_auto_fetch_release_bundle(true, false, false));
        assert!(!should_auto_fetch_release_bundle(true, false, true));
    }

    #[test]
    fn auto_fetch_never_touches_the_network_when_disabled() {
        let base = scratch_dir("auto-fetch-inert");
        std::fs::create_dir_all(&base).unwrap();
        assert!(auto_fetch_release_bundle(&base, false).is_none());
        assert!(!base.join("megu-runtime").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn auto_fetch_refuses_traversal_and_symlinked_install_roots() {
        assert!(!auto_fetch_root_is_safe(Path::new("/a/../b")));
        assert!(auto_fetch_root_is_safe(Path::new("/a/b")));
        let base = scratch_dir("auto-fetch-root");
        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        assert!(auto_fetch_root_is_safe(&real));
        assert!(auto_fetch_root_is_safe(&real.join("not-created-yet")));
        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(!auto_fetch_root_is_safe(&link));
            assert!(!auto_fetch_root_is_safe(&link.join("child")));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// One GitHub Releases API entry publishing exactly `assets`.
    fn release_json(tag: &str, draft: bool, assets: &[&str]) -> String {
        let assets = assets
            .iter()
            .map(|name| {
                format!(
                    "{{\"name\":\"{name}\",\"browser_download_url\":\"https://example.invalid/{name}\"}}"
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("{{\"tag_name\":\"{tag}\",\"draft\":{draft},\"assets\":[{assets}]}}")
    }

    /// The file name the client lane stages the server binary under; the client
    /// name is copied verbatim from the payload.
    fn staged_server_name() -> String {
        portable_staged_name("megu")
    }

    /// The exact bytes [`staged_payload_dir`] wrote for one payload file.
    fn payload_bytes(label: &str, name: &str) -> Vec<u8> {
        format!("{label} {name}").into_bytes()
    }

    /// A source directory holding the three payloads an install consumes, each
    /// file tagged with `label` so an upgrade can prove which one landed.
    fn staged_payload_dir(root: &Path, label: &str) -> PathBuf {
        let dir = root.join(label);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "megu-client-gpu".to_owned(),
            staged_server_name(),
            BOOTSTRAPPER_JAR_ASSET.to_owned(),
        ] {
            std::fs::write(dir.join(&name), payload_bytes(label, &name)).unwrap();
        }
        dir
    }

    /// A standalone installer re-run months later must install the newest
    /// release, never the tag compiled into it and never an older one.
    #[test]
    fn pick_latest_release_tag_selects_newest_compatible_release_and_never_downgrades() {
        let bundle = release_bundle_for("linux", "x86_64", "gnu").expect("host lane");
        let archive = bundle.archive_name("v0.1.0-beta.22");
        let complete = [archive.as_str(), BOOTSTRAPPER_JAR_ASSET];
        let listing = format!(
            "[{},{},{},{},{},{}]",
            // A draft is invisible even when it is the highest tag.
            release_json("v0.1.0-beta.25", true, &complete),
            // Missing the bootstrapper JAR the install stages.
            release_json("v0.1.0-beta.24", false, &[archive.as_str()]),
            // Missing this host's archive.
            release_json("v0.1.0-beta.23", false, &[BOOTSTRAPPER_JAR_ASSET]),
            // Older than the fallback: never a downgrade target.
            release_json("v0.1.0-beta.11", false, &complete),
            // Newer complete release beats the fallback.
            release_json("v0.1.0-beta.23", false, &complete),
            release_json("v0.1.0-beta.22", false, &complete),
        );
        assert_eq!(
            pick_latest_release_tag(&listing, bundle, "v0.1.0-beta.22").as_deref(),
            Some("v0.1.0-beta.23")
        );
        // The fallback itself is an acceptable answer, and an older-only
        // listing yields none at all rather than a downgrade.
        let only_fallback = format!("[{}]", release_json("v0.1.0-beta.22", false, &complete));
        assert_eq!(
            pick_latest_release_tag(&only_fallback, bundle, "v0.1.0-beta.22").as_deref(),
            Some("v0.1.0-beta.22")
        );
        let only_older = format!("[{}]", release_json("v0.1.0-beta.11", false, &complete));
        assert_eq!(
            pick_latest_release_tag(&only_older, bundle, "v0.1.0-beta.22"),
            None
        );
        // A release that only publishes another lane's archive cannot serve
        // this host: the opt-in lanes fetch a versioned asset name.
        let freebsd = release_bundle_for("freebsd", "x86_64", "").expect("freebsd lane");
        assert_eq!(
            pick_latest_release_tag(&only_fallback, freebsd, "v0.1.0-beta.22"),
            None
        );
        // Malformed payloads fail closed instead of guessing a tag.
        assert_eq!(
            pick_latest_release_tag("not json", bundle, "v0.1.0-beta.22"),
            None
        );
        assert_eq!(
            pick_latest_release_tag("{}", bundle, "v0.1.0-beta.22"),
            None
        );
    }

    /// Upgrading an Official Launcher install replaces every staged payload and
    /// removes the cache an older installer left behind, while the foreign
    /// profile and the pinned vanilla artifacts survive.
    #[test]
    fn client_upgrade_replaces_old_binaries_jar_and_sha256_pin_and_prunes_legacy_bundles() {
        let base = scratch_dir("client-upgrade");
        let mc = base.join("mc");
        let v1 = staged_payload_dir(&base, "v1");
        let v2 = staged_payload_dir(&base, "v2");
        std::fs::create_dir_all(&mc).unwrap();
        let profiles = mc.join("launcher_profiles.json");
        std::fs::write(
            &profiles,
            r#"{"profiles":{"vanilla":{"name":"Vanilla","lastVersionId":"1.21.1"}},"version":3}"#,
        )
        .unwrap();
        // What an earlier installer version left in `megu-runtime`: an unpacked
        // release bundle plus its checksum/JAR cache, next to the pinned vanilla
        // artifacts the runtime-data lanes reuse.
        let runtime = mc.join("megu-runtime");
        let legacy = runtime.join("megu-v0.1.0-beta.11-linux-x64");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("megu-client-gpu"), b"stale client").unwrap();
        std::fs::write(runtime.join("SHA256SUMS.txt"), b"stale sums").unwrap();
        std::fs::write(runtime.join("SHA256SUMS-all.txt"), b"stale sums").unwrap();
        std::fs::write(runtime.join(BOOTSTRAPPER_JAR_ASSET), b"stale jar").unwrap();
        std::fs::write(runtime.join("server-1.21.1.jar"), b"vanilla server").unwrap();
        std::fs::write(runtime.join("blocks-1.21.1.json"), b"[]").unwrap();
        std::fs::create_dir_all(runtime.join("generator")).unwrap();

        let install = |payload: &Path| {
            let client = payload.join("megu-client-gpu");
            let jar = payload.join(BOOTSTRAPPER_JAR_ASSET);
            let cli = parse_cli(&[
                "client",
                "--minecraft-dir",
                mc.to_str().unwrap(),
                "--client-bin",
                client.to_str().unwrap(),
                "--bootstrap-jar",
                jar.to_str().unwrap(),
                "--no-runtime-data",
            ]);
            run_with_auto_fetch(&cli, false).unwrap();
        };
        install(v1.as_path());
        let client_name = "megu-client-gpu";
        let server_name = staged_server_name();
        let staged_client = mc.join("bin").join(client_name);
        assert_eq!(
            std::fs::read(&staged_client).unwrap(),
            payload_bytes("v1", client_name)
        );
        install(v2.as_path());

        // Every staged payload now reflects the newer release.
        assert_eq!(
            std::fs::read(&staged_client).unwrap(),
            payload_bytes("v2", client_name)
        );
        assert_eq!(
            std::fs::read(mc.join("bin").join(&server_name)).unwrap(),
            payload_bytes("v2", &server_name)
        );
        assert_eq!(
            std::fs::read(mc.join("libraries").join(installer::BOOTSTRAP_LIBRARY_REL)).unwrap(),
            payload_bytes("v2", BOOTSTRAPPER_JAR_ASSET)
        );
        let version =
            std::fs::read_to_string(mc.join("versions/megu-1.21.1/megu-1.21.1.json")).unwrap();
        let sha = installer::sha256_hex(&payload_bytes("v2", client_name));
        assert!(
            version.contains(&format!("-Dmegu.clientSha256={sha}")),
            "{version}"
        );

        // The foreign profile survives, and the stale cache is gone while the
        // pinned vanilla artifacts and `generator/` are untouched.
        let profiles_text = std::fs::read_to_string(&profiles).unwrap();
        assert!(profiles_text.contains("\"vanilla\""), "{profiles_text}");
        assert!(!legacy.exists(), "the legacy bundle must be pruned");
        assert!(!runtime.join("SHA256SUMS.txt").exists());
        assert!(!runtime.join("SHA256SUMS-all.txt").exists());
        assert!(!runtime.join(BOOTSTRAPPER_JAR_ASSET).exists());
        assert_eq!(
            std::fs::read(runtime.join("server-1.21.1.jar")).unwrap(),
            b"vanilla server"
        );
        assert!(runtime.join("blocks-1.21.1.json").is_file());
        assert!(runtime.join("generator").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The Prism lane has the same upgrade contract: the in-instance binaries,
    /// the library JAR and the patch's SHA-256 pin all follow the newer release.
    #[test]
    fn prism_upgrade_replaces_old_binaries_jar_and_patch_pin() {
        let base = scratch_dir("prism-upgrade");
        let instances = base.join("instances");
        let v1 = staged_payload_dir(&base, "v1");
        let v2 = staged_payload_dir(&base, "v2");

        let install = |payload: &Path| {
            let client = payload.join("megu-client-gpu");
            let jar = payload.join(BOOTSTRAPPER_JAR_ASSET);
            let cli = parse_cli(&[
                "prism",
                "--instances-dir",
                instances.to_str().unwrap(),
                "--client-bin",
                client.to_str().unwrap(),
                "--bootstrap-jar",
                jar.to_str().unwrap(),
                "--no-runtime-data",
            ]);
            run_with_auto_fetch(&cli, false).unwrap();
        };
        install(v1.as_path());
        install(v2.as_path());

        let instance = instances.join("Megu-1.21.1");
        let client_name = "megu-client-gpu";
        let server_name = staged_server_name();
        assert_eq!(
            std::fs::read(instance.join(".minecraft/bin").join(client_name)).unwrap(),
            payload_bytes("v2", client_name)
        );
        assert_eq!(
            std::fs::read(instance.join(".minecraft/bin").join(&server_name)).unwrap(),
            payload_bytes("v2", &server_name)
        );
        assert_eq!(
            std::fs::read(instance.join("libraries/bootstrapper-1.0.0.jar")).unwrap(),
            payload_bytes("v2", BOOTSTRAPPER_JAR_ASSET)
        );
        let patch =
            std::fs::read_to_string(instance.join("patches/net.megu.bootstrapper.json")).unwrap();
        let sha = installer::sha256_hex(&payload_bytes("v2", client_name));
        assert!(
            patch.contains(&format!("-Dmegu.clientSha256={sha}")),
            "{patch}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prism_install_stages_the_client_bin_inside_the_instance() {
        let base = scratch_dir("prism-client-stage");
        let instances = base.join("instances");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let client = src.join("megu-client-gpu");
        std::fs::write(&client, b"fake client").unwrap();
        let jar = src.join("megu-bootstrapper.jar");
        std::fs::write(&jar, b"fake jar").unwrap();
        let cli = parse_cli(&[
            "prism",
            "--instances-dir",
            instances.to_str().unwrap(),
            "--client-bin",
            client.to_str().unwrap(),
            "--bootstrap-jar",
            jar.to_str().unwrap(),
            "--no-runtime-data",
        ]);
        run_with_auto_fetch(&cli, false).unwrap();
        let instance = instances.join("Megu-1.21.1");
        let staged = instance.join(".minecraft/bin/megu-client-gpu");
        assert_eq!(std::fs::read(&staged).unwrap(), b"fake client");
        // The patch pins the in-instance copy, so cleaning `Downloads` (or the
        // folder the installer was run from) never breaks the Prism instance.
        let patch = std::fs::read_to_string(instance.join("patches/net.megu.bootstrapper.json"))
            .unwrap();
        let pinned = staged.canonicalize().unwrap().display().to_string();
        let encoded = pinned.replace('\\', "\\\\");
        assert!(patch.contains(&encoded), "{patch}");
        assert!(instance.join(".minecraft").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn server_bin_help_matches_the_modes_the_parser_accepts() {
        assert!(HELP.contains("(server/portable only)"));
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse(&args(&["client", "--server-bin", "megu"])).is_err());
        assert!(parse(&args(&["server", "--dir", "srv", "--server-bin", "megu"])).is_ok());
        assert!(parse(&args(&["portable", "--dir", "out", "--server-bin", "megu"])).is_ok());
    }

    // ------------------------------------------------------ install modes

    #[test]
    fn mode_flags_and_dir_alias_parse_into_install_modes() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let cli = parse(&args(&["--mode", "server", "--dir", "/srv", "--non-interactive"])).unwrap();
        assert_eq!(cli.command, Command::Server);
        assert_eq!(cli.dir, Some(PathBuf::from("/srv")));
        assert!(cli.non_interactive);

        let cli = parse(&args(&["--server", "--dir", "/srv"])).unwrap();
        assert_eq!(cli.command, Command::Server);
        assert_eq!(cli.dir, Some(PathBuf::from("/srv")));

        let cli = parse(&args(&["--client", "--dir", "/mc"])).unwrap();
        assert_eq!(cli.command, Command::Client);
        assert_eq!(cli.minecraft_dir, Some(PathBuf::from("/mc")));
        assert!(cli.dir.is_none());

        let cli = parse(&args(&["--mode", "portable", "--dir", "/opt/megu"])).unwrap();
        assert_eq!(cli.command, Command::Portable);
        assert_eq!(cli.dir, Some(PathBuf::from("/opt/megu")));

        let cli = parse(&args(&["portable", "--dir", "/opt/megu"])).unwrap();
        assert_eq!(cli.command, Command::Portable);

        // --dir is an alias for --minecraft-dir on the client lane.
        let cli = parse(&args(&["client", "--dir", "/mc"])).unwrap();
        assert_eq!(cli.minecraft_dir, Some(PathBuf::from("/mc")));
        assert!(parse(&args(&["client", "--dir", "/a", "--minecraft-dir", "/b"])).is_err());
    }

    #[test]
    fn mode_flags_reject_conflicts_and_missing_dirs() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse(&args(&["--mode", "bogus"])).is_err());
        assert!(parse(&args(&["--mode", "server"])).is_err()); // still needs --dir
        assert!(parse(&args(&["--portable"])).is_err()); // needs --dir
        assert!(parse(&args(&["server", "--mode", "client", "--dir", "x"])).is_err());
        assert!(parse(&args(&["prism", "--dir", "x"])).is_err());
        assert!(parse(&args(&["uninstall", "--dir", "x"])).is_err());
        assert!(parse(&args(&["--non-interactive"])).is_err()); // needs explicit mode
        assert!(parse(&args(&["client", "--non-interactive"])).is_ok());
        assert!(parse(&args(&["--interactive", "--json"])).is_err());
        let cli = parse(&args(&["--interactive"])).unwrap();
        assert!(cli.interactive);
    }

    #[test]
    fn portable_stages_binaries_into_target_dir_only() {
        let base = scratch_dir("portable");
        let src = base.join("src");
        let dest = base.join("dest");
        std::fs::create_dir_all(&src).unwrap();
        for name in ["megu", "megu-client-gpu", "megu-bootstrapper.jar"] {
            std::fs::write(src.join(name), format!("fake {name}")).unwrap();
        }
        let cli = parse_cli(&[
            "portable",
            "--dir",
            dest.to_str().unwrap(),
            "--server-bin",
            src.join("megu").to_str().unwrap(),
            "--client-bin",
            src.join("megu-client-gpu").to_str().unwrap(),
            "--bootstrap-jar",
            src.join("megu-bootstrapper.jar").to_str().unwrap(),
        ]);
        // current_exe is the test binary, staged as megu-installer.
        let report = install_portable(&dest, &cli).unwrap();
        // The staged names come from the same owner `install_portable` uses:
        // Windows stages `megu.exe` / `megu-client-gpu.exe`, so a hand-written
        // expectation list is wrong there.
        for name in [
            portable_staged_name("megu"),
            portable_staged_name("megu-client-gpu"),
            "megu-bootstrapper.jar".to_owned(),
            "README.txt".to_owned(),
        ] {
            assert!(dest.join(&name).is_file(), "missing {name}");
        }
        let inst = dest.join(portable_staged_name("megu-installer"));
        assert!(inst.is_file(), "installer itself must be staged");
        assert_eq!(
            std::fs::read_to_string(dest.join(portable_staged_name("megu"))).unwrap(),
            "fake megu"
        );
        // Nothing may be written outside the chosen directory.
        assert!(!base.join("outside-marker").exists());
        assert!(report.actions.iter().any(|a| a.action == "staged"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_rejects_traversal_and_symlink_dest() {
        let base = scratch_dir("portable-safe");
        let cli = parse_cli(&["portable", "--dir", "portable-out"]);
        // Built as raw text, never with `join`: `PathBuf::push` (what `join`
        // calls) *resolves* a `..` component instead of appending it once the
        // base carries a verbatim prefix, and a canonicalized `temp_dir()` is
        // `\\?\C:\...` on Windows. `base.join("..").join("escape")` therefore
        // produced a clean sibling directory there and never reached the guard
        // this assertion claims to test.
        let mut raw = base.clone().into_os_string();
        raw.push(std::path::MAIN_SEPARATOR_STR);
        raw.push("..");
        raw.push(std::path::MAIN_SEPARATOR_STR);
        raw.push("escape");
        let bad = PathBuf::from(raw);
        assert!(portable_prepare_root(&bad).is_err());
        // A symlinked path component must fail closed, never be followed.
        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(portable_prepare_root(&link.join("sub")).is_err());
        }
        let _ = cli;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn server_extras_preserve_existing_server_properties() {
        let dir = scratch_dir("srv-extras");
        std::fs::write(dir.join("server.properties"), "max-players=3\n").unwrap();
        let actions = stage_server_extras(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("server.properties")).unwrap(),
            "max-players=3\n"
        );
        assert!(actions.iter().any(|a| a.action == "kept"));
        for name in ["start.sh", "start.bat"] {
            let path = dir.join(name);
            assert!(path.is_file(), "missing {name}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111, 0o111);
            }
        }

        // A fresh directory gets the starter file.
        let fresh = scratch_dir("srv-extras-fresh");
        stage_server_extras(&fresh).unwrap();
        let props = std::fs::read_to_string(fresh.join("server.properties")).unwrap();
        assert!(props.contains("server-port=25565"), "{props}");
        assert!(props.contains("online-mode=true"), "{props}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh);
    }

    // ---------------------------------------------------- client facts

    #[test]
    fn client_facts_are_best_effort_outside_runtime_required() {
        let root = scratch_dir("client-facts-missing");
        write_minimal_runtime_tree(&root);
        // A runtime-complete tree without the client facts still satisfies
        // the server payload contract: the facts are client-only extras.
        assert!(missing_runtime_data(&root).is_empty());
        assert_eq!(
            missing_client_facts(&root),
            CLIENT_FACTS_ARTIFACTS.to_vec()
        );
        // Installing validated artifacts satisfies the client check.
        std::fs::write(
            root.join("assets/vanilla_graphics_facts_1211.json"),
            graphics_facts_json(),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/vanilla_world_facts_1211.json"),
            world_facts_json(),
        )
        .unwrap();
        assert!(missing_client_facts(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn client_facts_validators_accept_pinned_shapes() {
        let root = scratch_dir("client-facts-valid");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let graphics = root.join("assets/vanilla_graphics_facts_1211.json");
        let world = root.join("assets/vanilla_world_facts_1211.json");
        std::fs::write(&graphics, graphics_facts_json()).unwrap();
        std::fs::write(&world, world_facts_json()).unwrap();
        assert!(runtime_asset_file_valid(
            &graphics,
            "assets/vanilla_graphics_facts_1211.json"
        ));
        assert!(runtime_asset_file_valid(
            &world,
            "assets/vanilla_world_facts_1211.json"
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn client_facts_validators_reject_foreign_or_broken_artifacts() {
        let root = scratch_dir("client-facts-broken");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let graphics = root.join("assets/vanilla_graphics_facts_1211.json");
        let world = root.join("assets/vanilla_world_facts_1211.json");
        let graphics_good = graphics_facts_json();
        let world_good = world_facts_json();
        for broken in [
            // Wrong extractor provenance.
            graphics_good.replacen(
                "tools/vanilla_graphics_facts.py",
                "tools/other.py",
                1,
            ),
            // Server-jar provenance instead of the client jar pin.
            graphics_good.replacen(VANILLA_CLIENT_JAR_SHA1, VANILLA_SERVER_SHA1, 1),
            // Truncated dye table (comma included so the JSON stays parseable
            // and the count invariant is what rejects it).
            graphics_good.replacen(
                ",{\"id\":15,\"name\":\"dye15\",\"firework\":\"#FFFFFF\",\"sRGB\":\"#FFFFFF\",\"text\":\"#FFFFFF\"}",
                "",
                1,
            ),
            // Reordered item-use rows.
            graphics_good.replacen(
                "\"entries\":[{\"id\":\"minecraft:apple\",\"use_anim\":\"EAT\",\"use_ticks\":32,\"source\":\"test\"},{\"id\":\"minecraft:bow\"",
                "\"entries\":[{\"id\":\"minecraft:bow\",\"use_anim\":\"BOW\",\"use_ticks\":40,\"source\":\"test\"},{\"id\":\"minecraft:apple\"",
                1,
            ),
            // Wrong extractor version.
            graphics_good.replacen("\"extractor_version\":4", "\"extractor_version\":3", 1),
        ] {
            std::fs::write(&graphics, broken).unwrap();
            assert!(
                !runtime_asset_file_valid(
                    &graphics,
                    "assets/vanilla_graphics_facts_1211.json"
                ),
                "graphics fixture must fail validation"
            );
        }
        for broken in [
            world_good.replacen(
                "tools/vanilla_world_facts.py",
                "tools/other.py",
                1,
            ),
            world_good.replacen(VANILLA_CLIENT_JAR_SHA1, VANILLA_SERVER_SHA1, 1),
            // Registry count drift.
            world_good.replacen("\"count\":64", "\"count\":63", 1),
            // Behaviour histogram drift: one fewer peaceful despawn.
            world_good.replacen(
                "\"should_despawn_in_peaceful\":true",
                "\"should_despawn_in_peaceful\":false",
                1,
            ),
            // Missing mob-variant family.
            world_good.replacen("\"mob_variants\"", "\"mob_variants_x\"", 1),
            world_good.replacen("\"extractor_version\":6", "\"extractor_version\":5", 1),
        ] {
            std::fs::write(&world, broken).unwrap();
            assert!(
                !runtime_asset_file_valid(&world, "assets/vanilla_world_facts_1211.json"),
                "world fixture must fail validation"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn client_jar_candidates_probe_game_dirs_then_os_dirs() {
        let home = Path::new("/home/test");
        let probe = PathBuf::from("/games/megu");
        let custom_instances = PathBuf::from("/custom/prismlauncher/instances");
        let jars = client_jar_candidates_for_os(&JarSearchEnv {
            os: installer::OsKind::Linux,
            home,
            appdata: None,
            localappdata: None,
            xdg_data_home: Some(Path::new("/xdg/data")),
            xdg_cache_home: Some(Path::new("/xdg/cache")),
            minecraft_dirs: std::slice::from_ref(&probe),
            prism_instances_dirs: std::slice::from_ref(&custom_instances),
        });
        // Install-root game dirs are probed first, in order.
        assert_eq!(jars[0], probe.join(CLIENT_VERSION_JAR));
        assert_eq!(jars[1], probe.join(CLIENT_MEGU_JAR));
        assert_eq!(jars[2], probe.join("1.21.1.jar"));
        // The OS-standard dirs follow, with the Flatpak fallback on Linux.
        assert!(jars.contains(&home.join(".minecraft/versions/1.21.1/1.21.1.jar")));
        assert!(jars.contains(
            &home.join(".var/app/com.mojang.Minecraft/.minecraft/versions/1.21.1/1.21.1.jar")
        ));
        assert!(jars.contains(
            &Path::new("/xdg/data")
                .join("PrismLauncher/instances")
                .parent()
                .unwrap()
                .join(CLIENT_PRISM_JAR)
        ));
        assert!(jars.contains(
            &Path::new("/xdg/data")
                .join("ModrinthApp/meta/versions/1.21.1/1.21.1.jar")
        ));
        // Injected Prism instances contribute libraries/ and ModrinthApp/meta/.
        assert!(jars.contains(&PathBuf::from(
            "/custom/prismlauncher/libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar"
        )));
        assert!(jars.contains(&PathBuf::from(
            "/custom/ModrinthApp/meta/versions/1.21.1/1.21.1.jar"
        )));
        // XDG cache dir last.
        assert_eq!(
            jars.last().unwrap(),
            &PathBuf::from("/xdg/cache/megu/versions/1.21.1/1.21.1.jar")
        );
        // Dedup keeps the first occurrence.
        let unique = jars.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), jars.len());
    }

    #[test]
    fn vanilla_client_jar_flag_parses_and_conflicts() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cli = parse(&args(&[
            "client",
            "--vanilla-client-jar",
            "/tmp/client.jar",
            "--accept-eula",
        ]))
        .unwrap();
        assert_eq!(
            cli.vanilla_client_jar,
            Some(PathBuf::from("/tmp/client.jar"))
        );
        // Server and Prism lanes may also pin the client jar.
        assert!(parse(&args(&[
            "server",
            "--dir",
            "x",
            "--vanilla-client-jar",
            "j"
        ]))
        .is_ok());
        assert!(parse(&args(&["prism", "--vanilla-client-jar", "j"])).is_ok());
        // Portable/uninstall have no runtime data to generate.
        assert!(parse(&args(&[
            "portable",
            "--dir",
            "x",
            "--vanilla-client-jar",
            "j"
        ]))
        .is_err());
        assert!(parse(&args(&["uninstall", "--vanilla-client-jar", "j"])).is_err());
        // --no-runtime-data and a pinned jar contradict each other.
        assert!(parse(&args(&[
            "client",
            "--vanilla-client-jar",
            "j",
            "--no-runtime-data"
        ]))
        .is_err());
    }
}
