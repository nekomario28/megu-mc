# In-World Display & Screen-Sharing Surface Plan (Post-Vanilla Extras)

Date: 2026-11-30
Status: Design plan / deferred `extras`-tier feature (strictly opt-in, zero impact on `VisualStylePreset::Vanilla` or vanilla core).

## 1. Core Architectural Principle: Separate "Display Surface" from "Content Source"

Never embed Chromium/CEF directly into the vanilla client engine (adds 150+ MB binary weight, severe CVE/RCE maintenance burden, and heavy RAM/CPU usage).

Instead, build ONE lightweight `extras`-tier **In-World Dynamic Display Surface**:
- **World geometry**: Multiblock planar screen (`InWorldScreen` BER/quad, aspect-preserving UV mapping, optional emissive luminance, distance-based LOD/FPS throttling, automatic pause when off-screen or > 48 blocks away).
- **GPU surface**: Single bounded `wgpu::Texture` (`Rgba8UnormSrgb` or NV12->RGB compute pass, capped max resolution e.g. 1280×720 or 1920×1080, hard VRAM budget).
- **Audio integration**: Optional spatialized audio stream attached to the screen's 3D world center (routed through Megu's `spatial_audio.rs` so walking behind a wall naturally muffles the screen's audio!).

## 2. Two Pluggable Content Sources

### A. In-World Screen Sharing (First & Highest-ROI — Lightest & Safest!)
- Reuses Megu's existing E2EE friend/voice relay (`proto/src/frl_e2ee.rs`, `voice_relay.rs`, `friend_relay.rs`).
- Capture: OS-native capture (PipeWire/XDG Desktop Portal on Linux, DXGI Desktop Duplication on Windows, ScreenCaptureKit on macOS) — zero browser dependency.
- Transport: Hardware-accelerated low-latency video stream (WebRTC / E2EE relay frame stream, adaptive bitrate & FPS).
- UX: Right-click screen -> "Share Window / Screen" (with explicit OS consent dialog & visible live-indicator border).

### B. Interactive Web Display (Optional Out-of-Process Sandboxed WebView)
- Runs strictly in an isolated child process (OS native WebView / optional separate browser runtime download) rendering offscreen RGBA frames into shared memory -> uploaded to the same `InWorldScreen` `wgpu::Texture`.
- Input forwarding (pointer hover/click/scroll/keyboard) only when the player explicitly focuses the screen (ESC releases immediately).

## 3. Mandatory Security & Layering Invariants

- **Strict `extras` tier** (`tools/check_layers.py`): zero dependency from `engine` or `platform` onto web/screen-share code.
- **Zero forced external loads**: Servers CANNOT silently force clients to open arbitrary third-party URLs (prevents IP-grabbing, drive-by exploits, NSFW abuse). Every web URL or screen-share stream requires explicit client-side opt-in / allowlist approval and HTTPS-only enforcement.
- **Resource bounds**: Hard caps on concurrent active screens (e.g. 4), texture VRAM, decode CPU budget, and automatic mute/pause when out of view or in background.
