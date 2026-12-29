# Architecture

`megu` is the canonical server package and executable. Its standalone
crates and dependency edges are indexed in
[architecture-crates.md](architecture-crates.md), and the guiding design
principles (Rust-core / Go-shell split, typed domain boundaries, single-source
generation, unified transactions, and the Tier A/B de-hardcoding blueprint)
live in [DESIGN.md](../DESIGN.md). The capabilities below refer to modules
present in this tree at `v0.1.0-beta.19` (2026-12-23), on Minecraft `1.21.1`
(protocol 767, with the 777 session paths in `proto`).

## Crate capabilities

- **`mod-adapter-core`** — Zero-JVM JAR and bytecode Mixin inspection
  ([`class_mixin_scanner`](../mod-adapter-core/src/class_mixin_scanner.rs)),
  including safe `@Inject` Tier 2 event lifting; generic culinary recipes and
  compatible addon discovery
  ([`culinary_adapter`](../mod-adapter-core/src/culinary_adapter.rs));
  progression barriers, multi-part bosses, `CGD1` chunk-generation and
  `EAD1` entity-AI delegates, saturation/inventory QoL support, and
  region-blending hooks
  ([`world_extensions`](../mod-adapter-core/src/world_extensions.rs));
  universal NeoForge/Fabric/Quilt/Jar-in-Jar dependency resolution & validated
  Server Mod Sync ([`mod_sync`](../mod-adapter-core/src/mod_sync.rs)), live
  mod JAR loot-table overlay + NeoForge/Forge Global Loot Modifier evaluation
  ([`loot_modifier_engine`](../mod-adapter-core/src/loot_modifier_engine.rs)),
  vanilla-to-mod overwrite provenance diff tracking
  ([`provenance_diff`](../mod-adapter-core/src/provenance_diff.rs)), and
  generic creature behavior primitives
  ([`creature_primitives`](../mod-adapter-core/src/creature_primitives.rs)).
  [`bytecode_subset_vm`](../mod-adapter-core/src/bytecode_subset_vm.rs) verifies
  and executes an allowlisted, fuel-bounded `.class` method subset without a
  JVM; [`ecosystem_compat`](../mod-adapter-core/src/ecosystem_compat.rs),
  [`mine_cut_all`](../mod-adapter-core/src/mine_cut_all.rs), and
  [`custom_media`](../mod-adapter-core/src/custom_media.rs) contain bounded
  compatibility, opt-in bulk-action, and custom-media logic. Invasive Java
  hooks require separate Tier 3 delegation and validation.
- **`client-port`** — Vulkan mesh shaders, compute-driven multi-draw
  indirect, and `ClassicLowSpec` for legacy Intel HD/UHD devices with
  16 KiB uniform-buffer batches. The GPU pipeline includes Create-style
  kinetic instances and block-entity instancing for chests, item frames,
  and signs ([`gpu_pipeline`](../client-port/src/gpu_pipeline.rs)).
  [`model_baker`](../client-port/src/model_baker.rs),
  [`atlas`](../client-port/src/atlas.rs), and
  [`hiz_culler`](../client-port/src/hiz_culler.rs) implement model baking,
  texture packing, and hierarchical occlusion culling, with compact vertex
  packing in [`compact_vertex`](../client-port/src/compact_vertex.rs), the
  shared six-direction/24-rotation bases in
  [`dir_basis`](../client-port/src/dir_basis.rs), and the far-terrain column
  summaries and skirt geometry (`LodVertex`, `build_lod_column_mesh`) in
  [`lod`](../client-port/src/lod.rs).
- **`client-kernel`** — Client registry and version data; entity snapshot
  interpolation in [`entity_interp`](../client-kernel/src/entity_interp.rs).
