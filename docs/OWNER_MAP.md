# Owner map

Triage index: resolve a symptom or a feature request to the file that owns it
before reading any code. Every path below exists on `main`; the symbol column
is what to grep first, and the Vanilla column is the 1.21.1 class whose
behaviour that owner must match (obfuscated name in parentheses, for jar work).
Crate roles are in [architecture-crates.md](architecture-crates.md); parity
gates are in [VANILLA_PARITY_CHECKLIST.md](VANILLA_PARITY_CHECKLIST.md).

## Read vanilla truth first

`tools/vanilla_ref.py` answers from *your* local jar, ProGuard mappings and
asset index at run time — nothing Mojang-derived is committed.

```bash
python3 tools/vanilla_ref.py class ItemInHandRenderer        # obf name, fields, methods
python3 tools/vanilla_ref.py method ItemInHandRenderer renderArmWithItem  # bytecode, de-obfuscated
python3 tools/vanilla_ref.py sprite widget/button            # path, WxH, .mcmeta nine-slice
python3 tools/vanilla_ref.py lang options.video --locale ja_jp
python3 tools/vanilla_ref.py locales --filter en_            # codes + display names
python3 tools/vanilla_ref.py --self-test                     # green with no Mojang files
```

## Test shorthands

```bash
CUI="cargo test --locked --manifest-path client-ui/Cargo.toml"
CGP="cargo test --locked --manifest-path client-gpu/Cargo.toml"
CAP="cargo test --locked --manifest-path client-app/Cargo.toml"
CME="cargo test --locked --manifest-path client-port/Cargo.toml"
CKE="cargo test --locked --manifest-path client-kernel/Cargo.toml"
WG="cargo test --locked -p megu-worldgen"
SRV="cargo test --locked"            # root binary; append `-- --test-threads=1` for stateful suites
```

The trailing token is the libtest name filter (or `--test <target>` for an
integration binary). On a memory-tight host serialize every build:
`bash tools/cargo_memsafe.sh test …`.

## Client UI — `client-ui/` (crate `megu-client-ui`)

