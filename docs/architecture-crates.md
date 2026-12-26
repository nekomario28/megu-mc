# Crate architecture

Scope: Megu `v0.1.0-beta.19` (2026-12-23), Minecraft `1.21.1`.

The tree has 21 `Cargo.toml` manifests: the root `megu` server package, 16
standalone crates (the 15 top-level crate directories plus
`sdk/megu-mod-sdk`), one SDK example crate
(`sdk/examples/wasm-counter-mod`), and three tool crates
(`tools/offload_ffi_probe`, `tools/palette_bench`, `tools/storage_bench`).
[`tools/layers.json`](../tools/layers.json) classifies every manifest into the
`engine` / `platform` / `extras` tiers and `bash tools/layers_check.sh` fails on
one it does not know, so an uncatalogued crate is a red build, not a doc gap.
The map below shows the in-tree dependencies of the server and the 16 crates;
each package's manifest is the source of truth.

## Packages

| path | package | what it owns |
|---|---|---|
| [../core](../core/Cargo.toml) | `megu-core` | canonical `1.21.1`/`26.3` version constants, validated `ResourceLocation`, Java-exact `LegacyRandom`/`Xoroshiro128++` RNG, vanilla `Mth` math, and the shared primitives both binaries bind to: the delta algebra and Merkle CAS ([src/block_delta.rs](../core/src/block_delta.rs), [src/merkle_cas.rs](../core/src/merkle_cas.rs)), typed coordinates and slots ([src/dim_pos.rs](../core/src/dim_pos.rs), [src/slot_coords.rs](../core/src/slot_coords.rs)), shared simulation math ([src/pose_ray.rs](../core/src/pose_ray.rs), [src/xp_curve.rs](../core/src/xp_curve.rs), [src/break_progress.rs](../core/src/break_progress.rs), [src/entity_sweep.rs](../core/src/entity_sweep.rs), [src/dye_and_items.rs](../core/src/dye_and_items.rs)) and the single wire frame envelope ([src/wire_envelope.rs](../core/src/wire_envelope.rs)) |
| [../worldgen](../worldgen/Cargo.toml) | `megu-worldgen` | vanilla `1.21.1` world generation extracted from the root crate: datapack/noise/density pipeline ([src/worldgen.rs](../worldgen/src/worldgen.rs)), block-state registry and predicates ([src/block_registry.rs](../worldgen/src/block_registry.rs)), placements and features ([src/feature.rs](../worldgen/src/feature.rs)), trees ([src/tree.rs](../worldgen/src/tree.rs)), structure templates, jigsaw/stronghold/fortress/monument/end-city generation ([src/structure_template.rs](../worldgen/src/structure_template.rs), [src/mineshaft.rs](../worldgen/src/mineshaft.rs)), NBT/JSON/pack sources ([src/nbt.rs](../worldgen/src/nbt.rs), [src/json.rs](../worldgen/src/json.rs), [src/pack_source.rs](../worldgen/src/pack_source.rs)) |
| [../command](../command/Cargo.toml) | `megu-command` | standalone Brigadier 1.3.10 command tree, parser/dispatcher, selector/`execute` IR and the protocol-767 command wire codec ([src/brigadier.rs](../command/src/brigadier.rs), [src/brigadier_wire.rs](../command/src/brigadier_wire.rs)); zero crates.io dependencies |
| [../proto](../proto/Cargo.toml) | `megu-proto` | canonical protocol IR, versioned packet tables (767 and 777), the protocol-767 codec, the `VCR1` UDP proximity voice relay with its `VCFG` `megu:voice_v1` config advertisement ([src/voice_relay.rs](../proto/src/voice_relay.rs)), the bidirectional `megu:claims_v1` claim-sync codec ([src/claims_wire.rs](../proto/src/claims_wire.rs)) and the `CKH1` chunk-hash differential sync ([src/chunk_hash_sync.rs](../proto/src/chunk_hash_sync.rs)) |
| [../state-store](../state-store/Cargo.toml) | `megu-state-store` | 64-shard `DimensionState`/`ServerContext` runtime store, the `STV1` snapshot codec, the declarative `1.21.1 ↔ 26.3` DataFixer pipeline, the pure-`std` vanilla `level.dat`/`.mca` inspector with its own gzip + binary-NBT codecs ([src/anvil_inspect.rs](../state-store/src/anvil_inspect.rs)) |
| [../server-files](../server-files/Cargo.toml) | `megu-server-files` | Vanilla server files (`server.properties`, `eula.txt`, ops/whitelist/bans, `usercache.json`) with atomic persistence; `megu-installer` standalone setup, `megu-init` directory bootstrap and `megu-admin` offline commands; OpenPAC/FTB-Chunks-style claims + parties + forceload engine ([src/claims.rs](../server-files/src/claims.rs)) and `CustomPacketPayload` sync codec ([src/claims_wire.rs](../server-files/src/claims_wire.rs)); the strict `megu-modules.toml` module profile ([src/modules_config.rs](../server-files/src/modules_config.rs)) |
| [../mod-offload](../mod-offload/Cargo.toml) | `mod-offload` | factory simulation kernels and server-authoritative combat/cast timelines, combo windows, four hitbox types, invulnerability frames and `MOT1` wire ([src/combat_motion.rs](../mod-offload/src/combat_motion.rs)); `rlib` + `cdylib` |
| [../mod-adapter-core](../mod-adapter-core/Cargo.toml) | `mod-adapter-core` | zero-JVM mod classification, declarative offload profiles, 4-tier fallback planner, Mixin-to-Event lifter ([src/mixin_lifter.rs](../mod-adapter-core/src/mixin_lifter.rs)), mana/spell casts/statuses/rituals and `MAG1` wire ([src/magic_primitives.rs](../mod-adapter-core/src/magic_primitives.rs)), declarative magic bundles ([src/unified_bundle.rs](../mod-adapter-core/src/unified_bundle.rs)), and automatic bundle/report generation ([src/auto_adapter.rs](../mod-adapter-core/src/auto_adapter.rs)) via `megu-mod-check --adapt-jar`, `--adapt-mods-dir`, `--scaffold-native` |
| [../create-adapter](../create-adapter/Cargo.toml) | `create-adapter` | flagship zero-JVM Create-mod special-case optimizer, 6-DOF `aeronautics` rigid-body sub-worlds and altitude-trigger (`Y >= 560`) space/planet dimension transitions with variable gravity ([src/orbital.rs](../create-adapter/src/orbital.rs)) |
| [../wasm-mod-runtime](../wasm-mod-runtime/Cargo.toml) | `megu-wasm-mod-runtime` | pure-`std`, zero-crates.io-dependency (`#![forbid(unsafe_code)]`, only edge is the path-local `megu-core`) fuel-metered Tier-2 WebAssembly mod runtime with per-plugin fault quarantine and transactional rollback ([src/supervisor.rs](../wasm-mod-runtime/src/supervisor.rs)) |
| [../client-kernel](../client-kernel/Cargo.toml) | `megu-kernel` | protocol-767 kernel, versioned C ABI, 128-payload-section multi-word light masks ([src/light.rs](../client-kernel/src/light.rs)), and FK skeletal animation with Step/Linear/CatmullRom interpolation, Bedrock/GeckoLib JSON loading, crossfade layers and `ANM1` wire ([src/skeletal_anim.rs](../client-kernel/src/skeletal_anim.rs)) |
| [../client-port](../client-port/Cargo.toml) | `megu-client-mesh` | protocol-767 voxel mesher (`rlib` + `cdylib`), shaderpack processing ([src/shaderpack.rs](../client-port/src/shaderpack.rs)), shader binding reflection ([src/shaderpack_reflect.rs](../client-port/src/shaderpack_reflect.rs)), RGBA/scalar VFX curves, particles, beams/ribbons, auras, dynamic colored lights, GPU budget tiers and `VFX1` wire ([src/vfx_engine.rs](../client-port/src/vfx_engine.rs)), compact vertex packing ([src/compact_vertex.rs](../client-port/src/compact_vertex.rs)), the shared six-direction/24-rotation bases ([src/dir_basis.rs](../client-port/src/dir_basis.rs)) and far-terrain column LOD summaries plus `LodVertex`/`build_lod_column_mesh` geometry ([src/lod.rs](../client-port/src/lod.rs)) |
| [../client-ui](../client-ui/Cargo.toml) | `megu-client-ui` | independent pure-Rust client UI drawing/screens, including shaderpack selection ([src/shader_screen.rs](../client-ui/src/shader_screen.rs)) and mana/cast/cooldown/status HUD overlay ([src/magic_hud.rs](../client-ui/src/magic_hud.rs)) |
| [../client-app](../client-app/Cargo.toml) | `megu-client` | native client executable; `--shader-pack`/`--shader-profile` CLI ([src/cli.rs](../client-app/src/cli.rs)), shaderpack activation and GPU fallback ([src/shaderpack_runtime.rs](../client-app/src/shaderpack_runtime.rs)), RenderGraph integration, `ClientVfxHost` ([src/render.rs](../client-app/src/render.rs)), `WorldAnimationHost` ([src/world.rs](../client-app/src/world.rs)) and `recv_play_with_custom_channels` for `MAG1`/`VFX1`/`ANM1`/`MOT1` ([src/protocol.rs](../client-app/src/protocol.rs)), and the `VCR1` proximity-voice client core with 48 kHz IMA-ADPCM framing and subprocess mic capture ([src/voice_client.rs](../client-app/src/voice_client.rs)) |
| [../client-gpu](../client-gpu/Cargo.toml) | `megu-client-gpu` | isolated windowed `winit` 0.30.13 + `wgpu` 30.0.1 GPU client, `pollster` and `bytemuck`; `--headless-probe`, real GPU window/surface and offscreen rendering ([src/main.rs](../client-gpu/src/main.rs), [src/renderer.rs](../client-gpu/src/renderer.rs)) |
| [../sdk/megu-mod-sdk](../sdk/megu-mod-sdk/Cargo.toml) | `megu-mod-sdk` | typed builders, `.mmod` packaging and an in-memory mod test harness |
| [../Cargo.toml](../Cargo.toml) | `megu` | the root server package ([../src/main.rs](../src/main.rs)) |

