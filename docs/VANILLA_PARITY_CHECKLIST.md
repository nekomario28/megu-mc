<!-- SPDX-License-Identifier: LGPL-3.0-or-later -->
# Vanilla 1.21.1 Survival Parity Checklist

Automated counterpart and **authoritative machine check**:
`python3 tools/strict_vanilla_parity_audit.py --strict` — it exits non-zero
when any gate FAILs and is the form wired into `tools/run_fast_gates.py`
(`--json` emits the `megu-strict-vanilla-parity/1` report). The audit reads
only live (non-`#[cfg(test)]`) Rust source through the comment/string-aware
lexer in `tools/vanilla_parity_audit.py`, so a commented-out handler or a
test-only helper never counts as wired. The docs-to-code sync guard
`python3 tools/docs_sync_audit.py --strict` cross-checks that every gate ID
below is documented here and that no stale scorecard fraction is
reintroduced.

Each row is one CI gate plus the manual spot-check that proves the same
thing in-game on a vanilla client. The **status** column separates three
claims:

- **implemented** — vanilla-faithful logic exists in the tree (constants,
  tables, handlers);
- **wired** — a live call path exists and `--strict` proves it;
- **differentially verified** — behaviour was additionally compared against
  the Java 1.21.1 reference (a clean-room probe under `tools/structure-oracle/`
  or an `evidence/` oracle vector). Rows without that label are verified by
  the static wiring proof plus the manual spot-check only.

