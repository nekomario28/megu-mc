<div align="center">
  <img src="website/logo.svg" width="96" height="96" alt="Megu logo">
  <h1>Megu</h1>
  <p><strong>Clean-room Rust server &amp; native GPU client for Minecraft: Java Edition 1.21.1 — zero JVM, zero OpenGL.</strong></p>
  <p>
    <a href="https://github.com/nekomario28/megu-mc/releases"><img src="https://img.shields.io/github/v/release/nekomario28/megu-mc?include_prereleases&style=flat-square&label=release&color=e05d44" alt="Latest Release"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/ci.yml?style=flat-square&label=CI" alt="CI"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/cross-platform.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/cross-platform.yml?style=flat-square&label=Cross-Platform" alt="Cross-Platform"></a>
    <a href="https://megu.megumin.tech/"><img src="https://img.shields.io/badge/minecraft-1.21.1-2ea44f?style=flat-square" alt="Minecraft 1.21.1"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-LGPL--3.0--or--later-blue?style=flat-square" alt="License: LGPL-3.0-or-later"></a>
    <a href="https://github.com/sponsors/nekomario28"><img src="https://img.shields.io/github/sponsors/nekomario28?label=Sponsors&color=db61a2&style=flat-square" alt="GitHub Sponsors"></a>
  </p>
  <p>
    <strong>English</strong> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="https://megu.megumin.tech/"><strong>Website</strong></a> · <a href="https://github.com/nekomario28/megu-mc/releases"><strong>Downloads</strong></a> · <a href="docs/operator-guide.md"><strong>Docs</strong></a> · <a href="https://github.com/nekomario28/megu-mc/discussions"><strong>Discussions</strong></a> · <a href="https://megu.megumin.tech/#support"><strong>Support</strong></a>
  </p>
</div>

---

Megu is a free, open-source, clean-room reimplementation of **Minecraft: Java Edition 1.21.1** in Rust: a dedicated server (`megu`) and a pure-`wgpu` native GPU client (`megu-client-gpu`) built for low memory usage, fast startup, and zero JVM or OpenGL dependencies.

> **Beta Status (`v0.1.0-beta.2`)**: Pre-release software. Core 1.21.1 survival gameplay, native Vulkan / DX12 / Metal rendering, and data-driven mods work today, while 100% general-seed worldgen parity and arbitrary Java Mixin execution remain in progress. See the [Roadmap](specs/ROADMAP.md) and [Operator Guide](docs/operator-guide.md).

## Why Megu