Ten binaries come out of the tree: `megu` (root package), `megu-client`
(client-app), `megu-client-gpu` (client-gpu), `megu-mod-check`
(mod-adapter-core), `megu-world-migrate` (state-store), `megu-voice-relay` and
`megu-friend-relay` (proto), and `megu-installer`, `megu-init` and
`megu-admin` (server-files). The primary operator-facing set is `megu`,
`megu-init`, `megu-mod-check`, `megu-world-migrate`, `megu-client` and
`megu-voice-relay`.
Operator-facing usage is in
[docs/operator-guide.md](operator-guide.md).

Outside the crates, [../website](../website) is a zero-build static
landing page (`index.html` + `app.js` + `site-config.js`, no bundler, no
CDN) whose in-tab `.mrpack`/`.zip` dropzone mirrors the
`mod-adapter-core` pre-flight classifier entirely client-side;
[website/check_site.py](../website/check_site.py) verifies it offline.

## Dependency DAG

Edges point at what a crate depends on; the graph is acyclic.

```
megu-core            (no in-tree deps)
megu-worldgen        → megu-core, megu-proto, create-adapter?
megu-proto           → megu-core                  [bins: megu-voice-relay, megu-friend-relay]
megu-command         → megu-core
megu-state-store     → megu-core                  [bin: megu-world-migrate]
megu-server-files    → megu-core                  [bins: megu-installer, megu-init, megu-admin]
mod-offload              (no in-tree deps)
mod-adapter-core         → megu-core, mod-offload, megu-wasm-mod-runtime
                                                      [bin: megu-mod-check]
create-adapter           → megu-core, mod-adapter-core, mod-offload
megu-wasm-mod-runtime    → megu-core
megu-mod-sdk             → megu-core
megu-kernel          → megu-core, megu-command
megu-client-mesh     → megu-core
megu-client-ui       → megu-core
megu-client          → megu-core, megu-kernel, megu-client-mesh, megu-proto
megu-client-gpu      → megu-client, megu-client-mesh, megu-core, megu-proto,
                       megu-kernel, megu-client-ui, mod-adapter-core, mod-offload
                                                      [bin: megu-client-gpu]
megu (root)          → megu-core, megu-command, megu-proto, megu-worldgen,
                       megu-server-files, megu-state-store,
                       mod-adapter-core?, create-adapter?, mod-offload?,
                       megu-wasm-mod-runtime?          [dev-dep: megu-client]
```

