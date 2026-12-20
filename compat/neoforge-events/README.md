# NeoForge 1.21.1 compatibility bootstrap

This adapter supports the original Seed Protect `HetyfPep` JAR's game-bus registration and farmland cancellation. It uses the NeoForge 21.1.172 `NeoForge` and `BlockEvent.FarmlandTrampleEvent` classes, event bus 8.0.2, and FML 4.0.39 annotation and marker APIs. The adapter supplies a bounded bootstrap and a small set of Minecraft and NeoForge facades.

Rust checks supported player/adult-cow landing eligibility before posting the event, consistent with the pinned `CommonHooks.onFarmlandTrample` source's canTrample-before-post ordering. Java posts the actual event on the shared JVM owner. Cancellation suppresses the guarded native dirt conversion; existing fall damage remains separate. The actual upstream event bus owns priority, cancellation filtering and listener registration. No replacement event engine is implemented.

## Compatibility scope

Rust owns Tick, World and persistence. Java runs only on the dedicated JVM owner thread and only while callbacks exist: `Bootstrap.javaCallbacks()` reports the frozen post-bootstrap count of game-bus listeners plus S3/S4 registrations, and when it is zero the host shortcuts event, tick, payload and trample dispatch without any JNI call.

The supported scope is the bounded S1–S4 surface documented below: S1 game-bus events with cancellation, listener priorities and scoped world mutations; S2 deferred block/item registration with deterministic IDs; S3 direct tick batches over fixed direct buffers; S4 payloads, capabilities and registry-data packets. `ShimCheck` audits every JAR statically before any mod class loads. Unsupported Mixin injections (`@Redirect`, `@Overwrite`, `@ModifyArg` and equivalents), unsupported injection points, declared Mixin configs and access transformers fail closed with explicit rejection codes — never silent ignore. Arbitrary FML/ModLauncher JAR execution is not guaranteed.

At startup, `Bootstrap.initialize(directory)` scans `directory/mods/` in filename order and invokes `ShimCheck` on **all** JARs before constructing a class loader or loading any mod class. `game.jar` carries the canonical `net/megu/neoforge/shim-surface.json` resource, so startup does not depend on the current working directory. Metadata, supported NeoForge/Minecraft symbols, Mixin restrictions, duplicate mod IDs and required inter-mod dependencies are checked together. Invalid JARs, directories, non-JAR files and unsupported mods fail startup with `ShimCheck rejected NeoForge mod` and specific rejection codes. An empty `mods/` directory starts the event bus in baseline mode.

After the entire mod set passes, a shared `URLClassLoader` loads eligible `@Mod` entrypoints. Each mod ID receives its own live `IEventBus` and a `ModContainer` facade exposing `getModId()`, `getNamespace()` and `getEventBus()`; every other FML container member fails `ShimCheck`. Supported constructor parameters are one public `@Mod` constructor taking distinct `IEventBus`, `ModContainer` and `Dist` values in any order, or the no-argument form. `Dist.DEDICATED_SERVER` is injected, and `@Mod(dist = Dist.CLIENT)` entrypoints are excluded. Mod buses are created live, as `FMLModContainer` does, so an event a mod posts from its own constructor reaches the listeners that constructor registered. ASM-discovered server-eligible `@EventBusSubscriber` classes are registered on `NeoForge.EVENT_BUS` for the default `Bus.GAME`, or on their respective mod bus for `Bus.MOD`. Client-only subscriber classes are excluded before class loading. The game bus stays shut down until the registry freezes. `Bootstrap.instances()`, `Bootstrap.modBus(modId)`, `Bootstrap.modContainer(modId)` and `Bootstrap.close()` support introspection and isolated testing.

The original pinned Seed Protect `HetyfPep` JAR remains a tested input. Its TOML declares javafml `[1,)`, NeoForge `[21.1,)` and Minecraft `[1.21.1,1.22)`. `ShimCheck` checks the exact symbol surface defined in `shim-surface.json`.

Build with Java 21:

```sh
python3 compat/neoforge-events/build.py --java-home /usr/lib/jvm/java-21-openjdk
cargo build --features fabric-probe,neoforge-events -j 1
```

