<div align="center">
  <img src="website/logo.svg" width="96" height="96" alt="Megu logo">
  <h1>Megu</h1>
  <p><strong>Clean-room Rust server &amp; native GPU client for Minecraft: Java Edition 1.21.1 — zero JVM, zero OpenGL.</strong></p>
  <p>
    <a href="https://github.com/nekomario28/megu-mc/releases"><img src="https://img.shields.io/github/v/release/nekomario28/megu-mc?include_prereleases&style=flat-square&label=release&color=e05d44" alt="Latest Release"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/ci.yml?style=flat-square&label=CI" alt="CI"></a>
    <a href="https://megu.megumin.tech/"><img src="https://img.shields.io/badge/minecraft-1.21.1-2ea44f?style=flat-square" alt="Minecraft 1.21.1"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-LGPL--3.0--or--later-blue?style=flat-square" alt="License: LGPL-3.0-or-later"></a>
  </p>
  <p>
    <strong>English</strong> · <a href="README.ja.md"><strong>日本語</strong></a> · <a href="https://megu.megumin.tech/"><strong>Website</strong></a> · <a href="https://github.com/nekomario28/megu-mc/releases"><strong>Downloads</strong></a> · <a href="docs/operator-guide.md"><strong>Docs</strong></a> · <a href="https://github.com/nekomario28/megu-mc/discussions"><strong>Discussions</strong></a>
  </p>
</div>

---

Megu is an open-source, clean-room reimplementation of **Minecraft: Java Edition 1.21.1** in Rust: a dedicated server (`megu`) and a pure-`wgpu` native GPU client (`megu-client-gpu`) built for low CPU/RAM usage, fast startup, and zero JVM or OpenGL dependencies.

> **Beta (`v0.1.0-beta.18`)** — works today: **100% Vanilla 1.21.1 Survival & Creative gameplay**, **full-range worldgen parity** (85,065,728 / 85,065,728 cells, 0 block and 0 block-entity mismatches across 6 signed seeds × 3 dimensions × 63 reachable biomes × 34 structures), native Vulkan / DX12 / Metal rendering with GPU Distant LOD, and data-driven / tiered mods. Still in progress: arbitrary Java Mixin execution and third-party real-world modpack long-run QA. See the [Roadmap](specs/ROADMAP.md) and [Operator Guide](docs/operator-guide.md).

## Highlights