`?` denotes an optional dependency. `create-offload` enables the two adapter
crates; `mod-suite` enables all four optional in-tree dependencies. The root's
only use of `client-app` is a `[dev-dependencies]` edge for the wire
round-trip guards, and `megu-client` does not depend on `megu`, so that edge
stays acyclic.

## Root-crate modularization & state-ownership roadmap (A09/A10)

The root `megu` package's two largest files — `src/main.rs`
(2,224,774 bytes, 54,201 lines) and `src/play_protocol.rs` (1,855,211
bytes, 45,209 lines), measured at `v0.1.0-beta.19` (2026-12-23) — each
hold startup, ticking, packet dispatch, simulation and gameplay
together. The plan is a **staged boundary decomposition, never a
big-bang rewrite**: behaviour stays byte-for-byte identical at every
stage, and a stage ships only when every gate
(`bash tests/verify.sh`, `bash tools/layers_check.sh`,
`bash tools/debt_ratchet.sh`, `bash tools/clippy_ratchet.sh`) is green.

### Target domains

Twelve strict-visibility domains, each with a single state owner:

| domain | owns (today's homes) | destination |
|---|---|---|
| `core` | canonical version constants, validated `ResourceLocation`, Java-exact RNG, `Mth` math | `core/` (already standalone) |
| `protocol` | protocol IR, versioned packet tables, the 767 codec | `proto/` (already standalone); the root packet-dispatch glue joins it |
| `network` | socket ingress, connection limits, compression, chunk ack, disconnect bookkeeping | new domain, extracted from `src/main.rs` / `src/play_protocol.rs` |
| `world` | block registry, chunk state, dimension state, block-entity lookup | `state-store` + a new `world` domain |
| `simulation` | tick scheduling, due machines, entity/block tick drivers | new domain, extracted from `src/main.rs` / `src/tick_queue.rs` |
| `worldgen` | density functions, noise, carvers, features, structure templates | extracted to `worldgen/` (`megu-worldgen`); `worldgen_policy.json` owns its layer rules |
| `gameplay` | menus, items, combat, fishing, redstone, raids, villager logic | new domain |
| `persistence` | Anvil I/O, NBT, Save v2, tick persistence, snapshots | `state-store` + a new `persistence` domain |
| `mod-runtime` | `java_compat`, `landing`, the live mod bridge, capability-bus wiring | new domain |
| `client-ui` | draw lists, screens, layout | `client-ui/` (already standalone) |
| `client-render` | meshing, GPU pipeline, shaderpacks | `client-port/` + `client-gpu/` (already standalone) |
| `server-app` | `main`, CLI, orchestration; no domain logic of its own | thin composition root at `src/main.rs` |

### Enforcement, today and at each stage

`tools/layers_check.sh` reads
[`evidence/foundation/module-layers/policy.json`](../evidence/foundation/module-layers/policy.json)
and [`worldgen_policy.json`](../evidence/foundation/module-layers/worldgen_policy.json)
as the source of truth for allowed dependency directions — their shared
11-layer ranks pin the source-level module graphs of root `src/` and the
extracted `worldgen/` crate
(fail-closed, expansion-projected; see
[docs/development.md](development.md) 「ソースの歩き方」). The roadmap moves
those layers from flat `src/` files into domain crates one stage at a time:

1. **Stage 0 — freeze current boundaries.** `policy.json` stays the only
   accepted dependency model; a new cross-layer edge fails `layers_check.sh`
   before review.
2. **Stage 1 — visibility slicing.** Tighten `pub(crate)` /
   `pub(in crate::…)` inside `src/` so the policy layers become enforced
   *visibility* boundaries, not just an audit table. No file moves.
3. **Stage 2 — leaf-domain extraction.** Move pure leaf domains
   (`worldgen`, `simulation`, `persistence`) into crates once their imports
   are already one-directional per `policy.json`. `include!` may stay as an
   interim bridge, with a hard rule: an `include!`d file may not import
   from outside its target domain.
4. **Stage 3 — protocol/network split.** `src/play_protocol.rs` splits into
   packet dispatch (protocol) and connection/ingress (network); state
   ownership moves with the code, one function at a time.
5. **Stage 4 — composition root.** `src/main.rs` shrinks to the `server-app`
   wiring layer; every domain crate is a strict-visibility package and the
   `policy.json` DAG is enforced structurally by the compiler, with
   `layers_check.sh` still auditing the edges.

State-ownership rule for every stage: a domain owns its state types,
mutation goes through the owning domain's API, and cross-domain reads are
snapshot/handle-based. This decomposition aligns directly with
[DESIGN.md](../DESIGN.md) — **Rust-core strictness inside** (typed
coordinate/slot domains, single ownership, pure simulation functions in
`megu-core`, single-source generated tables and bit schemas) paired with
**Go-shell simplicity outside** (message-passing boundaries, minimal input
contracts, explicit cancellation/budgets) and the Tier A/B de-hardcoding
blueprint (`A1`–`A8`, `B1`–`B6`). The ratchets stay the acceptance test — a
stage that changes any behaviour number, save-format byte, or packet byte is
rejected, not shipped.

## Workspace and standalone crates

The root [../Cargo.toml](../Cargo.toml) defines the Cargo `[workspace]` with
all product crates as members and `default-members = ["."]`, so `cargo build`
at the repository root still builds the `megu` package only while `-p` or
`--workspace` selects the other members against one `Cargo.lock` and shared
target cache. Each crate keeps its own `Cargo.toml` and version and is held
together by `path` dependencies. Cargo profiles are read from the root
manifest, so
`cargo build --profile fast` refers to the `fast` profile defined in the
root [../Cargo.toml](../Cargo.toml) (inherits `release`, `lto = false`,
`codegen-units = 16`, `incremental = true`).

The toolchain is pinned — `channel = "1.98.0"` in
[../rust-toolchain.toml](../rust-toolchain.toml).

## License model

| package | license |
|---|---|
| `megu` (root) | `LGPL-3.0-or-later` |
| all 16 standalone crates, including `megu-mod-sdk` | `LGPL-3.0-or-later` |
| the three tool crates and `sdk/examples/wasm-counter-mod` | `LGPL-3.0-or-later` |

Every manifest declares `LGPL-3.0-or-later` in its `[package]` table, and
source files carry an `SPDX-License-Identifier` header (LGPL-only, or the
earlier `LGPL OR GPL OR AGPL` grant). The texts ship in the tree:
[../LICENSE](../LICENSE) (LGPL-3.0, the distribution licence),
[COPYING.GPL](COPYING.GPL) (the GPL-3.0 companion text LGPLv3 asks for)
and [../NOTICE](../NOTICE). The reasoning and the third-party inventory
are [../LICENSING.md](../LICENSING.md) and
[../THIRD_PARTY.md](../THIRD_PARTY.md);
[../deny.toml](../deny.toml) gates dependency licenses, and
[tools/provenance_check.py](../tools/provenance_check.py) fail-closed
verifies that every listed manifest keeps a distributable license.

## Fast iteration

```sh
# What this checkout can run — no build, no downloads, seconds.
python3 tools/dev_check.py

# Optimized but quick-to-link iteration build of the server.
cargo build --profile fast

# Point all the standalone crates at one shared target dir (or isolate
# a run): they each default to their own ./target.
CARGO_TARGET_DIR=$HOME/.cache/megu-target cargo build --profile fast

# Map changed paths to the harnesses that cover them before running
# the whole suite (also: --git-diff REF, --changed-files FILE).
python3 tools/parity_cache.py map --paths worldgen/src/worldgen.rs core/src/lib.rs
```

The full gates are `bash tests/verify.sh`, `bash tools/layers_check.sh`,
`bash tools/debt_ratchet.sh`, `bash tools/clippy_ratchet.sh` and
`python3 tools/provenance_check.py`; the zero-build subset that needs neither
cargo nor a jar is the 111 gates in `python3 tools/run_fast_gates.py` —
[tools/README.md](../tools/README.md) indexes the rest of the tooling,
and [docs/development.md](development.md) walks contributor setup and the
test tiers. Release packaging (`tools/release_bundle.py build|verify`,
deterministic tarball + manifest + SHA256SUMS) follows
[docs/release-checklist.md](release-checklist.md).
