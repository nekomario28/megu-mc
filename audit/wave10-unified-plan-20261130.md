# Wave 10 Unified Plan — Cubic-3D × MeguNatural × Stellar Sky × Vanilla GUI × 4-File Installer Release × Full Audit

Date: 2026-11-30
Precondition: Wave 8+9 consolidated central verification (incl. real RX 7800 XT PNG visual inspection & live dual-server Protocol 767 diff) PASS and pushed to `origin/main`.

## Execution Principles
- All heavy implementation & integration delegated to `devin` / `devin2` (`swe-2-flash-medium` / `swe-2.1-max`); fallback to `pi` (max 2) / `opencode` `hy4` (max 4, always verified centrally).
- Strict zero file overlap across parallel no-build lanes; ONE consolidated central `bash tools/cargo_memsafe.sh` verification pass after all lanes finish.
- `VisualStylePreset::Vanilla` stays 100% pure vanilla 1.21.1; all enhancements are independent opt-in toggles inside **Megu Settings...** and defer automatically to user 3D resource packs.

## Wave 10 Workstreams (Zero-Overlap Lanes)

### 1. Cubic-3D Flora, Crops & Relief (`client-port/src/vanilla_plus_3d.rs`)
- Clean-room 3D voxel crop & flower archetypes (grain sheaf, root bulb, trellis fruit, layered head, 3 cupped/rosette flower forms) with **live atlas UV/color sampling** (matches vanilla + resource packs + Farmer's Delight naturally).
- Generic `SmartBotanicalExtrude` fallback for unknown modded flora/crops (slender stem, angled leaves, cupped top crown).
- Upward-blended foliage normals + `MAT_FLAG_FOLIAGE_BIT` + vertex AO so 3D flora integrates cleanly with `MeguNatural` CSM shadows, Backlit Foliage SSS, wind sway, and leaf-rustle audio.
- Automatic `DeferToResourcePack` whenever a user equips `3D Default`, `Crops-3D`, `Nautilus3D`, `Farmer's Delight Crops 3D`, etc.

### 2. Hybrid Cubic-Realistic Clouds & Stellar View Sky (`client-gpu/src/world_env_pass.rs`, `client-port/src/vanilla_plus_nature.rs`)
- **Hybrid Cubic Clouds**: Minecraft cubic voxel silhouette + Henyey-Greenstein silver lining, underside self-shadowing, warm dusk / cool moonlit rim, smooth horizon fade, and soft terrain cloud shadows / god-ray modulation.
- **Stellar View-Inspired Procedural Sky (< 0.1 ms WGSL)**: multi-magnitude blackbody-colored starfield, tilted Milky Way & dust lanes, rare meteors, cold-biome night aurora, HDR solar corona & 8-phase moon earthshine, **coupled to HDR Auto-Exposure** (dark adaptation reveals full Milky Way!) and dimension-driven profiles (Overworld, End, Eternal Starlight / Ad Astra).

### 3. Cross-System Visual × Audio × Season Coupling (`client-gpu/src/window.rs`, `client-gpu/src/renderer.rs`, `client-app/src/session.rs`)
- `SeasonSignal` drives MeguNatural foliage/leaf-fall/dust-motes/fireflies AND Spatial Audio `snow_acoustic_absorption` + rain humidity simultaneously.
- Unified cave-skylight geometry feeds Volumetric God-Rays + Auto-Exposure + Cave Reverb & Directional Acoustic Portal.
- Synchronous `SoundMixer` (`session.rs`) mirrors `AudioMixCore` `AcousticEnvironment` & `LongRange` class.
- Wire `Worldgen` / `LiveModBridge` `SeasonSignal` & `BlockOverlayStore` cleanly.

### 4. Pure Vanilla GUI Polish & Megu Settings Consolidation (`client-ui/src/state.rs`, `client-ui/src/layout.rs`)
- Keep all vanilla screens (`Options`, `Video`, `Music & Sounds`, `Controls`, `Language`, `Resource Packs`) strictly vanilla 1.21.1 2-column layout (single 14-step `30..540..600..Unlimited` Max Framerate slider, zero Megu clutter).
- Consolidate ALL independent toggles (MeguNatural, Cubic-3D Flora/Blocks, Hybrid Cubic Clouds, Stellar Sky, Spatial Audio, Shaders, QoL, FairPlay, custom 10–2000 FPS field) cleanly behind ONE **"Megu Settings..." / "Megu 設定..."** button.

### 5. Unified 4-File Release & NeoForge/Paper-Style `megu-installer` GUI (`.github/workflows/release.yml`, `server-files/src/bin/megu_installer.rs`)
- Consolidate 12+ release targets into **4 clear universal bundles + `SHA256SUMS.txt`**:
  - `megu-windows-x64.zip`
  - `megu-macos-universal.tar.gz` (`lipo` arm64 + x86_64)
  - `megu-linux-x64.tar.gz`
  - `megu-linux-arm64.tar.gz`
- Extend `megu-installer` with a minimal NeoForge/Paper-style GUI (Client / Server with custom directory picker / Portable) + headless CLI (`--server --dir <path>`).

### 6. Full Read-Only `hy4` Codebase & 1.21.1 JAR Audit
- Run bounded read-only `hy4` audit across gameplay, protocol, persistence, GUI, and rendering vs the pinned 1.21.1 JAR to catch any remaining subtle discrepancies or defects.

### Deferred Post-1.0 Extras (Already Documented)
- In-World Dynamic Screen & E2EE Screen Sharing (`audit/inworld-display-screenshare-plan-20261130.md`)
- End Seamless Portal optional presentation FX (smooth gravity transition / rift close: `audit/seamless-portal-end-design-20261130.md`)