| Behaviour | Owner | Key symbols | Vanilla 1.21.1 | Targeted check |
| --- | --- | --- | --- | --- |
| Screen machine, routing, back stack, input | `client-ui/src/state.rs` | `UiState`, `Screen`, `handle_input`, `back_action`, `SettingsTab`, `VanillaPage` | `Screen`, `ScreenManager` | `$CUI state::tests` |
| Title screen | `client-ui/src/state.rs`, `client-ui/src/layout.rs`, `client-ui/src/vanilla_metrics.rs` | `Screen::Title`, `layout::title`, `title_button_geometry` | `TitleScreen` (`fof`) | `$CUI title` |
| Pause screen | `client-ui/src/state.rs`, `client-ui/src/layout.rs` | `Screen::Pause`, `layout::pause`, `pause_replay_widget_emits_save_action` | `PauseScreen` (`fny`) | `$CUI pause_` |
| Singleplayer / Multiplayer lists | `client-ui/src/state.rs`, `client-app/src/server_list.rs` | `MultiplayerScreenState`, `Screen::Singleplayer` | `SelectWorldScreen`, `JoinMultiplayerScreen` | `$CUI multiplayer` |
| Death screen | `client-ui/src/death_screen.rs`, `client-ui/src/state.rs` | `DeathScreenState`, `DEATH_ENABLE_DELAY_TICKS`, `show_death` | `DeathScreen` | `$CUI death_screen::` |
| Disconnected / kicked | `client-ui/src/state.rs` | `DisconnectedScreenState`, `show_disconnected` | `DisconnectedScreen` | `$CUI disconnect` |
| Options root grid | `client-ui/src/vanilla_options.rs`, `client-ui/src/layout.rs` | `VanillaOptions`, `VanillaClientInformation`, `SettingsLayoutMode::VanillaOptionsGrid` | `OptionsScreen` (`frg`) | `$CUI vanilla_options_grid_layout_is_clean_both_locales` |
| Vanilla sub-screens (9: Video, Sound, Controls, Language, Skin, Online, Chat, Accessibility, Telemetry) | `client-ui/src/state.rs`, `client-ui/src/layout.rs` | `VanillaPage::{Video,Audio,Controls,Language,…}`, `SettingsLayoutMode::VanillaSubScreen`, per-tab `layout::*_tab` | `VideoSettingsScreen` (`frl`), `SoundOptionsScreen`, `ControlsScreen`, … | `$CUI vanilla_sub_screen` |
| Language picker (145 locales) | `client-ui/src/state.rs`, `client-ui/src/layout.rs` | `UiSettings::language`, `settings_language`, `available_locales`, `set_available_locales`, `layout::language_tab`, `language_locale_rows` | `LanguageSelectScreen` (`frd`) | `$CUI language` |
| Resource packs | `client-ui/src/resource_packs_screen.rs` | `ResourcePackEntry`, `PackHit`, `ResourcePacksAction` | `PackSelectionScreen` | `$CUI resource_packs` |
| Megu settings (opt-in, isolated) | `client-ui/src/state.rs`, `client-ui/src/mod_manager.rs` | `SettingsLayoutMode::MeguTabbed`, `SettingsTab::{Shaders,Qol,FairPlay}`, `ModManagerEntry` | none — Megu extension | `$CUI mod_manager` |
| HUD + F3 debug overlay | `client-ui/src/hud_widgets.rs`, `client-ui/src/layout.rs`, `client-ui/src/state.rs` | `F3DebugOverlay`, `VitalsState`, `StatusEffectHud`, `BossBarEntry`, `TabPlayerList`, `HudState`, `layout::hud`, `hud_screen_overlay` | `Gui`, `DebugScreenOverlay` | `$CUI hud_widgets::tests` |
| Containers, creative, book, sign, chat | `client-ui/src/container_screen.rs`, `creative_screen.rs`, `book_view.rs`, `sign_and_chat.rs` | `SlotGridGeometry`, `ChestSkinBlit`, `CreativeTab`, `BookView`, `SignEditorState`, `ChatInputState` | `AbstractContainerScreen`, `CreativeModeInventoryScreen`, `BookViewScreen`, `SignEditScreen` | `$CUI container_screen` |
| 9-slice sprite + font draw/tessellation | `client-ui/src/draw.rs`, `client-ui/src/font_cjk.rs` | `for_each_gui_sprite_quad`, `emit_gui_sprite`, `build_font_atlas`, `styled_chars`, `GlyphBitmap`, `lookup_extra` | `GuiGraphics.blitNineSliced`, `Font` (`fhx`) | `$CUI nine_slice_corners_scale_with_the_gui_scale` |
| Shared widgets / sliders / wrapping | `client-ui/src/vanilla_widgets.rs`, `client-ui/src/vanilla_metrics.rs` | `VanillaWidgets`, `VanillaScroll`, `wrap_text_px`, `xp_bar_fill`, `visible_boss_bars` | `AbstractWidget`, metrics in `PauseScreen.init` | `$CUI vanilla_widgets` |

## Client GPU — `client-gpu/` (crate `megu-client-gpu`)

