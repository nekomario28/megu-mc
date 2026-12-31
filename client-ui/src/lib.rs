// SPDX-License-Identifier: LGPL-3.0-or-later
//! `megu-client-ui`: the complete zero-dependency pure-Rust client UI.
//!
//! Three layers, all `std`-only:
//!
//! * [`draw`] — the deterministic [`draw::UiDrawList`] command buffer, an
//!   original built-in bitmap font (ASCII plus the [`font_cjk`] CJK/kana/
//!   Hangul/extended-Latin coverage), GPU quad tessellation with a
//!   companion WGSL shader ([`draw::UI_QUAD_WGSL`]), a software RGBA
//!   rasterizer ([`draw::rasterize_draw_list`]) and a dependency-free PNG
//!   encoder ([`draw::encode_png_rgba`]).
//! * [`font_cjk`] — the extended glyph table and the pure-`std` external
//!   GNU Unifont `.hex` font pack loader ([`font_cjk::GlyphAtlas`]).
//! * [`glyph_cache`] — the revision-keyed derived glyph table: one install
//!   lock per string instead of five-to-eight per glyph, rebuilt whenever the
//!   advance table, the baked sheet or the external pack changes.
//! * [`retained_cache`] — the per-`UiLayer` retained tessellation cache, its
//!   single-pass composite (fused content digest + quad census) and the raw
//!   byte image the GPU upload seam adopts without a copy.
//! * [`state`] — the screen state machine: title, tabbed settings
//!   (Video/Audio/QoL/Fair-Play/Language), friends invite codes, mod-sync
//!   consent, in-game HUD, pause, and the NotEnoughCrashes-style crash
//!   recovery screen — plus the unified keyboard/mouse/gamepad input
//!   router that maps [`state::UiInputEvent`]s to [`state::UiAction`]s.
//! * [`layout`] — responsive builders that lay every screen out across
//!   `640×360` through `3840×2160` (`ui_scale` aware), producing each
//!   frame's `(UiDrawList, Vec<HitRegion>)`.
//! * [`vanilla_metrics`] — the single geometry authority for the Vanilla
//!   1.21.1 pixel constants (hotbar, vitals, XP bar, bossbars, title,
//!   pause, death and creative anchors, font line height) that the HUD,
//!   menu and screen builders all read from.
//! * [`hud_sprite_catalog`] — the Vanilla 1.21.1 `hud/heart/` sprite keys
//!   (normal, poison, wither, frozen, absorbing, hardcore, vehicle, each
//!   with its `_blinking` twin) plus the pure heart-animation math: the
//!   three-tick damage blink, the regeneration sweep, and the low-health
//!   jitter.
//! * [`qol_helpers`] — the pure-logic core of the `Settings -> QoL`
//!   tiny-annoyance systems: OS system-language auto-detect, the opt-in
//!   auto-reconnect state machine, the bounded toast stack, Shulker/
//!   Bundle tooltip peek summaries, food saturation previews,
//!   keybind-conflict detection, inventory planners, and chat
//!   scroll-lock.
//! * [`gui_bridge`] — the Client Tier-2 2D GUI bridge ABI:
//!   `GuiGraphics -> DrawCmd` draw ops, the read-only HUD snapshot mods
//!   see, fair-play-capped container slot actions, the fail-closed
//!   `GGB1` wire codec, and the lowering pass into the native draw list.
//! * [`recipe_overlay`] — the native side-by-side container recipe
//!   overlay: non-overlapping left (bookmarks + craft tree) and right (paginated 18×18 item grid + search with the
//!   double-click yellow highlight mode) sidebars around any centered
//!   container GUI, the classic `#C6C6C6` recipe popup card, the
//!   purple-gradient item tooltip, and parallel `ItemSpriteSlot`
//!   emission for runtime `client-gpu` item sprites.
//! * [`recipe_search`] — the pure-logic core the recipe overlay wires in:
//!   a Japanese-aware kana/romaji normalizer
//!   (`daia`/`だいあ`/`ダイア` all reach `ダイヤモンド`), an inverted
//!   [`recipe_search::RecipeSearchIndex`] with `@mod`/`#tag`/text
//!   tokens plus `R`/`U` lookups and Polymorph-style conflict groups,
//!   and [`recipe_search::NearbyChestCraftPlanner`] emitting atomic
//!   transfer plans that pull from the player inventory and nearby
//!   chests for 1-click and max-stack shift-crafts.
//! * [`seamless_ux`] — the seamless-onboarding layer. Of its five models only
//!   the drag-and-drop payload classifier is wired into the shipped client
//!   (`client-gpu`'s window drop handler calls
//!   [`seamless_ux::DropPayloadClassifier::classify_path`], with the
//!   mandatory consent prompt); the bilingual quality presets, the ranked
//!   settings search, the live-preview backdrop geometry and the
//!   secret-denylist-guarded existing-launcher importer are compiled,
//!   unit-tested models whose screens have not landed. See the module docs
//!   for the per-type status before promising any of them to a player.
//! * [`gamepad`] — the Controllable-class native gamepad engine: brand
//!   profiles and bilingual prompt glyphs for Xbox / PlayStation /
//!   Switch / Steam Deck, radial-deadzone stick processing, console
//!   gameplay bindings, magnetic virtual-cursor UI navigation with
//!   D-pad focus jumps, an 8-slice radial wheel, and a bounded rumble
//!   queue.
//!
//! Typical frame loop for an embedder:
//!
//! ```no_run
//! use megu_client_ui::state::UiState;
//! use megu_client_ui::draw::rasterize_draw_list;
//!
//! let mut ui = UiState::new();
//! let list = ui.render(1280, 720);          // layout + hit-region cache
//! let rgba = rasterize_draw_list(1280, 720, &list); // or tessellate for GPU
//! # assert_eq!(rgba.len(), 1280 * 720 * 4);
//! ```

pub mod block_inspector_hud;
pub mod book_view;
pub mod claims_ui;
pub mod conflict_widget;
pub mod container_screen;
pub mod creative_screen;
pub mod death_screen;
pub mod draw;
pub mod font_cjk;
pub mod gamepad;
pub mod gameplay_screens;
pub mod glyph_cache;
pub mod gui_bridge;
pub mod hud_sprite_catalog;
pub mod hud_widgets;
pub mod recipe_overlay;
pub mod layout;
pub mod magic_hud;
pub mod mod_i18n;
pub mod mod_manager;
pub mod mod_sync_ui;
pub mod qol_helpers;
pub mod recipe_browser;
pub mod recipe_search;
pub mod resource_packs_screen;
pub mod retained_cache;
pub mod screen_effects;
pub mod seamless_ux;
pub mod shader_screen;
pub mod sign_and_chat;
pub mod state;
pub mod subtitle_hud;
pub mod vanilla_components;
pub mod vanilla_metrics;
pub mod vanilla_options;
pub mod vanilla_screens;
pub mod vanilla_widgets;