| Dedicated Server (`megu`) | Native GPU Client (`megu-client-gpu`) | Mods &amp; Native SDK |
| :--- | :--- | :--- |
| Vanilla 1.21.1 protocol 767 on port **25565** | Pure `wgpu` (Vulkan / DX12 / Metal) — zero OpenGL, zero JVM | Native `.mmod` format + `--compat-jar` for Modrinth / CurseForge JARs |
| Async chunk delivery + pre-compressed chunk-frame cache | Vanilla-by-default render path + opt-in enhanced visuals &amp; QoL | Tiered JVM-free NeoForge / Fabric compatibility (`Create 6.0.10`, data-driven packs) |
| Pure-Rust TTY TUI / `--cli`, `systemd` `sd_notify`, Docker | First-launch hardware auto-tune + optional RAM budget slider | JVM-free pre-flight via `megu-mod-check` or [megu.megumin.tech/#checker](https://megu.megumin.tech/#checker) |
| Hardened auth, DDoS limits &amp; zero-unwrap packet ingress | Reuses Official Launcher, PrismLauncher &amp; Modrinth App assets | Sandboxed WASM runtime (`megu-wasm-mod-runtime`) + [`sdk/megu-mod-sdk`](sdk/megu-mod-sdk) |
| Reversible Vanilla Anvil world import &amp; export | E2EE Friends &amp; isolated `127.0.0.1:0` LAN hosting | Drop data-driven mods in `mods/` — no Java required |

## Measured Performance

`WARM=1 bash tools/load_compare.sh 20 0` — 20-second **moving-viewer** load test (same seed, view distance, and movement script, Linux x86_64): Vanilla 1.21.1 `server.jar` vs `megu`.

| Metric | **Megu** | Vanilla 1.21.1 | Δ |
| :--- | ---: | ---: | ---: |
| CPU time | **3.42 s** | 5.39 s | **−37%** |
| CPU ms per delivered chunk | **20.60 ms/chunk** | 32.87 ms/chunk | **−37%** |
| Memory (VmRSS) | **331 MiB** | 1,122 MiB | **−70%** |
| Threads | **16** | 66 | **−76%** |

<sub>**CPU ms per delivered chunk** is total server CPU time over the measured window divided by the chunks delivered to the driver (login + moving window). Identical conditions on both sides: seed `0`, `level-type=minecraft:normal`, view distance `4` / simulation distance `5`, identical movement script, network compression disabled (`-1`), and anti-cheat off on `megu` (`MEGU_ANTICHEAT=off`) so neither side pays codec cost or kicks the driver. Idle `megu` sits at ~122 MiB. Honest scope: Megu is a beta implementing fewer vanilla subsystems, so part of the gap reflects less work rather than strictly cheaper work.</sub>

## Quick Start

### Players

Download an installer or universal bundle from **[megu.megumin.tech/#downloads](https://megu.megumin.tech/#downloads)** or **[GitHub Releases](https://github.com/nekomario28/megu-mc/releases)**:

| Platform | Installer / Quick Command | Universal Bundle |
| :--- | :--- | :--- |
| **Windows (x64)** | [`megu-installer-windows-x64.exe`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-windows-x64.exe) (`gui` arg for GUI mode) | [`megu-windows-x64.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-windows-x64.zip) |
| **macOS (Apple Silicon + Intel)** | [`megu-installer-macos-universal`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-macos-universal) | [`megu-macos-universal.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-macos-universal.tar.gz) |
| **Linux (x86_64, glibc)** | `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_linux.sh \| sh` or [`megu-installer-linux-x64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-linux-x64) | [`megu-linux-x64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-linux-x64.tar.gz) |
| **Linux (ARM64, glibc)** | [`megu-installer-linux-arm64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-linux-arm64) | [`megu-linux-arm64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-linux-arm64.tar.gz) |
| **Prism Launcher** | [`megu-prism-1.21.1.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-prism-1.21.1.zip) (or `megu-installer prism`) | Optional bridge mod: [`megu-integrated.jar`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-integrated.jar) |

- Each universal bundle ships `megu` (dedicated server), `megu-client-gpu` (native GPU client), and `megu-installer`.
- On first launch, `megu-client-gpu` reuses an existing 1.21.1 client JAR from the Official Launcher, PrismLauncher, or Modrinth App — or downloads and SHA-1-verifies it directly from Mojang's CDN. **Clean-room:** no Mojang code or assets ship in this repository.
- No Java or `-Xmx` tuning required. Adjust the optional RAM budget anytime in **Settings → Video**.
- Additional targets (static `*-musl` Linux servers, dynamic `*-musl` GPU clients, FreeBSD x86_64, Linux RISC-V 64, Windows ARM64) are opt-in release lanes; see the [Platform Support Matrix](docs/PLATFORMS.md).

### Server Admins

```sh
./megu-installer server --dir ./megu-server
# Review the Minecraft EULA and set eula=true in ./megu-server/eula.txt:
cd ./megu-server && ./megu                 # defaults to port 25565
```

Import an existing Vanilla world anytime with `--import-anvil` or `MEGU_ANVIL_WORLD_DIR`.

<details>
<summary><strong>Verify a pinned Linux bundle with SHA-256 before extracting (v0.1.0-beta.2)</strong></summary>

The release publishes `SHA256SUMS.txt` and `SHA256SUMS-all.txt`. Extract just your target archive's entry before running `sha256sum -c`:

```sh
TAG=v0.1.0-beta.2
TARGET=linux-x64
ARCHIVE="megu-${TARGET}.tar.gz"
BASE="https://github.com/nekomario28/megu-mc/releases/download/${TAG}"
curl -fLO "${BASE}/${ARCHIVE}"
curl -fLO "${BASE}/SHA256SUMS-all.txt"
grep -F "  ${ARCHIVE}" SHA256SUMS-all.txt > SHA256SUMS.txt
test "$(wc -l < SHA256SUMS.txt)" -eq 1
sha256sum -c SHA256SUMS.txt
tar -xzf "${ARCHIVE}"
"./megu-${TAG}-${TARGET}/megu-installer" server --dir ./megu-server
```

</details>

## Verified Feature Highlights (v0.1.0-beta.2)

- **Server (`megu`):**
  - Vanilla 1.21.1 protocol 767 (port **25565**): **58/58** C2S Play packets, **51/51** GameRules, **92/92** Brigadier command roots, **42/42** Enchantments, **39/39** Effects, Vanilla fuels and death messages.
  - Backed by automated 1.21.1 bytecode specification gates covering redstone/fluid/portal physics, entity physics, combat/survival, and spawning/village rules.
  - Pure-Rust TTY auto-detect TUI or `--cli`, `systemd` `sd_notify`, Hub (`/server`, `/hub`, `/world`), Survival Moderator (`/megu mod`), hardened auth / DDoS limits / zero-unwrap ingress, and NeoForge / Fabric configuration negotiation.
- **Native GPU Client (`megu-client-gpu`):**
  - Pure `wgpu` (Vulkan / DX12 / Metal) with a **strictly vanilla default render path**, first-launch hardware auto-tune, unified keyboard/mouse/container/mod keybinding, per-part lit entities/mobs/block entities, mob shadows, data-driven dynamic lights, and 3D enchantment glint on held items and worn armor (2D item icons await the icon foil pass).
  - First-launch audio defaults to 50% master / 45% music with a `Loud Sound Limiter` dB meter.
  - Installed / `[+ Browse]` Mod Menu with in-process Soft Reload, Tier-2 `megu:gui_v1` mod HUD overlay, E2EE Friends, isolated `127.0.0.1:0` LAN hosting, OS locale, clipboard, Japanese IME, and 4-line sign editing.
- **Opt-in Extensions (all OFF by default for strict Vanilla parity):**
  - **Seamless Portals** (Mods → Built-in Modules): see-through recursive portal rendering (up to depth 3), End arrival comfort curve, and one-way closing-rift effect.
  - **Seamless QoL** (Settings → QoL): auto-reconnect, chat scroll lock, status toasts, hunger/saturation preview, shulker tooltip peek, auto-replenish, and quick-stack nearby.
  - **Enhanced Optics &amp; World Rules:** eye-comfort optics (`comfort_exposure`, `indirect_light_bounce`, Snell water refraction, three-layer translucent clouds), 3D directional shadow-light gameplay (`directional_shadow_light` / `/megu shadowlight`), chunk-loader-free O(1) unloaded catch-up (`lazy_catchup` / `/megu lazycatchup`), and custom-shaped Nether portals (`MEGU_CUSTOM_PORTAL_SHAPES=1`).

> These highlights describe wired, tested capabilities — not a claim of 100% general-seed Vanilla worldgen/AI parity or arbitrary Java Mixin execution. See the [Operator Guide](docs/operator-guide.md) for current limits.

## Architecture

14 standalone crates plus the root server — no Cargo workspace; each `Cargo.toml` is its own source of truth. See **[Crate Architecture](docs/architecture-crates.md)** and **[DESIGN.md](DESIGN.md)**.

| Crate | Owns |
| :--- | :--- |
| `megu` (root) | Dedicated server — protocol 767 gameplay, tick engine, worldgen, saves |
| `megu-core` | Canonical version constants, `ResourceLocation`, Java-exact RNG, vanilla math |
| `megu-proto` | Protocol IR &amp; packet tables (767/777), codec, `VCR1` voice relay, seamless portal math |
| `megu-state-store` | 64-shard runtime store, `STV1` snapshots, `1.21.1 ↔ 26.3` DataFixer, Anvil inspector |
| `megu-server-files` | `server.properties`/eula/ops persistence, `megu-installer`/`megu-init`/`megu-admin`, claims &amp; parties |
| `mod-adapter-core` · `create-adapter` · `mod-offload` | Zero-JVM mod classification, Mixin→Event lifting, Create/orbital offload, factory &amp; combat kernels |
| `megu-wasm-mod-runtime` | Sandboxed, fuel-metered Tier-2 WebAssembly mod runtime with per-plugin fault quarantine &amp; rollback |
| `megu-kernel` · `megu-client-mesh` · `megu-client-ui` | Protocol-767 client kernel, voxel mesher + `VFX1` engine, pure-Rust client UI screens |
| `megu-client` · `megu-client-gpu` | Headless/CLI client; windowed `winit` + `wgpu` native GPU client |
| `megu-mod-sdk` | Typed builders, `.mmod` packaging, in-memory mod test harness |

## Building From Source

Requires **Rust `1.98.0`** (pinned in [rust-toolchain.toml](rust-toolchain.toml)) and Python 3:

```sh
python3 tools/dev_check.py
cargo build --locked --release
```

## Documentation

| Topic | Guide |
| :--- | :--- |
| Server setup, config, commands &amp; Docker | **[Operator Guide](docs/operator-guide.md)** · **[Security Notes](SECURITY_NOTES.md)** |
| Supported OS / architectures &amp; opt-in lanes | **[Platform Support Matrix](docs/PLATFORMS.md)** |
| Modpacks, JAR pre-flight &amp; compatibility tiers | **[Mod Compatibility](docs/mod-compatibility.md)** |
| Authoring `.mmod` / WGSL shaders / WASM mods | **[Mod SDK Guide](docs/mod-sdk-guide.md)** · **[Mod &amp; Shader Author Guide](docs/mod-author-guide.md)** · **[Rust/WASM Mods](docs/rust-native-mods.md)** · **[SDK Agent Guide](sdk/AGENTS.md)** |
| Friend invites without port forwarding (`FRL3` E2EE) | **[Friend Play &amp; E2EE](docs/friend-play-e2ee.md)** |
| Local test tiers, crate graph &amp; design rules | **[Development Guide](docs/development.md)** · **[Crate Architecture](docs/architecture-crates.md)** · **[DESIGN.md](DESIGN.md)** |
| Vanilla 1.21.1 survival parity checklist | **[Vanilla Parity Checklist](docs/VANILLA_PARITY_CHECKLIST.md)** |

## Community, Support &amp; License

- **Questions &amp; ideas:** [GitHub Discussions](https://github.com/nekomario28/megu-mc/discussions) · **Bug reports (no GitHub account needed):** [megu.megumin.tech/#report](https://megu.megumin.tech/#report)
- **Contributing:** See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). All commits require DCO sign-off (`git commit -s`). Report vulnerabilities privately via [SECURITY.md](SECURITY.md).
- **Support Us:** Megu is 100% free OSS. Support ongoing CI runners and hardware testing via **[GitHub Sponsors](https://github.com/sponsors/nekomario28)**, or contact **[partners@megumin.tech](mailto:partners@megumin.tech)** for hosting &amp; commercial partnerships.
- **License:** **[LGPL-3.0-or-later](LICENSE)** (companion GPLv3 text in [docs/COPYING.GPL](docs/COPYING.GPL); see [LICENSING.md](LICENSING.md), [NOTICE](NOTICE), and [THIRD_PARTY.md](THIRD_PARTY.md)). Independent third-party Mod JARs loaded at runtime remain under their own licenses.

*Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. ([TRADEMARK.md](TRADEMARK.md))*
