# Mod compatibility

How existing Minecraft 1.21.1 mods and modpacks are handled without starting a
JVM: what is read out of the JARs, how the loaders' tag namespaces line up, what
a server may push to a client, and what happens to a world when a mod goes
missing.

Compatibility is **pre-flight classification plus per-mod adaptation**, not a
promise that any given mod runs. The tier model (`Native` / `Data+Bundle` /
`Lifted Shim` / `Fallback`) and the `megu-mod-check` flags live in
[mod-author-guide.md](mod-author-guide.md); this page covers the mechanics
underneath them.

**Version scope.** This page describes Megu `v0.1.0-beta.19` (2026-12-23) on
Vanilla Minecraft `1.21.1` (Protocol 767), licensed
`LGPL-3.0-or-later`. Every claim below is about that tree: the paths, cargo
features, channel names and audit numbers are what the repository contains at
that tag, not a roadmap promise.

## Compatibility tier taxonomy (L0–L5)

The six rungs below are the **capability ladder** this project classifies,
reports and reasons about; they sit underneath the per-mod verdicts that
`megu-mod-check` emits. Every subsystem in this tree occupies exactly one
rung **today** — the status column is the honest current state, not a
roadmap promise.

| Tier | Name | What it means | Status today |
|---|---|---|---|
| `L0` | Metadata Discovery | Reading a mod without executing anything: loader manifests, dependency and version ranges, Jar-in-Jar nesting, Mixin site inventory, modpack files (`.mrpack` / CurseForge manifest). | **Shipped.** [`class_mixin_scanner`](../mod-adapter-core/src/class_mixin_scanner.rs), [`loader_extensions`](../mod-adapter-core/src/loader_extensions.rs), [`dep_resolver`](../mod-adapter-core/src/dep_resolver.rs) and [`modpack`](../mod-adapter-core/src/modpack.rs) parse JAR/modpack metadata with fail-closed bounds (§1). |
| `L1` | Data / Asset / Recipe / Tag Parity | Declarative documents a mod ships are read and applied natively: recipes, tags, loot modifiers, dimensions, worldgen JSON on the server; blockstates, models, textures, recipe docs on the client. | **Shipped for standard data forms.** [`unified_tags`](../mod-adapter-core/src/unified_tags.rs) (§2), [`data_loader`](../mod-adapter-core/src/data_loader.rs), [`recipe_conflict_unify`](../mod-adapter-core/src/recipe_conflict_unify.rs), and the client-side [`recipe_ingest`](../client-gpu/src/recipe_ingest.rs) / [`vanilla_jar`](../client-gpu/src/vanilla_jar.rs) asset layers. Unknown data documents are preserved (§5) but not interpreted. |
| `L2` | Native Rust Adapter Parity | A dedicated Rust adapter reproduces a mod's runtime behaviour without any JVM — the flagship is Create (kinetics, contraptions, addon profiles, Aeronautics sub-worlds). | **Shipped for the Create family and authored adapters.** [`create-adapter`](../create-adapter/src/lib.rs) + [`addon_profile`](../create-adapter/src/addon_profile.rs), declarative `megu-mod-bundle/1` bundles, and the culinary/Farmer's-Delight-style adapters. Arbitrary mods need an authored adapter or bundle; nothing is automatic. |
| `L3` | Java/NeoForge Event & Capability API Parity | The event and capability surface a JVM mod codes against is re-implemented in Rust: item/fluid/energy transfer capabilities, NeoForge event batches, lifting supported `@Inject` sites to native events. | **Partial.** [`capability_bus`](../mod-adapter-core/src/capability_bus.rs) (§3) models the transfer APIs end to end; [`neoforge_wire`](../mod-adapter-core/src/neoforge_wire.rs) and [`mixin_lifter`](../mod-adapter-core/src/mixin_lifter.rs) lift the supported injection subset. Everything else classifies down — never emulated. |
| `L4` | Bytecode / Mixin Runtime Compatibility | Executing mod bytecode itself: clean-room `.class` parsing, an allowlisted subset VM, and a quarantined WASM/native mod runtime with rollback. | **Partial by design.** [`class_mixin_scanner`](../mod-adapter-core/src/class_mixin_scanner.rs) parses JVMS §4, [`bytecode_subset_vm`](../mod-adapter-core/src/bytecode_subset_vm.rs) executes only the statically verified allowlist with a fuel cap, the WASM runtime’s [`PluginSupervisor`](../wasm-mod-runtime/src/supervisor.rs) quarantines faults per mod. `@Redirect` / `@Overwrite`, reflection, access transformers and arbitrary bytecode are hard rejections. |
| `L5` | Multi-Modpack Composition & Save Round-Trip | Many mods and whole modpacks at once, and a world that safely survives adding / removing / updating them: namespace tombstones, verbatim NBT preservation, verified snapshots before mutation, hashed mod sync, per-server isolation. | **Shipped for preservation** (§4, §5); full behavioural composition of an arbitrary modpack is not promised — each mod still has to satisfy its own tier. |

Tier mapping to `megu-mod-check`: `L0`–`L1` are the input analysis behind
Tier 0/1 verdicts, `L2` is what a Tier 0 adapter or Tier 1 bundle runs on,
`L3` is the Tier 2 lifted-shim surface, `L4` is the Tier 2 ↔ Tier 3
boundary (what the subset VM may execute vs. what must be delegated), and
`L5` is the cross-tier guarantee every path above leans on.

## Fail-closed unsupported-mod contract

When a mod needs something this tree does not implement — an un-liftable
Mixin, `@Redirect` / `@Overwrite`, an access transformer, an unknown
capability type, arbitrary bytecode — Megu **refuses or quarantines; it
never silently skips.**

Why skipping is worse than refusing: the world format is shared with real
NeoForge/Fabric servers. If Megu pretended an unsupported mod loaded while
not running its hooks, every write to that mod's blocks, entities and
attachments would silently drop or mis-handle state — items would behave
wrong, block entities would save garbage, and a world handed back to a real
server would be inconsistent. A crash is recoverable; a world that is
silently corrupt but looks fine is not. So the contract is:

1. **Classify first.** Pre-flight reports the exact reason a mod cannot run
   (`megu-mod-check` exit `2` = `tier3_fallback_required`), never a vague
   failure.
2. **Refuse to start without it.** The server / modpack pre-flight fails
   with the reason instead of booting with the mod missing.
3. **No partial execution.** A mod either runs inside a tier it fully
   satisfies, or its whole activation is blocked — no half-applied Mixin
   sets.
4. **Quarantine at runtime.** A running mod that traps, exhausts its WASM
   fuel, exceeds its memory cap, makes a disallowed host call, or misses
   its tick deadline is quarantined alone
   ([`PluginSupervisor`](../wasm-mod-runtime/src/supervisor.rs))
   while the world and every healthy mod keep running, with a
   content-addressed rollback snapshot
   through [`rollback_plugin`](../wasm-mod-runtime/src/supervisor.rs).
5. **Mutations stay reversible.** The world's bytes are never touched by an
   un-verified mod: preservation primitives (§5) plus verified snapshots
   before every mutation make each change undoable.

The trade-off is explicit: fewer mods run than a loader that skips and
hopes, but none of them can corrupt a world.

## Runtime selection

Two runtimes can execute a mod's code, and a boot arms exactly one of them.
`MEGU_MOD_RUNTIME` (`auto` | `jvm` | `wasm`, default `auto`) is the one
switch; [`src/live_mod_bridge/mod_runtime_select.rs`](../src/live_mod_bridge/mod_runtime_select.rs) owns the
decision, [`landing`](../src/landing.rs) owns the loader adapters it asks
about, and [`src/main.rs`](../src/main.rs) is the only place the two arms are
started.

| Runtime | Engine | What it executes | Armed by |
|---|---|---|---|
| `jvm` | Embedded Java owner ([`java_compat`](../src/java_compat.rs) behind [`landing`](../src/landing.rs)) | The mod's own bytecode, against the re-implemented loader APIs. The more faithful runtime, and the one whose feature gates are `neoforge-events` / `fabric-probe`. | `MEGU_NEOFORGE_CLASSPATH` / `MEGU_FABRIC_CLASSPATH` on a build carrying that adapter |
| `wasm` | Zero-JVM Tier-2 bridge ([`wasm_host_bridge`](../src/wasm_host_bridge.rs) over [`wasm-mod-runtime`](../wasm-mod-runtime/src/lib.rs)) | Only the statically verified handlers the pipeline can lift to the rev-3 host ABI (`megu_on_event`), plus native `.mmod` packages. A handler that needs more escalates to Tier 3 instead of running. | `mod-suite` built **and** a mods directory holding archives |

Precedence:

1. An explicit `jvm` or `wasm` wins outright. The other runtime is not
   armed, even when its own precondition holds, so one JAR can never run in
   two engines.
2. `auto` — the default — runs `jvm` when a loader classpath is armed,
   because it executes more of the mod than a lifted handler can; otherwise
   it runs `wasm`; with neither it runs no mod runtime and serves a vanilla
   world.
3. A request the build or the environment cannot serve is a **refused
   boot** (exit 2), not a silent downgrade: an unknown value, `jvm` without a
   classpath, `wasm` on a build without `mod-suite`, or two classpaths at
   once.

The decision is logged once, before either runtime arms, as
`[mod-runtime] MEGU_MOD_RUNTIME=<choice> -> <runtime> (<reason>)`. Operators
read that line instead of inferring the runtime from which subsystem's log
appeared.

**Which runtime does not change the world's content.** `MEGU_MODS_DIR` is
scanned for data under both arms, so the modded block/item table and the
state ids it assigns are identical whichever engine runs the code. Those ids
are what a chunk overlay stores, and `modded_block_states_round_trip_through_save_and_restart`
(`src/persistence_tests.rs`) proves they survive a save and restart, including
the property half of a multi-state block. What the selection cannot fix is a
*changing* JAR set: the ids are assigned per scan, so adding, removing or
updating a mod shifts them. Carrying a world between JAR sets goes through the
anvil import/export path and its `{Name, Properties}` tombstones (§5), not
through the native overlay.

## 1. Recursive Jar-in-Jar

Mods that embed other mods (Create addons, libraries, loader shims) declare
them in `META-INF/jarjar/metadata.json` (NeoForge) or ship them under
`META-INF/jars/*.jar` (Fabric). Both loaders nest, and a wrapper JAR can carry
no assets of its own at all.

**Server side** — [`inspect_jar_extensions`](../mod-adapter-core/src/loader_extensions.rs)
parses the metadata and recursively walks the declared nested JARs. The
`JarExtensionReport::jar_in_jar` (`JarInJarScan`) reports every declared entry
in declaration order, how many nested members were opened and verified, their
decompressed byte total, and the deepest level reached. Every bound fails
closed:

| bound | value |
|---|---|
| `MAX_JAR_IN_JAR_DEPTH` | 3 levels of metadata |
| `MAX_JAR_IN_JAR_NESTED_JARS` | 64 declared entries per outer archive |
| `MAX_JAR_IN_JAR_TOTAL_BYTES` | 64 MiB aggregate decompressed |

Path traversal and non-`.jar` member names are rejected outright. An archive
that declares nested JARs sets `JarExtensionReport::requires_jvm_bridge()`,
which is what pushes it out of the pure-native tier — embedded code is
**reported and bounded, never executed**.

**Client side** — [`client-gpu/src/vanilla_jar.rs`](../client-gpu/src/vanilla_jar.rs)
walks `mods/*.jar` and follows `META-INF/jarjar/*.jar` / `META-INF/jars/*.jar`
recursively to `MAX_JIJ_DEPTH` (2), capped at `MAX_JIJ_JARS_PER_MOD` (64) and
`MAX_JIJ_JAR_BYTES` (64 MiB) per nested payload. Each nested JAR emits its own
resource layers in sorted entry-name order, so a bundled addon contributes every
nested namespace's blockstates, models, textures and animations. Later JARs
override earlier ones and user resource packs override every mod layer.
[`client-gpu/src/recipe_ingest.rs`](../client-gpu/src/recipe_ingest.rs) reads
the same nesting for recipe/data documents **without extracting a single byte to
disk** — the client ingests data, it does not unpack mods.