| Behaviour | Owner | Key symbols | Vanilla 1.21.1 | Targeted check |
| --- | --- | --- | --- | --- |
| Window, event loop, locale wiring, camera bob, LOD trigger | `client-gpu/src/window.rs` | `run`, `WindowInputRouter`, `WINDOW_TITLE`, `F3_REFRESH`, `F3Chord`, `LOD_COLUMN_MESH_BUDGET`, `LOD_REFRESH_CAMERA_CHUNKS` | `Minecraft`, `GameRenderer.bobView/bobHurt` (`ges`) | `$CGP window::tests` |
| Live session, physics, chunk meshing requests, LOD full-detail tracking | `client-gpu/src/live_session.rs` | `LiveSession`, `SessionStatus`, `PlayerPose`, `lod_server_columns`, `lod_full_detail_epoch`, `lod_dirty_columns` | `LocalPlayer` (`geb`), `ClientLevel` (`fzf`) | `$CGP live_session::tests` |
| Renderer, WGSL, depth, post chain, sky, terrain, LOD pass | `client-gpu/src/renderer.rs` | `GpuRenderer`, `request_gpu_device`, `record_composed_world_pass`, `LodTerrainPass`, `select_depth_store_op`, `post_chain.rs`, `atmosphere.rs` | `LevelRenderer` (`gex`), `GameRenderer` (`ges`) | `$CGP gpu_` |
| First-person hand/arm viewmodel | `client-gpu/src/viewmodel_pass.rs` | `render_arm_with_item_chain`, `HandArm`, `ArmModel`, `ArmDimensions`, `HeldFaceUvs` | `ItemInHandRenderer` (`gev`) | `$CGP arm_models_match_the_vanilla_player_and_slim_cuboids` |
| Vanilla GUI sprites + nine-slice metadata | `client-gpu/src/vanilla_gui_sprites.rs` | `ALL_GUI_SPRITES`, `NineSliceBorder`, `parse_nine_slice_border` | `GuiGraphics.blitNineSliced`, sprite `.mcmeta` | `$CGP vanilla_gui_sprites` |
| Vanilla fonts (ASCII + unifont/unihex) | `client-gpu/src/vanilla_font.rs` | `VanillaFontLoad`, `font_revision`, `ascii_loaded`, `unifont_loaded` | `FontManager`, `GlyphProviderDefinition` | `$CGP --test font_revision_and_loot_ingest_tests` |
| i18n data + locale discovery | `client-gpu/src/vanilla_i18n_data.rs` | `discover_vanilla_locales`, `discover_session_vanilla_locales`, `VanillaLanguageTable`, `VanillaLocaleMeta` | `LanguageManager` | `$CGP vanilla_i18n` |
| Title logo, edition text, splashes | `client-gpu/src/title_branding.rs` | `JAR_TITLE_LOGO`, `JAR_TITLE_EDITION`, `MEGU_SPLASHES` | `LogoRenderer`, `SplashRenderer` | `$CGP --test gpu_title_megu_edition_tests` |
| Vanilla jar/asset access | `client-gpu/src/vanilla_jar.rs`, `vanilla_bootstrap.rs`, `vanilla_assets_bridge.rs` | jar discovery, bootstrap ordering | `Minecraft` asset reload | `$CGP vanilla_jar` |

## Client core, mesh, kernel

| Behaviour | Owner | Key symbols | Vanilla 1.21.1 | Targeted check |
| --- | --- | --- | --- | --- |
| Protocol 767 wire codec | `client-app/src/protocol.rs` | `PROTOCOL_767`, `MAX_PACKET_SIZE`, `CHANNEL_MAGIC_V1` (+`CHANNEL_*_V1` family) | `ConnectionProtocol`, packet classes | `$CAP protocol` |
| Client world state / block table | `client-app/src/world.rs` | `BlockTable`, `DynamicBlockState`, `pack_vertices`, `sort_translucent` | `ClientLevel` (`fzf`) | `$CAP world::` |
| LOD manager (tier choice, hysteresis) | `client-app/src/lod.rs`, server `src/lod_protocol.rs` | `LodManager`, `LodTier`, `LodFrame`, `LodStats`, `coarse_cells` | none — Megu extension, opt-in | `$CAP hysteresis_prevents_fine_coarse_boundary_flicker` |
| Section meshing (vanilla path) | `client-port/src/mesh.rs`, `client-port/src/cache.rs` | `mesh_section`, `SectionViewBorders`, `build_section_mesh_with_unpacked` | `SectionRenderDispatcher.RenderSection` | `$CME mesh_section` |
| Meshing + visual-extras pipeline | `client-port/src/mesher.rs` | `mesh_section_with_cutout`, `evaluate_block_visual_pipeline`, `BlockVisualInput` | `BlockRenderDispatcher` | `$CME mesh_section_with_cutout` |
| LOD column mesh, column shell | `client-port/src/lod.rs`, `client-port/src/column.rs` | `build_lod_column_mesh`, `LodCell`, `LodSummary`, `load_column_shell` | none — Megu extension | `$CME lod::` |
| Paletted section + wire light | `client-kernel/src/section.rs`, `client-port/src/section.rs` | kernel: `PalettedSection`; port wire view: `Light`, `CompactLight`, `PaletteIndices` | `PalettedContainer`, `DataLayer` | `$CKE` + `client-kernel/tests/all_tests/kernel.rs` |
| Client physics / raycast / light | `client-kernel/src/physics.rs`, `raycast.rs`, `light.rs` | movement kernel, DDA raycast, light nibbles | `LocalPlayer.aiStep`, `ClipContext` | `$CKE physics` |

## Server — `src/` (binary crate `megu`)