| # | Gate | Vanilla 1.21.1 expectation | Status | Manual verification | Automated check (what FAILs the gate) |
|---|------|----------------------------|--------|---------------------|----------------------------------------|
| 1 | `gate1_fishing` | Fishing reel honors Lure (faster bite), Luck of the Sea (treasure weighting), the 5×4×5 open-water check for treasure eligibility, and rolls `minecraft:gameplay/fishing` even with no datapack loaded. | implemented, wired | Fish with a Lure III + Luck III rod: bites come faster, treasure items appear (name tags, saddles, enchanted bows) only in open water. | Reel handler lacks `fishing_luck`/`open_water` wiring, lacks a built-in `chest_loot` fallback, or still carries the 2-fish `(age % 5)` stub. |
| 2 | `gate2_enchanting` | Enchanting table + anvil offer and combine all 42 1.21.1 enchantments, including Mace-exclusive `density`, `breach`, `wind_burst`; costs and conflicts follow vanilla. | implemented, wired | Enchant a mace at 30 levels: density/breach/wind_burst appear; mutually exclusive enchantments are rejected by the anvil. | `enchant_id` map misses a 1.21.1 name; `enchantment_cost`/`roll_table_enchantments` have no live call site; no conflict rules; `LiveMenu::Enchanting`/`Anvil` unwired. |
| 3 | `gate3_structure_loot` | Desert pyramids fill 4 chests, brushable suspicious sand and a TNT trap; jungle temples fill chests and arrow dispensers; dungeons, mineshaft chest carts and trial chambers (`trial_spawner`, `vault`) all produce seeded loot. | implemented, wired; piece placement differentially verified (`tools/structure-oracle/SinglePieceOracle.java`) | Open a freshly generated pyramid/jungle chest with no datapacks: slots contain vanilla-table loot, dispensers hold arrows, TNT sits under the terracotta. | A structure's loot-table id never appears outside `chest_loot.rs`; no `tnt` near desert-pyramid code; `tick_live_trial_spawner`/vault dead; `roll_loot_container_slots` has no built-in fallback. |
| 4 | `gate4_dimensions` | Overworld/Nether→End portals materialize the (100, 48, 0) obsidian platform; End→Overworld returns to the player spawn; end gateways warp; dragon death opens the bedrock exit portal; chorus fruit teleports search the *current* dimension's ground. | implemented, wired; platform & gateway blocks differentially verified (`tools/structure-oracle/EndPlatformOracle.java`, `EndGatewayOracle.java`) | Eat chorus fruit in the Nether/End: landing Y follows that dimension's terrain, not the Overworld surface. Kill the dragon: exit portal + egg + XP spawn. | No `(100+dx, 48, dz)` obsidian platform; `enter_portal` missing End↔Overworld routing; `end_gateway_warp`/exit-portal placement dead; chorus arm uses bare `surface_y(`/`block_at(` with no `*_dim` lookup. |
| 5 | `gate5_spawning` | `is_world_gen()` is true on the live adapter so slime chunks evaluate; natural spawn passes run in Overworld, Nether and End. | implemented, wired | Stand in a slime chunk at y<40: slimes spawn. Piglins/hoglins spawn in the Nether, endermen in the End. | `LiveNaturalSpawnQueries::is_world_gen` body is a bare `false`; any of the three dimension spawn passes has no live call site. |
| 6 | `gate6_disconnect` | `player_info_remove` (S2C `0x3d`) is broadcast when a player disconnects so no ghost stays in the tab list. | implemented, wired | Second player disconnects: their tab-list entry vanishes for everyone remaining. | The disconnect-cleanup function never emits `0x3d`/`player_info_remove`. |
| 7 | `gate7_cramming` | `maxEntityCramming` defaults to 24, cramming suffocation is 6.0 damage, and the post-hurt invulnerability window is 10 ticks. | implemented, wired | Cram 25 mobs in a 1×1: they start taking 6.0 suffocation hits every 10 ticks. | `ENTITY_CRAMMING_DEFAULT != 24`; `GR_MAX_ENTITY_CRAMMING` unwired or never `.load`ed; damage ≠ 6.0; `ENTITY_HURT_INVULNERABLE_TICKS != 10` or unused. |
| 8 | `gate8_survival` | Brewing, villager POI/trading/restock, raids, beds + respawn anchors, shields, bows/crossbows, tridents, elytra/fireworks, redstone/pistons/hoppers/comparators, and weather/lightning are all live. | implemented, wired; block `canSurvive` matrix differentially verified (`tools/structure-oracle/NativeSurvivalOracle.java` → `tests/native_survival_oracle_test.py`) | Exercise each end-to-end on a vanilla client (brew a potion, trade, trigger a raid, set spawn on a charged anchor, block with a shield, boost elytra with rockets, run a clock, watch rain). | Any mechanism's live wiring symbol is missing — presence in a `#[cfg(test)]` region does not count. |
| 9 | `gate9_builtin_bypass` | Every built-in `VANILLA_LOOT_GENERATORS` table is reachable from live consumers: container fills fall back to `chest_loot` when no datapack table exists, and so does the fishing catch. | implemented, wired | Delete all datapacks and open structure chests / fish: vanilla-table loot still flows. | `roll_loot_container_slots` or the fishing reel cannot reach `chest_loot`/`vanilla_loot_roll` — built-ins silently bypassed unless a datapack shadows them. |
| 10 | `gate10_dimension_leak` | Dimension-aware handlers (`enter_portal`, `chorus_fruit`, `end_gateway_warp`, `end_gateway_entry_check`, `live_mob_tick_dimension`) never call Overworld-only `surface_y(`/`block_at(` unguarded. | implemented, wired | Code review or the audit itself; the in-game tell is weird teleport/spawn heights in the Nether/End. | A bare `surface_y(`/`block_at(` inside a handler with no `dim == DimId::Overworld` guard on the same statement (`if`/`&&` chain, ternary arm, or match arm). |
| 11 | `gate11_branch_mining` | The 0x24 dig packet runs the canonical break-progress model (never `req == Some(0.0)`), dig/place reach uses the pose-aware eye height (never `+ 1.62`), rejected digs resync the authoritative block before the 0x05 ack, and the mining helpers stay live-wired. | implemented, wired; deterministic break-progress matrix across tool families (`tests/compat_differential_matrix.rs`) | Mine a fast block while sneaking/swimming and re-dig after a rejected insta-mine: progress matches the tool/material curve, reach follows the pose, and no ghost blocks appear. | 0x24 regressed to `req == Some(0.0)`; no call to the canonical break model; hardcoded `+ 1.62` eye height; resync missing before `ack(seq)`; mining helpers dead or back under `allow(dead_code)`. |

## Current scorecard (origin/main, at time of writing)

`python3 tools/strict_vanilla_parity_audit.py --strict` reports **11/11 PASS**
(0 warn, 0 fail):

