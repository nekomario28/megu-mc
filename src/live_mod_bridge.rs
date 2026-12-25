// SPDX-License-Identifier: LGPL-3.0-or-later

// Live root integration bridge to the standalone mod-adapter crates.
//
// `include!`d into `main.rs` unconditionally, in the same flat root-scope
// style as `mod_offload_bridge.rs`, so the layers module graph is untouched.
// Every item below that needs an adapter crate is `#[cfg(feature =
// "mod-suite")]`-gated; without the feature only `#[inline(always)]` no-op
// stubs compile, so default builds keep an unchanged dependency graph and
// byte-identical wire behavior.
//
// Surfaces wired under `--features mod-suite`:
//   * `live_mod_suite_boot` — startup `mods/` scan over `MEGU_MODS_DIR`
//     (set in `main`, before the listener binds) delegated 1:1 to
//     `mod_adapter_core::auto_adapter::auto_adapt_mods_dir` — the same
//     engine `megu-mod-check --adapt-mods-dir` runs: renamed
//     `BUILTIN_SUPERSEDED_PERF_MODS` entries are skipped before any
//     bytecode read on their manifest-declared ids, loader metadata,
//     data/culinary/dimension discovery, `.class` Mixin lifting, and
//     `megu-mod-bundle/1` synthesis all come from the adapter. Its
//     emitted bundles register into `live_mod_unified_runtime()` next to
//     standalone `*.bundle.json` files, the culinary registry feeds every
//     discovered JAR (Farmer's Delight + addon `*:cooking` /
//     `*:fermenting` / `*:cutting` recipes, item/block tags, `*:add_item`
//     / `*:add_table` loot modifiers, food specs), and lifted bindings
//     subscribe to standard events immediately after boot.
//   * `live_mod_appleskin_sync` — per-tick `appleskin:exhaustion_sync` /
//     `appleskin:saturation_sync` `CustomPacketPayload` emit on the play
//     S2C `0x19` id (verified against `proto/src/data_v767.rs`'s
//     `(Play, Clientbound, "custom_payload", 0x19)` entry), delta-suppressed
//     per player at the adapter's `APPLESKIN_DELTA_EPSILON`.
//   * `live_check_progression_barrier` + `live_progression_denies_break` —
//     declarative dimension/biome progression gates (Twilight-Forest-style)
//     evaluated against a player's completed advancements; armed rules are
//     loaded from `MEGU_PROGRESSION` JSON, and `live_progression_grant`
//     covers advancement ids the vanilla tree cannot represent.
//   * `live_mod_sync_on_join` — serves the `megu:mod_sync_v1` (`MSY1`)
//     `CustomPacketPayload` to joining clients when an operator manifest
//     (`MEGU_MOD_SYNC` JSON, `MEGU_MOD_SYNC_MIRRORS` allowlist)
//     validates under `mod_sync`'s structural + trusted-CDN rules.
//   * `live_mod_current_season_signal` + `live_mod_arm_seasonal_weather_rules`
//     — the season env seam: `SeasonState` from the live tick clock becomes
//     the `Copy` `SeasonSignal` a render/audio/overlay consumer reads, and a
//     season or snow mod's declaration arms `block_overlay`'s
//     weather/sunlight melt pass with its temperature offset and melt
//     threshold. Unarmed — the default — the signal is the vanilla identity
//     and the melt pass stays disarmed, so vanilla snow rules are untouched.
//   * `live_mod_datapack_custom_biomes` — the custom-namespace
//     `worldgen/biome` layer the enabled datapacks contribute, so a bridge
//     consumer reaches Terralith/BoP-style biome ids without re-walking
//     `datapacks/` itself.

// ---------------------------------------------------------------------------
// Flat `include!` split (Wave 6A-3). Every sibling below is spliced into this
// same root scope, so an item resolves across files exactly as it did when this
// bridge was one file and no audit sees a new production `mod` node.
//
//   suite_core        payload id, perf bridge, flagships, registration census
//   loot              loot underlay, drop/provenance, registry item naming
//   jar_adapt         `impl LiveModSuite`: admission, order, zip members
//   runtime           process-wide suite, arming gates, dispatch, explosions
//   caps              XMOD1 cap bus, tag index, endpoint registration
//   cap_registry      generic block-shape capability classifier
//   gui               `megu:gui_v1` (GGB1) widget-batch encoder
//   block_use         generic mod-block `on_use` dispatch
//   payloads          accessory surface, loader payload registrations, emit
//   season            season env signal, weather/snow-melt arming, season wire
//   magic             `LiveMagic*` status/absorb/cast surface
//   tick              suite boot, AppleSkin sync, per-tick work, join syncs
//   create_catalog    Create item/state/recipe/machine catalog
//   create_rt         live Create runtime bound to the world
//   optimizer         auto-optimizer, memoizer/coalescer/batcher, forge bus
//   stubs             default-build no-op surface, offload/orbital, server opt
//   hooks_entity      mod entity-interaction registry and dispatch
//   hooks_lifecycle   mod block/item lifecycle hooks, crafting remainders
//   respawn           mod respawn seams
//
// The `#[cfg(test)]` test modules keep their own wrapper inside each file, so a
// file-scoped audit masks them exactly as it did when they lived here.
// ---------------------------------------------------------------------------

include!("live_mod_bridge_suite_core.rs");
include!("live_mod_bridge_loot.rs");
include!("live_mod_bridge_jar_adapt.rs");
include!("live_mod_bridge_runtime.rs");
include!("live_mod_bridge_caps.rs");
include!("live_mod_bridge_cap_registry.rs");
include!("live_mod_bridge_gui.rs");
include!("live_mod_bridge_block_use.rs");
include!("live_mod_bridge_payloads.rs");
include!("live_mod_bridge_season.rs");
include!("live_mod_bridge_magic.rs");
include!("live_mod_bridge_tick.rs");
include!("live_mod_bridge_create_catalog.rs");
include!("live_mod_bridge_create_rt.rs");
include!("live_mod_bridge_optimizer.rs");
include!("live_mod_bridge_stubs.rs");
include!("live_mod_bridge_hooks_entity.rs");
include!("live_mod_bridge_hooks_lifecycle.rs");
include!("live_mod_bridge_respawn.rs");
include!("live_mod_bridge_tests_a.rs");
include!("live_mod_bridge_tests_hooks.rs");
include!("live_mod_bridge_tests_respawn.rs");
include!("live_mod_bridge_tests_wire_a.rs");
include!("live_mod_bridge_tests_wire_b.rs");
include!("live_mod_bridge_tests_create_a.rs");
include!("live_mod_bridge_tests_create_b.rs");