For a normal server, put statically supported NeoForge mod JARs in its isolated `mods/` directory and set `MEGU_NEOFORGE_CLASSPATH` to the absolute path of `.build/classpath.txt`. Leave `MEGU_FABRIC_CLASSPATH` unset. This opt-in does not replace the server's normal world, networking or save path. Use a separate working directory and world for verification.

Under the default `MEGU_MOD_RUNTIME=auto`, an armed classpath selects this embedded JVM runtime and leaves the zero-JVM Tier-2 wasm bridge down, so a mod's handlers run in exactly one engine — the `[mod-runtime]` boot line states which one. `MEGU_MOD_RUNTIME=wasm` keeps the JVM down even when a classpath is set; the [operator guide](../../docs/operator-guide.md#which-mod-runtime-a-mod-gets) documents the precedence.

`EventChecks` exercises original registration/cancellation/unregister, priority, canceled-event delivery, shutdown/start and mod-bus listener rejection. `tests/neoforge_bootstrap_test.py` verifies multi-mod startup, subscriber routing, constructor injection, dedicated-server filtering and fail-closed rejection. `compat/fabric-probe/server_verify.py --neoforge` verifies normal player packets, adult-cow ticks, damage, saved-world reload and startup rejection across native, Fabric and NeoForge modes. Runtime JAR hashes are retained in the receipt.

Full NeoForge reference-server comparison, FML lifecycle and arbitrary mod compatibility remain NOT RUN. Crop/loot and other entities remain outside the validated landing contract.