- **`client-app`** — WGSL shader definitions and validation
  ([`shaders`](../client-app/src/shaders.rs)), RenderGraph
  ([`render_graph`](../client-app/src/render_graph.rs)), streaming frame budgets
  ([`frame_pacer`](../client-app/src/frame_pacer.rs)), integrated server
  harness ([`integrated`](../client-app/src/integrated.rs)), headless
  [software rasterizer](../client-app/src/render.rs), bounded audio/QoL
  helpers ([`audio_qol`](../client-app/src/audio_qol.rs)), and the clean-room
  proximity-voice client core ([`voice_client`](../client-app/src/voice_client.rs):
  `Vcr1VoiceClient` decision core, 48 kHz `AdpcmVoiceCodec` IMA-ADPCM framing,
  and subprocess microphone capture).
- **`client-ui`** — Pure-Rust UI draw lists, layout, screen state, trademark-neutral
  built-in modules (`mod_manager`, `recipe_overlay`, `recipe_browser`), and a
  headless RGBA rasterizer ([`src`](../client-ui/src/lib.rs)) consumed live
  by `client-gpu`.
- **`client-gpu`** — Isolated windowed `winit` + `wgpu` native GPU client
  ([`window`](../client-gpu/src/window.rs),
  [`renderer`](../client-gpu/src/renderer.rs),
  [`live_session`](../client-gpu/src/live_session.rs)) with zero-window-close
  in-process soft reload, transactional mod profile staging & rollback
  ([`mod_profile_tx`](../client-gpu/src/mod_profile_tx.rs)), and opt-in
  on-demand local Japanese resource-pack generation via transient `llama-server`
  ([`mod_translator`](../client-gpu/src/mod_translator.rs)).
- **`command`** — Standalone Brigadier 1.3.10 command tree, parser and
  dispatcher, selector/`execute` IR, and the protocol-767 command wire codec
  ([`brigadier`](../command/src/brigadier.rs),
  [`brigadier_wire`](../command/src/brigadier_wire.rs)). Zero crates.io
  dependencies, so the root binary and the standalone tools share one command
  engine; the root reaches it as a default (non-optional) dependency.
- **`core`** — Shared pure-Rust domain primitives, canonical `1.21.1`/`26.3`
  version constants, compact debug HUD metrics, and redacted deterministic
  crash fingerprints ([`crash_report`](../core/src/crash_report.rs)). The
  shared primitives the server and client both bind to live here: the delta
  algebra and Merkle CAS ([`block_delta`](../core/src/block_delta.rs),
  [`merkle_cas`](../core/src/merkle_cas.rs)), typed coordinates and slots
  ([`dim_pos`](../core/src/dim_pos.rs), [`slot_coords`](../core/src/slot_coords.rs)),
  shared simulation math ([`pose_ray`](../core/src/pose_ray.rs),
  [`xp_curve`](../core/src/xp_curve.rs),
  [`break_progress`](../core/src/break_progress.rs),
  [`entity_sweep`](../core/src/entity_sweep.rs),
  [`dye_and_items`](../core/src/dye_and_items.rs)), and the single wire frame
  envelope ([`wire_envelope`](../core/src/wire_envelope.rs)).
- **`create-adapter`** — Rail topology, contraption kinematics, and 6-DOF
  aeronautics sub-world operations
  ([`rail_network`](../create-adapter/src/rail_network.rs),
  [`aeronautics`](../create-adapter/src/aeronautics.rs)).
- **`proto`** — Canonical shared wire codecs including `SW6D`/`SHLM`
  ([`subworld_wire`](../proto/src/subworld_wire.rs)), `FRL2` friend invite
  relay ([`friend_relay`](../proto/src/friend_relay.rs)), the bidirectional
  `megu:claims_v1` claim-sync codec
  ([`claims_wire`](../proto/src/claims_wire.rs)), the `CKH1` chunk-hash
  differential sync ([`chunk_hash_sync`](../proto/src/chunk_hash_sync.rs)),
  and the `VCR1` proximity voice relay with its `VCFG` configuration
  advertisement on `megu:voice_v1`
  ([`voice_relay`](../proto/src/voice_relay.rs)).
  `ServerSession` and the version router provide protocol 767/777
  session/codec paths ([`session`](../proto/src/session.rs),
  [`router`](../proto/src/router.rs)).