**Create-family addons.** Built-in profiles ship for `createaeronautics`,
`createaddition`, `create_new_age` and `railways`
([`create-adapter/src/addon_profile.rs`](../create-adapter/src/addon_profile.rs)),
and `discover_create_addon_profile` classifies arbitrary Create addon JARs
without a JVM. Aeronautics sub-worlds are simulated as 6-DOF rigid bodies
([`create-adapter/src/aeronautics.rs`](../create-adapter/src/aeronautics.rs))
and wired into the live server by
[`src/live_mod_bridge/aeronautics_and_dim_bridge.rs`](../src/live_mod_bridge/aeronautics_and_dim_bridge.rs):
each attached passenger receives its exact carried-motion delta (no rubber
banding, no NoFall false positives), and multi-airship state round-trips through
a deterministic Save v2 blob. The rigid-body solver those sub-worlds run on, the
`SubLevelPhysicsBackend` boundary it sits behind, and the `SW6D`/`SHLM` wire
contracts are documented in
[rapier3d-sublevel-architecture.md](rapier3d-sublevel-architecture.md).

## 2. Cross-mod tag interoperability

The same concept has three names in 1.21.1: `#c:ingots` (conventional),
`#forge:ingots` (legacy Forge) and `#neoforge:ingots`.

[`UnifiedTagIndex`](../mod-adapter-core/src/unified_tags.rs) merges every loaded
mod JAR (including bounded Jar-in-Jar inner JARs), every datapack and the
Vanilla 1.21.1 baseline into one index:

- **Three domains** — item, block and fluid tags stay separate, so `c:ores` the
  block tag never aliases `c:ores` the item tag.
- **Bidirectional aliasing** between `#c:*` and legacy `#forge:*` / `#neoforge:*`
  spellings, canonicalizing at both merge and query time, for **arbitrary
  paths** — not only the ten conventional families. A mod that only registered
  `forge:plates/brass` still answers `#c:plates/brass` queries and vice versa.
- **Recursive nested tags** (`#c:ingots` containing `#c:ingots/iron`) with
  deterministic sorted resolution, a `MAX_UNIFIED_TAG_DEPTH` of 16 and
  fail-closed cycle detection: a cyclic graph errors instead of looping, and
  `matches` reports `false`.
- **Spec-faithful entries** — `"replace": true` and
  `{"id": ..., "required": false}`, shared with
  [`loader_extensions::parse_tag_file_json`](../mod-adapter-core/src/loader_extensions.rs),
  plus the legacy `data/<ns>/tags/fluids/*.json` layout.
- Scan budget: `MAX_UNIFIED_TAG_SCAN_BYTES` (256 MiB decompressed) per
  `ingest_jar_bytes` call.

`ConventionalTagRegistry` keeps the ten `c:` families seeded with the vanilla
baseline; the unified index exports a flattened
[`culinary_adapter::TagIndex`](../mod-adapter-core/src/culinary_adapter.rs) so
older APIs keep working while gaining nested expansion and aliasing.

## 3. Cross-mod block capabilities

[`BlockCapabilityBus`](../mod-adapter-core/src/capability_bus.rs) is a pure-Rust
model of NeoForge 1.21.1 `BlockCapabilities` / the Fabric Transfer API, so any
loaded mod — and vanilla hoppers, chests and furnaces — can exchange items,
fluids and energy through one shared registry **with zero hardcoded mod-to-mod
special cases**.

- **Dimension-generic coordinates** — `BlockCoord` carries the canonical
  dimension id, so endpoints in different dimensions can never alias.
- **Lossless item stacks** — `CapabilityItemStack` keeps item id, count and
  opaque `raw_components` (1.21.1 data-component bytes) byte-for-byte across
  every hop; stacks merge only when id **and** components match.
- **Faithful handler contracts** — `ItemTransferHandler`, `FluidTransferHandler`
  and `EnergyTransferHandler` mirror `IItemHandler` / `IFluidHandler` /
  `IEnergyStorage`, including `simulate: bool` probes that never mutate state.
- **Atomic simulate-then-commit** — `transfer_item_between`,
  `transfer_fluid_between` and `transfer_energy_between` cannot duplicate or
  vanish cargo when the destination is full or rejects a slot.
- **Ready-made endpoints** — `SimpleSlotInventory`, `SimpleFluidTank`,
  `SimpleEnergyBuffer`, and `CookingPotItemAdapter` (top/side inserts inputs,
  bottom extracts the finished meal) as living cross-mod proof.

## 4. Server → client mod sync

Two independent paths, both hash-verified and consent-gated.

**Protocol path** — a server advertises the exact mods a client needs on the
Protocol 767 channel `megu:mod_sync_v1` as an `MSY1` frame
([`mod-adapter-core/src/mod_sync.rs`](../mod-adapter-core/src/mod_sync.rs)):

- strict origin allowlist: `https://` on exactly `cdn.modrinth.com`,
  `edge.forgecdn.net` or `mediafilez.forgecdn.net`, or an operator-pinned
  mirror. Scheme tricks, credentials in the URL, raw IP literals, `localhost`,
  non-443 ports, control characters and non-ASCII hosts are hard errors;
- every entry carries a 64-hex SHA-256 digest and an exact size, checked before
  the write, with the installed file re-hashed after the atomic rename
  (`MAX_SYNC_MODS` 512, `MAX_MOD_JAR_BYTES` 256 MiB);
- a `.jar` filename jail (plain ASCII basename, no separators, no `..`, no
  hidden files, no shell metacharacters, no pre-existing symlink);
