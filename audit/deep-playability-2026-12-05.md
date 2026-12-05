# Deep playability audit — 2026-12-05

Lane: DEEP-AUDIT (read-only static analysis; no cargo invoked; no assets/ jar-derived
artifacts present in this worktree, so all numbers are from production `src/`).

Method: enumerate each area's vanilla 1.21.1 surface, check which parts are wired into
live server paths (not just defined or test-only), and cite file:line for every claim.

---

## 1. Redstone technical depth — ~65 % wired

**Verdict:** the signal engine is a serious vanilla port — not a toy — but the
*reactive-device* tail is thin and a legacy hardcoded-ID path still owns doors/TNT.

### What is genuinely faithful

- Update order: `CollectingNeighborUpdater.UPDATE_ORDER` is ported as
  `RS_NEIGHBOR_UPDATE_ORDER` (`src/redstone.rs:120-129`) and scheduled ticks carry
  vanilla's four priorities plus insertion order (`src/redstone.rs:1985-1992`,
  `src/main.rs:18002-18019`).
- Torch burnout: 8 shutoffs / 60 GT / 160 GT cooldown (`src/redstone.rs:1994-2014`) —
  matches vanilla `RedstoneTorchBlock`'s toggle log.
- Quasi-connectivity: `is_piston_powered` reads the five neighbours of the cell above
  the piston (`src/redstone.rs:1970-1983`); BUD therefore works whenever a neighbour
  update lands inside the 5×5×5 `rs_extend_neighborhood` scan
  (`src/redstone_world.rs:1002-1015`).
- Piston semantics: a faithful `PistonStructureResolver` port — forward walk for
  extension, pull-from-2-out for sticky retraction, slime/honey `canStickToEachOther`,
  MAX_PUSH, world-border and PushReaction handling (`src/redstone.rs:1317-1530`), the
  one-tick-pulse drop rule via `moving_piston` flight marks
  (`src/redstone.rs:1697-1730`, `1874-1905`), and "failed resolve vetoes extension but
  retraction still contracts and drops the line" (`src/redstone.rs:1896-1905`).
- Observer/repeater/comparator timing: observer 2-GT pulse gated by `powered`
  (`src/redstone.rs:1915-1933`), repeater delay + a queued rising edge that survives
  input drop (`src/redstone.rs:2651-2664`), comparator subtract/compare write rules
  (`src/redstone.rs:2666-2678`) and analog reads over live containers, item frames,
  jukebox, lectern, decorated pot, brewing stand, crafter (`src/redstone.rs:625+`,
  `src/main.rs:17731-17741`) including `updateNeighbourForOutputSignal`
  (`src/redstone_world.rs:1017-1051`).
- Wire propagation: power/shape settle is a global BFS + cached netlist solver
  (`src/main.rs:17552-17651`) — converged powers are identical to vanilla by
  construction, and the dust settle is the performance-correct shape for large wiring.
- Live fan-out: every world write routes through `live_block_changed`
  (`src/main.rs:17858-17914`) → `run_redstone_pass` (`src/main.rs:17917`) and a
  per-tick scheduler (`src/main.rs:17993`, registered `src/main.rs:28394`).
- Tripwire lines, sculk/calibrated sculk phases, daylight detectors, lightning rods,
  hopper lock + real item transfer (`src/menus_and_items.rs:2481+`), dispenser/dropper
  firing (`src/main.rs:17788, 17988`), powered/activator rails with minecart boost
  (`src/minecart.rs:99-134`), copper-bulb rising-edge toggle
  (`src/main.rs:19987-20009`), command blocks with successCount comparator output
  (`src/teams_and_commands.rs:7220-7277`), crafter powered state
  (`src/menus_and_items.rs:13639`).

### Top-3 player-visible gaps