| Behaviour | Owner | Key symbols | Vanilla 1.21.1 | Targeted check |
| --- | --- | --- | --- | --- |
| Entry, tick loop, block hooks | `src/main.rs` | `main`, `tick_environment_players` (+`tick_environment_*` family), `block_ticks`, `ticked_sections_into` | `MinecraftServer.tickServer` | `$SRV tick_tests` |
| Play protocol 767 (server side) | `src/play_protocol.rs` | `read_varint`, `write_varint`, `META_SERIALIZER_BYTE` (+`META_SERIALIZER_*` family) | `ServerGamePacketListenerImpl` | `$SRV play_wire_roundtrip_tests` |
| Menus, items, data components | `src/menus_and_items.rs` | `COMP_MAX_DAMAGE` (+`COMP_*` component ids), `ChestSyncState` | `AbstractContainerMenu`, `DataComponents` | `$SRV container_tests` |
| Commands (Brigadier parity) | `src/commands_core.rs` | `parse_item_comps`, `parse_block_predicates_comp`, tag/forceload state | `Commands`, `CommandDispatcher` | `$SRV command_tests` |
| Worldgen: dimensions, features, templates | `worldgen/src/worldgen.rs`, `worldgen/src/feature.rs`, `worldgen/src/template_structures.rs`, `worldgen/src/block_registry.rs` | `DimensionRegistry`, `WorldgenParseReport`, `FeatTables`, `fluid_at` | `WorldGenSettings`, `Feature`, `StructureTemplate` | `$WG worldgen::` |
| Redstone | `redstone/src/{types,analog,engine,world_model,adapter}.rs`, `src/redstone_host.rs` | `RedStoneWireBlock`, `RS_NEIGHBOR_UPDATE_ORDER`, `RsTripwireHookState`, `RsSculkSensorState` | `RedStoneWireBlock`, `DiodeBlock`, `TripWireBlock` | `$SRV redstone` |
| Combat, projectiles, fluids, mobs | `src/combat_and_health.rs`, `src/world_mechanisms.rs`, `src/mob_behaviors.rs` | `Arrow`, `Bobber`, `OpenWaterType`, block-entity tick lists, `WOLF_TAMING_ITEMS` | `Arrow`, `AbstractArrow`, `Mob` | `$SRV combat` |
| Save format / Anvil region IO | `src/save_v2.rs`, `src/anvil_io.rs` | `ANVIL_LEVEL_VERSION`, `ANVIL_SECTOR`, `ANVIL_LZ4_BLOCK_SIZE`, level/player persistence | `LevelStorageSource`, `RegionFile` | `$SRV persistence_tests` |

## Fast dev commands

| Purpose | Command |
| --- | --- |
| Vanilla ground truth (this doc's lookups) | `python3 tools/vanilla_ref.py <subcommand> …` |
| Client visual/interaction proof (GPU) | `python3 tools/client_visual_smoke.py --run --report-dir <dir>` (tracked contract); `bash tools/visual_smoke.sh` is the headless PNG harness |
| Build + install the client into local launchers | `bash tools/dev_install_local.sh --profile fast` |
| Serialize Cargo on memory-tight hosts | `bash tools/cargo_memsafe.sh test --manifest-path client-gpu/Cargo.toml` |
| Zero-build sanity of the checkout | `python3 tools/dev_check.py` |
| All zero-build CI gates | `python3 tools/run_fast_gates.py` |

## Static audits treated as mandatory

| Rule it protects | Command |
| --- | --- |
| No handwritten vanilla content tables | `python3 tools/hardcode_guard_audit.py` |
| No committed jars/generated artifacts | `python3 tools/provenance_check.py --strict-zero-gl` |
| Every feature wired end to end | `python3 tools/wiring_audit.py --strict --tolerated-unwired tools/wiring_audit_unwired.json` |
| Vanilla parity contracts hold | `python3 tools/strict_vanilla_parity_audit.py --strict` |
| Docs links and doc/impl agreement | `python3 tools/docs_link_audit.py` and `python3 tools/docs_sync_audit.py --strict` |

Related ratchets stay separate: `bash tools/layers_check.sh`,
`bash tools/debt_ratchet.sh`, `bash tools/clippy_ratchet.sh`. The authoritative
gate list is the `GATES` tuple in `tools/run_fast_gates.py`; when it and this map
disagree, read the source and fix the map.