- nothing is written without a `ConsentToken` with `user_approved == true`;
- ids in `fallback::BUILTIN_SUPERSEDED_PERF_MODS` (Sodium, Embeddium, Lithium,
  Starlight, FerriteCore, ModernFix, Distant Horizons, Iris/Oculus, …) are
  skipped automatically — Megu's own implementation serves them.

Accepted bytes land in a `ContentAddressedModCache` keyed by SHA-256
(`<root>/<sha256>.jar`), stored read-only and published with an exclusive temp
write plus `hard_link`; the profile's `mods/` directory receives a hardlink
(atomic copy across filesystems), and removal is a consent-gated `prune_removed`
on that profile only.

**Client auto-sync path** — [`client-gpu/src/mod_sync_auto.rs`](../client-gpu/src/mod_sync_auto.rs)
handles the "server requires mods you do not have" case end to end:

1. the host's disconnect reason names the required mods, versions and digests;
   `compute_missing_mods` turns that into a `Missing` / `VersionMismatch` list;
2. the client shows one **Mod mismatch** screen listing mod id, required and
   installed versions, then the **Server Mod Sync** consent screen with a short
   SHA-256 per added / updated / removed file — nothing installs until Accept;
3. downloads resolve through `https://api.modrinth.com/v2` and come only from
   `cdn.modrinth.com` (`host_allowed` is an exact-host match; a non-443 port,
   `user@host`, or any other host is rejected). Each file is verified against
   its Modrinth **SHA-512** digest, and with SHA-256 as well when supplied
   (`MAX_MODS` 64, `MAX_MOD_BYTES` 128 MiB, `MAX_BATCH_BYTES` 512 MiB);
4. files land in a **per-server isolated directory**,
   `<gameDir>/server-mods/<sha256(server_key)[..16]>/`, so two servers that need
   different versions of the same mod never collide and a player who never joins
   a server downloads nothing from it. The job runs on a worker with progress
   and cancellation.

### Native `megu:` channels (C2S `0x12`)

Mod interop does not only flow through `megu:mod_sync_v1`. A client and server
also exchange native Megu play channels on the ordinary **custom-payload**
packets — **C2S `0x12`** for client→server frames and **S2C `0x19`** for
server→client frames — and the important guarantee is *which build handles
them*: [`src/net/lod_protocol.rs`](../src/net/lod_protocol.rs)'s `custom_payload_c2s`
dispatches every native `megu:*` channel **unconditionally**, so a default
(vanilla-only) build and a `mod-suite` build answer them identically. A
`megu:*` channel nothing consumes is counted and reported instead of vanishing,
and every other namespace keeps flowing to the mod runtime when
`neoforge-events` is built.

| channel | direction | codec | shipped in | purpose |
|---|---|---|---|---|
| `megu:claims_v1` | **bidirectional** | claims wire ([`claims_wire`](../proto/src/claims_wire.rs)) | default builds | Claim snapshot S2C (`0x19`, tag-1 chunk records for one dimension) and claim-GUI actions C2S (`0x12`): the claims store is the one owner of claim state, and drained revision deltas reach the roster each tick — real two-way sync, not a stub |
| `megu:portal_seamless_v1` | **bidirectional** | `MSP1` ([`proto/src/seamless_portal.rs`](../proto/src/seamless_portal.rs)) | default builds | `RegisterGate` / `RemoveGate` / `PortalChunkSlice` / `PrefetchHint` / `PrefetchCancel` / `CommitTransfer` S2C, and the corresponding C2S frames — see [portal-mod-coupling-architecture.md](portal-mod-coupling-architecture.md) |
| `megu:chunk_hash_sync_v1` | bidirectional | `CKH1` ([`proto/src/chunk_hash_sync.rs`](../proto/src/chunk_hash_sync.rs)) | default builds | Section/chunk revision hashes so a client re-requests only divergent sections; a malformed C2S frame is a *counted rejection*, not a silent drop |
| `megu:lod_v1` | bidirectional | `LOD_V1` ([`src/net/lod_protocol.rs`](../src/net/lod_protocol.rs)) | default builds (opt-in per connection) | GPU Distant LOD request/echo contract |
| `megu:voice_v1` | UDP datagrams, not a plugin channel | `VCR1` ([`server-net/src/voice_bridge.rs`](../server-net/src/voice_bridge.rs)) | **opt-in only** | Proximity voice positions; armed solely by `MEGU_VOICE_PORT`, so an unarmed server opens no socket and logs nothing |

`megu:voice_v1` is the one entry that is *not* a default-build plugin channel:
it is spliced into the composition root but stays inert unless the operator sets
`MEGU_VOICE_PORT`. Treating it as always-on would misdescribe a default server.

## 5. Modded saves: preservation instead of silent deletion

Vanilla deletes registry entries it no longer knows on load, so removing a mod
is normally one-way data loss. Megu keeps the bytes:

- **Unknown NBT is preserved verbatim.** The Anvil codec
  ([`src/persistence/anvil_io.rs`](../src/persistence/anvil_io.rs)) imports and exports both first-class
  targets — 1.21.1 (`DataVersion` 3955, the native write format) and 26.3
  (`DataVersion` 5023). Per chunk, a palette cell whose block the registry
  cannot interpret is kept as an exact NBT tombstone and merged back on
  re-encode; unknown root members (`structures`, `neoforge:attachments`,
  `ForgeData`, `ForgeCaps`, `fabric:attachments`, `cardinal_components`, …)
  pass straight back through. Heightmaps are no longer copied blindly: the
  writer recomputes the vanilla `WORLD_SURFACE`/`OCEAN_FLOOR`/`MOTION_BLOCKING`
  families from the sections it writes, falling back to the preserved source
  arrays only when no block registry is loaded.
- **Custom dimensions round-trip.** `dimensions/<namespace>/<path>/region/*.mca`
  is recognised on import and written back to the same layout, with a depth
  bound and per-segment validation (`src/anvil_io.rs`).