1. **Doors/trapdoors/fence-gates are dead to carried power.** The canonical engine has
   no door variant — non-modelled blocks hit `_ => block` in `rs_update_device`
   (`src/redstone.rs:2574`). The only path that opens a door is the legacy
   `redstone_update_dim`, which fires exclusively on lever clicks (Overworld only,
   `src/main.rs:18258-18260`) and pressure plates (`src/main.rs:1260,1289`), scans the
   six neighbours, and matches iron doors by the hardcoded state range `5652..=5715`
   (`src/main.rs:4184-4198`). Net effect: an iron door opens only when a lever or plate
   is directly adjacent (or powering the block below it); a door driven through dust,
   a repeater, or a torch never opens, and no trapdoor, fence gate, or wooden-door
   power state exists at all. Nether/End levers never fire even this path. The
   hardcoded state ranges also violate the repo's data-driven-parity rule.
2. **TNT is practically unpowerable.** Ignition lives only in the legacy neighbour
   scan: Overworld-only (`dim == Overworld`, `src/main.rs:20014`), TNT detected by
   hardcoded ids `2094..=2095` (`src/main.rs:20015`), and "powered" means direct
   adjacency to `is_power_source` = {plate, redstone block, lever, powered observer,
   powered button} only (`src/main.rs:19327-19339`) — no dust-carried power, no
   repeaters, no torches, no weak-powered conductors. TNT cannons, dust-ignited TNT
   and Nether TNT mining are all dead. Related: note blocks never play from redstone
   power; the only rising-edge path is the wind-charge one
   (`src/combat_and_health.rs:1817-1844`).
3. **Pistons teleport instead of sliding, and destroyed cells leave no drops.**
   `apply_piston_plan` writes final states in one pass; `moving_piston` exists only as
   an internal mark for the retraction rule, never as a world block state + block
   entity, so vanilla clients see blocks jump (`src/redstone_world.rs:945-999`).
   `PushReaction::DESTROY` cells (torch lines, dust, repeaters being pushed) are set
   to air with no item drops (`src/redstone_world.rs:969-970`). Also: a command block
   computes `powered` as *"any redstone component within a 5×5×5"* — presence, not
   signal (`src/teams_and_commands.rs:7240` → `nearby_redstone`,
   `src/main.rs:17815-17835`) — so it fires once when a component appears nearby and
   then reads powered forever, never re-triggering on lever edges.

### Update-order residual

The wire settle produces identical steady-state power, but device evaluation runs in
position-sorted `BTreeSet` order (`src/main.rs:17972-17979`), not vanilla's chained
per-step notification order, and dust settle does not emit the intermediate
notifications vanilla devices observe. Locational/update-order machines
(sub-tick edge races between equidistant devices) can diverge.

---

## 2. Nether / End E2E — ~75 % wired

**Verdict:** the full loop — portal construction, arrival, nether content, dragon
fight, end loot — is present end-to-end. The weak spots are flight-path fidelity and
a few Nether-side mechanics that simply never fire.

### What is wired

- Portal E2E: link table, 1:8 scaling, per-dimension search radii (16/128)
  (`src/play_protocol.rs:13316-13399`), existing-frame reuse with relative position +
  90° axis turn, fresh-frame materialisation, collision-free landing
  (`src/play_protocol.rs:14171-14447`), gamerule-driven 80 GT survival delay /
  1 GT creative with 4×/tick decay (`src/play_protocol.rs:14210-14258`,
  `14451-14494`), non-player entity transfers on the 300 GT cooldown
  (`src/play_protocol.rs:14496+`), detached-portal clearing
  (`src/play_protocol.rs:14097`), seamless-dim MSP1 for Megu clients
  (`src/play_protocol.rs:14429-14433`).
- Nether: dimension-type-driven spawn light rules, fortress-bounded spawn overrides
  (`src/nether_spawn_rules.rs:93-120`), natural spawning pass
  (`src/natural_spawner.rs:5354+`), fortress jigsaw gen + nether-bridge loot
  (`src/fortress_monument.rs:415+`), bastion jigsaw gen + loot
  (`src/jigsaw_structures.rs:4327`), blaze/magma-cube spawners ticking in the Nether
  (`src/main.rs:34631+` test documents the fix), piglin bartering through the real
  loot evaluator (`src/main.rs:6535-6563`), piglin→zombified-piglin conversion
  (`src/mob_behaviors.rs:306-399`), respawn anchors + 25-cell stand ring
  (`src/play_protocol.rs:3386-3653`), bed explosions in non-bed dims
  (`src/play_protocol.rs:21525`, `dim_bed_works`).
