# Loot parity unification

## Goal

Make all production loot consumers use one vanilla-shaped evaluator pipeline:

`LootTable JSON + LootContext -> LootItem stacks -> production component materializer`

The work is user-directed and must complete before the next consolidated build.
Do not push. Delegated lanes never run cargo; central runs one serialized build
only after these slices are integrated.

## Defects being retired

1. Mob death loot still uses simplified `mob_loot_tables`/hardcoded fallback
   instead of the generic vanilla evaluator and production context.
2. `LootItem` transport and production materialization lose full components:
   multiple enchantments, potion contents, instrument, exploration/filled map,
   custom name/lore, block-entity copies, shulker contents, banner patterns,
   copy_state/copy_components/set_components.
3. `enchant_randomly` uses hardcoded `ON_RANDOM_LOOT`, ignores
   `only_compatible`, registry/datapack enchantments, and compatibility.
4. `enchant_with_levels` is simplified and does not implement vanilla
   enchantability/cost/weighted/multiple-enchantment selection.
5. Loot facts remain hardcoded (`ON_RANDOM_LOOT`, skeleton/smelt/music/goat
   horn tags, durability, legacy mineshaft pools), violating data-driven parity.
6. Loot producers remain split across chest/block/entity/`/loot` paths.

## Slice ladder

### L1 — mob death evaluator integration

Owner seam: `combat_and_health.rs` death/attacker context producer, with only
minimal evaluator API exposure in `chest_loot.rs`.

- roll the entity's datapack/vanilla `entities/<id>` table through the generic
  evaluator;
- transport attacker identity/type, held item, enchantment levels, kill recency,
  damage source and mob predicates structurally;
- preserve live-mod loot modifiers as a post-table modifier seam;
- pin skeleton-killed creeper disc, player looting, burning/cooked drops, and
  datapack override behavior.

Delegated to `w12-mob-loot-unification-pi`; central reviews/integrates.

### L2 — full stack component materializer

Owner seam: one production conversion from `LootItem` to `Stack`/components,
used by chest/container, block, entity, `/loot`, and tests.

- represent multiple enchantments and arbitrary component patches losslessly;
- encode potion/contents/instrument/map/name/lore/copy results into the real
  production component format;
- keep count/max-stack/durability semantics vanilla-correct;
- fail closed/observably on unsupported component shapes rather than silently
  dropping them;
- regression tests prove production drops carry components, not only helper output.

### L3 — vanilla enchantment algorithms

Owner seam: `chest_loot.rs` functions plus data-driven enchantment/item facts.

- `enchant_randomly`: registry/tag options, default `only_compatible=true`,
  non-book compatibility filtering, min/max level, empty-compatible no-op;
- `enchant_with_levels`: item enchantability, randomized cost, weighted choices,
  compatibility/exclusive sets, possible multiple enchantments, book conversion;
- exact RNG consumption order pinned against decompiled vanilla;
- datapack/modded enchantments participate.

Research delegated to `w12-enchant-loot-research-pi`; central implements after
reading its result.

### L4 — data-driven loot facts and fallback removal

Owner seam: datapack/registries/generated vanilla artifacts, not hand tables.

- load item/enchantment tags from mounted datapacks/vanilla data;
- use recipe/furnace data for smelting behavior;
- use generated item facts for max damage/enchantability;
- remove or make observably exceptional the legacy mineshaft hardcoded fallback;
- goat horn/music disc/skeleton/smelt sets resolve through tags/data.

### L5 — producer consolidation

Owner seam: one evaluator API and one materializer.

- chest/container, block break, entity death, fishing/gameplay and `/loot`
  all use the same evaluator;
- context construction remains producer-specific, but no producer reimplements
  pool/entry/function semantics;
- duplicated test-only evaluators are either deleted or explicitly pinned as
  reference harnesses that cannot drift into production.

## Verification gate

No cargo/build while slices are in flight. When integration is complete, run
one central serialized wave through `bash tools/cargo_memsafe.sh`, then:

1. focused pure evaluator tests;
2. production mob death/component/enchantment tests;
3. native mineshaft 19-seed pin and cart lifecycle;
4. datapack override tests;
5. memory-capped root suite/full serial suite;
6. standalone crate wave if root is green.

A green result is not authoritative if the test binary is stale; verify mtime
and list count first.

## Parallel operating constraints

- Do not push without fresh explicit user approval and `DEVIN_PUBLISH_OK`.
- Do not delete active/dirty/unique worktrees or branches. Exact identity only.
- Keep `/data/tmp/w12-central-progress-note.md` current because context is finite.