- **Cross-loader discovery is read-only.**
  [`state-store/src/world_interop.rs`](../state-store/src/world_interop.rs)
  never rewrites region files; unknown NBT members retain their original binary
  tag representation even where the `DataValue` codec projects numeric widths
  and array types, and `roundtrip_playerdata_preserving_attachments` /
  `roundtrip_level_dat_preserving_attachments` re-encode `playerdata` and
  `level.dat` while carrying preserved members through, then re-decode to prove
  the document did not change. `PRESERVED_MOD_ATTACHMENT_KEYS` covers
  `neoforge:attachments`, `fabric:attachments`, `ForgeCaps`, `ForgeData`, `fml`,
  `cardinal_components`, `DataPacks`, `WorldGenSettings`, `CustomBossEvents` and
  `DragonFight`.
- **Unknown registry objects become tombstones, not deletions.**
  `NamespaceTombstoneSidecar`
  ([`state-store/src/namespace_guard.rs`](../state-store/src/namespace_guard.rs))
  parks each unknown `modid:block|item|entity` entry with its full original
  payload — block-state properties, block-entity NBT, item components, entity
  NBT — keyed by location, and substitutes a safe vanilla placeholder so the
  chunk loads. `restore_for_reloaded_namespaces` hands every entry back untouched
  when the mod returns. Entry/size caps fail closed rather than dropping data.
- **A verified snapshot precedes any mutation.** `prepare_cross_loader_handoff`
  (and the Anvil import path, under `mod-suite`) takes a content-addressed
  `WorldSnapshotStore` backup and re-verifies every blob before the first
  placeholder substitution, so a sidecar bug cannot lose the world.

## 6. Known limits

- **Real-world third-party modpack QA is a boundary, not a claim.** The live
  harnesses prove that *synthetic* NeoForge/Fabric Tier-0/1/2 fixtures classify,
  adapt and boot, and that a 12-mod kitchen-sink roster survives a 4-client
  soak. They do **not** prove that a specific published modpack (ATM, Create:
  Above and Beyond, vault-hunted packs, …) plays to completion: no public
  long-run playthrough of an arbitrary third-party pack is part of this release.
  Each mod in such a pack still has to satisfy its own tier, and behaviour that
  lives purely in Java bytecode hooks remains a Tier 3 boundary. Treat a green
  pre-flight as "the JARs were understood", not "the pack is finished".
- Pre-flight exit code `0` means the JARs were classified, **not** that the
  modpack runs. Bounded S1-Mixin `@Inject` hooks (`HEAD`/`RETURN`/`TAIL` on
  supported facade targets) and bounded `META-INF/accesstransformer.cfg`
  `public`/`public-f` widenings on supported facade targets are admitted; all
  other Mixins (`@Redirect`/`@Overwrite`/`@ModifyArg`, arbitrary targets) and
  unsupported access transformers fail closed as Tier 3 rather than being
  silently approximated.
- **NeoForge 1.21.1 facade, generated overlay & live parity (NF-8–NF-11):** The
  checked-in NeoForge 1.21.1 `shim-surface.json` covers 162 backed core runtime
  classes (including Fluid/Energy capabilities `IFluidHandler`/`IEnergyStorage`/
  `FluidStack`, `LivingEntity`, `AbstractContainerMenu`, `Recipe`/`LootTable`
  facades, `Vec3`/`RandomSource`/`Tag`/`CompoundTag`/`ListTag`, and NeoForge
  21.1.172 Configuration negotiation + S4 PLAY channels), verified 10/10 MATCH on
  Protocol 767 side-by-side against an official NeoForge 21.1.172 dedicated
  server using one identical compiled pure-NeoForge JAR.
  Each class entry carries optional `super`, `interfaces`, and 4-tier `backing`
  metadata (`backed_core`, `generated_pure`, `generated_delegating`,
  `signature_only_unbacked`). On machines with a local Vanilla 1.21.1 server JAR
  and Mojang `server.txt` mappings, `tools/gen_shim_surface.py` and
  `tools/gen_neoforge_shims.py` (invoked via
  `compat/neoforge-events/build.py --with-generated`) build an untracked local
  overlay under `compat/neoforge-events/.build/generated/` (6,542 extracted
  classes: 2,078 backed — `backed_core=162`, `generated_pure=1,054`,
  `generated_delegating=862` via structural hierarchy delegation — + 4,464
  fail-closed `signature_only_unbacked`, plus Fabric Intermediary projection
  under `compat/fabric-probe/.build/generated/`). Unbacked symbols (including
  all network/protocol/storage/IO/thread boundaries) always fail closed in
  `ShimCheck`, `mod_tier_classifier.py`, and `bytecode_subset_vm.rs`.
