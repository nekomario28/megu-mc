# mc-spine orchestrator handoff — 2026-11-29

Minecraft Java 1.21.1 vanilla-parity reimplementation. Repo `/home/yuu/mc-spine`, branch `main`. **NEVER PUSH** (user rule). This document is the complete operating state for the incoming orchestrator (Gemini).

## Operating rules (user directives, also in AGENTS.md)

1. **Delegated lanes NEVER invoke cargo/rustc** — no build/test/check/clippy/run, not even via `tools/cargo_memsafe.sh`. Lanes write code, rustfmt-parse only, hand off commits. All lanes execute on this one 30 GiB host; concurrent rustc caused repeated OOM kills.
2. **Central build timing**: central does NOT build per lane either. While any lane runs, central integrates STATICALLY only (cherry-pick/merge, conflict resolution, rustfmt parse, static cross-review). The batch build+test runs ONCE when no lanes are left running and known problems are fixed at code level. Failures are fixed structurally at the root before any rebuild — verification is one consolidated pass per wave.
3. Central builds: `bash tools/cargo_memsafe.sh` (flock host-wide semaphore, max 2 concurrent), `TMPDIR=/data/tmp`, cargo target on `/data` (`/tmp` is a small/full tmpfs). Some environments need `env -u APPIMAGE` (and `-u LD_LIBRARY_PATH` for GPU/python).
4. Vanilla reference: jar `/home/yuu/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar` sha1 `30c73b1c5da787909b2f73340419fdf13b9def88`; mappings `/home/yuu/mcaudit/client.txt` (`MEGU_VANILLA_MAPPINGS`); javap for bytecode.
5. Data-driven parity: no hand-maintained content tables; facts come from extractors/datapacks/jar JSON into `assets/`. Structural parity: fix the smallest incorrect link, name vanilla+Megu owners, no downstream cosmetic compensation. Tests must fail on the old architecture.
6. `audit/*.md` intentionally untracked (NOTE: audit/ was rotated 72→11 files at 17:37 on 2026-11-29; some referenced audits may be gone). No AI attribution trailers in commits. Host has AMD RX 7800 XT — the ONLY place GPU tests really run (delegate sandboxes skip device probes).

## Central main state (HEAD `892f4c98a`)

Integrated this wave (all STATIC, none wave-verified yet):
- `309579c7a` mobspawn: vanilla spawn-gate split (category cap `max*chunks/289` vs spawn-cost potential), local-cap chunk attribution fix, glowing-floor rejection tests. Lane `00354e513` recovery union.
- `4109d5e3b`..`9e3e4469c` camera-FOV: FOV clamp 30..110, FogType-driven 6/7 row, `Fluid.getHeight` hasSameAbove, doc fixes.
- `2ecfb066e`+`85900a4cb` lectern-effects: BookViewScreen menu 17, inventory effect column, BER draws only what block model doesn't (soul-fire tints removed).
- `892f4c98a` map_data: FOUR bytecode misreadings fixed (size+4 denominator, squared distance, even-parity dither skip, row -1 shadow scan) + scale-0 red-on-old test.
- Earlier: `57e252492` glint composition `(texel*fade)^2`, `402b9a025` sky disc fog ramp, `42caef2c2` additive overlay, `ae6b2751e` per-sprite mips, `377b4ec5d` HumanoidModel pose, `3ce08330b` entity flames, `1c010fc63` server map colors.
- `988286e31`/`b7f81974a` lane no-build + wave-timing rules.

## INTEGRATED (static, 2026-11-29 late) — parse-clean, wave-verification pending

All 5 below were integrated onto main HEAD `36caba503`: fluid-visuals `0f3ccbce8`+`d98526c6c`, fluids-redstone `435cfecfa`, containers `f0f140b32`, explosion `395490f7f`+`4ebd1359d`+`0abd9f6f8`, entities-ai `a080bcddb`+`36caba503`. One trivial conflict (natural_spawner floor-roll) resolved. 18 files rustfmt-parse-clean; explode_owner_tests mod registered; deleted wind_burst_knockback has zero stale refs. Wave checklist additions: explosion cargo check needs --features mod-suite AND megu_vanilla_data; fluids-redstone new RNG draw perturbs downstream pins; containers 7 new wire tests in craft_tests; entities-ai seed-dependent bounds may need widening (not logic errors); fluid stream snapshot hashes came from a parallel lane unrecomputed.