- End: `end_islands` density + `end_spike` features with generated crystals
  (`src/worldgen.rs:6867`, `src/feature.rs:2490-2520`), fixed (100.5, 49, 0.5)
  obsidian-platform arrival + dragon-fight arrival hook
  (`src/play_protocol.rs:14311-14324`), WIN_GAME credits on first exit
  (`src/play_protocol.rs:14190-14285`), full dragon phase machine — HoldingPattern,
  StrafePlayer, LandingApproach, Landing, SittingFlaming/Scanning/Attacking,
  ChargingPlayer, Takeoff, Dying, Dead — with crystal linkage healing 1 hp/10 GT,
  sitting arrow/trident immunity, 10-damage crystal break-back, 200-GT death fall,
  12 000/500 XP, egg first kill only (`src/mob_behaviors.rs:714-1000`),
  bedrock+end_portal exit portal with wall torches (`src/mob_behaviors.rs:756-794`),
  respawn ritual materialising crystals and closing/reopening the portal
  (`src/main.rs:10381-10546`), save/restore of kill state
  (`src/main.rs:10387-10528`), dragon-breath AOE cloud + bottle scooping
  (`src/main.rs:6157-6178`, `mob_behaviors.rs:7307`), 25-position 96-block gateway
  ring (`src/mob_behaviors.rs:2554-2558`) + gateway warp
  (`src/play_protocol.rs:15473`), end cities with shulkers, elytra frames and
  `end_city_treasure` (`src/end_city_mansion.rs:1857-2038`), End enderman spawning
  (`src/natural_spawner.rs:2101-2140`, `src/main.rs:3884`).

### Top-3 player-visible gaps

1. **The dragon flies a carousel.** `HoldingPattern`/`Takeoff` steer to a fixed
   24-block-radius circle at perch+16 (`angle = phase_ticks * 0.035`), and
   `path_complete` is just `phase_ticks >= 60` (`src/main.rs:6407-6411`,
   `6444-6447`). Vanilla's node-graph flight — varied arc selection, dive angles,
   unpredictability — is absent; the fight *state machine* is vanilla but the fight
   *choreography* is not, and every strafe/approach cadence is rigid.
2. **No dragon boss bar.** The `Bossbar`/`bossbar_pkt` machinery exists and raids
   use it (`src/villager_raid.rs:6604-6660`), but nothing ever registers a bar for
   the ender dragon (or the wither — Area 3) — the "boss-event producers (raids,
   dragon fight)" comment at `src/commands_core.rs:4198` overstates the wiring. The
   entire fight runs without the pink health bar that anchors the vanilla encounter.
3. **Nether mechanical holes + a silent End.** TNT can never ignite in the Nether
   or End (`src/main.rs:20014`; the `Primed` record is not dimension-keyed, per its
   own comment `src/main.rs:20011-20013`), nether portal blocks never spawn
   zombified piglins (vanilla's `NetherPortalBlock.randomTick` portal-farm mechanic —
   no implementation found in `src/`), and the fight is completely silent — no
   dragon growls, breath, or wing sounds exist at all (Area 4).

---

## 3. Late-game content — ~70 % wired

**Verdict:** raids, the wither, monuments, mansions and the ancient city all exist at
near-vanilla table depth. The gaps are behavioural completeness, not missing content.

### What is wired

- Raids: exact `spawnsPerWaveBeforeBonus` table (`src/villager_raid.rs:2280-2290`),
  difficulty bonus rolls + wave-5 pillager / wave-7+ evoker ravager riders
  (`src/villager_raid.rs:2162-2230`), bad omen → 600-tick raid omen → raid
  (`src/villager_raid.rs:2294-2360`, `6480-6565`), boss bar (`6571-6611`), wave spawn
  ring (`6695+`), defeat tracking, victory → hero_of_the_village, 600-tick
  celebration, 48 000-tick timeout (`2254-2296`, `6946-7060`), raid horn sound
  (`villager_raid.rs:7055` — one of the few wired sounds).