- **`state-store`** — `AUD1` audit write-ahead log and rollback
  ([`audit_log`](../state-store/src/audit_log.rs)); deterministic delta-world
  generations with content-addressed time travel
  ([`delta_world`](../state-store/src/delta_world.rs)); spiral chunk
  pregeneration and ticket-aware LRU unload
  ([`pregen`](../state-store/src/pregen.rs)); Anvil region and `level.dat`
  inspection/migration ([`anvil_inspect`](../state-store/src/anvil_inspect.rs)).
- **`server-files`** — `SharedChunkWireCache` with `Arc<[u8]>` packet
  storage, `DirectionalChunkQueue`, and the `SBC1` startup binary cache
  ([`perf_cache`](../server-files/src/perf_cache.rs)); the strict
  `megu-modules.toml` module profile
  ([`modules_config`](../server-files/src/modules_config.rs)); and the
  claims-sync `CustomPacketPayload` feed
  ([`claims_wire`](../server-files/src/claims_wire.rs)).
- **`mod-offload`** — Rust-side contracts for bounded delegate work. The
  optional [`mini-JRE builder`](../tools/build_mini_jre.py) requires an
  operator-installed JDK 21+.
- **`wasm-mod-runtime`** — Fuel-metered Tier-2 WebAssembly mod runtime
  (`#![forbid(unsafe_code)]`) with per-plugin fault quarantine and
  transactional rollback ([`supervisor`](../wasm-mod-runtime/src/supervisor.rs)),
  reached from the root only through the opt-in `mod-suite` feature.

## Operations and reporting

Proximity voice is opt-in and off by default.
[`src/voice_bridge.rs`](../server-net/src/voice_bridge.rs) arms the embedded `VCR1` UDP
relay only when `MEGU_VOICE_PORT` is a real port, binds loopback unless
`MEGU_ALLOW_PUBLIC_BIND` opts in, and sends a `VCFG` `VoiceConfigNotice` with
the per-session secret on `megu:voice_v1` at Play join. With the variable unset
no socket opens and no tick work runs, so a default server is the vanilla one.
Module profiles are read from `megu-modules.toml`
([`modules_config`](../server-files/src/modules_config.rs)) rather than from
per-mod branches.

The server exposes level-4 [`/megu policy`](../src/commands/teams_and_commands.rs)
`list|get|set|reset` for map fair-play and opt-in bulk actions. Five map
controls include `player_radar_scope=party_only`; current policy state is
in-memory. [`website/functions/api/report.js`](../website/functions/api/report.js)
validates and redacts a compact crash/bug/idea report, then relays it to
GitHub Issues using a secret and KV-backed crash deduplication.
[`website/functions/api/latest.js`](../website/functions/api/latest.js)
reads the latest public GitHub release. Neither endpoint proves an
end-to-end third-party modpack run.

## Clean-room public export

[`export_public_branch.sh`](../tools/export_public_branch.sh) strips
generated Minecraft data from the public tree and can run strict
provenance checks (`--verify`). Production code loads those tables at
runtime rather than embedding them: no non-test `.rs` may
`include_bytes!`/`include_str!` generated or Mojang-derived data
(`tools/provenance_check.py` Gate G2), so
[`client-kernel/src/registry.rs`](../client-kernel/src/registry.rs) resolves
the pinned `block_state_facts` bytes from staged input, then disk, then a
fallback synthesized from the pack's own data, and a stripped export still
compiles.
The stripped tree must regenerate those inputs from an operator-supplied
official server JAR before a release build. The export and build
procedure is in [release-checklist.md](release-checklist.md).