- **Dedicated Server (`megu`)**: Vanilla 1.21.1 protocol 767 on port `25565`, async chunk delivery, built-in anti-cheat with Aeronautics-friendly defaults, hardened auth & DDoS limits, reversible Vanilla Anvil world import/export, TTY TUI / `--cli`, `systemd` `sd_notify`, and Docker support.
- **Native GPU Client (`megu-client-gpu`)**: Pure `wgpu` (Vulkan / DX12 / Metal) with a **Pure Vanilla** default render path (zero post-processing overhead), live Vanilla **`Graphics: Fast / Fancy / Fabulous!`** with `options.txt` `graphicsMode:` persistence, **GPU Distant LOD** terrain (opt-in `LodMode`, per-state Vanilla map colours, zero work when `Off`), opt-in **Rich** visuals and audio toggles, first-launch hardware auto-tune, optional RAM budget cap, E2EE Friends, and isolated `127.0.0.1` LAN hosting. Reuses an existing 1.21.1 client JAR from Official Launcher, PrismLauncher, or Modrinth App (or downloads and SHA-1-verifies it from Mojang's CDN — no Mojang assets ship in this repository).
- **Data-driven Vanilla audio**: datapack/JAR biome BGM and `#minecraft:plays_underwater_music`, cave mood ambience, underwater loop/additions, rain ambient beds, and all 23 Vanilla `NoteBlockInstrument` sounds (including mob-head `imitate.*`) on real `SoundSource` buses, with pure-Vanilla unity gain on first launch (`master: 100`, `music: 100`, `Loud Sound Limiter` OFF at `100%`).
- **Opt-in Extensions (all OFF by default)**: **Immersive / Seamless Portals** (see-through recursive portal rendering), QoL helpers (auto-reconnect, shulker peek, quick-stack, hunger preview), enhanced lighting/world rules, and **`VCR1` proximity voice** — dependency-free: an embedded UDP relay armed by `MEGU_VOICE_*` (default OFF, loopback bind, per-session secret issued over `megu:voice_v1` / `VCFG`) plus a client core with IMA-ADPCM 48 kHz frames, OS mic capture, Settings → Audio toggles and `KeyV` push-to-talk / `KeyN` mic mute.
- **Mods & Native SDK**: Drop data-driven mods into `mods/` with no Java required, run tiered JVM-free NeoForge / Fabric packs (`--compat-jar`, Create offload, pre-flight via `megu-mod-check` or [megu.megumin.tech/#checker](https://megu.megumin.tech/#checker)), or build native `.mmod` / sandboxed WASM mods with [`sdk/megu-mod-sdk`](sdk/megu-mod-sdk).

## Measured Performance

`WARM=1 bash tools/load_compare.sh 20 0` — 20-second moving-viewer load test on Linux x86_64 (Vanilla 1.21.1 `server.jar` vs `megu`):

| Metric | **Megu** | Vanilla 1.21.1 | Δ |
| :--- | ---: | ---: | ---: |
| CPU time | **3.42 s** | 5.39 s | **−37%** |
| CPU ms per delivered chunk | **20.60 ms/chunk** | 32.87 ms/chunk | **−37%** |
| Memory (VmRSS) | **331 MiB** | 1,122 MiB | **−70%** |
| Threads | **16** | 66 | **−76%** |

<sub>Same seed (`0`), `level-type=minecraft:normal`, view distance `4` / simulation distance `5`, identical movement script, compression `-1`, and `MEGU_ANTICHEAT=off`. Idle `megu` sits at ~122 MiB. Megu is a beta implementing fewer vanilla subsystems, so part of the gap reflects less work rather than strictly cheaper work.</sub>

## Quick Start

### Download

Prebuilt installers and universal bundles (`megu`, `megu-client-gpu`, `megu-installer`) are published on **[megu.megumin.tech/#downloads](https://megu.megumin.tech/#downloads)** and **[GitHub Releases](https://github.com/nekomario28/megu-mc/releases)** alongside `SHA256SUMS.txt`:

Running the installer or the one-line command registers **`Megu (1.21.1)`** as a version in the Minecraft Launcher, so you just pick it and click Play — no Java, no Python, nothing else to install.

| Platform | Installer / Command | Universal Bundle |
| :--- | :--- | :--- |
| **Windows (x64)** | [`megu-installer-windows-x64.exe`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-installer-windows-x64.exe) · `irm https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_windows.ps1 \| iex` | [`megu-windows-x64.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-windows-x64.zip) |
| **macOS (Universal)** | [`megu-installer-macos-universal`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-installer-macos-universal) · `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_macos.sh \| sh` | [`megu-macos-universal.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-macos-universal.tar.gz) |
| **Linux (x64, glibc)** | [`megu-installer-linux-x64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-installer-linux-x64) · `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_linux.sh \| sh` | [`megu-linux-x64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-linux-x64.tar.gz) |
| **Linux (ARM64, glibc)** | [`megu-installer-linux-arm64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-installer-linux-arm64) | [`megu-linux-arm64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-linux-arm64.tar.gz) |
| **Prism Launcher** | [`megu-prism-1.21.1.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-prism-1.21.1.zip) | Bridge mod: [`megu-integrated.jar`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.18/megu-integrated.jar) |

Additional targets (`musl`, FreeBSD, RISC-V 64, Windows ARM64) are listed in the [Platform Support Matrix](docs/PLATFORMS.md). Verify any release archive against `SHA256SUMS-all.txt` before running:

```sh
TAG=v0.1.0-beta.18; TARGET=linux-x64; ARCHIVE="megu-${TARGET}.tar.gz"
curl -fsSLO "https://github.com/nekomario28/megu-mc/releases/download/${TAG}/${ARCHIVE}"
curl -fsSLO "https://github.com/nekomario28/megu-mc/releases/download/${TAG}/SHA256SUMS-all.txt"
grep "  ${ARCHIVE}$" SHA256SUMS-all.txt | sha256sum -c - && tar -xzf "${ARCHIVE}" && "./megu-${TAG}-${TARGET}/megu-installer"
```

### Run a Server

```sh
./megu-installer server --dir ./megu-server
# Review ./megu-server/eula.txt and set eula=true:
cd ./megu-server && ./megu   # listens on port 25565
```

Import an existing Vanilla world with `--import-anvil` or `MEGU_ANVIL_WORLD_DIR`.

### Build From Source

Requires **Rust `1.98.0`** ([rust-toolchain.toml](rust-toolchain.toml)) and Python 3:

```sh
python3 tools/dev_check.py
cargo build --locked --release                                    # dedicated server (megu)
cargo build --locked --release --manifest-path client-gpu/Cargo.toml  # native GPU client
```

## Documentation

| Topic | Guide |
| :--- | :--- |
| Server setup, config, commands &amp; Docker | **[Operator Guide](docs/operator-guide.md)** · **[Security Notes](SECURITY_NOTES.md)** |
| Supported OS / architectures | **[Platform Support Matrix](docs/PLATFORMS.md)** |
| Modpacks, JAR pre-flight &amp; compatibility | **[Mod Compatibility](docs/mod-compatibility.md)** |
| Authoring `.mmod`, WGSL shaders &amp; WASM mods | **[Mod SDK Guide](docs/mod-sdk-guide.md)** · **[Mod Author Guide](docs/mod-author-guide.md)** · **[Rust/WASM Mods](docs/rust-native-mods.md)** |
| Friend invites without port forwarding | **[Friend Play &amp; E2EE](docs/friend-play-e2ee.md)** |
| Architecture, crate map &amp; dev workflow | **[Development Guide](docs/development.md)** · **[Crate Architecture](docs/architecture-crates.md)** · **[DESIGN.md](DESIGN.md)** |
| Vanilla 1.21.1 survival parity status | **[Vanilla Parity Checklist](docs/VANILLA_PARITY_CHECKLIST.md)** |

## Community &amp; License

- **Discussions &amp; Bugs:** [GitHub Discussions](https://github.com/nekomario28/megu-mc/discussions) · [Bug Report Form](https://megu.megumin.tech/#report) (no GitHub account required)
- **Contributing:** See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). All commits require DCO sign-off (`git commit -s`). Report vulnerabilities via [SECURITY.md](SECURITY.md).
- **Support:** Free OSS — support CI &amp; hardware testing via **[GitHub Sponsors](https://github.com/sponsors/nekomario28)**, or contact **[partners@megumin.tech](mailto:partners@megumin.tech)**.
- **License:** **[LGPL-3.0-or-later](LICENSE)** (companion GPLv3 text in [docs/COPYING.GPL](docs/COPYING.GPL); see [LICENSING.md](LICENSING.md), [NOTICE](NOTICE), and [THIRD_PARTY.md](THIRD_PARTY.md)). Third-party Mod JARs loaded at runtime remain under their own licenses.

*Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. ([TRADEMARK.md](TRADEMARK.md))*