- PASS: `gate1_fishing`, `gate2_enchanting`, `gate3_structure_loot`,
  `gate4_dimensions`, `gate5_spawning`, `gate6_disconnect`, `gate7_cramming`,
  `gate8_survival`, `gate9_builtin_bypass`, `gate10_dimension_leak`,
  `gate11_branch_mining`.

Any FAIL is a regression: `--strict` is the gate in
`tools/run_fast_gates.py`, and `tools/docs_sync_audit.py --strict` keeps
this document's gate list and scorecard in sync with the audit tool itself.

## Hook and packet coverage (the width axis)

The eleven gates above each assert one survival *behaviour*. They do not
assert that every vanilla hook exists, so four completeness audits own the
width axis and every one of them currently reports 0 gaps:

| Audit | Unit it counts | Coverage |
|---|---|---|
| `python3 tools/vanilla_block_hook_completeness_audit.py --strict` | per-block hooks — `random_tick` 38/38, `entity_inside` 24/24, `server_tick` 8/8, `fall_on` 8/8, `step_on` 6/6 | 84 block hooks at 100% |
| `python3 tools/vanilla_mechanics_completeness_audit.py --strict` | mechanics hooks — `spawn_placements` 74/74, `finalize_spawn` 38/38, `thunder_hit` 6/6, `custom_spawners` 5/5, `shearable` 4/4 | 166 mechanics hooks at 100% |
| `python3 tools/vanilla_interaction_completeness_audit.py --strict` | interactions — `item_use_and_use_on` 53/53, `gamerules` 51/51, `mob_interact` 34/34, `mob_effects` 9/9, `mob_env_vulnerabilities` 5/5 | 213 interactions at 100% |
| `python3 tools/v767_total_parity_audit.py` | Protocol 767 packet ids and registry entries against the pinned jar | Play C2S 58/58, Play S2C 124/124, Configuration S2C 17/17 and C2S 8/8, Login S2C 6/6 and C2S 5/5; registries `minecraft:block` 1060/1060, `minecraft:item` 1333/1333, `minecraft:entity_type` 130/130, `minecraft:menu` 25/25, `minecraft:data_component_type` 57/57, `minecraft:custom_stat` 75/75, with the `missing_server` / `missing_client` lists empty |
| `python3 tools/entity_physics_oracle.py --audit` | 1.21.1 entity physics & `WalkNodeEvaluator` contracts against the pinned jar | 31 pinned facts, 0 tracked gaps (24 Mob `setPathfindingMalus` subclasses + 7 jump/pounce behaviours) |
| `python3 tools/m2_worldgen_parity_proof.py --compare` & `--verify-receipt` | Full-range Vanilla 1.21.1 Anvil cell-by-cell worldgen differential proof (with Tick-0 `tick freeze`, sequential forceload, and recorded `DECO` populate order) | **PASS** — **85,065,728 / 85,065,728** cells over 970 chunks (**0** block mismatches, **0** block-entity mismatches; 6/6 full-range signed seeds `i64::MIN..i64::MAX`, 3/3 dimensions Overworld 656c / Nether 162c / End 152c, 63/63 reachable biomes, 34/34 structures) |

`python3 tools/opt_wiring_audit.py` covers the optimisation seams the same
way (64/64 invariants wired, 0 dead), `python3 tools/run_fast_gates.py`
runs the full fast-gate suite including `tests/survival_creative_100_e2e.py --self-test`
and `tests/zero_setup_singleplayer_test.py --self-test`, and live Protocol 767
end-to-end verification covers both zero-setup singleplayer (20/20) and full
Survival + Creative + Singleplayer Pause + Persistence (57/57).

A coverage count is not a behavioural proof: the gates above remain the
authority for *what the hooks do*. The hook audits only prove that no hook
was silently dropped — the defect class they catch is a vanilla handler that
was simply never ported, which is how per-block `randomTick`/`fallOn`
handlers such as the farm block arrived later than the tick loop itself
(`7c1ab7992`).

## Recently closed parity work

- **Multi-dimension ticks and data-driven tables** (`afcad36a1`) — per-
  dimension random/block/server ticks run for Nether and End as well as the
  Overworld, and biome tags plus block predicates are now read from generated
  artifacts instead of hand-maintained membership lists.