Sources: [NeoForge 21.1.172 POM](https://maven.neoforged.net/releases/net/neoforged/neoforge/21.1.172/neoforge-21.1.172.pom), pinned upstream source/runtime JARs in dependencies.json, [publisher artifact metadata](https://api.modrinth.com/v2/version/HetyfPep), and [NeoForge 1.21.1 events](https://docs.neoforged.net/docs/1.21.1/concepts/events/).

## NF-0 static compatibility check

Before loading a NeoForge 1.21.1 mod, audit its metadata and bytecode with Java 21
and the pinned ASM 9.10.1 dependency. The first invocation builds the pinned
adapter if needed. The checked-in `shim-surface.json` enumerates supported
classes and exact method and field descriptors.

```sh
python3 tools/shimcheck.py --json path/to/mod.jar
python3 tools/shimcheck.py --surface compat/neoforge-events/shim-surface.json path/to/mod.jar
```

Use `--java-home PATH` to override Java autodetection. The report includes
coverage, client-side exclusions, annotations, rejected symbols and precise
reason codes. Exit 0 means `COMPATIBLE`, exit 2 means `REJECTED`, and exit 1
means command or I/O failure. The check is static and does not start a server.
Mixin transformations and access transformers are unsupported in S0 and fail
closed. Mixin injection points are inspected in both scalar annotations and
annotation arrays. Access-transformer detection covers TOML declarations,
manifest attributes, and matching config names under `META-INF/`. A config
found through multiple routes produces one diagnostic for its resource path.
`COMPATIBLE` describes the pinned shim surface, not arbitrary Mod
runtime behavior. For tight `/tmp` environments the wrapper uses `target/tmp`.

## NF-3 block and item registration

`DeferredRegister` and direct `RegisterEvent` listeners submit entries for
`Registries.BLOCK` and `Registries.ITEM`. The bootstrap posts the block event to
every mod bus before posting the item event. Duplicate names in the same
registry, invalid locations, and registrations in the reserved `minecraft`
namespace abort startup.

`Bootstrap.frozenRegistryEncoded()` exposes the S2 table to the Rust JVM
owner. Records sort by registry, namespace, then path. The first dynamic block
state ID is 26,684 and the first dynamic item ID is 1,333. Each custom block
has one state. The Rust palette codec saves its canonical `namespace:path`
and resolves that name against the current table on load. Chunk and overlay
save integration and reference-server save compatibility require further
integration and verification.

`tests/neoforge_s2_registry_test.py` builds synthetic JARs against the pinned
NeoForge API and tests both load orders, palette remapping after a mod addition,
and rejection of invalid registrations.

## NF-4 direct tick batches

The Rust JVM owner binds a reusable, fixed-capacity request and response pair.
Rust writes directly into the request, Java invokes all matching callbacks in
one JNI dispatch, and Rust validates the entire response before yielding
mutations. Messages borrow UTF-8 from the response, so hold the decoded
iterator only until the caller is ready to reuse the buffers.

S3 v1 uses little-endian frames. The header carries the `S3` magic, version,
direction, record count and nonzero batch sequence. Each request supplies an
activation kind, dimension, handle identity and cell snapshot. Every mutation
identifies its source by request index and generation. The decoder checks both
against the original request and requires an exact frame length. See the
[codec](../../src/landing_types.rs) for field layouts. Tick delays are
nonnegative game ticks and priorities use the signed range −3 through 3.
Container mutations replace slot contents, with item ID and count both zero
for an empty slot.

Mods use `DirectBatchBridge.register` during bootstrap. Each callback receives
a context scoped to its activation on that thread. Handles expire as soon as
the activation returns, even if a later activation has the same identity.
`redispatch` shares the enclosing response and allows up to four callback
frames. Stale handles, excess depth or invalid output invalidate the entire
response, even if a mod catches the exception. Rollback covers response
mutations. A mod can still change its own Java state.

The bridge exchanges snapshots and mutations. The server tick owner needs to
supply activations and apply the validated operations to world state. The
[S3 test suite](../../tests/neoforge_s3_batch_test.py) exercises the actual JNI
entry point with a mod loaded through the NeoForge bootstrap.

## NF-5 payloads, item capabilities and registry packets

After freezing the block and item registry, bootstrap posts
`RegisterPayloadHandlersEvent` and `RegisterCapabilitiesEvent` on the mod buses.
Play payload registration takes an explicit version and a direction. Each
channel ID is unique within its phase. The host supplies C2S payloads and
sender identity on the JVM owner. `PacketDistributor.sendToPlayer` and
`sendToAllPlayers` queue their S2C output during the callback. The dispatch
returns that queue in the same JNI invocation. The registered
versions are retained locally. Peer negotiation is a transport concern.

The S4 payload frame starts with the bytes `53 34 01 00` and a little-endian
`u16` envelope count. Each entry has a `u16` byte length and ASCII channel,
a target tag (zero absent, one followed by an `i32` entity ID), then a
`u32` byte length and payload. C2S takes one entry without a target. S2C
entries without a target are broadcasts. The frame permits up to 64 entries,
32 KiB per payload, and 256 KiB total. A wrong direction, malformed codec
input, exceeded limit, or fifth nested callback aborts publication.

`RegisterCapabilitiesEvent.registerBlock` accepts
`Capabilities.ItemHandler.BLOCK` providers for S2-registered blocks. A query
supplies one cell, the side, the slot limit, and a copy of the inventory.
A provider can wrap the supplied snapshot block entity with
`new InvWrapper((Container) blockEntity)`. Slots carry a protocol item ID
and count. Vanilla item IDs are opaque, and the host supplies the slot
limit for the snapshot. Reads and simulations cannot write the snapshot.
Insertion and extraction can update the copy during one query batch.
Rust receives the results and conditional slot replacements with their
expected block state and prior stacks. The owner must apply those proposals against the
same cell before exposing changes. Retained snapshot containers expire at
the end of the query.

`build_config_registry_sync_packets` produces protocol 767 Configuration
Registry Data packet bodies for the S2 block and item names, in runtime-ID
order within each registry, with absent optional NBT. The bodies include
packet ID `0x07`. Client negotiation, client installation of these static
registries, and routing these bodies from the server configuration loop
require host integration.

`tests/neoforge_s4_network_test.py` validates the exact shim surface and
exercises the new bridge through real Rust JNI with a synthetic mod.

## NF-6 bounded facade additions

`Level.dimension()` maps host slots 0, 1 and 2 to the interned Overworld,
Nether and End keys. The legacy farmland JNI callback has no dimension input,
so its level refuses `dimension()` access. S4 resource-key decoding accepts
only `Registries.DIMENSION` and those three locations. S4 capability providers
can access their query's level through `BlockEntity.getLevel()` while the
query is active.

Inside an S3 activation, `TickContext.level()` exposes the cell snapshot.
`LevelAccessor.scheduleTick` on that level emits an S3 schedule operation
for the same cell and its S2-registered block, at normal priority. A stale
snapshot, mismatched cell or block, or negative delay fails the batch. The
S3 v1 frame uses the source activation to identify the block. The host owns
consumption of these proposals and the live schedule.

`ServerHooks` provides owner-only entry points for `ServerTickEvent.Pre`,
`ServerTickEvent.Post` and `LivingDamageEvent.Pre`. The caller supplies each
tick phase and its available-time flag, or the living entity and original and
post-reduction damage amounts. Damage listeners can update the shared damage
container. The hook returns the resulting finite, nonnegative amount and
the S1 mutation batch, or discards the batch on failure. These entry points
require explicit calls from the host for production tick and damage routing.

## NF-7 block entity views and configuration payloads

`DirectBatchBridge.registerBlockEntityTicker` binds a ticker to an S3
block-entity tick kind at bootstrap. Each activation supplies its level,
position, block state and block entity view. `BlockEntity.setChanged()` marks
that view dirty during an S3 tick, S3 container activation or S4 capability
query. S3 callbacks can inspect the flag with `BlockEntityHandle.dirty()`.
Each activation starts with a clean view, and retained views reject
`setChanged()` after the activation ends. The flag is Java-local. The v1
response formats carry the existing mutation proposals.

`RegisterCapabilitiesEvent.registerBlockEntity` accepts a
`BlockEntityType<BlockEntity>` keyed by the canonical S2 block ID. Typed and
block-level providers run in registration order for the queried block.
Typed providers receive the bridge's block entity snapshot for that ID.
Registration requires a known S2 block during the capability event.

`PayloadRegistrar.configurationToServer` and `configurationToClient` use
`FriendlyByteBuf` codecs. The Java host entry point `dispatchConfiguration`
uses the v1 payload frame and preserves the Configuration phase for nested
handlers and replies. Play dispatch looks up only Play registrations.
Both phases share the frame and depth limits. The Rust server Configuration
loop still requires host routing for this entry point.

## Local auto-generated shim overlay (`gen_shim_surface.py` & `gen_neoforge_shims.py`)

To scale beyond hand-written shims without committing Mojang-derived API dumps
or generated `net.minecraft.*` sources to Git, local builds can extract an
untracked Vanilla 1.21.1 + NeoForge 21.1.172 overlay into `.build/generated/`:

```sh
python3 tools/gen_shim_surface.py --mode full
python3 compat/neoforge-events/build.py --java-home /usr/lib/jvm/java-21-openjdk --with-generated
python3 tools/mod_tier_classifier.py --surface compat/neoforge-events/.build/generated/shim-surface.json path/to/mods
```

- `gen_shim_surface.py` parses the local Vanilla 1.21.1 server JAR (`MEGU_VANILLA_JAR`),
  Mojang `server.txt` (`MEGU_VANILLA_MAPPINGS`), and pinned NeoForge/Bus/FML JARs
  in `.cache/`, recording SHA-256 provenance and classifying every class into
  one of four fail-closed backing tiers: `backed_core`, `generated_pure`,
  `generated_delegating` (including structural subclasses of backed core
  boundaries), or `signature_only_unbacked` (all IO/network/protocol/storage
  classes remain fail-closed unbacked).
- `gen_neoforge_shims.py` emits deterministic pure Java shims (enums, pure
  records, tag holders) into `.build/generated-src/` (never overwriting
  hand-written core classes under `java/`).
- `ShimCheck`, `mod_tier_classifier.py`, and Rust `bytecode_subset_vm.rs`
  admit only backed classes (`backed_core`, `generated_pure`,
  `generated_delegating`) and fail closed with `UNBACKED_VANILLA_SYMBOL` on
  `signature_only_unbacked` references.
- Pass `--fabric-tiny <intermediary.tiny>` (or let `--full` auto-detect a local
  Intermediary mapping) to emit the matching Fabric projection at
  `compat/fabric-probe/.build/generated/shim-surface.json`.
- Without `--with-generated` (e.g., no-data CI), `build.py` continues to build
  cleanly using only the 162 checked-in core classes in `shim-surface.json`.