## COMPLETED lanes awaiting static integration (5, branches in shared git objects) — DONE, kept for archaeology

Integrate in this order (least overlap first); ALL touch mega-files, expect conflicts, resolve statically, rustfmt-parse, NO BUILD until wave:

1. **fluid-visuals** `f15d3288c`+`da03888a7` (cherry-pick both in order) — mesh.rs fluid_face_light/shade, subworld_render.rs fluid_face_material per-quad still/flow sprite, -Y face unrotated, packed.rs evidence comment. Verify: megu_client_mesh fluid tests incl 3 re-pinned stream snapshots (hashes from parallel lane, NOT recomputed), megu_client_gpu fluid_parity/light_parity/naga tests. FLD-12 lava-is-solid confirmed false-positive (guard test added).
2. **fluids-redstone** one commit on branch `t3/c4c85af0` — flowing_fluid.rs LavaFluid.getSpreadDelay rise test (nextInt(4)!=0 => x4, short-circuit draw ordering!), main.rs shape-change wake ungated. RNG coupling: new world_rng draw perturbs downstream pins. Audit copy in lane worktree audit/ should overlay central's.
3. **containers** `20d191d44` — quick-move chest reversed hotbar-first, moveItemStackTo semantics, furnace quick-move/xp-pop, PICKUP_ALL ordering, creative slots 1..=45 + throttle. Verify: craft_tests container_click_wire_tests (7 new), creative_slot_wire_tests.
4. **explosion** branch `t3/cb18105c` THREE slices (git log the branch) — combat_and_health.rs owner, explode_owner_tests.rs, live_mod_bridge.rs mod API, main.rs/play_protocol.rs rewiring; wind charge enters explode_level (effects.rs duplicate deleted); mob knockback impulse added. Verify: cargo check --all-targets AND --features mod-suite AND megu_vanilla_data, explode_owner 5 tests, named regressions (fix_tame_wind_charge..., v1211_wind_charged_death_burst..., explode_at_dim..., vanilla_combat2_wind_charge_*, mega-blast).
5. **entities-ai** `96e491bf8`+`ad40f5505` — vanilla two-phase GoalSelector schedule, LOS acquisition, LeapAtTarget 3D band+onGround, natural_spawner floor pack roll. CONFLICT EXPECTED: natural_spawner.rs overlaps already-integrated mobspawn 309579c7a — resolve keeping both.

Still RUNNING (4): server-move-004, blockentities-002, projectiles-002, firework-002.

## WAVE STATUS (final update): compile GREEN, tests running

HEAD `d53a666db`. Wave compile needed exactly 2 seam fixes (committed): save_v2 command-block apply derefs, 4 Furnace initializers gain lit_duration/cook_total. `cargo check --workspace --all-targets` = zero errors.