- **Tier-2 zero-JVM bytecode VM (`mod-adapter-core::bytecode_subset_vm`):**
  Supports 199 JVM opcodes including `Object`/`Record`/`kotlin.jvm.internal.Lambda.<init>()V`,
  `Enum.<init>`, data-driven `checkcast`/`instanceof` (`0xC0`/`0xC1` via `ShimSurface`
  hierarchy + standard JDK hierarchy + host `ref_class`), allowlisted
  `invokedynamic` (`0xBA`: `StringConcatFactory`, `ObjectMethods`, bounded
  same-class & cross-class `LambdaMetafactory`), `VerifiedClassPool` multi-class
  closure verification with per-method hybrid polymorphic dispatch
  (`verify_method_hybrid` returning fail-closed `VmError::Tier3DispatchFallback`
  with full hook-write rollback when a runtime receiver hits an unverified override),
  CFG-proven cold-branch deoptimization (`Insn::Tier3CallTrap` emitted only when
  intra-procedural reachability from `pc = 0` proves a clean path to normal `*return`
  avoiding all bad sites; direct reflection/IO/Unsafe instructions never trap and
  always fail closed), closed-world absent optional-mod & cross-loader Fabric
  intermediary isolation (`Insn::AbsentOptionalDepTrap` returning fail-closed
  `VmError::AbsentOptionalDepOnServer`), boot-frozen read-only static snapshots
  (`frozen_statics`), closed-JAR read-only resources & `META-INF/services/`
  `ServiceLoader` providers, non-reflective `ClassToken` (`ldc <Class>` excluding
  forbidden reflection/IO/process/thread classes, `Object.getClass`, `Class`
  name/assignability/enum queries, `Enum.valueOf`, `EnumSet`), pure static constants
  (`Boolean.TRUE/FALSE`, `Locale.ROOT`, `kotlin.Unit.INSTANCE`, `Collections.EMPTY_*`,
  `Month`/`ChronoUnit`, `Collector$Characteristics`, DFU primitive codecs, Log4j
  `Level`), bounded `String.format`, bounded hook-local arena Collections,
  Guava/Fastutil/Gson/AWT-Point/CRC32/Time/Streams/Locks (`ArrayList`/`LinkedList`/
  `HashMap`/`LinkedHashMap`/`HashSet`/`LinkedHashSet`/`List`/`Map`/`Set`/`Collection`/
  `Iterator`/`Map$Entry`/`AbstractMap$SimpleEntry`/`Collections`/`Arrays`/`Lists`/
  `Maps`/`Sets`/`StringBuilder`/`Optional`/`Stream`/`IntStream`/`Collectors`/
  `Collector.of`/`StampedLock`/`ReentrantLock`/`CRC32`/`Point`/`TypeToken`/
  `GsonHelper`), bounded SLF4J/Log4j/`LogUtils` logger sink, liftable Mixin
  `CallbackInfo`/`CallbackInfoReturnable`, read-only host & AT/AW-widened fields
  (`putfield`/`putstatic` on foreign fields rejected at verification), pure
  declarative DFU (`DataResult`/`Codec`/`MapCodec`/`RecordCodecBuilder`/
  `Products$P1..P16`), and bounded local exceptions (`Code.exception_table` +
  `0xBF athrow` with declaration-order catch dispatch and fail-closed
  `UncaughtException` quarantine). Hooks whose verified opcodes exceed WASM MVP
  lowering execute zero-JVM through the bounded Tier-2 VM interpreter in
  `src/wasm_host_bridge.rs` under the same fuel caps, block-write journaling, and
  quarantine rollback. `tools/mod_tier_classifier.py` aligns client-only JAR,
  client-only mixin, closed-world JVMS client/absent-optional-dep reachability,
  and CFG-exact cold-branch deoptimization 1:1 with `auto_adapter.rs` /
  `bytecode_subset_vm.rs` (zero package-name guessing; `--check-vm-sync` enforces
  `199/199` opcode parity; audited 235-mod 1.21.1 census: **90.01% class / 95.05%
  method** JVM avoidance across 51,542 classes and 371,063 methods, 52 zero-JVM
  JARs, with all direct `reflection`/`io_net_process`/`unsafe`/`unliftable_mixin`/
  `ThreadPoolExecutor` boundaries kept fail-closed in Tier 3).
- Embedded JARs are reported and bounded; they are not executed natively.
- Tag aliasing covers `c:` ↔ `forge:` / `neoforge:`; an arbitrary third-party
  namespace is only resolved when a datapack declares the alias.
- The capability bus models item/fluid/energy transfer. Mods that depend on
  other Forge capability types need those reached through data or a dedicated
  adapter.
- **Loot table overlays & Global Loot Modifiers:** Mod
  JAR `data/<ns>/loot_table(s)/**.json` parsing, NeoForge/Forge
  `data/<ns>/loot_modifiers/*.json` + `global_loot_modifiers.json` ordering,
  live server overlay wiring, and Vanilla → Mod overwrite Provenance Diff
  tracking (`/megu diff`) are wired in `mod-adapter-core` and
  `src/live_mod_bridge.rs`. Mods that alter chest loot purely through Java
  bytecode hooks (such as Fabric `LootTableEvents.MODIFY` lambdas without JSON)
  are surfaced honestly in the mod inspector rather than silently ignored.
- **On-demand Mod translation & soft reload:** Optional
  Japanese auto-translation via Preferred Networks' **PLaMo 3 Translate** GGUF
  models (`0.8B` / `2B` recommended / `8B`, never bundled; downloaded directly
  from Hugging Face only after explicit consent under the PLaMo Community
  License) runs `llama-server` transiently on `127.0.0.1` only during
  translation and writes a standard toggleable Minecraft 1.21.1 Resource Pack
  at `resourcepacks/megu_auto_ja_jp/`. Together with consent-gated Modrinth
  missing-dependency auto-fetch, window-preserving in-process soft reload,
  reload change-summary Diff toasts, and one-click transactional mod-profile
  rollback, this is integrated in `client-gpu` and `client-ui`.

## 7. Structural Generic Mod Compatibility Architecture (Loader- & Version-Agnostic)

Rather than scaling by writing one bespoke adapter per popular mod, Megu's
generic compatibility architecture lowers **every loader** (NeoForge,
Fabric, Quilt, and the native `.mmod` archive — which may carry declarative
data only, or a fuel-metered `META-INF/megu/mod.wasm` guest) and **every
supported game version** (`1.21.1`, `26.3`, …) onto **one canonical Rust
runtime boundary**
(`WorldTxn` + `CapabilityBus` + `Minimal Facade ABI` + `RenderCommandBridge`):

1. **Layer 1 — Generic Bytecode Static Property Extraction (Zero-JVM):**
   Extend static `.class` abstract interpretation (constant propagation +
   builder-chain extraction) to read `BlockBehaviour.Properties` /
   `Item.Properties` / creative tab / fuel / tool builder chains directly from
   mod JARs without launching a JVM, merging them with JSON datapacks, tags,
   loot overlays, and GLMs into one canonical Mod IR.