- Wither: full `^^^/###/~#~` summon-pattern detection in all orientations
  (`src/villager_raid.rs:2579-2660`, consumed `src/play_protocol.rs:21840`), 220-tick
  invulnerable build-up then spawn explosion, heals during invuln, 50 %-HP wither
  armour with arrow/trident immunity (`src/mob_behaviors.rs:1635-1680`, test at
  6783-6810), three-head firing cadence (`src/mob_behaviors.rs:2964-2974`), blue
  skulls ignoring explosion resistance (`2976-2987`), 3×4×3 cage clear gated on
  `mobGriefing` + `wither_immune` (`src/main.rs:6499-6520`).
- Monument/elders: native-verified piece graph + elders placed per wing
  (`src/fortress_monument.rs:2030-2129`, `3690-4126`), guardian spawn rules
  (`src/natural_spawner.rs:673-1158`), elder laser + 1200-tick / 50-block mining
  fatigue aura with amplifier 2 (`src/mob_behaviors.rs:3833-3943`, live dispatch
  `src/main.rs:7622-7688`).
- Mansion: evoker/vindicator/allay-group markers
  (`src/end_city_mansion.rs:2054-2064`), villagers panic + golem-summon votes
  (`src/villager_raid.rs:2789-2794`), witch potion AI incl. drink/throw cadence
  (`src/mob_behaviors.rs:1229-1330`), vindicator door-opening goals
  (`src/mob_ai.rs:3125-3656`).
- Ancient city/warden: `can_summon` shrieker → warning level 4 → warden, gated by
  `doWardenSpawning` and a nearby-warden suppress (`src/villager_raid.rs:7112-7227`),
  warden anger accumulation (direct hit +20, `src/combat_and_health.rs:7296`),
  sonic boom with no LivingEntity knockback (`combat_and_health.rs:7717`), shield
  disable (`2809-2823`), roar/sonic-charge sounds (`src/main.rs:6745-6763`).
- Trial chambers generate as jigsaw with trial-spawner/vault NBT
  (`src/jigsaw_structures.rs:3093`, `4329`); vault phase machinery exists
  (`src/menus_and_items.rs:12251`).

### Top-3 player-visible gaps

1. **No elder-guardian jumpscare.** `GuardianBehavior` raises the one-shot
   `GUARDIAN_ELDER_EFFECT` flag (`src/mob_behaviors.rs:3929-3943`), but no live call
   site ever reads it — `take_elder_effect_event` is only exercised by tests — so
   players get mining fatigue with no ghostly apparition (`src/main.rs:7654-7686`
   dispatches only `Laser`/`MiningFatigue`).
2. **Raid integrity edge:** wave survival is tracked against a live-mob list
   (`src/villager_raid.rs:6946-6989`); raiders that are unloaded/despawned count as
   defeated. Combined with silent raiders (Area 4: no `entity.pillager.*`,
   `entity.ravager.*`, `entity.evoker.*`, `entity.vindicator.celebrate`), raids read
   as waves that appear and vanish rather than an assault — and celebration is
   state-only, no audible cue.
3. **Wither fight finish:** summon/pattern/armour/skulls are wired, but no boss
   event is ever emitted for the wither (the only `bossbar_pkt` caller is the raid
   bar, `src/villager_raid.rs:6604`) and no `entity.wither.*` sounds exist — the
   nether-star kill lands without vanilla's audio/visual punctuation.

---

## 4. Sound coverage — ~3 % wired (the largest gap of the four)

**Verdict:** the wire machinery is correct (identifier-form `sound_effect` 0x68 and
`sound_entity` 0x67, `SoundSource` varints, `16·volume` radius) — but almost nothing
calls it. ~45 distinct event names appear in `src/` against **1611** vanilla events
(`assets/sound_facts_1211.json` enumeration, `src/play_protocol.rs:6842`, `6926`).