**CORRECT TEST INVOCATION**: plain `cargo test` — `megu_vanilla_data` is NOT a cargo feature; build.rs auto-emits the cfg when fixtures exist. `--features megu_vanilla_data` ERRORS. `mod-suite` IS a real feature: check it separately with `cargo check --features mod-suite --all-targets` (explosion lane's cfg-gated BlastOut/coalesce/drop arms need it).

Remaining wave steps for the incoming orchestrator:
1. Read `/data/tmp/wave_test1.log` (root crate full test, started ~18:50) — failures go root-fix-then-rerun per the wave discipline; lane-specific expectations documented per-lane below (entities-ai seed-dependent bounds may need widening not logic fixes; mobspawn ocelot seed-582 re-pin if fails; fluids-redstone RNG draw perturbs downstream pins).
2. Then client crates: `cargo test -p megu-client-port -p megu-client-mesh -p megu-client-app -p megu-client-ui` and GPU: `cargo test -p megu-client-gpu` (real AMD GPU — the ONLY machine where device probes run; watch entity_overlay 17, viewmodel 19, gpu_day_sky, atlas 5, flames 4, fluid_parity, light_parity, camera tests, inventory_effect_column, beam composite).
3. Guards: `python3 tools/hardcode_guard_audit.py` + `client_vertical_wiring_audit.py` + `python3 tools/vanilla_graphics_facts.py --verify` (artifact was regenerated to v4 — if stale, `env -u APPIMAGE python3 tools/vanilla_graphics_facts.py --write`).
4. `cargo check --features mod-suite --all-targets` variant.
5. Client-ui pre-existing 6 failing binaries + client-port 2 fluid packing failures + mob_variants test + clippy approx_constant item_visuals_3d.rs:462 — the wave must end at zero failures, root-fixed.



Final integrations: server-move `341544180`, blockentities `3252ffc40`+`1dbe4289a` (play_protocol_inventory.rs resolved to containers' newer bytecode-verified version — recovery was the older draft of the same logic, hopper content lives in menus_and_items/main.rs), firework `b144d61b9` (+ extractor artifact regenerated to v4 with firework+model_materials — RE-REGENERATE with `env -u APPIMAGE python3 tools/vanilla_graphics_facts.py --write` if ever stale), projectiles `93949630e`. HEAD before wave build: `93949630e`. Wave verification checklist below applies now. Firework lane note: visual_facts fixture + item_use_facts_tests derivation maps were red BEFORE fireworks — confirm in wave. Projectiles lane notes: next_below modulo vs nextInt multiply-high divergence documented; Arrow save rows don't persist dmg_base/crit/shake/pickup (pre-existing format limit).

## RUNNING lanes (original list, superseded by above)

Server (mistral `deepseek-v4-1-flash-1017` unless noted):
1. explosion-003 — recover `9f04f406a` (t3/efa8bfba, +767 combat, nearly complete) / alt `5ca822097`. vanilla `Level.explode` owner.
2. fluids-redstone-003 — scan t3/* recovery commits; fluid tick/spread + redstone power propagation.
3. server-move-004 — anchors `4d11afadb`, `6be6b3b5c`, `9b090b6eb` (wip/server-move-dirty-main), PLUS verify/adopt the deferred 516-line handleMovePlayer pricing suite in `00d99c716` (wip/mobspawn-partial-001, constants 100²/300², 20-tick resend, 5-packet fallback — UNVERIFIED).
4. entities-ai-002 (devin2 `swe-2-flash-medium`) — mob AI goals/pathfinding/targets.
5. containers-002 (devin2) — recover `d7df85043` (+801 inventory); slot transfer/cursor/container sync/furnace.
6. blockentities-002 (devin2) — scan t3/9b032f3a furnace etc.
7. projectiles-002 (devin2) — scan t3/fcd4b0ce; drag/gravity/pierce/trident.

GFX (mistral):
8. firework-002 — firework particle shapes/trail/flicker from jar.
9. fluid-visuals-002 — recover `29e739c8e` (t3/36e0c276), assess adopting `fb1b07727` (t3/7bc1f0ed fluid-face-light). LiquidBlockRenderer per-face light/heights/culling.

Integration procedure per completion: `git cherry-pick` each lane commit in order, resolve conflicts statically (mega-files src/main.rs 31k lines, src/play_protocol.rs 30k lines, src/menus_and_items.rs are contended by ALL server lanes — expect conflicts), rustfmt-parse all touched files, grep for stale callers of removed signatures, commit. NO BUILD until all 9 drain.

## WAVE VERIFICATION CHECKLIST (run in the one batch build)

From lane reports:
- mobspawn: `pack_attempt_bound`, `a_pack_the_chunk_gate`, `on_ground_support`, `water_and_land_placements`, `glowing_floor_is_not_a_ground_spawn_support`, `gp2_nightly_hostiles_reject_a_glowing_floor` (needs `megu_vanilla_data`), re-run `alpha5_caps_local_caps_potential_light_and_distance_contracts`, `spawn_and_despawn_player_distance_contract`, `gp2_nightly_hostiles_respect_player_distance_and_dimension`, pooled-state reset test. If gp2 ocelot seed-582 fails: re-pin seed, never weaken.
- camera-FOV: `camera_and_settings_tests::sprint_fov_rides_the_movement_speed_row_without_a_fov_rail` (3.0 assertion, 0.05 tolerance), `fov_row_submerged` in viewmodel_wiring_tests, **fog/atmosphere GPU tests** (`59a8d2e65` shares `camera_fluid_kind` with world fog), watch frame profile for double `camera_fluid_kind` cost.
- lectern: `megu-client-ui` tests, `megu-client-mesh` particles_ber_parity_tests, `megu-client-gpu` inventory_effect_column_tests + `renderer::packed_rgb_material_beam_reaches_the_composite_vertices`. Visual: no double-draw on lectern/campfire/beacon; lectern shows NO book yet (HAS_BOOK untransported — known).
- map_data: new `scale_zero_two_block_step_shades_both_rows` + all map_data_tests (scale-0 shading now live — check nothing else pinned flat behavior).
- pre-existing failures the wave MUST zero out: client-port `integer_block_corners_roundtrip` + `merged_fluid_quad_packs_real_width_and_height` (fluid packing regression, see backlog), client-gpu `mob_variants_state_overlays_villager_layers_armor_and_ber_lookup`, clippy `approx_constant` in client-gpu/src/item_visuals_3d.rs:462-463, client-ui 6 failing binaries.
- full sweep: client-gpu real-GPU tests (overlay 17, viewmodel 19, sky `gpu_day_sky_matches_between_f32_and_f16`, atlas 5, entity flames 4), client-port lib, hardcode_guard_audit.py, client_vertical_wiring_audit.py.

## FIX BACKLOG (bytecode-verified findings from central review, unfixed)

### A. Glint sRGB double-darkening (root: color-space architecture)
`entity_overlay_pass.rs` + `viewmodel_pass.rs`: glint textures upload as `Rgba8UnormSrgb` → linearized texel ≈ srgb^2.2, then the vanilla `(texel*fade)^2` composition runs in LINEAR space → effective texel^4.4, far too dark at mid-tones. Vanilla 1.21.1 has NO sRGB pipeline: everything in gamma space. The GPU test passed because it used `Rgba8Unorm` + pure red (1.0 is gamma-invariant) — false green. Fix direction: match vanilla by keeping glint texel in gamma space (unorm view or srgb-off upload) for the composition, and verify what the framebuffer/output chain assumes; test must use a mid-tone texel (e.g. 128) in the real `Rgba8UnormSrgb` format. ALSO: `DEFAULT_GLINT_SPEED`/`DEFAULT_GLINT_STRENGTH` constants are hardcoded — user's Glint Speed/Strength settings never reach the pass (entity_overlay_pass.rs:378,399).

### B. Sky/fog missing branches (`resolve_frame_sky`, renderer.rs:14366-14405)
`vanilla_sky_fog_distances` only takes render distance — vanilla `FogRenderer.setupFog` (ger.a) FOG_SKY branches for water/lava/powder-snow/Blindness/Darkness/nether thick fog are absent. `clear_color_scale` hardcoded 1.0 (normal overworld vanilla is 0.03125 = 1/32 — void horizon darkening dead). Biome sky/fog/water-fog colors not transported (Plains fixed). `depth_blocks` underwater time-improvement, `lightning_flash`, `snow_strength` all 0.0 fixed.

### C. Fluid vertex packing regression (client-port)
`compact_vertex.rs:281-285,321-325` silently truncates bits 28..29 for Layer::Fluid (`integer_block_corners_roundtrip` fails); `packed.rs:143-149` overwrites width/height lanes with fluid_flow_byte for ALL fluid quads (`merged_fluid_quad_packs_real_width_and_height` fails). ALSO flowing-fluid mip spikes: `subworld_render.rs:2573` `fluid_top_uv` pre-wraps with fract(p), then `atlas_sample_rect` computes dpdx/dpdy on the wrapped UV → gradient explosion at every block boundary; fract(uv) also wraps baked uv==1.0 edges to 0.0 (TM-7). NOTE: fluid-visuals-002 lane is running — coordinate ownership before fixing centrally.

### D. Selection box Z-fighting
`4dfb2f4c9` removed the ±0.002 expansion but `debug_line_pipeline` (renderer.rs:9560) still uses `depth_state(false)` with no depth bias and VIEW_OFFSET_Z_LAYERING unimplemented → coplanar z-fighting with block faces.

### E. map_data remaining gap
`is_liquid` (map_data.rs:426) ignores waterlogged blocks' fluidState (seagrass, stairs) and isFaceSturdy(UP) scan-down termination — verify against cvc.a fluid loop before fixing.

## LARGE UNCOVERED VANILLA GAPS (no lane owns these — next-wave lane seeds)

Server: absorption infinite-regen (effects.rs:1089 re-maximizes absorption every tick instead of vanilla grant-once + effect-expiry); join/respawn `isFlat=true` hardcoded (play_protocol.rs:9817 — breaks vanilla client horizon); server lighting over-send + MOTION_BLOCKING stale at y=63 after roofing+restart (D1/D2); scoreboard/team/bossbar (teams never sent on join, 6 criteria only, scoreboard.dat disconnected); persistence (playerdata snapshot-not-live, entity region Position missing + dead entities revive, LZ4 framing wrong); 15s chunk-ack silent disconnect; recipe sync stonecutting-only; dp_tag_files order-dependent; block drops fixed-table not LootTable.
Client/GFX: translucent terrain UN SORTED (renderer.rs:17946 HashMap order — water/glass/ice/portal overlap breaks); section coords absolute f32 not camera-relative (far-plane jitter); mob variant/marking/horse-armor/collar/tame ALL hardcoded None/false (window.rs:15165) + armor trim absent; map client display absent (2D HUD minimap instead of vanilla held-map/frame/cartography, client map color table hardcoded world.rs:2651); entity shadows zero in Vanilla preset (window.rs:15650 contact-shadow MeguNatural-only regression); hurt flash multiplies gamma [1,.45,.45] instead of vanilla OverlayTexture composite (dark mobs don't flash); entity frustum/distance culling + glowing outline absent; player slim arms/skin layer-2/per-slot armor visibility/cape/elytra/glide-swim poses absent; GUI 3D items, builtin/entity 11 types (shield/chest/trident/banner/bed/head), per-face held UVs, third-person held absent; sign text/banner pattern/bed/moving-piston/beam segments/campfire items BER absent; particles ODE-no-collision + no per-particle light, lightning bolt/end-crystal beam absent; menu blur, chat signing/tab-complete/sign-ESC, resource-pack silent ACK.
Visual-state transport gap (blocks lectern book, enchant-table animation, dragon jaw — one structural lane): BlockEntityVisualState lacks variants; HAS_BOOK is blockstate not BE NBT; world.rs:3029 reads id+NBT only. Transform ready: T(0.5,1.0625,0.5)·Ry(-getClockWise().toYRot())·Rz(67.5°)·T(0,-0.125,0).

## Process risks (from central review)

- 8 server lanes edit the same mega-files with no type-checking → integration conflicts/brace breakage guaranteed; resolve carefully, rustfmt-parse everything (the `9818b16cc` brace-fix class).
- False-green tests are recurring: map tests pinned the bug, glint test gamma-invariant red. Every new test must fail on the old architecture AND use realistic formats/values.
- Lane count drift: verify `pendingBackgroundTasks` rather than memory when reporting.
- wip recovery commits exist across many t3/* branches (`git branch -a`, message 'lane progress recovered') — shared git objects, inspect with git show before any new lane in that area.

## Deferred-by-lanes (do not lose)

- mobspawn: per-block isValidSpawn overrides (barrier/glass/trapdoor/scaffold reject; soul-sand/mud/leaves/magma/pumpkin accept — unverified, set in Blocks.<clinit>, needs extracted artifact not literals; OverworldSpawnQueries duplicates the predicate — unify when artifact exists); nether scratch re-reads category gate per position (conservative, changing reshapes nether RNG unverifiably).
- camera-FOV: movement_speed_ratio from attribute not effect ids; bow/spyglass gate on right_mouse_held not isUsingItem (bow+sprint compounding 1.15×0.85 impossible in vanilla); TICK-1/2 frozen partialTick; spectator camera entity structural; eye 1.62 hardcode vs pose.eye.
- entity-flames lane: name tags, leash, fishing line deferred.
- map lane: MAP-7 client consumer swap, MAP-8 decorations, MAP-3 frame pusher.