2. **Layer 2 — Unified `WorldTxn` + Generic Capability Bus (Cross-Mod & Cross-Loader Interop):**
   Route standard lifecycle/interaction events (`Block`, `Interact`, `Damage`,
   `Tick`, `Command`, `Tooltip`) and typed resource capabilities (`Item`,
   `Fluid`, `Energy`, `Mana` / custom extensible keys) through one Rust
   transactional boundary so industrial, magic, and farming mods interoperate
   automatically regardless of whether they were authored for NeoForge, Fabric,
   or `.mmod` (data or WASM).
3. **Layer 3 — Minimal Facade ABI over `bytecode_subset_vm` (Zero-JVM Logic Execution):**
   Expose a small, Go-style minimal facade (`Level`, `Player`, `ItemStack`,
   `BlockPos`, `CapabilityView`) to `mod-adapter-core::bytecode_subset_vm` so
   bounded Java hooks (`use`, simple `tick`, `hurt`, `onBlockBreak`) run
   generically in Rust without starting a JVM.
4. **Layer 4 — Auto-Generated Mapping Shims + On-Demand Isolated Sidecar JVM (DirectByteBuffer FFI):**
   For heavy mods with arbitrary third-party Java libraries or deep Mixins,
   keep 100% of world state, chunks, saves, physics, and rendering owned by
   Rust while delegating only the mod's Java logic over the batched
   `DirectByteBuffer` FFI (`NF-4`, 1,024 ops/trip) to an on-demand isolated JVM
   that starts **only** when a Tier 3 mod requires it.
5. **Universal Client Render Command Bridge (Zero-OpenGL Mod Rendering):**
   Extend `client-ui/src/gui_bridge.rs` into a 2D/3D abstract render command
   stream (`GuiGraphics` / `PoseStack` / `VertexConsumer` → batched `wgpu` draw
   commands) so custom client mod HUDs, screens, and block-entity renderers work
   generically without OpenGL.
6. **Mod Kernel Router & Six Universal High-Performance Rust Kernels (Generalizing Bespoke Adapters Without Performance Loss):**
   Rather than keeping bespoke per-mod fast paths isolated (such as Create,
   culinary, magic, combat-motion, or subworld adapters), Megu promotes their
   hot-path algorithms into six loader-agnostic, data-driven Rust kernels and
   routes **every** mod (including Create via thin declarative profiles) into
   them based on structural Mod IR signatures rather than hardcoded mod-name
   branches:
   - `GraphNetworkKernel` — connected-component solver with revision caching and
     0-CPU steady-state sleep (kinetic RPM/stress, power/pipe/ME networks, mana
     graphs).
   - `DueProcessKernel` — event-driven `DueMachineQueue` sleeping until exact
     completion/input change (industrial machines, belts/fans/presses, culinary
     pots/boards, vanilla furnaces/hoppers).
   - `Subworld6DofKernel` — moving voxel grids, passenger carried-motion deltas,
     and `SW6D`/`SHLM` sync (contraptions, airships, ships, physics subworlds).
   - `ConservationPort<K>` — conserved Item/Fluid/Energy/Gas/Mana transfer
     bridging NeoForge `BlockCapabilities`, Fabric Transfer API, and `.mmod`.
   - `TrackGraphKernel` — curved track topology, block signaling, and O(1)
     scheduled transit (trains, rail addons, overhaul minecarts).
   - `TimelineActionKernel` — deterministic cast/combo/ritual/hitbox timelines
     driving `MAG1`/`MOT1`/`VFX1`/`ANM1` (magic, combat, animated bosses).
7. **Versionless Native `.mmod` Contract & Structural Capability Inspection (Write Once, Fail Safely Across Versions):**
   - **Clean capability names + internal `contract_rev`:** Authors declare
     versionless capability names such as `requires = ["block_registry", "recipe", "fluid_bus"]`
     (no `_v1` suffix noise). Backwards-compatible additions bump an internal
     integer `contract_rev` inside the engine/ABI so Megu knows whether a mod
     targets an older or newer contract and can apply a thin compatibility shim
     automatically; only a true breaking redesign introduces a distinct
     capability or explicit major revision.
   - **Automatic inspection from internal structure:** Rather than trusting
     manual manifests alone, the loader inspects actual internal artifacts
     (bytecode class/method refs, WASM imports, JSON recipes/tags/worldgen, and
     referenced vanilla block/item/biome IDs) against the active `WorldProfile`
     (`TargetVersion`, pinned `worldgen_epoch`, and loaded registries) to report
     exact unsupported references before touching the world.
   - **Worldgen epoch pinning & non-destructive preservation:** Each world pins
     one `TargetVersion` and `worldgen_epoch`. Removed or unknown block/item/NBT
     IDs are never silently erased to air (preserved as opaque tombstones or
     explicitly migrated via `DataFixer` with pre-migration snapshots).
   - **Three-tier safe load (`full` / feature-scoped `partial` / fail-closed `blocked`):**
     - `full`: every inferred and declared requirement is satisfied by the
       active `WorldProfile`.
     - `partial` (feature-isolated skip): when unsupported items are strictly
       bounded, independent optional units (e.g., an optional recipe referencing
       a newer-version or absent-mod item, an optional compat submodule, or a
       non-critical client cosmetic hook) that cannot corrupt saves or core
       logic, Megu may skip **only those unsupported feature units** and list
       every skipped unit explicitly in the mod inspector / Diff summary.
     - `blocked` (fail-closed): worldgen (`worldgen_epoch`) mismatches, core
       block/entity/save-format incompatibilities, and un-liftable core Mixins
       (`@Redirect`/`@Overwrite`) are **never** partially loaded; activation
       stops before world mutation with the exact offending class/ID/feature.

## Opt-in official server modules (`megu-modules.toml`)

Megu's own gameplay extensions follow the same all-off-by-default rule as the
mod interop features. [`server-files/src/modules_config.rs`](../server-files/src/modules_config.rs)
owns a deliberately small, strict TOML subset for `megu-modules.toml`
(`MODULES_CONFIG_FILE`, schema version `1`, unknown keys and duplicate
assignments are errors, writes are atomic) with **seven switches, every one of
them `false` in `ModulesConfig::default()`**:

| switch | area |
|---|---|
| `container_protection` | container access rules |
| `town_claims` | claim store + `megu:claims_v1` |
| `delta_audit_rollback` | world delta audit and rollback |
| `role_permissions` | operator/player role permissions |
| `homes_warps_economy` | homes, warps, economy |
| `live_web_map` | the live web map |
| `region_builder` | region building tools |

A default server therefore carries none of them, and enabling one is an
explicit operator write to `megu-modules.toml` — not a build feature. Keep the
distinction in mind when reading a compatibility report: `mod-suite` changes
what the binary *can* host, `megu-modules.toml` decides what this server
*does* serve.

## Verification harnesses & audits

The compatibility claims above are pinned by runnable gates, not prose. Numbers
in this section are what the tree printed at `v0.1.0-beta.19`; re-run them on
your own commit rather than trusting this page.

| gate | what it proves | cost |
|---|---|---|
| `python3 tests/mod_compat_live_e2e.py --self-test` | 17 hermetic checks: every synthetic Tier-0 (NeoForge content-data, Fabric tag+recipe), Tier-2 liftable-`@Inject` and Tier-3 unliftable-`@Overwrite` fixture is proven structurally (ZIP members, JVMS class layout, Mixin targets), then driven through `tools/mod_launcher.py --modpack` over clean and blocked Modrinth/CurseForge packs, plus the skip/fail-closed entry contract | seconds, no binaries |
| `MEGU_MOD_CHECK_BIN=... python3 tests/mod_compat_live_e2e.py` | 19 live check rows: the *shipped* `megu-mod-check` agrees with the Python reference classifier, its adapted bundles are deterministic across two runs, superseded perf mods never become blockers, and the adapted output boots the *shipped* server (status ping, clean SIGTERM, no panic) | needs prebuilt binaries; never builds anything |
| `python3 tests/modpack_soak_e2e.py --self-test` | 30 hermetic checks over the soak analyser: wire codec, status/metrics parsing, leak/tick-stall/overrun detection, world-clock rate, client plan mixing, report rows and argument validation | seconds, no binaries |
| `python3 tests/modpack_soak_e2e.py --megu-bin ... --mod-check-bin ...` | the 12-mod kitchen-sink roster admitted on one server soaked by 4 clients (`DEFAULT_CLIENTS = 4`) with RSS/tick-stall/overrun analysis | needs prebuilt binaries |
| `python3 tools/live_runtime_seam_audit.py` | no live-runtime seam regressions: **PASS (110 Rust files, 0 new findings, 17 allow-listed)** | seconds |
| `python3 tools/modloader_parity_audit.py` | loader parity evidence is still present in live source: **Mode A static source presence 53/53 (100.0%)** across 223 files (NeoForge 50/50, Fabric 50/50, six families A1–A6) | seconds |

Both E2E harnesses are **consumers, never builders**: with no binaries they
print `SKIP` and exit `0` rather than compiling anything, so a Python-only
checkout can run the self-test legs while CI supplies the binaries. Read the
live mode's exit code, not the skip, when judging compatibility.

`modloader_parity_audit.py` is deliberately named *static source presence*: it
counts literal evidence needles in live source and states in its own output
that runtime behaviour and modpack compatibility are not measured by it. Cite
it as a regression guard on evidence, never as a compatibility score.

## Build features (root `Cargo.toml`)

The root `megu` package gates mod interop behind opt-in Cargo features; the
default build keeps the vanilla-only dependency graph. Every feature is
listed here because `tools/docs_sync_audit.py --strict` proves this section
never goes stale: each `[features]` entry in the root
[`Cargo.toml`](../Cargo.toml) must appear on this page.

| feature | enables | pulls in |
|---|---|---|
| `native-oracle` | CI-only Java fixtures: the pinned clean-room probes that run the 1.21.1 jar (`tools/structure-oracle/`, the `p1-native-oracle` workflow). Tests hard-fail without the native files. | nothing extra |
| `java-compat` | JNI bridge to one pinned JVM owner ([`src/java_compat.rs`](../src/java_compat.rs)) for the guarded Fabric/NeoForge probes (`src/landing.rs`). | optional `jni` dependency |
| `fabric-probe` | Fabric-flavoured Java-side probe set used by compat validation (`cargo check --locked --features fabric-probe` in CI). | `java-compat` |
| `neoforge-events` | NeoForge event-surface batches (S3/S4 payload codecs in [`src/play_protocol.rs`](../src/play_protocol.rs) and [`src/java_compat.rs`](../src/java_compat.rs)) that back the Tier-2 lift validation. | `java-compat` |
| `create-offload` | Production bridge to the mod adapters ([`src/live_mod_bridge/mod_offload_bridge.rs`](../src/live_mod_bridge/mod_offload_bridge.rs), `include!`d behind this cfg), plus the Aeronautics/dimension bridge. | optional path deps `mod-adapter-core`, `create-adapter` |
| `mod-suite` | Full live root integration ([`src/live_mod_bridge.rs`](../src/live_mod_bridge.rs), every symbol inside `#[cfg]`-gated) plus the zero-JVM Tier-2 runtime ([`src/wasm_host_bridge.rs`](../src/wasm_host_bridge.rs)). | all four optional path deps: `mod-adapter-core`, `create-adapter`, `mod-offload`, `megu-wasm-mod-runtime` |

`java-compat`, `fabric-probe`, `neoforge-events` and `native-oracle` are
opt-in Java-side paths; production servers ship without a JVM unless the
operator enables one of them.

## See also

- [mod-author-guide.md](mod-author-guide.md) — tiers, `megu-mod-check` flags,
  exit codes, Bundle authoring.
- [operator-guide.md](operator-guide.md) — modpack pre-flight on a server.
- [architecture-crates.md](architecture-crates.md) — where `mod-adapter-core`,
  `create-adapter`, `mod-offload` and `state-store` sit in the crate graph.