- **Zero-setup singleplayer** (`726a5b4ce`, `416068dd4`) — the server
  synthesises the configuration stream and the block-state fact columns from
  a vanilla `1.21.1.jar` plus the pinned MIT `blocks_1211.json`, so the
  parity path no longer depends on a previously captured
  `config_packets.bin`. [tests/zero_setup_singleplayer_test.py](../tests/zero_setup_singleplayer_test.py)
  proves it over a live Protocol 767 two-boot session.
- **Visual parity** (`850127052`) — per-destroy-stage crack decals, sRGB sky
  and cloud tinting, entity/BER atlas reads pinned to LOD 0, CJK HUD/chat
  and 9-slice alignment, IME cursor anchoring, and HiDPI scaling; entity
  layer separation and the Glowing outline landed in `d23758736` and
  `9158b446a`.
- **Hot-path allocation removal** (`33f8509c1`) — per-frame/per-block
  allocations removed and loop invariants hoisted; `opt_wiring_audit`
  stays fully wired.
- **Zero vanilla hardcoded tables & 13 in-game playability fixes** (`v0.1.0-beta.17`) —
  `block_behaviour_facts` v8 extracts all remaining vanilla bytecode tables
  (`blocksMotion`, `shapeCheckBlock`, `overridesUpdateShape`,
  `randomizableContainer`, `legacyIronGolemFloorBlocked`,
  `basalt_columns_cannot_place_on`, `blackstone_replacements`,
  `boss_bar_colors`, `chat_formattings`); live workstation wiring
  (Stonecutter recipes, Loom tag-matched patterns & 4-column scroll, removal
  of demo ghost items & ASCII overlays, `GameRenderer.bobView` camera
  bobbing, Adventure consumption/portal delay, generic `breg()` wall banners
  & hanging signs, melee attack preserving shield/bow/eat, multi-dim 2-GT
  gravity ticks).
- **Visual & gameplay parity polish, Megu extras wiring & frame waste removal** (`v0.1.0-beta.18`) —
  live 3D inventory player paper-doll (`InventoryPaperDollPass` with Vanilla
  `Lighting.setupForEntityInInventory`, skin/cape/armor/trims/held-item,
  cursor-tracking head & body in both Survival & Creative), exact Vanilla
  1.21.1 Anvil / Enchanting Table / Beacon workstation layouts & sprites,
  pixel-accurate 3D silhouettes for 10 iconic mobs/vehicles (Creeper, Wither,
  Iron Golem, Spider/Cave Spider, Ghast, Breeze, Warden, Boat/Chest Boat,
  Minecart/Spawner Minecart), wall banner/sign/hanging-sign `canSurvive` &
  `updateShape` drop cascade, multi-dim `dispatch_damage_pre`, live
  claim protection wiring for vehicle borders & Wind Burst/Mace displacement,
  per-frame held/item-frame map staging, truthful shaderpack fallback notices,
  live integrated-server sync for `shadowlight`/`lazycatchup` toggles,
  per-frame HUD effect memoization, pre-projection nametag top-32 culling,
  dirty-checked renderer uniforms, `client_parity_gate` 266/266 `WIRED_LIVE`,
  plus full 3-pillar vertical wiring: `VideoPreset` bundle expansion & live
  `Clouds` sync, dynamic `MeguNatural` stylised water shader + section
  re-staging, unified shading tier & terrain `comfort_exposure` /
  `indirect_light_bounce` / cloud-shadow WGSL from one shared source,
  real-time retroactive 10-bus audio volumes, live `active_music_voices`
  tracking, data-driven `jukebox_song` Records & note-block instruments,
  `ui.button.click` on Master bus, global level-event audio, localized
  directional subtitles under default `Off` preset, `directional_audio` ITD,
  bidirectional `megu:claims_v1` (`megu_proto::claims_wire` Tag 1/2/3, native
  C2S `0x12`, join/dim snapshots, 6-perm matrix, `KeyM` overlay), and
  server-side `PortalProximityTracker` (`RegisterGate` + `PrefetchHint`).

These are visual and lifecycle facts, not survival gates, so they are
recorded here as context rather than added to the gate table above.