### Measured

- Emitters: 15 `broadcast_entity_sound` + 13 `play_world_sound` + ~23 direct
  `sound_pkt_named*` call sites — total ~51, all special-cased.
- Distinct event literals: ~45. Breakdown of coverage by category:
  - `entity.*` (≈1100 vanilla events): ~30 literals covering ~12 of 130 entity types,
    and only 1-2 events each (shear/milk/give/repair/warn/roar/primed). **No mob has
    ambient, hurt, death, or step sounds** — zero `entity.<mob>.ambient/.hurt/.death`
    anywhere in production code.
  - `block.*` (≈240 events): ~8 wired (bell, end_portal.spawn, respawn anchor
    deplete, note-block harp/pling, waxed-sign fail). **Zero break/place/step/hit/
    fall block sounds** — no sound-group system exists at all
    (`block.stone.break` appears only in command tests).
  - `item.*` (≈200): ~7 (totem, trident hit/return/riptide_*, goat-horn variants,
    lodestone lock, item frame ops, entity.item.break).
  - `ambient.*`/`music.*`/`weather.*`/`liquid.*`: effectively 0 — `ambient.cave`
    appears only in fixtures; thunder exists only as the bolt's own sound; no rain,
    no portal hum, no lava/water ambience.
  - `entity.player.*`/`entity.generic.*`: 4 hurt variants + levelup only — no
    attack swing/sweep sounds, no eat/drink/burp, no splash, no fall, no XP pickup,
    no player death, no `entity.generic.explode` (so TNT/creepers explode silently).
- Category correctness: `sound_pkt_named` hardcodes `SoundSource.MASTER`
  (`src/play_protocol.rs:6888`), and `broadcast_entity_sound` callers pass NEUTRAL or
  PLAYERS — hostile-mob events (ghast warn, warden roar, creeper primed) ride
  NEUTRAL instead of HOSTILE, so client volume categories don't apply correctly.
  Positional data, fixed-point coords and per-call random seed are right; everything
  is sent at 1.0/1.0 (no vanilla pitch jitter).

### Top-3 player-visible gaps

1. **A silent world.** Breaking/placing blocks produces no sound for anyone; a cow
   stands mute; the most constant audio surface of vanilla (block sounds, mob
   ambient) is 0 % present.
2. **Silent combat and deaths.** No attack, hurt, death, explosion, bow/arrow or XP
   sounds — a fight has no audio feedback at all.
3. **Silent bosses and portals.** Killing the dragon, igniting a portal, priming TNT:
   no audio. (Note footsteps/step sounds are largely client-side in vanilla, so their
   absence here is *less* of a server gap than the rest — but every category above is
   server-broadcast in vanilla.)

---

## Cross-area priority order

1. **Sound coverage (Area 4).** ~3 % is a hole every player hits in the first ten
   seconds, and it devalues the deep work in Areas 1-3 (the silent dragon, the silent
   raid). The fix is structural — an entity/block sound table carried through
   `entity_spec`/block sound-group data (data-driven per AGENTS.md), emitted from the
   existing `MobBehaviorEffect`/damage/block-write seams — not 1611 one-off call
   sites.
2. **Late-game (Area 3).** Highest polish-per-effort remaining: the elder ghost
   event flag already exists and just needs a live consumer; raider celebration/boss
   audio piggybacks on Area 4; wither boss-bar broadcast is a small seam.
3. **Redstone (Area 1).** Core engine is sound; the deficit is the device tail —
   doors/trapdoors/gates, TNT, note-block power, command-block signal semantics —
   which should be modelled as registry-driven `RsBlock` cases rather than the
   legacy hardcoded state-ID ranges (`src/main.rs:4184`, `20015`), plus the
   `moving_piston` write-through for client-visible sliding.
4. **Nether/End (Area 2).** Already the most complete; what remains is fidelity
   (dragon node-graph flight, piglin portal spawning, dimension-keyed TNT) rather
   than missing systems.
